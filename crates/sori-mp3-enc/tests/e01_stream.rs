//! E-01/E-02 stream tests through the public API (design 08 §8 ⑤–⑧, ⑩):
//! frame structure, decode round trip with our decoder, ffmpeg/ffprobe compatibility
//! (skipped when `ffmpeg` is not on `PATH`), determinism.

#![allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

use std::path::PathBuf;
use std::process::Command;

use sori_mp3_core::{FrameIter, SideInfo};
use sori_mp3_dec::decode::decode_stream;
use sori_mp3_enc::lab::{encode_to_vec, EncoderConfig, InfoTagMode};

/// E-01/E-02 stream shape: no tag frame (frame counts and the raw 1057-sample alignment as
/// before), reservoir on (task E-03a).
fn enc(pcm: &[f32], nch: u8, fs: u32, kbps: u16) -> Vec<u8> {
    let mut cfg =
        EncoderConfig::cbr(fs, nch, kbps).with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
    cfg.info_tag = InfoTagMode::None;
    encode_to_vec(cfg, pcm).unwrap()
}

const DELAY: usize = 1057;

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

fn tone(n: usize, fs: f32, f: f32, amp: f32) -> Vec<f32> {
    (0..n)
        .map(|i| amp * (2.0 * std::f32::consts::PI * f * i as f32 / fs).sin())
        .collect()
}

fn chirp(n: usize, fs: f32) -> Vec<f32> {
    let dur = n as f32 / fs;
    (0..n)
        .map(|i| {
            let t = i as f32 / fs;
            let f0 = 100.0;
            let f1 = fs * 0.4;
            let ph = 2.0 * std::f32::consts::PI * (f0 * t + (f1 - f0) * t * t / (2.0 * dur));
            0.4 * ph.sin()
        })
        .collect()
}

fn noise(n: usize, seed: u64) -> Vec<f32> {
    let mut r = Rng(seed);
    (0..n).map(|_| 0.5 * r.uniform()).collect()
}

/// Five harmonic notes with vibrato and a note change: the synthetic "music" input.
fn chord(n: usize, fs: f32) -> Vec<f32> {
    let notes = [220.0f32, 277.18, 329.63, 440.0, 659.25];
    (0..n)
        .map(|i| {
            let t = i as f32 / fs;
            let mut v = 0.0f32;
            for (k, &f) in notes.iter().enumerate() {
                let f = if t > 0.5 && k == 2 { f * 1.0595 } else { f };
                for h in 1..5 {
                    let ph = 2.0 * std::f32::consts::PI * f * h as f32 * t
                        + 0.3 * (2.0 * std::f32::consts::PI * 5.0 * t).sin();
                    v += 0.06 / h as f32 * ph.sin();
                }
            }
            v
        })
        .collect()
}

fn interleave(l: &[f32], r: &[f32]) -> Vec<f32> {
    l.iter().zip(r).flat_map(|(&a, &b)| [a, b]).collect()
}

/// SNR (dB) of the decoded stream against the input, aligned by the codec delay, over all
/// channels and the samples away from both ends.
fn snr_db(input: &[f32], decoded: &[f32], nch: usize) -> f64 {
    let n = input.len() / nch;
    let (mut sig, mut err) = (0.0f64, 0.0f64);
    for i in 1152..n.saturating_sub(1152) {
        for c in 0..nch {
            let x = f64::from(input[i * nch + c]);
            let y = f64::from(decoded[(i + DELAY) * nch + c]);
            sig += x * x;
            err += (y - x) * (y - x);
        }
    }
    10.0 * (sig / err.max(1e-300)).log10()
}

fn encode_decode_snr(pcm: &[f32], nch: u8, fs: u32, kbps: u16) -> f64 {
    let mp3 = enc(pcm, nch, fs, kbps);
    let d = decode_stream(&mp3);
    assert_eq!(usize::from(d.channels), usize::from(nch));
    assert!(d.pcm.len() >= pcm.len() + DELAY * usize::from(nch));
    snr_db(pcm, &d.pcm, usize::from(nch))
}

/// Design 08 §8 ⑤: frame count, every frame length by the padding rule, side info parses,
/// `main_data_begin ≤ 511 / 255` and `Σ part2_3_length ≤ 8 · (slots + main_data_begin)`
/// (reservoir, design 10 §9 ⑥), and the decoder takes every frame.
#[test]
fn frame_structure_all_rates_modes_bitrates() {
    let mpeg1 = [
        32u16, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ];
    let lsf = [8u16, 16, 32, 64, 128, 160];
    let mut checked = 0;
    for (fs, rates) in [
        (44_100u32, &mpeg1[..]),
        (48_000, &mpeg1[..]),
        (32_000, &mpeg1[..]),
        (22_050, &lsf[..]),
        (24_000, &lsf[..]),
        (16_000, &lsf[..]),
    ] {
        let spf = if fs >= 32_000 { 1152 } else { 576 };
        let n = fs as usize / 12 + 77; // ~83 ms, not a whole number of frames
        let m = chord(n, fs as f32);
        let z = noise(n, u64::from(fs));
        for nch in [1u8, 2] {
            let pcm = if nch == 1 {
                m.clone()
            } else {
                interleave(&m, &z)
            };
            for &kbps in rates {
                let mp3 = enc(&pcm, nch, fs, kbps);
                let a = u64::from(if spf == 1152 { 144u32 } else { 72 }) * u64::from(kbps) * 1000;
                let b = u64::from(fs);
                let frames: Vec<_> = FrameIter::new(&mp3).collect();
                assert_eq!(frames.len(), (n + DELAY).div_ceil(spf), "{fs} {nch} {kbps}");
                let mut total = 0usize;
                for (k, f) in frames.iter().enumerate() {
                    let k = k as u64;
                    let want = ((k + 1) * a / b - k * a / b) as usize;
                    assert_eq!(f.bytes.len(), want, "{fs} {nch} {kbps} frame {k}");
                    assert_eq!(f.header.padding, want as u64 > a / b);
                    assert_eq!(f.header.bitrate_kbps(), Some(kbps));
                    assert_eq!(f.header.sample_rate_hz(), fs);
                    assert_eq!(f.header.channels(), nch);
                    assert!(!f.header.crc_protected);
                    assert!(f.header.original && !f.header.copyright && !f.header.private);
                    let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
                    let begin = usize::from(si.main_data_begin);
                    assert!(begin <= if spf == 576 { 255 } else { 511 });
                    assert!(k > 0 || begin == 0, "first frame has no reservoir");
                    let slots = f.bytes.len() - f.header.main_data_offset();
                    assert!(si.total_main_data_bits() as usize <= 8 * (slots + begin));
                    for gr in 0..usize::from(si.granules()) {
                        for ch in 0..usize::from(si.channels()) {
                            let g = si.gr[gr][ch];
                            // E-04: window switching may appear (attacks), mixed never.
                            assert!(!g.mixed_block_flag);
                            assert!(u32::from(g.part2_3_length) <= 4095);
                            if spf == 576 {
                                // LSF keeps the E-01 quantiser (scalefactors 0) until LSF
                                // scalefactor coding (design 09 §3.3).
                                assert!(g.scalefac_compress == 0 && !g.scalefac_scale);
                            }
                            // E-21: the 128 segment (stereo 44.1/48 kHz) smooths granule 1
                            // toward granule 0 (`sf_smooth = Scfsi{30}`, D-0211 ②).
                            // E-28 (D-0243): and 160·192 (T-91 Ⓒ); E-29 (D-0249): and
                            // 256·320 (T-94 `B`, B4 alone).
                            let b4 = matches!(kbps, 128 | 160 | 192 | 256 | 320)
                                && nch == 2
                                && fs != 32_000
                                && spf == 1152;
                            // E-49 (D-0326·D-0331): mono 64·80·96·112 take their key's stereo bundle.
                            let mono_key = matches!(kbps, 64 | 80 | 96 | 112)
                                && nch == 1
                                && fs != 32_000
                                && spf == 1152;
                            assert!(
                                b4 || mono_key || si.scfsi.iter().flatten().all(|&f| !f),
                                "scfsi off"
                            );
                        }
                    }
                    total += f.bytes.len();
                }
                assert_eq!(total, mp3.len(), "nothing but frames");
                let d = decode_stream(&mp3);
                assert_eq!(d.frames, frames.len());
                assert_eq!(d.pcm.len(), frames.len() * spf * usize::from(nch));
                checked += 1;
            }
        }
    }
    assert_eq!(checked, 2 * (3 * 14 + 3 * 6));
}

/// Design 08 §8 ⑥: 128 kbps decoded by our decoder, aligned by 1057 samples — music
/// SNR > 30 dB, pure tones higher than music, 320 kbps better than 128 kbps.
#[test]
fn decode_round_trip_snr() {
    let fs = 44_100u32;
    let n = fs as usize; // 1 s
    let music = chord(n, fs as f32);
    let music2 = chord(n, fs as f32 * 1.01);
    let st = interleave(&music, &music2);
    let m128 = encode_decode_snr(&st, 2, fs, 128);
    let m320 = encode_decode_snr(&st, 2, fs, 320);
    let mono128 = encode_decode_snr(&music, 1, fs, 128);
    let t = tone(n, fs as f32, 1000.0, 0.5);
    let t128 = encode_decode_snr(&interleave(&t, &t), 2, fs, 128);
    let tm128 = encode_decode_snr(&t, 1, fs, 128);
    let c = chirp(n, fs as f32);
    let c128 = encode_decode_snr(&interleave(&c, &c), 2, fs, 128);
    let z = noise(n, 9);
    let z128 = encode_decode_snr(&interleave(&z, &z), 2, fs, 128);
    let z320 = encode_decode_snr(&interleave(&z, &z), 2, fs, 320);
    println!(
        "E-01 SNR dB @44.1k: music st128 {m128:.1} st320 {m320:.1} mono128 {mono128:.1} | \
         tone st128 {t128:.1} mono128 {tm128:.1} | chirp st128 {c128:.1} | \
         noise st128 {z128:.1} st320 {z320:.1}"
    );
    assert!(m128 > 30.0, "music 128 kbps: {m128:.1} dB");
    assert!(mono128 > 30.0, "music mono 128 kbps: {mono128:.1} dB");
    assert!(
        t128 > m128 && tm128 > mono128,
        "tone {t128:.1} vs music {m128:.1}"
    );
    assert!(m320 > m128 && z320 > z128, "320 kbps must beat 128 kbps");
    assert!(
        c128 > 10.0 && z128 > 3.0,
        "chirp {c128:.1}, noise {z128:.1}"
    );
}

/// Design 08 §8 ⑥ with real music: every 16-bit PCM WAV in `SORI_CORPUS_DIR` (T-04
/// corpus), first 10 s, 128 kbps. Reports the SNR; skipped without the variable.
#[test]
fn corpus_round_trip_snr() {
    let Some(dir) = std::env::var_os("SORI_CORPUS_DIR") else {
        println!("SORI_CORPUS_DIR not set: corpus round trip skipped");
        return;
    };
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map(|rd| rd.filter_map(|e| e.ok().map(|e| e.path())).collect())
        .unwrap_or_default();
    paths.sort();
    for p in paths {
        if p.extension().and_then(|e| e.to_str()) != Some("wav") {
            continue;
        }
        let Some((pcm, nch, fs)) = read_wav16(&p) else {
            continue;
        };
        let keep = (10 * fs as usize * usize::from(nch)).min(pcm.len());
        let pcm = &pcm[..keep - keep % usize::from(nch)];
        if fs < 32_000 {
            continue;
        }
        let snr = encode_decode_snr(pcm, nch, fs, 128);
        println!("corpus {}: {snr:.1} dB", p.display());
    }
}

/// Minimal 16-bit PCM WAV reader (test only).
fn read_wav16(p: &std::path::Path) -> Option<(Vec<f32>, u8, u32)> {
    let b = std::fs::read(p).ok()?;
    if b.get(0..4)? != b"RIFF" || b.get(8..12)? != b"WAVE" {
        return None;
    }
    let mut at = 12;
    let (mut nch, mut fs, mut bits) = (0u16, 0u32, 0u16);
    while at + 8 <= b.len() {
        let id = &b[at..at + 4];
        let len = u32::from_le_bytes(b[at + 4..at + 8].try_into().ok()?) as usize;
        let body = b.get(at + 8..(at + 8 + len).min(b.len()))?;
        if id == b"fmt " {
            nch = u16::from_le_bytes(body.get(2..4)?.try_into().ok()?);
            fs = u32::from_le_bytes(body.get(4..8)?.try_into().ok()?);
            bits = u16::from_le_bytes(body.get(14..16)?.try_into().ok()?);
        } else if id == b"data" {
            if bits != 16 || !(1..=2).contains(&nch) {
                return None;
            }
            let pcm = body
                .chunks_exact(2)
                .map(|s| f32::from(i16::from_le_bytes([s[0], s[1]])) / 32768.0)
                .collect();
            return Some((pcm, nch as u8, fs));
        }
        at += 8 + len + (len & 1);
    }
    None
}

fn have(tool: &str) -> bool {
    Command::new(tool)
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn tmp_path(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    dir.join(name)
}

/// Design 08 §8 ⑦⑧: ffmpeg decodes without errors, its PCM matches ours (RMS ≤ 2⁻¹⁵), and
/// ffprobe reports our sample rate, channels, bitrate and frame count.
#[test]
fn ffmpeg_compatibility() {
    if !have("ffmpeg") || !have("ffprobe") {
        println!("ffmpeg/ffprobe not found: compatibility test skipped");
        return;
    }
    let cases: [(u32, u8, u16); 8] = [
        (44_100, 2, 128),
        (44_100, 1, 128),
        (44_100, 2, 320),
        (48_000, 2, 128),
        (32_000, 1, 320),
        (32_000, 2, 32),
        (22_050, 2, 64),
        (16_000, 1, 32),
    ];
    for (fs, nch, kbps) in cases {
        let n = fs as usize / 2;
        let a = chord(n, fs as f32);
        let b = noise(n, 3);
        let pcm = if nch == 1 { a } else { interleave(&a, &b) };
        let mp3 = enc(&pcm, nch, fs, kbps);
        let path = tmp_path(&format!("e01_{fs}_{nch}_{kbps}.mp3"));
        std::fs::write(&path, &mp3).unwrap();

        let out = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&path)
            .args(["-f", "f32le", "-acodec", "pcm_f32le", "-"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success() && stderr.trim().is_empty(),
            "ffmpeg {fs} {nch} {kbps}: {stderr}"
        );
        let theirs: Vec<f32> = out
            .stdout
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        let ours = decode_stream(&mp3);
        assert_eq!(
            theirs.len(),
            ours.pcm.len(),
            "{fs} {nch} {kbps}: sample count"
        );
        let e2: f64 = theirs
            .iter()
            .zip(&ours.pcm)
            .map(|(&x, &y)| (f64::from(x) - f64::from(y)).powi(2))
            .sum();
        let rms = (e2 / theirs.len().max(1) as f64).sqrt();
        println!("ffmpeg vs sori decoder {fs} Hz {nch} ch {kbps} kbps: RMS {rms:.3e}");
        assert!(rms <= 2f64.powi(-15), "{fs} {nch} {kbps}: RMS {rms:e}");

        let probe = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-count_frames",
                "-select_streams",
                "a:0",
                "-show_entries",
                "stream=sample_rate,channels,bit_rate,nb_read_frames",
                "-of",
                "default=noprint_wrappers=1",
            ])
            .arg(&path)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&probe.stdout);
        let field = |k: &str| {
            text.lines()
                .find_map(|l| l.strip_prefix(&format!("{k}=")))
                .unwrap_or("")
                .to_string()
        };
        assert_eq!(field("sample_rate"), fs.to_string(), "{text}");
        assert_eq!(field("channels"), nch.to_string(), "{text}");
        assert_eq!(
            field("bit_rate"),
            (u32::from(kbps) * 1000).to_string(),
            "{text}"
        );
        assert_eq!(field("nb_read_frames"), ours.frames.to_string(), "{text}");
        let _ = std::fs::remove_file(&path);
    }
}

/// Design 08 §8 ⑩ (native part): same input → same bytes.
#[test]
fn deterministic_output() {
    let n = 30_000;
    let pcm = interleave(&chirp(n, 48_000.0), &noise(n, 77));
    let a = enc(&pcm, 2, 48_000, 192);
    let b = enc(&pcm, 2, 48_000, 192);
    assert_eq!(a, b);
}
