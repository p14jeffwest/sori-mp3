//! Task E-11a (design 17 §10.5, §5, §8): the VBR core on the default gain path — noise
//! target per quality step, the smallest bitrate index per frame, the Xing/LAME tag with
//! quality and TOC, gapless length, determinism, the capped-frame counter, refused paths.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]

#[path = "e21_signals.rs"]
mod sig;
#[path = "e22_signals.rs"]
mod sig22;

use sig::Kind;
use sig22::Attack;
use sori_mp3_core::info::InfoKind;
use sori_mp3_core::sync::FrameIter;
use sori_mp3_core::InfoTag;
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};
use sori_mp3_enc::{
    lab::{encode_to_vec, EncoderConfig, Feature, InfoTagMode, Preset, RateMode, RateSelect},
    EncodeError, Encoder,
};
use std::process::Command;

const SECS: f32 = 3.0;

/// E-11a's scope was the input rate; since E-11b the default output rate follows the step's
/// segment key (V5 → 32 kHz, V7–V9 → LSF half rate — `tests/e11b_vbr.rs`), so these tests
/// keep the input rate explicitly.
fn vbr(fs: u32, nch: u8, v: u8) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, 128);
    c.mode = RateMode::Vbr { quality: v };
    // E-51 (D-0341): fingerprints predate the T-155 rows of V3·V4·V7·V8·V9; pin the off
    // path (`e51_vbr_t155` pins the new bytes).
    c.overrides.no_vbr_t155 = true;
    c.overrides.no_v5_t158 = true;
    c.output_rate = RateSelect::Input;
    c
}

fn pcm(kind: u8, fs: u32, nch: usize) -> Vec<f32> {
    match kind {
        0 => sig::signal(Kind::Wide, fs, nch, SECS),
        1 => sig::signal(Kind::NearMono, fs, nch, SECS),
        2 => sig::signal(Kind::Clicks, fs, nch, SECS),
        _ => sig22::attack(Attack::Castanets, fs, nch, SECS),
    }
}

/// Audio frames (offset, bitrate kbps) after the tag frame.
fn frames(mp3: &[u8]) -> Vec<(usize, u16)> {
    FrameIter::new(mp3)
        .filter(|f| !f.is_info_tag())
        .map(|f| (f.offset, f.header.bitrate_kbps().unwrap_or(0)))
        .collect()
}

/// Mean kbps over the audio frames: audio bits / audio duration.
fn mean_kbps(mp3: &[u8], fs: u32, spf: u32) -> f64 {
    let f = frames(mp3);
    let start = f.first().map_or(0, |x| x.0);
    let bytes = (mp3.len() - start) as f64;
    bytes * 8.0 * f64::from(fs) / (f.len() as f64 * f64::from(spf) * 1000.0)
}

fn decode(mp3: &[u8]) -> sori_mp3_dec::stream::DecodedAll {
    decode_all(
        mp3,
        DecoderOptions {
            trim: Trim::Gapless,
            output_channels: None,
        },
    )
}

/// ② 17 §8 ⑦ + ②: the tag round trip, its TOC against the real frame list, gapless length
/// through our decoder; the frames really vary.
#[test]
fn e11a_tag_toc_gapless() {
    for (fs, nch) in [(44_100u32, 2u8), (48_000, 2), (44_100, 1), (32_000, 2)] {
        for v in [0u8, 4, 9] {
            let x = pcm(0, fs, usize::from(nch));
            let n = x.len() / usize::from(nch);
            let mp3 = encode_to_vec(vbr(fs, nch, v), &x).unwrap();
            let tag = InfoTag::parse(&mp3).expect("tag");
            assert_eq!(tag.kind, InfoKind::Xing, "{fs} {nch} V{v}");
            assert_eq!(tag.quality, Some(100 - 10 * u32::from(v)));
            assert_eq!(tag.bytes, Some(mp3.len() as u32));
            let f = frames(&mp3);
            assert_eq!(tag.frames, Some(f.len() as u32));
            let lame = tag.lame.expect("LAME");
            assert!(lame.crc_ok, "tag CRC");
            assert_eq!(lame.vbr_method, 3);
            assert_eq!(lame.enc_delay, 528);
            let spf = 1152u64;
            assert_eq!(
                u64::from(lame.enc_padding),
                f.len() as u64 * spf - 528 - n as u64
            );
            // L+20: i_min's kbps (32 at MPEG-1).
            let l = mp3[..f[0].0]
                .windows(9)
                .position(|w| w == b"LAMEsori1")
                .unwrap();
            assert_eq!(mp3[l + 20], 32);
            // TOC: entry i → audio frame ⌊i·F/100⌋ at byte offset (tag included).
            let toc = tag.toc.expect("TOC");
            let total = mp3.len() as u64;
            for (i, &t) in toc.iter().enumerate() {
                let off = f[i * f.len() / 100].0 as u64;
                assert_eq!(u64::from(t), (off * 256 / total).min(255), "TOC {i}");
            }
            // Gapless length through our decoder.
            let d = decode(&mp3);
            assert_eq!(d.pcm.len(), x.len(), "{fs} {nch} V{v}: gapless length");
            assert!(
                d.flags.iter().all(|(_, fl)| !fl.concealed),
                "no concealment"
            );
            // Different frames get different indexes (a VBR stream). E-11c: the T-103 V0
            // (`L_v` −9206) codes every frame of this signal at 320 — V4 checks it.
            if v == 4 {
                let first = f[0].1;
                assert!(f.iter().any(|x| x.1 != first), "{fs} {nch}: one index only");
            }
        }
    }
}

/// ③ V0 … V9: mean kbps strictly decreasing on the synthetic set with E-11a's tools —
/// `RateTable::Off` (D-0253 ②: since E-11b each step runs its segment's bundle, and the
/// monotony across bundle borders is the calibration T's condition; the within-bundle check
/// is `tests/e11b_vbr.rs`). E-11c: the T-103 `L_v` is calibrated per segment and falls at
/// V6 → V7 (−2714 → −3603, V7 moves to the LSF half rate), so with the same tools the
/// strict decrease holds where `L_v` rises — V0…V6 and V7…V9. E-35 (C43): V4's `L_v`
/// (−3907) is calibrated on the 128 bundle; on these DEFAULT tools signal 1 (castanets) is
/// not monotone in `L` between −4400 and −3900 (113.9 kbps at −3907 vs 112.8 at V3's −4774),
/// so V3 → V4 is not compared here — on the bundle it is (`tests/e11b_vbr.rs`).
#[test]
fn e11a_kbps_strictly_decreasing() {
    for kind in 0..4u8 {
        let x = pcm(kind, 44_100, 2);
        let mut prev = f64::INFINITY;
        let mut row = Vec::new();
        for v in 0..=9u8 {
            let mut c = vbr(44_100, 2, v);
            c.overrides.rate_table = sori_mp3_enc::lab::RateTable::Off;
            let mp3 = encode_to_vec(c, &x).unwrap();
            let k = mean_kbps(&mp3, 44_100, 1152);
            row.push(k);
            if v == 4
                || sori_mp3_enc::lab::L_V[usize::from(v)]
                    <= sori_mp3_enc::lab::L_V[usize::from(v.max(1) - 1)]
            {
                prev = k;
                continue;
            }
            // E-11c: the T-103 V0/V1 code every frame of a loud signal at 320 (equal means).
            assert!(
                k < prev || prev > 319.0,
                "signal {kind}: V{v} {k:.1} ≥ V{} {prev:.1}",
                v - 1
            );
            prev = k;
        }
        eprintln!("signal {kind}: kbps {row:.1?}");
    }
}

/// ② 17 §8 ⑥: push chunks 1, 577, 8195 → the same bytes (tag overwritten) as
/// `encode_to_vec`.
#[test]
fn e11a_deterministic_chunks() {
    let x = pcm(2, 44_100, 2);
    let want = encode_to_vec(vbr(44_100, 2, 3), &x).unwrap();
    for chunk in [1usize, 577, 8195] {
        let mut c = vbr(44_100, 2, 3);
        c.info_tag = InfoTagMode::Placeholder;
        let mut e = Encoder::new(c).unwrap();
        let mut out = Vec::new();
        // Interleaved: chunk samples per channel.
        for p in x.chunks(chunk * 2) {
            e.push(p).unwrap();
            e.drain_into(&mut out);
        }
        e.flush().unwrap();
        e.drain_into(&mut out);
        let tag = e.info_frame().unwrap();
        // ⑦ the placeholder has the final tag's length.
        assert_eq!(frames(&out)[0].0, tag.len());
        out[..tag.len()].copy_from_slice(tag);
        assert!(out == want, "chunk {chunk}");
    }
}

/// ⑤ The capped branch: a full-scale noise at V0 overflows 320 kbps + reservoir, the
/// frames are counted in `EncoderStats::vbr_capped` and the stream still decodes.
#[test]
fn e11a_capped_counter() {
    let fs = 44_100;
    let n = (fs as f32 * 2.0) as usize;
    let mut s = 0x9E37_79B9_7F4A_7C15u64;
    let x: Vec<f32> = (0..2 * n)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            ((s >> 40) as f32 / (1u64 << 24) as f32) * 1.9 - 0.95
        })
        .collect();
    let mut c = vbr(fs, 2, 0);
    c.info_tag = InfoTagMode::Placeholder;
    let mut e = Encoder::new(c).unwrap();
    e.push(&x).unwrap();
    e.flush().unwrap();
    let st = e.stats();
    assert!(st.vbr_capped > 0, "no capped frame on full-scale noise");
    let mut out = Vec::new();
    e.drain_into(&mut out);
    let tag = e.info_frame().unwrap().to_vec();
    out[..tag.len()].copy_from_slice(&tag);
    let d = decode(&out);
    assert_eq!(d.pcm.len(), x.len());
    assert!(d.flags.iter().all(|(_, fl)| !fl.concealed));
    // Every capped frame is at the largest index.
    let at_max = frames(&out).iter().filter(|f| f.1 == 320).count() as u64;
    assert!(at_max >= st.vbr_capped);
    eprintln!(
        "capped {} of {} frames, 320 kbps frames {at_max}",
        st.vbr_capped, st.frames
    );
    // A quiet tone never caps (E-11c: at V2 — the T-103 V0 caps one frame of it).
    let x = pcm(1, fs, 2);
    let mut e = Encoder::new(vbr(fs, 2, 2)).unwrap();
    e.push(&x).unwrap();
    e.flush().unwrap();
    assert_eq!(e.stats().vbr_capped, 0);
}

/// Out of E-11a: `Fast`, exact tags, LSF without the gain quantiser (and, with the
/// feature, the `Hull` path) are refused clearly; quality > 9 stays `InvalidQuality`.
#[test]
fn e11a_refused_paths() {
    let err = |c: EncoderConfig| Encoder::new(c).err();
    let mut c = vbr(44_100, 2, 2);
    c.preset = Preset::Fast;
    assert_eq!(err(c), Some(EncodeError::Unsupported(Feature::VbrPath)));
    let mut c = vbr(44_100, 2, 2);
    c.info_tag = InfoTagMode::Exact {
        total_samples: 44_100,
    };
    assert_eq!(err(c), Some(EncodeError::Unsupported(Feature::VbrPath)));
    let mut c = vbr(44_100, 2, 2);
    c.output_rate = RateSelect::Fixed(22_050);
    assert_eq!(err(c), Some(EncodeError::Unsupported(Feature::VbrPath)));
    assert_eq!(
        err(vbr(22_050, 2, 2)),
        Some(EncodeError::Unsupported(Feature::VbrPath))
    );
    assert_eq!(
        err(vbr(44_100, 2, 10)),
        Some(EncodeError::InvalidQuality(10))
    );
    #[cfg(feature = "experiments")]
    {
        let mut c = vbr(44_100, 2, 2);
        c.overrides.quant_search = sori_mp3_enc::lab::QuantSearch::Hull;
        assert_eq!(err(c), Some(EncodeError::Unsupported(Feature::VbrPath)));
    }
    // Streaming default (`Auto`) writes no tag, as CBR.
    let x = pcm(0, 44_100, 2);
    let mut e = Encoder::new(vbr(44_100, 2, 2)).unwrap();
    e.push(&x).unwrap();
    e.flush().unwrap();
    assert!(e.info_frame().is_none());
}

/// ffmpeg reads the VBR stream with no error, skips the tag frame (frame count = F) and
/// returns the gapless length (17 §8 ②⑦). Skipped when ffmpeg is not installed.
#[test]
fn e11a_ffmpeg() {
    if Command::new("ffmpeg").arg("-version").output().is_err() {
        eprintln!("ffmpeg not found — skipped");
        return;
    }
    let dir = std::env::temp_dir();
    for v in [0u8, 5, 9] {
        let x = pcm(3, 44_100, 2);
        let mp3 = encode_to_vec(vbr(44_100, 2, v), &x).unwrap();
        let path = dir.join(format!("e11a_v{v}_{}.mp3", std::process::id()));
        std::fs::write(&path, &mp3).unwrap();
        let out = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&path)
            .args(["-f", "f32le", "-acodec", "pcm_f32le", "-"])
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && err.trim().is_empty(), "V{v}: {err}");
        assert_eq!(out.stdout.len() / 4, x.len(), "V{v}: ffmpeg gapless length");
        let p = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-count_packets",
                "-select_streams",
                "a:0",
                "-show_entries",
                "stream=nb_read_packets",
                "-of",
                "default=noprint_wrappers=1:nokey=1",
            ])
            .arg(&path)
            .output()
            .unwrap();
        let _ = std::fs::remove_file(&path);
        let n: usize = String::from_utf8_lossy(&p.stdout).trim().parse().unwrap();
        assert_eq!(n, frames(&mp3).len(), "V{v}: ffprobe frame count");
    }
}
