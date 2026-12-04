//! E-03a stream API tests through the public interface (design 10 §9 ①–⑤, ⑦, ⑧, ⑩):
//! gapless length and alignment with our decoder and ffmpeg (skipped without `ffmpeg`),
//! Info/LAME tag contents, placeholder safety, Exact mode, reservoir limits, pending bound
//! and input lag, independence from the push pieces, the error table and `PullEncoder`.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::too_many_lines
)]

use std::path::PathBuf;
use std::process::Command;

use sori_mp3_core::info::crc16_lame;
use sori_mp3_core::{crc::layer3_crc_ok, FrameIter, InfoKind, InfoTag, SideInfo, Version};
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};
use sori_mp3_enc::{
    lab::{
        encode_to_vec, EncoderConfig, Feature, InfoTagMode, PcmSource, Preset, PullEncoder,
        PullError, RateMode, StereoMode,
    },
    EncodeError, Encoder, ENC_DELAY,
};

/// CBR config with an explicit placeholder tag (the streaming default `Auto` writes none,
/// D-0079 ①); tests overwrite it with `info_frame()`.
fn cbr_ph(sample_rate: u32, channels: u8, kbps: u16) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(sample_rate, channels, kbps)
        .with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
    c.info_tag = InfoTagMode::Placeholder;
    c
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn uniform(&mut self) -> f32 {
        ((self.next() >> 40) as f32 / (1u64 << 24) as f32) - 0.5
    }
}

/// Harmonic chord with vibrato plus a little noise, interleaved for `nch` channels (the
/// second channel is a shifted variant so the channels differ).
fn music(n: usize, fs: u32, nch: u8, seed: u64) -> Vec<f32> {
    music_with_noise(n, fs, nch, seed, 0.01)
}

/// [`music`] with a chosen white-noise level (a sharp cross-correlation peak for the
/// alignment checks).
fn music_with_noise(n: usize, fs: u32, nch: u8, seed: u64, noise: f32) -> Vec<f32> {
    use std::f32::consts::PI;
    let fs = fs as f32;
    let mut r = Rng(seed | 1);
    let mut out = Vec::with_capacity(n * usize::from(nch));
    for i in 0..n {
        let t = i as f32 / fs;
        let mut v = 0.0f32;
        for (k, &f) in [220.0f32, 277.18, 329.63, 440.0].iter().enumerate() {
            for h in 1..4 {
                let ph = 2.0 * PI * f * h as f32 * t + 0.3 * (2.0 * PI * 5.0 * t).sin() + k as f32;
                v += 0.07 / h as f32 * ph.sin();
            }
        }
        out.push(v + noise * r.uniform());
        if nch == 2 {
            out.push(0.8 * (2.0 * PI * 330.0 * t).sin() * 0.3 + 0.02 * r.uniform());
        }
    }
    out
}

fn have(tool: &str) -> bool {
    Command::new(tool)
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn tmp(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name)
}

/// ffmpeg's decode (`-f f32le`, its default gapless handling), interleaved.
fn ffmpeg_decode(mp3: &[u8], name: &str) -> Vec<f32> {
    let path = tmp(name);
    std::fs::write(&path, mp3).unwrap();
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(&path)
        .args(["-f", "f32le", "-acodec", "pcm_f32le", "-"])
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && err.trim().is_empty(),
        "ffmpeg {name}: {err}"
    );
    let _ = std::fs::remove_file(&path);
    out.stdout
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

/// ffprobe's audio packet (= frame) count and the encoder string it reports.
fn ffprobe(mp3: &[u8], name: &str) -> (u64, String) {
    let path = tmp(name);
    std::fs::write(&path, mp3).unwrap();
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-count_packets",
            "-select_streams",
            "a:0",
            "-show_entries",
            "stream=nb_read_packets:stream_tags=encoder:format_tags=encoder",
            "-of",
            "default=noprint_wrappers=1",
        ])
        .arg(&path)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let frames = text
        .lines()
        .find_map(|l| l.strip_prefix("nb_read_packets="))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(u64::MAX);
    (frames, text)
}

fn decode(mp3: &[u8], trim: Trim) -> sori_mp3_dec::stream::DecodedAll {
    decode_all(
        mp3,
        DecoderOptions {
            trim,
            output_channels: None,
        },
    )
}

/// Lag (in samples) of the best normalised cross-correlation of `y` against `x` (channel 0
/// of interleaved data) within `±range` around `centre`.
fn best_lag(x: &[f32], y: &[f32], nch: usize, centre: isize, range: isize) -> isize {
    let n = x.len() / nch;
    let mut best = (f64::MIN, 0);
    for lag in centre - range..=centre + range {
        let mut s = 0.0f64;
        for i in 0..n {
            let j = i as isize + lag;
            if j < 0 || (j as usize) * nch >= y.len() {
                continue;
            }
            s += f64::from(x[i * nch]) * f64::from(y[j as usize * nch]);
        }
        if s > best.0 {
            best = (s, lag);
        }
    }
    best.1
}

/// Design 10 §9 ①②④: gapless length N from our decoder and ffmpeg, alignment 0 (raw 1057),
/// and the tag fields (frames F, bytes, `LAMEsori1`, delay 528, padding `F·spf − 528 − N`,
/// tag CRC, music CRC = CRC of the audio bytes); ffprobe counts F frames.
#[test]
fn gapless_length_alignment_and_tag() {
    let ff = have("ffmpeg") && have("ffprobe");
    if !ff {
        println!("ffmpeg/ffprobe not found: ffmpeg part skipped");
    }
    let mut rng = Rng(0x0e03_a5a5);
    let mut lengths = vec![0usize, 1, 575, 576, 1151, 1152, 1153, 44_100];
    lengths.extend((0..5).map(|_| (rng.next() % 30_000) as usize + 2));
    let configs: [(u32, u8, u16); 3] = [(44_100, 2, 128), (48_000, 1, 64), (22_050, 2, 64)];
    for (ci, &(fs, nch, kbps)) in configs.iter().enumerate() {
        let spf = if fs >= 32_000 { 1152usize } else { 576 };
        for (li, &n) in lengths.iter().enumerate() {
            let f = (n + 1057).div_ceil(spf);
            // ffmpeg on every length for the main configuration, on a subset for the others.
            // ffmpeg (6.x) mishandles streams whose audio is only 1152 samples (N ≤ 95):
            // MPEG-1 F = 1 does not open at all (tag or not, "Could not seek" probing the
            // next frame), LSF F = 2 opens but yields 481 + N samples. Left to our decoder
            // until STATUS-enc 결정 요청 ②.
            let short = f * spf <= 1152;
            let with_ff = ff && (ci == 0 || li % 3 == 0) && !short;
            if ff && short {
                println!("{fs} Hz N={n}: F·spf = 1152 — ffmpeg mishandles it, skipped");
            }
            let pcm = music_with_noise(n, fs, nch, n as u64 + 7, 0.3);
            // Default config (`InfoTagMode::Auto`): encode_to_vec writes the complete tag.
            let mp3 = encode_to_vec(
                EncoderConfig::cbr(fs, nch, kbps)
                    .with_output_rate(sori_mp3_enc::lab::RateSelect::Input),
                &pcm,
            )
            .unwrap();
            let c = usize::from(nch);
            let tag_frame = FrameIter::new(&mp3).next().unwrap();
            let tag = InfoTag::parse(tag_frame.bytes).unwrap();
            assert_eq!(tag.kind, InfoKind::Info);
            assert_eq!(tag.frames, Some(f as u32), "{fs} {nch} N={n}");
            assert_eq!(tag.bytes, Some(mp3.len() as u32));
            let lame = tag.lame.unwrap();
            assert_eq!(&lame.encoder, b"LAMEsori1");
            assert_eq!(lame.vbr_method, 1);
            assert_eq!(lame.enc_delay, ENC_DELAY);
            assert_eq!(usize::from(lame.enc_padding), f * spf - 528 - n);
            assert!((529..=528 + spf).contains(&usize::from(lame.enc_padding)));
            assert!(lame.crc_ok, "tag CRC");
            let audio = &mp3[tag_frame.bytes.len()..];
            assert_eq!(lame.music_crc, crc16_lame(audio), "music CRC");
            assert_eq!(lame.music_length, mp3.len() as u32);
            assert_eq!(FrameIter::new(audio).count(), f);

            let g = decode(&mp3, Trim::Gapless);
            assert_eq!(g.pcm.len(), n * c, "{fs} {nch} N={n}: gapless length");
            assert_eq!(g.audio_frames, f as u64);
            let r = decode(&mp3, Trim::Raw);
            assert_eq!(r.pcm.len(), f * spf * c);
            if n >= 2000 {
                assert_eq!(
                    best_lag(&pcm, &g.pcm, c, 0, 40),
                    0,
                    "{fs} N={n}: gapless lag"
                );
                assert_eq!(best_lag(&pcm, &r.pcm, c, 1057, 40), 1057, "raw lag");
            }
            if with_ff {
                let name = format!("e03_gapless_{fs}_{nch}_{n}.mp3");
                let y = ffmpeg_decode(&mp3, &name);
                assert_eq!(y.len(), n * c, "{fs} {nch} N={n}: ffmpeg gapless length");
                if n >= 2000 {
                    assert_eq!(best_lag(&pcm, &y, c, 0, 40), 0, "ffmpeg lag");
                }
                let (frames, text) = ffprobe(&mp3, &name);
                assert_eq!(frames, f as u64, "ffprobe packets: {text}");
                assert!(
                    text.contains("encoder=LAMEsori1"),
                    "ffprobe encoder: {text}"
                );
            }
        }
    }
}

/// Design 10 §9 ③: a placeholder tag that is never overwritten is not audio and trims
/// nothing — ffmpeg and our decoder output exactly `F·spf` samples (no gapless info).
#[test]
fn placeholder_frame_is_safe() {
    let (fs, nch, kbps) = (44_100u32, 2u8, 128u16);
    let n = 30_000;
    let pcm = music(n, fs, nch, 3);
    let mut enc = Encoder::new(cbr_ph(fs, nch, kbps)).unwrap();
    let mut mp3 = Vec::new();
    enc.push(&pcm).unwrap();
    enc.flush().unwrap();
    enc.drain_into(&mut mp3);
    let f = (n + 1057).div_ceil(1152);
    let first = FrameIter::new(&mp3).next().unwrap();
    let t = InfoTag::parse(first.bytes).unwrap();
    assert_eq!(t.kind, InfoKind::Info);
    assert_eq!((t.frames, t.bytes, t.lame), (None, None, None));
    assert_eq!(first.bytes.len(), enc.info_frame().unwrap().len());
    let d = decode(&mp3, Trim::Gapless);
    assert_eq!(d.pcm.len(), f * 1152 * 2);
    if have("ffmpeg") {
        // Design 10 §9 ③ expected F·spf. ffmpeg 6.x instead decodes a flags-0 "Info" frame
        // as audio: one silent frame in front of the raw output. D-0079 ①: documented on
        // `InfoTagMode::Placeholder`, and no default path leaves the placeholder in place
        // (`default_tag_paths`). Pin the behaviour.
        let y = ffmpeg_decode(&mp3, "e03_placeholder.mp3");
        let raw = decode(&mp3, Trim::Raw).pcm;
        if y.len() == f * 1152 * 2 {
            println!("ffmpeg skips the placeholder frame");
        } else {
            assert_eq!(y.len(), (f + 1) * 1152 * 2, "ffmpeg placeholder output");
            assert!(
                y[..2304].iter().all(|&v| v == 0.0),
                "placeholder plays as silence"
            );
            let e: f64 = y[2304..]
                .iter()
                .zip(&raw)
                .map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
                .sum();
            assert!((e / raw.len() as f64).sqrt() <= 2f64.powi(-15));
            println!("ffmpeg plays the never-overwritten placeholder as one silent frame");
        }
    }
    // Overwriting gives exactly encode_to_vec.
    let tag = enc.info_frame().unwrap().to_vec();
    mp3[..tag.len()].copy_from_slice(&tag);
    assert_eq!(mp3, encode_to_vec(cbr_ph(fs, nch, kbps), &pcm).unwrap());
}

/// D-0079 ①: the default `InfoTagMode::Auto` writes no tag when streaming (no placeholder
/// is left for a caller who does not overwrite) and a complete Info/LAME frame in
/// `encode_to_vec`; an explicit `None` is respected by `encode_to_vec`.
#[test]
fn default_tag_paths() {
    struct Src<'a>(&'a [f32], usize);
    impl PcmSource for Src<'_> {
        type Error = ();
        fn read(&mut self, buf: &mut [f32]) -> Result<usize, ()> {
            let k = buf.len().min(self.0.len() - self.1);
            buf[..k].copy_from_slice(&self.0[self.1..self.1 + k]);
            self.1 += k;
            Ok(k)
        }
    }
    let (fs, nch, kbps) = (44_100u32, 2u8, 128u16);
    let n = 30_000;
    let pcm = music(n, fs, nch, 21);
    let cfg =
        EncoderConfig::cbr(fs, nch, kbps).with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
    assert_eq!(cfg.info_tag, InfoTagMode::Auto);
    let f = (n + 1057).div_ceil(1152);

    // Streaming default: audio frames only, identical to `None`.
    let stream = |cfg: EncoderConfig| {
        let mut enc = Encoder::new(cfg).unwrap();
        let mut out = Vec::new();
        enc.push(&pcm).unwrap();
        enc.flush().unwrap();
        enc.drain_into(&mut out);
        assert!(enc.info_frame().is_none());
        out
    };
    let auto = stream(cfg);
    let mut none_cfg = cfg;
    none_cfg.info_tag = InfoTagMode::None;
    assert_eq!(auto, stream(none_cfg));
    assert_eq!(FrameIter::new(&auto).count(), f);
    assert!(InfoTag::parse(FrameIter::new(&auto).next().unwrap().bytes).is_err());

    // PullEncoder default: the same.
    let mut p = PullEncoder::new(Src(&pcm, 0), cfg).unwrap();
    let mut pulled = Vec::new();
    while let Some(fr) = p.next_frame().unwrap() {
        pulled.extend_from_slice(fr);
    }
    assert_eq!(pulled, auto);

    // encode_to_vec default: complete tag, gapless; equal to placeholder + overwrite.
    let mp3 = encode_to_vec(cfg, &pcm).unwrap();
    let t = InfoTag::parse(FrameIter::new(&mp3).next().unwrap().bytes).unwrap();
    assert_eq!(t.frames, Some(f as u32));
    assert!(t.lame.is_some());
    assert_eq!(decode(&mp3, Trim::Gapless).pcm.len(), n * 2);
    assert_eq!(mp3, encode_to_vec(cbr_ph(fs, nch, kbps), &pcm).unwrap());
    assert_eq!(&mp3[mp3.len() - auto.len()..], &auto[..]);

    // encode_to_vec with an explicit None: no tag.
    assert_eq!(encode_to_vec(none_cfg, &pcm).unwrap(), auto);
}

/// Design 10 §9 ⑤: Exact mode writes the complete tag up front; it differs from the
/// overwritten placeholder only in the music CRC and tag CRC fields. A wrong length gives
/// `SampleCountMismatch` with complete audio and a corrected `info_frame()`.
#[test]
fn exact_mode() {
    for (fs, nch, kbps) in [(44_100u32, 2u8, 128u16), (24_000, 1, 32)] {
        let n = 20_000;
        let pcm = music(n, fs, nch, 11);
        let reference = encode_to_vec(cbr_ph(fs, nch, kbps), &pcm).unwrap();
        let mut cfg = cbr_ph(fs, nch, kbps);
        cfg.info_tag = InfoTagMode::Exact {
            total_samples: n as u64,
        };
        let mut enc = Encoder::new(cfg).unwrap();
        let mut exact = Vec::new();
        // The tag frame is available before any audio.
        let first = enc.next_frame().unwrap().to_vec();
        exact.extend_from_slice(&first);
        enc.push(&pcm).unwrap();
        enc.flush().unwrap();
        enc.drain_into(&mut exact);
        assert_eq!(exact.len(), reference.len());
        let diff: Vec<usize> = (0..exact.len())
            .filter(|&i| exact[i] != reference[i])
            .collect();
        let x = sori_mp3_core::FrameHeader::parse_bytes(&first)
            .unwrap()
            .main_data_offset();
        let l = x + 16; // LAME extension start (no TOC)
        assert!(
            diff.iter().all(|&i| (l + 32..l + 36).contains(&i)),
            "{fs}: differs at {diff:?}"
        );
        let t = InfoTag::parse(&first).unwrap();
        assert_eq!(t.lame.unwrap().music_crc, 0);
        assert!(t.lame.unwrap().crc_ok);
        assert_eq!(enc.info_frame().unwrap(), &reference[..first.len()]);

        // Wrong promise: audio complete, corrected tag.
        cfg.info_tag = InfoTagMode::Exact {
            total_samples: n as u64 + 5,
        };
        let mut enc = Encoder::new(cfg).unwrap();
        let mut out = Vec::new();
        enc.push(&pcm).unwrap();
        assert_eq!(
            enc.flush(),
            Err(EncodeError::SampleCountMismatch {
                expected: n as u64 + 5,
                got: n as u64
            })
        );
        assert_eq!(enc.flush(), Ok(()), "second flush is a no-op");
        enc.drain_into(&mut out);
        assert_eq!(enc.info_frame().unwrap(), &reference[..first.len()]);
        out[..first.len()].copy_from_slice(enc.info_frame().unwrap());
        assert_eq!(out, reference);
    }
}

/// Design 10 §9 ⑥ (stream part) and §9 ⑦: every frame's `main_data_begin ≤ 511 / 255`,
/// `Σ part2_3_length ≤ 8·(slots + main_data_begin)`, CRC words valid, our decoder misses no
/// main data, ffmpeg decodes silently; the pending queue never exceeds `max_pending_bytes`
/// and every sample older than `input_lag_samples` is in a confirmed frame.
#[test]
fn reservoir_limits_pending_and_lag() {
    let ff = have("ffmpeg");
    let cases: [(u32, u8, u16, bool); 8] = [
        (44_100, 2, 128, false),
        (44_100, 2, 320, false),
        (48_000, 1, 32, true),
        (32_000, 2, 32, false),
        (22_050, 2, 8, false),
        (16_000, 1, 8, true),
        (24_000, 2, 160, true),
        (16_000, 2, 64, false),
    ];
    for (fs, nch, kbps, crc) in cases {
        let mut cfg = cbr_ph(fs, nch, kbps);
        cfg.crc = crc;
        let lim = Encoder::limits(&cfg).unwrap();
        let spf = if fs >= 32_000 { 1152 } else { 576 };
        let max_begin = if spf == 1152 { 511 } else { 255 };
        let n = fs as usize * 2;
        let pcm = music(n, fs, nch, u64::from(kbps));
        let c = usize::from(nch);
        let mut enc = Encoder::new(cfg).unwrap();
        let mut mp3 = Vec::new();
        let mut audio_frames = 0usize;
        let mut pushed = 0usize;
        let mut first = true;
        for piece in pcm.chunks(997 * c) {
            enc.push(piece).unwrap();
            pushed += piece.len() / c;
            while let Some(fr) = enc.next_frame() {
                mp3.extend_from_slice(fr);
                if first {
                    first = false; // tag frame
                } else {
                    audio_frames += 1;
                }
            }
            assert!(
                audio_frames * spf + lim.input_lag_samples >= pushed,
                "{fs} {nch} {kbps}: {audio_frames} frames after {pushed} samples"
            );
        }
        enc.flush().unwrap();
        enc.drain_into(&mut mp3);
        let tag = enc.info_frame().unwrap();
        mp3[..tag.len()].copy_from_slice(tag);
        let st = enc.stats();
        assert!(
            st.pending_bytes_max <= lim.max_pending_bytes,
            "{fs} {nch} {kbps}: pending {} > {}",
            st.pending_bytes_max,
            lim.max_pending_bytes
        );
        assert!(usize::from(st.reservoir_max) <= max_begin);
        assert_eq!(st.preset_effective, Preset::Fast);
        assert_eq!(st.bytes, mp3.len() as u64);
        let mut frames = FrameIter::new(&mp3);
        let _tag = frames.next().unwrap();
        for (k, f) in frames.enumerate() {
            assert_eq!(f.header.crc_protected, crc);
            if crc {
                assert_eq!(layer3_crc_ok(&f.header, f.bytes), Some(true));
            }
            let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
            let begin = usize::from(si.main_data_begin);
            assert!(begin <= max_begin);
            assert!(k > 0 || begin == 0);
            let slots = f.bytes.len() - f.header.main_data_offset();
            assert!(si.total_main_data_bits() as usize <= 8 * (slots + begin));
        }
        let d = decode(&mp3, Trim::Gapless);
        assert!(
            d.flags
                .iter()
                .all(|(_, fl)| !fl.main_data_missing && !fl.concealed && !fl.crc_failed),
            "{fs} {nch} {kbps}"
        );
        assert_eq!(d.pcm.len(), n * c);
        if ff {
            let y = ffmpeg_decode(&mp3, &format!("e03_res_{fs}_{nch}_{kbps}.mp3"));
            assert_eq!(y.len(), n * c);
        }
        println!(
            "{fs} Hz {nch} ch {kbps} kbps crc {crc}: R max {}, pending max {} / {} B, \
             lag {} samples, state {} B",
            st.reservoir_max,
            st.pending_bytes_max,
            lim.max_pending_bytes,
            lim.input_lag_samples,
            lim.state_bytes
        );
    }
}

/// Design 10 §9 ⑧: 1000 random splits (single values included) give the same bytes as one
/// push; `push_i16(x)` equals `push(x / 32768)`. Runs on all cores (the encoder itself is
/// single-threaded and deterministic).
#[test]
fn output_independent_of_push_pieces() {
    let configs: [(u32, u8, u16, usize); 4] = [
        (44_100, 2, 128, 2 * 1152 + 300),
        (32_000, 1, 32, 2 * 1152 + 77),
        (22_050, 2, 64, 3 * 576 + 1),
        (16_000, 1, 8, 4 * 576 + 13),
    ];
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    for (ci, (fs, nch, kbps, n)) in configs.into_iter().enumerate() {
        let pcm = music(n, fs, nch, 5 + ci as u64);
        let cfg = cbr_ph(fs, nch, kbps);
        let whole = encode_to_vec(cfg, &pcm).unwrap();
        let encode_split = |sizes: &mut dyn FnMut() -> usize| {
            let mut enc = Encoder::new(cfg).unwrap();
            let mut out = Vec::new();
            let mut at = 0;
            while at < pcm.len() {
                let k = sizes().clamp(1, pcm.len() - at);
                enc.push(&pcm[at..at + k]).unwrap();
                at += k;
                if k % 3 == 0 {
                    enc.drain_into(&mut out);
                }
            }
            enc.flush().unwrap();
            enc.drain_into(&mut out);
            let tag = enc.info_frame().unwrap();
            out[..tag.len()].copy_from_slice(tag);
            out
        };
        let per = 250usize;
        std::thread::scope(|s| {
            let chunk = per.div_ceil(threads);
            let handles: Vec<_> = (0..threads)
                .map(|t| {
                    let encode_split = &encode_split;
                    let whole = &whole;
                    s.spawn(move || {
                        for k in (t * chunk)..((t + 1) * chunk).min(per) {
                            let mut r = Rng(0x5eed_0000 + (ci * 1000 + k) as u64);
                            // Mix of tiny, odd and large pieces; split 0 is one value at a time.
                            let max = [1usize, 2, 3, 7, 64, 577, 5000][k % 7];
                            let mut sizes = move || {
                                if max == 1 {
                                    1
                                } else {
                                    1 + (r.next() % max as u64) as usize
                                }
                            };
                            assert_eq!(&encode_split(&mut sizes), whole, "config {ci} split {k}");
                        }
                    })
                })
                .collect();
            for h in handles {
                h.join().unwrap();
            }
        });
        // push_i16 ≡ push(x / 32768).
        let ints: Vec<i16> = pcm.iter().map(|&v| (v * 30_000.0) as i16).collect();
        let floats: Vec<f32> = ints.iter().map(|&v| f32::from(v) / 32768.0).collect();
        let mut a = Encoder::new(cfg).unwrap();
        a.push_i16(&ints).unwrap();
        a.flush().unwrap();
        let (mut va, mut vb) = (Vec::new(), Vec::new());
        a.drain_into(&mut va);
        let mut b = Encoder::new(cfg).unwrap();
        b.push(&floats).unwrap();
        b.flush().unwrap();
        b.drain_into(&mut vb);
        assert_eq!(va, vb);
        assert_eq!(a.info_frame(), b.info_frame());
    }
}

/// Design 10 §9 ⑩ / §3.1: every error variant from the call that should report it, no
/// panic on odd input, `Normal` runs as `Fast`, `Display` texts.
#[test]
fn error_table() {
    let base = cbr_ph(44_100, 2, 128);
    let err = |c: EncoderConfig| Encoder::new(c).err();
    let with = |f: fn(&mut EncoderConfig)| {
        let mut c = base;
        f(&mut c);
        c
    };
    assert_eq!(
        err(with(|c| c.channels = 0)),
        Some(EncodeError::InvalidChannels(0))
    );
    assert_eq!(
        err(with(|c| c.channels = 3)),
        Some(EncodeError::InvalidChannels(3))
    );
    for hz in [8_000u32, 11_025, 12_000, 44_000, 0, 96_000] {
        let mut c = base;
        c.sample_rate = hz;
        assert_eq!(err(c), Some(EncodeError::InvalidSampleRate(hz)), "{hz}");
    }
    let bad_rate = |fs: u32, kbps: u16| {
        let mut c = cbr_ph(fs, 1, kbps);
        c.mode = RateMode::Cbr { kbps };
        err(c)
    };
    assert_eq!(
        bad_rate(44_100, 144),
        Some(EncodeError::InvalidBitrate {
            kbps: 144,
            version: Version::Mpeg1
        })
    );
    assert_eq!(
        bad_rate(44_100, 0),
        Some(EncodeError::InvalidBitrate {
            kbps: 0,
            version: Version::Mpeg1
        })
    );
    assert_eq!(
        bad_rate(22_050, 320),
        Some(EncodeError::InvalidBitrate {
            kbps: 320,
            version: Version::Mpeg2
        })
    );
    assert_eq!(
        // E-11c (17 §3.3): any ABR target inside `8·N(i_min) ≤ R_t ≤ 8·N(i_max)` codes
        // (130 is not a table bitrate); 320 at 44.1 kHz is just above `8·N(i_max)`.
        err(with(|c| c.mode = RateMode::Abr { kbps: 320 })),
        Some(EncodeError::InvalidBitrate {
            kbps: 320,
            version: Version::Mpeg1
        })
    );
    assert_eq!(err(with(|c| c.mode = RateMode::Abr { kbps: 130 })), None);
    assert_eq!(err(with(|c| c.mode = RateMode::Abr { kbps: 128 })), None);
    assert_eq!(
        err(with(|c| c.mode = RateMode::Vbr { quality: 10 })),
        Some(EncodeError::InvalidQuality(10))
    );
    // E-11a: VBR encodes on the default path; `Fast` is outside it.
    assert_eq!(err(with(|c| c.mode = RateMode::Vbr { quality: 2 })), None);
    assert_eq!(
        err(with(|c| {
            c.mode = RateMode::Vbr { quality: 2 };
            c.preset = Preset::Fast;
        })),
        Some(EncodeError::Unsupported(Feature::VbrPath))
    );
    // E-08a: `lowpass_hz: Some(_)` is supported now.
    assert_eq!(err(with(|c| c.lowpass_hz = Some(16_000))), None);
    assert_eq!(
        Encoder::limits(&with(|c| c.channels = 3)).err(),
        Some(EncodeError::InvalidChannels(3))
    );
    assert_eq!(
        err(with(|c| {
            c.info_tag = InfoTagMode::Exact {
                total_samples: u64::MAX / 4,
            }
        })),
        Some(EncodeError::Unsupported(Feature::ExactTagTooLarge))
    );
    for e in [
        EncodeError::InvalidChannels(3),
        EncodeError::Unsupported(Feature::Vbr),
        EncodeError::PushAfterFlush,
        EncodeError::SampleCountMismatch {
            expected: 1,
            got: 2,
        },
    ] {
        assert!(!e.to_string().is_empty());
    }

    // Order errors; Fast, Normal and LeftRight all run; odd input never panics.
    for preset in [Preset::Fast, Preset::Normal] {
        let mut c = with(|c| c.stereo = StereoMode::LeftRight);
        c.preset = preset;
        let mut enc = Encoder::new(c).unwrap();
        let weird = [
            f32::NAN,
            f32::INFINITY,
            -f32::INFINITY,
            4.0,
            -4.0,
            1e30,
            -1e-38,
            0.0,
            0.5,
        ];
        enc.push(&weird).unwrap();
        enc.push(&[]).unwrap();
        enc.flush().unwrap();
        assert_eq!(enc.push(&[0.0]), Err(EncodeError::PushAfterFlush));
        assert_eq!(enc.push_i16(&[0]), Err(EncodeError::PushAfterFlush));
        assert_eq!(enc.flush(), Ok(()));
        let st = enc.stats();
        assert_eq!(st.nonfinite_samples, 3);
        assert_eq!(
            st.samples_in, 5,
            "9 values, 2 channels: the last one is completed"
        );
        assert_eq!(st.preset_effective, Preset::Fast);
        let mut out = Vec::new();
        enc.drain_into(&mut out);
        assert!(enc.next_frame().is_none());
        let tag = enc.info_frame().unwrap();
        out[..tag.len()].copy_from_slice(tag);
        assert_eq!(decode(&out, Trim::Gapless).pcm.len(), 10);
    }
    // Empty input in every supported layout.
    for fs in [32_000u32, 44_100, 48_000, 16_000, 22_050, 24_000] {
        for nch in [1u8, 2] {
            let kbps = if fs >= 32_000 { 32 } else { 8 };
            let mp3 = encode_to_vec(cbr_ph(fs, nch, kbps), &[]).unwrap();
            assert_eq!(decode(&mp3, Trim::Gapless).pcm.len(), 0, "{fs} {nch}");
            let t = InfoTag::parse(FrameIter::new(&mp3).next().unwrap().bytes).unwrap();
            let spf = if fs >= 32_000 { 1152 } else { 576 };
            assert_eq!(t.frames, Some(1057u32.div_ceil(spf)));
        }
    }
    // None mode: no tag frame, no info_frame.
    let mut c = base;
    c.info_tag = InfoTagMode::None;
    let mut enc = Encoder::new(c).unwrap();
    assert!(enc.next_frame().is_none());
    enc.flush().unwrap();
    assert!(enc.info_frame().is_none());
    assert_eq!(enc.stats().frames, 1);
}

/// `PullEncoder` gives the same frames as pushing; source errors pass through.
#[test]
fn pull_encoder_matches_push() {
    struct Src<'a>(&'a [f32], usize, bool);
    impl PcmSource for Src<'_> {
        type Error = &'static str;
        fn read(&mut self, buf: &mut [f32]) -> Result<usize, Self::Error> {
            if self.2 && self.1 > 5000 {
                return Err("broken");
            }
            let k = buf.len().min(self.0.len() - self.1).min(1234);
            buf[..k].copy_from_slice(&self.0[self.1..self.1 + k]);
            self.1 += k;
            Ok(k)
        }
    }
    let pcm = music(20_000, 48_000, 2, 9);
    let cfg = cbr_ph(48_000, 2, 192);
    let mut p = PullEncoder::new(Src(&pcm, 0, false), cfg).unwrap();
    let mut out = Vec::new();
    while let Some(f) = p.next_frame().unwrap() {
        out.extend_from_slice(f);
    }
    let tag = p.encoder().info_frame().unwrap();
    out[..tag.len()].copy_from_slice(tag);
    assert_eq!(out, encode_to_vec(cfg, &pcm).unwrap());

    let mut p = PullEncoder::new(Src(&pcm, 0, true), cfg).unwrap();
    let mut res = Ok(None);
    for _ in 0..100 {
        res = p.next_frame().map(|f| f.map(<[u8]>::len));
        if res.is_err() {
            break;
        }
    }
    assert_eq!(res, Err(PullError::Source("broken")));
}
