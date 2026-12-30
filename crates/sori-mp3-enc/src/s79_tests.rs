//! S-79 (design 14 §2.4, C70): the sfb 21 start-gain pull and noise target — engineering-sample
//! tests.

#![allow(clippy::cast_precision_loss, clippy::float_cmp)]

use alloc::vec::Vec;

use crate::bandwidth::Hf21;
use crate::e04_tests::Rng;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode};

/// Stereo, 48 kHz: pink-ish noise with a high band (a bright mix — sfb 21 carries energy).
fn sig(secs: usize, seed: u64) -> Vec<f32> {
    let fs = 48_000;
    let mut rng = Rng(seed);
    let (mut lp, mut prev) = (0.0f32, 0.0f32);
    let mut out = Vec::with_capacity(2 * fs * secs);
    for _ in 0..fs * secs {
        let n = rng.gauss();
        lp = 0.97 * lp + 0.03 * n;
        let hp = n - prev;
        prev = n;
        let v = 0.3 * lp + 0.02 * hp;
        out.push(v);
        out.push(0.8 * v + 0.01 * rng.gauss());
    }
    out
}

fn run(pcm: &[f32], kbps: u16, h: Option<(u8, bool, u8)>) -> (Vec<u8>, u64) {
    let mut c = EncoderConfig::cbr(48_000, 2, kbps);
    c.info_tag = InfoTagMode::None;
    // Task E-89: CBR 256's default now has C70 — "plain" is the off path.
    c.overrides.no_hf21 = true;
    let mut e = Encoder::new(c).unwrap();
    if let Some((snr, sh, p)) = h {
        e.set_hf21(snr, sh, p).unwrap();
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    (out, e.stats().hf21_pulls)
}

/// `ρ = 10^{−snr/10}` by repeated products, the valid ranges.
#[test]
fn s79_hf21_new() {
    assert_eq!(Hf21::new(0, false, 0).unwrap().rho, 1.0);
    let r10 = Hf21::new(10, false, 4).unwrap().rho;
    assert!((r10 - 0.1).abs() < 1e-6, "{r10}");
    let r40 = Hf21::new(40, true, 15).unwrap().rho;
    assert!((r40 - 1e-4).abs() < 1e-8, "{r40}");
    assert!(Hf21::new(41, false, 0).is_none());
    assert!(Hf21::new(12, false, 16).is_none());
    // the mask target: min(M, ρ·E) on sfb 21 only (long), sfb 12 of each window (short)
    let h = Hf21::new(10, true, 0).unwrap();
    let e = [1.0f32; 39];
    let mut m = [0.5f32; 39];
    h.apply(false, &e, &mut m);
    assert!((m[21] - 0.1).abs() < 1e-6 && m[20] == 0.5 && m[36] == 0.5);
    let mut m = [0.5f32; 39];
    h.apply(true, &e, &mut m);
    assert!(m[21] == 0.5 && (m[36] - 0.1).abs() < 1e-6 && (m[38] - 0.1).abs() < 1e-6);
    let mut m = [0.05f32; 39];
    h.apply(false, &e, &mut m);
    assert_eq!(m[21], 0.05, "an already lower mask stays");
}

/// Bytes: off = the plain encoder; the pull moves long granules at CBR 256 (same frame sizes,
/// other bytes) and is deterministic; pull 0 with no target change (SNR 0 above a lower mask)
/// moves nothing.
#[test]
fn s79_hf21_bytes() {
    let pcm = sig(2, 0x7901);
    let (plain, n0) = run(&pcm, 256, None);
    assert_eq!(n0, 0);
    let (p, n) = run(&pcm, 256, Some((12, false, 4)));
    assert!(n > 0, "the pull moves granules");
    assert_ne!(p, plain);
    assert_eq!(p.len(), plain.len(), "CBR: the same frames");
    assert_eq!(run(&pcm, 256, Some((12, false, 4))).0, p);
    let (_, n2) = run(&pcm, 256, Some((12, false, 2)));
    assert_eq!(n2, n, "the same granules move, by at most 2");
    let (m, nm) = run(&pcm, 256, Some((12, false, 0)));
    assert_eq!(nm, 0, "pull 0: no shift");
    assert_eq!(m.len(), plain.len());
}

/// The setter's refusals: out of range, after `push`.
#[test]
fn s79_hf21_ranges() {
    let refused =
        |r: Result<(), EncodeError>| matches!(r, Err(EncodeError::Unsupported(Feature::BandFloor)));
    let mut e = Encoder::new(EncoderConfig::cbr(48_000, 2, 320)).unwrap();
    assert!(refused(e.set_hf21(41, false, 4)));
    assert!(refused(e.set_hf21(12, false, 16)));
    assert!(e.set_hf21(12, false, 4).is_ok());
    e.push(&[0.0; 2304]).unwrap();
    assert!(refused(e.set_hf21(12, false, 4)), "after push");
}
