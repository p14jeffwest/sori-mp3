//! Task E-11b (design 17 §10.2): VBR on the default output rate of its segment key — V5 on
//! the 96 segment's 32 kHz stream, V7/V9 on the LSF half rate. The E-11a properties on
//! those streams: tag and TOC, gapless length, determinism over push chunks, ffmpeg.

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
    lab::{encode_to_vec, EncoderConfig, InfoTagMode, RateMode},
    Encoder,
};
use std::process::Command;

const SECS: f32 = 3.0;

/// Every step (17 §10.2); V8 (56, DEFAULT on the LSF half rate) runs the gain quantiser
/// (D-0253 ①).
const STEPS: [u8; 10] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9];

fn vbr(fs: u32, nch: u8, v: u8) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, 128);
    c.mode = RateMode::Vbr { quality: v };
    // E-51 (D-0341): fingerprints predate the T-155 rows of V3·V4·V7·V8·V9; pin the off
    // path (`e51_vbr_t155` pins the new bytes).
    c.overrides.no_vbr_t155 = true;
    c.overrides.no_v5_t158 = true;
    // E-47: the step order within a bundle is the E-11a/E-11b tool property (D-0253 ②);
    // the C44 default of V4·V6 is calibrated on the corpus — pin the off paths.
    c.overrides.no_v4_c44 = true;
    c.overrides.no_v6_c44 = true;
    c
}

fn pcm(kind: u8, fs: u32, nch: usize) -> Vec<f32> {
    match kind {
        0 => sig::signal(Kind::Wide, fs, nch, SECS),
        1 => sig::signal(Kind::NearMono, fs, nch, SECS),
        2 => sig22::attack(Attack::Castanets, fs, nch, SECS),
        _ => sig::signal(Kind::Clicks, fs, nch, SECS),
    }
}

/// Audio frames (offset, bitrate kbps) after the tag frame, and the stream rate.
fn frames(mp3: &[u8]) -> (Vec<(usize, u16)>, u32, bool) {
    let mut fs = 0;
    let mut lsf = false;
    let f = FrameIter::new(mp3)
        .filter(|f| !f.is_info_tag())
        .map(|f| {
            fs = f.header.sample_rate_hz();
            lsf = f.header.version.is_lsf();
            (f.offset, f.header.bitrate_kbps().unwrap_or(0))
        })
        .collect();
    (f, fs, lsf)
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

/// Stream rate and version per step at 44.1 and 48 kHz (17 §10.2), the tag (quality,
/// bytes, frames, TOC, L+20 = `i_min` kbps of the version), the gapless length through
/// our decoder (the resampled length `≈ n·f_out/f_in`), no concealment.
#[test]
fn e11b_streams_and_tags() {
    for fs in [44_100u32, 48_000] {
        for v in STEPS {
            let x = pcm(0, fs, 2);
            let n = x.len() / 2;
            let mp3 = encode_to_vec(vbr(fs, 2, v), &x).unwrap();
            let (f, out, lsf) = frames(&mp3);
            let want = match v {
                // E-35 (C43): V6 runs the 96 segment too (32 kHz); E-48 (C53): V7 as well.
                5..=7 => 32_000,
                8 | 9 => fs / 2,
                _ => fs,
            };
            assert_eq!(out, want, "{fs} V{v}");
            assert_eq!(lsf, v >= 8, "{fs} V{v}");
            let tag = InfoTag::parse(&mp3).expect("tag");
            assert_eq!(tag.kind, InfoKind::Xing);
            assert_eq!(tag.quality, Some(100 - 10 * u32::from(v)));
            assert_eq!(tag.bytes, Some(mp3.len() as u32));
            assert_eq!(tag.frames, Some(f.len() as u32));
            let lame = tag.lame.expect("LAME");
            assert!(lame.crc_ok);
            assert_eq!(lame.vbr_method, 3);
            let l = mp3[..f[0].0]
                .windows(9)
                .position(|w| w == b"LAMEsori1")
                .unwrap();
            assert_eq!(mp3[l + 20], if lsf { 8 } else { 32 }, "{fs} V{v} L+20");
            let toc = tag.toc.expect("TOC");
            let total = mp3.len() as u64;
            for (i, &t) in toc.iter().enumerate() {
                let off = f[i * f.len() / 100].0 as u64;
                assert_eq!(u64::from(t), (off * 256 / total).min(255), "TOC {i}");
            }
            let d = decode(&mp3);
            let got = d.pcm.len() / 2;
            let exp = (n as u64 * u64::from(want)).div_ceil(u64::from(fs)) as usize;
            assert!(got.abs_diff(exp) <= 1, "{fs} V{v}: {got} vs {exp}");
            let spf = if lsf { 576u64 } else { 1152 };
            assert_eq!(
                u64::from(lame.enc_padding),
                f.len() as u64 * spf - 528 - got as u64,
                "{fs} V{v} padding"
            );
            assert!(d.flags.iter().all(|(_, fl)| !fl.concealed), "{fs} V{v}");
        }
    }
}

/// Determinism on the resampled streams (17 §8 ⑥): push chunks 1, 577, 8195 → the bytes of
/// `encode_to_vec`, at V5 (32 kHz) and V7 (LSF).
#[test]
fn e11b_deterministic_chunks() {
    let x = pcm(2, 44_100, 2);
    for v in [5u8, 7] {
        let want = encode_to_vec(vbr(44_100, 2, v), &x).unwrap();
        for chunk in [1usize, 577, 8195] {
            let mut c = vbr(44_100, 2, v);
            c.info_tag = InfoTagMode::Placeholder;
            let mut e = Encoder::new(c).unwrap();
            let mut out = Vec::new();
            for p in x.chunks(chunk * 2) {
                e.push(p).unwrap();
                e.drain_into(&mut out);
            }
            e.flush().unwrap();
            e.drain_into(&mut out);
            let tag = e.info_frame().unwrap();
            out[..tag.len()].copy_from_slice(tag);
            assert!(out == want, "V{v} chunk {chunk}");
        }
    }
}

/// The steps change bytes only where the segment key changes the tools (V2·V3's 128 bundle
/// — 160 since E-28 — ≠ the DEFAULT tools of `RateTable::Off`; V0's 224 row = DEFAULT, so
/// the same bytes). E-35 (C43): V4 runs the 128 bundle and V6 the 96 one — both live.
#[test]
fn e11b_bundle_is_live() {
    let x = pcm(2, 44_100, 2);
    let off = |mut c: EncoderConfig| {
        c.overrides.rate_table = sori_mp3_enc::lab::RateTable::Off;
        c
    };
    let v3 = encode_to_vec(vbr(44_100, 2, 3), &x).unwrap();
    assert_ne!(v3, encode_to_vec(off(vbr(44_100, 2, 3)), &x).unwrap());
    let v2 = encode_to_vec(vbr(44_100, 2, 2), &x).unwrap();
    assert_ne!(v2, encode_to_vec(off(vbr(44_100, 2, 2)), &x).unwrap());
    let v4 = encode_to_vec(vbr(44_100, 2, 4), &x).unwrap();
    assert_ne!(v4, encode_to_vec(off(vbr(44_100, 2, 4)), &x).unwrap());
    let v6 = encode_to_vec(vbr(44_100, 2, 6), &x).unwrap();
    assert_ne!(v6, encode_to_vec(off(vbr(44_100, 2, 6)), &x).unwrap());
    let v0 = encode_to_vec(vbr(44_100, 2, 0), &x).unwrap();
    assert_eq!(v0, encode_to_vec(off(vbr(44_100, 2, 0)), &x).unwrap());
}

/// ffmpeg reads every step's stream (default output rate) with no error and the same
/// gapless length as our decoder. Skipped when ffmpeg is not installed.
#[test]
fn e11b_ffmpeg() {
    if Command::new("ffmpeg").arg("-version").output().is_err() {
        eprintln!("ffmpeg not found — skipped");
        return;
    }
    let dir = std::env::temp_dir();
    let x = pcm(2, 44_100, 2);
    for v in STEPS {
        let mp3 = encode_to_vec(vbr(44_100, 2, v), &x).unwrap();
        let path = dir.join(format!("e11b_v{v}_{}.mp3", std::process::id()));
        std::fs::write(&path, &mp3).unwrap();
        let out = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&path)
            .args(["-f", "f32le", "-acodec", "pcm_f32le", "-"])
            .output()
            .unwrap();
        let _ = std::fs::remove_file(&path);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && err.trim().is_empty(), "V{v}: {err}");
        assert_eq!(out.stdout.len() / 4, decode(&mp3).pcm.len(), "V{v} length");
    }
}

/// Mean kbps over the audio frames of a stream at rate `fs`.
fn mean_kbps(mp3: &[u8]) -> f64 {
    let (f, fs, lsf) = frames(mp3);
    let spf = if lsf { 576.0 } else { 1152.0 };
    let start = f.first().map_or(0, |x| x.0);
    let bytes = (mp3.len() - start) as f64;
    bytes * 8.0 * f64::from(fs) / (f.len() as f64 * spf * 1000.0)
}

/// Steps on the same stream with the same tool bundle (44.1 kHz stereo, 17 §10.2): the 128
/// bundle V1·V2 (160)·V3·V4 (128) and the 96 bundle V5·V6 (32 kHz). Since E-35 (C43) V0 is
/// the only DEFAULT row (V4 moved to 128, V6 to 96).
const SAME_BUNDLE: [&[u8]; 2] = [&[1, 2, 3, 4], &[5, 6]];

/// D-0253 ②: mean kbps strictly decreasing within a bundle (synthetic set). Across bundle
/// borders — and between the LSF steps V7 (64)·V8 (56)·V9 (48) — the order is the
/// calibration T's condition (17 §10.2 (i), §10.9); the row is printed for its input.
#[test]
fn e11b_kbps_decreasing_within_bundle() {
    for kind in 0..4u8 {
        let x = pcm(kind, 44_100, 2);
        let row: Vec<f64> = (0..=9u8)
            .map(|v| mean_kbps(&encode_to_vec(vbr(44_100, 2, v), &x).unwrap()))
            .collect();
        eprintln!("signal {kind}: kbps V0…V9 {row:.1?}");
        for group in SAME_BUNDLE {
            for w in group.windows(2) {
                let (a, b) = (usize::from(w[0]), usize::from(w[1]));
                assert!(
                    row[b] < row[a],
                    "signal {kind}: V{b} {:.1} ≥ V{a} {:.1}",
                    row[b],
                    row[a]
                );
            }
        }
    }
}
