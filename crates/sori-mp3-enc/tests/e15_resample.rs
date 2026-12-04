//! Task E-15: built-in resampling (`EncoderConfig::output_rate`, design 18 §6) — tests
//! §7 ⑦ (stream chunk independence), ⑧ (default unchanged), ⑨ (feature off), ⑩ (gapless
//! length, Info tag), ⑪ (encoder errors) and ⑬ (encoder speed, ignored).
#![cfg_attr(not(feature = "resample"), allow(unused_imports, dead_code))]
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names
)]

use std::f64::consts::TAU;
use std::process::Command;

use sori_mp3_core::{FrameIter, InfoTag};
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};
use sori_mp3_enc::{
    lab::{encode_to_vec, EncoderConfig, Feature, InfoTagMode, RateSelect},
    EncodeError, Encoder,
};

fn music(fs: u32, nch: usize, n: usize) -> Vec<f32> {
    let mut x = Vec::with_capacity(n * nch);
    let mut s: u64 = 0x00E1_5EED;
    for i in 0..n {
        let t = i as f64 / f64::from(fs);
        let env = 0.5 + 0.5 * (TAU * 1.3 * t).sin();
        for c in 0..nch {
            s = s
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let noise = ((s >> 40) as f64 / f64::from(1u32 << 24) - 0.5) * 0.05;
            let f = if c == 0 { 440.0 } else { 660.0 };
            let v = 0.3 * env * (TAU * f * t).sin() + 0.1 * (TAU * 5100.0 * t).sin() + noise;
            x.push(v as f32);
        }
    }
    x
}

fn cfg(fs: u32, nch: u8, kbps: u16, out: RateSelect) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, kbps);
    c.output_rate = out;
    c
}

/// Stream encode with pushes of `chunk` values, tag frame put in place.
fn encode_chunked(c: EncoderConfig, pcm: &[f32], chunk: usize) -> Vec<u8> {
    let mut c = c;
    c.info_tag = InfoTagMode::Placeholder;
    let mut enc = Encoder::new(c).unwrap();
    let mut out = Vec::new();
    for p in pcm.chunks(chunk) {
        enc.push(p).unwrap();
        enc.drain_into(&mut out);
    }
    enc.flush().unwrap();
    enc.drain_into(&mut out);
    let tag = enc.info_frame().unwrap();
    out[..tag.len()].copy_from_slice(tag);
    out
}

fn decode(mp3: &[u8]) -> Vec<f32> {
    decode_all(
        mp3,
        DecoderOptions {
            trim: Trim::Gapless,
            output_channels: None,
        },
    )
    .pcm
}

fn header_rate(mp3: &[u8]) -> u32 {
    FrameIter::new(mp3).nth(1).unwrap().header.sample_rate_hz()
}

/// ⑧ On these rows the default gives the bytes of `Input` (E-18 / D-0204 made the default
/// `Auto`, which keeps the input rate here — pinned in `e18_default_rate.rs`); a `Fixed` rate
/// equal to the input is the same bytes; a non-MP3 rate is still `InvalidSampleRate`.
#[test]
fn default_and_same_rate_are_unchanged() {
    assert_eq!(
        EncoderConfig::cbr(44_100, 2, 128).output_rate,
        RateSelect::Auto
    );
    for (fs, nch, kbps) in [(44_100u32, 2u8, 128u16), (48_000, 1, 64), (24_000, 2, 64)] {
        let pcm = music(fs, usize::from(nch), 30_000);
        let a = encode_to_vec(EncoderConfig::cbr(fs, nch, kbps), &pcm).unwrap();
        let b = encode_to_vec(cfg(fs, nch, kbps, RateSelect::Fixed(fs)), &pcm).unwrap();
        assert_eq!(a, b, "{fs} Fixed(same)");
        // `Recommended` keeping the input rate (R_eff ≥ 96 or LSF input) passes through too.
        if kbps >= 96 || fs == 24_000 {
            let r = encode_to_vec(cfg(fs, nch, kbps, RateSelect::Recommended), &pcm).unwrap();
            assert_eq!(a, r, "{fs} Recommended(same)");
        }
    }
    for fs in [96_000u32, 8000, 11_025, 37_800] {
        assert_eq!(
            Encoder::new(EncoderConfig::cbr(fs, 2, 128)).unwrap_err(),
            EncodeError::InvalidSampleRate(fs)
        );
    }
}

/// ⑪ encoder-side rate errors and `limits().stream_sample_rate`.
#[cfg(feature = "resample")]
#[test]
fn rate_errors_and_limits() {
    let e = |c: EncoderConfig| Encoder::new(c).unwrap_err();
    assert_eq!(
        e(cfg(44_100, 2, 128, RateSelect::Fixed(11_025))),
        EncodeError::InvalidSampleRate(11_025)
    );
    assert_eq!(
        e(cfg(44_100, 2, 128, RateSelect::Fixed(12_345))),
        EncodeError::InvalidSampleRate(12_345)
    );
    assert_eq!(
        e(cfg(384_001, 2, 128, RateSelect::Fixed(48_000))),
        EncodeError::InvalidSampleRate(384_001)
    );
    assert_eq!(
        e(cfg(3_999, 1, 64, RateSelect::Fixed(16_000))),
        EncodeError::InvalidSampleRate(3_999)
    );
    // Ratio ≤ 12: 192 k → 16 k is fine, 200 k → 16 k is not.
    assert!(Encoder::new(cfg(192_000, 1, 32, RateSelect::Fixed(16_000))).is_ok());
    assert_eq!(
        e(cfg(200_000, 1, 32, RateSelect::Fixed(16_000))),
        EncodeError::InvalidSampleRate(200_000)
    );
    assert_eq!(
        e(cfg(500_000, 2, 128, RateSelect::Recommended)),
        EncodeError::InvalidSampleRate(500_000)
    );
    let lim = |c: EncoderConfig| Encoder::limits(&c).unwrap().stream_sample_rate;
    assert_eq!(lim(EncoderConfig::cbr(44_100, 2, 128)), 44_100);
    assert_eq!(lim(cfg(44_100, 2, 128, RateSelect::Fixed(32_000))), 32_000);
    // Recommended: base rate of the family, then the 14 §6 advice.
    for (fs, nch, kbps, want) in [
        (44_100u32, 2u8, 64u16, 22_050u32),
        (48_000, 2, 64, 24_000),
        (44_100, 2, 128, 44_100),
        (96_000, 2, 128, 48_000),
        (88_200, 2, 128, 44_100),
        (88_200, 2, 64, 22_050),
        (11_025, 1, 64, 22_050),
        (8_000, 1, 32, 16_000),
        (12_000, 1, 32, 16_000),
        (37_800, 2, 128, 48_000),
        (44_100, 2, 32, 16_000),
        (32_000, 2, 64, 16_000),
        (44_100, 1, 48, 44_100),
    ] {
        assert_eq!(
            lim(cfg(fs, nch, kbps, RateSelect::Recommended)),
            want,
            "{fs} {nch}ch {kbps}"
        );
    }
}

/// ⑦ the stream bytes do not depend on the push sizes (10 §3.2 꼴), with resampling.
#[cfg(feature = "resample")]
#[test]
fn resampled_stream_is_chunk_independent() {
    for (fs, nch, kbps, out) in [
        (44_100u32, 2u8, 96u16, RateSelect::Fixed(32_000)),
        (48_000, 2, 64, RateSelect::Recommended),
        (96_000, 1, 64, RateSelect::Fixed(48_000)),
        (22_050, 1, 64, RateSelect::Fixed(24_000)),
    ] {
        let pcm = music(fs, usize::from(nch), 20_000);
        let whole = encode_chunked(cfg(fs, nch, kbps, out), &pcm, pcm.len());
        for chunk in [1usize, 577, 4099] {
            assert_eq!(
                encode_chunked(cfg(fs, nch, kbps, out), &pcm, chunk),
                whole,
                "{fs} {out:?} chunk {chunk}"
            );
        }
        // Twice: the same bytes (D-0012).
        assert_eq!(encode_chunked(cfg(fs, nch, kbps, out), &pcm, 4099), whole);
    }
}

/// Built-in = external: resampling with `core::resample` first and encoding with `Input`
/// gives the same bytes (18 §6 ⑨ — the Gopang flow and the built-in flow agree).
#[cfg(feature = "resample")]
#[test]
fn built_in_equals_external_resample() {
    use sori_mp3_core::resample::Resampler;
    for (fs, nch, kbps, to) in [
        (44_100u32, 2u8, 96u16, 32_000u32),
        (48_000, 1, 64, 24_000),
        (32_000, 2, 128, 48_000),
    ] {
        let pcm = music(fs, usize::from(nch), 25_001);
        let mut r = Resampler::new(fs, to, nch).unwrap();
        let mut y = Vec::new();
        r.push(&pcm, &mut y);
        r.finish(&mut y);
        let ext = encode_to_vec(EncoderConfig::cbr(to, nch, kbps), &y).unwrap();
        let int = encode_to_vec(cfg(fs, nch, kbps, RateSelect::Fixed(to)), &pcm).unwrap();
        assert_eq!(int, ext, "{fs} → {to}");
        assert_eq!(header_rate(&int), to);
    }
}

/// Non-finite input values are replaced before the converter and counted per input value
/// (18 §6 ⑤); `stats().samples_in` counts stream samples.
#[cfg(feature = "resample")]
#[test]
fn nonfinite_before_resampling() {
    let mut pcm = music(44_100, 2, 10_000);
    let mut clean = pcm.clone();
    for i in [5usize, 999, 4001, 4002] {
        pcm[i] = if i % 2 == 0 { f32::NAN } else { f32::INFINITY };
        clean[i] = 0.0;
    }
    let c = cfg(44_100, 2, 96, RateSelect::Fixed(32_000));
    let mut enc = Encoder::new(c).unwrap();
    enc.push(&pcm).unwrap();
    enc.flush().unwrap();
    let st = enc.stats();
    assert_eq!(st.nonfinite_samples, 4);
    assert_eq!(st.samples_in, (10_000u64 * 32_000).div_ceil(44_100));
    assert_eq!(
        encode_to_vec(c, &pcm).unwrap(),
        encode_to_vec(c, &clean).unwrap()
    );
}

/// ⑩ gapless: 44.1 kHz input N = 100 000 → `Fixed(32000)` and `Recommended` (64 kbps →
/// 22.05 kHz); our decoder's trimmed length is `⌈N·out/in⌉`, the LAME tag delay/padding
/// agree with the frame count, `Exact { total_samples: N }` passes and a wrong N is the usual
/// mismatch error.
#[cfg(feature = "resample")]
#[test]
fn gapless_length_and_info_tag() {
    let n = 100_000usize;
    let pcm = music(44_100, 2, n);
    for (out, kbps, rate) in [
        (RateSelect::Fixed(32_000), 96u16, 32_000u32),
        (RateSelect::Recommended, 64, 22_050),
    ] {
        let want = (n as u64 * u64::from(rate)).div_ceil(44_100);
        let mp3 = encode_to_vec(cfg(44_100, 2, kbps, out), &pcm).unwrap();
        assert_eq!(header_rate(&mp3), rate);
        let d = decode(&mp3);
        assert_eq!(d.len() as u64, want * 2, "{out:?}: gapless length");
        let tag = InfoTag::parse(FrameIter::new(&mp3).next().unwrap().bytes).unwrap();
        let lame = tag.lame.unwrap();
        let spf = if rate >= 32_000 { 1152 } else { 576 };
        let frames = u64::from(tag.frames.unwrap());
        assert_eq!(
            u64::from(lame.enc_delay) + want + u64::from(lame.enc_padding),
            frames * spf,
            "{out:?}: delay + N_out + padding"
        );
        if Command::new("ffmpeg").arg("-version").output().is_ok() {
            let path = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
                .join(format!("e15_{rate}.mp3"));
            std::fs::write(&path, &mp3).unwrap();
            let o = Command::new("ffmpeg")
                .args(["-v", "error", "-i"])
                .arg(&path)
                .args(["-f", "f32le", "-acodec", "pcm_f32le", "-"])
                .output()
                .unwrap();
            assert!(o.status.success());
            assert_eq!(
                o.stdout.len() as u64,
                want * 2 * 4,
                "{out:?}: ffmpeg length"
            );
        }
        // Exact: the promise is in input samples.
        for (promise, ok) in [(n as u64, true), (n as u64 + 1, false)] {
            let mut c = cfg(44_100, 2, kbps, out);
            c.info_tag = InfoTagMode::Exact {
                total_samples: promise,
            };
            let mut enc = Encoder::new(c).unwrap();
            let mut s = Vec::new();
            enc.push(&pcm).unwrap();
            let r = enc.flush();
            enc.drain_into(&mut s);
            if ok {
                assert!(r.is_ok(), "{out:?}: {r:?}");
                // Same audio; the Exact tag (written up front, music CRC 0) has the same
                // gapless fields.
                let tl = FrameIter::new(&s).next().unwrap().bytes.len();
                assert_eq!(s[tl..], mp3[tl..], "{out:?}: Exact audio");
                let te = InfoTag::parse(&s[..tl]).unwrap().lame.unwrap();
                assert_eq!(
                    (te.enc_delay, te.enc_padding),
                    (lame.enc_delay, lame.enc_padding),
                    "{out:?}: Exact tag"
                );
            } else {
                assert_eq!(
                    r.unwrap_err(),
                    EncodeError::SampleCountMismatch {
                        expected: promise,
                        got: n as u64
                    }
                );
            }
        }
    }
}

/// ⑨ without the `resample` feature: a needed conversion is `Unsupported(Resample)`; no
/// conversion needed gives the same bytes as `Input`.
#[test]
fn feature_off_rejects_only_real_resampling() {
    let r = Encoder::new(cfg(44_100, 2, 128, RateSelect::Fixed(32_000)));
    let rec = Encoder::new(cfg(44_100, 2, 64, RateSelect::Recommended));
    if cfg!(feature = "resample") {
        assert!(r.is_ok() && rec.is_ok());
    } else {
        assert_eq!(r.unwrap_err(), EncodeError::Unsupported(Feature::Resample));
        assert_eq!(
            rec.unwrap_err(),
            EncodeError::Unsupported(Feature::Resample)
        );
    }
    let pcm = music(44_100, 2, 5000);
    assert_eq!(
        encode_to_vec(cfg(44_100, 2, 128, RateSelect::Fixed(44_100)), &pcm).unwrap(),
        encode_to_vec(EncoderConfig::cbr(44_100, 2, 128), &pcm).unwrap()
    );
    assert_eq!(
        encode_to_vec(cfg(44_100, 2, 128, RateSelect::Recommended), &pcm).unwrap(),
        encode_to_vec(EncoderConfig::cbr(44_100, 2, 128), &pcm).unwrap()
    );
}

/// ⑬ encoder speed: `Fixed(32000)` from 44.1 kHz vs 32 kHz input directly — the slowdown
/// beyond the 44.1/32 input ratio is the resampler's share (target ≤ 5 %).
/// `cargo test --release -p sori-mp3-enc --test e15_resample -- --ignored --nocapture`
#[cfg(feature = "resample")]
#[test]
#[ignore = "timing; run in release"]
fn encoder_speed_with_resampling() {
    let secs = 30usize;
    let x44 = music(44_100, 2, 44_100 * secs);
    let mut r = sori_mp3_core::resample::Resampler::new(44_100, 32_000, 2).unwrap();
    let mut x32 = Vec::new();
    r.push(&x44, &mut x32);
    r.finish(&mut x32);
    let mut best = (f64::MAX, f64::MAX, f64::MAX);
    for _ in 0..5 {
        let t = std::time::Instant::now();
        let a = encode_to_vec(EncoderConfig::cbr(32_000, 2, 128), &x32).unwrap();
        let ta = t.elapsed().as_secs_f64();
        let t = std::time::Instant::now();
        let b = encode_to_vec(cfg(44_100, 2, 128, RateSelect::Fixed(32_000)), &x44).unwrap();
        let tb = t.elapsed().as_secs_f64();
        let t = std::time::Instant::now();
        let mut r = sori_mp3_core::resample::Resampler::new(44_100, 32_000, 2).unwrap();
        let mut y = Vec::new();
        r.push(&x44, &mut y);
        r.finish(&mut y);
        let tr = t.elapsed().as_secs_f64();
        assert_eq!(a, b);
        best = (best.0.min(ta), best.1.min(tb), best.2.min(tr));
    }
    let (xa, xb) = (secs as f64 / best.0, secs as f64 / best.1);
    let drop = 100.0 * (1.0 - xb / xa);
    let share = 100.0 * best.2 / (best.0 + best.2);
    println!(
        "128 kbps 32 kHz stream: direct {xa:.1}×, Fixed(32000) from 44.1 kHz {xb:.1}× \
         (end-to-end −{drop:.1} %), resampler alone {:.0}× = {share:.1} % of the resampled encode",
        secs as f64 / best.2
    );
}
