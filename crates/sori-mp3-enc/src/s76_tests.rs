//! S-76 (design 17 §10.20, C67·C68): item size elasticity and the high-band keep —
//! engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::elastic::{item_features, Elastic, ItemFeat, NORM_S76};
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode, RateMode};

fn vbr(q: u8) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    // Task E-91: V2's all3 is a later default — these ES tests measure on the off path.
    c.overrides.no_v2_all3 = true;
    c.mode = RateMode::Vbr { quality: q };
    c.info_tag = InfoTagMode::Placeholder;
    c
}

/// Stereo, `secs` long: a tone with harmonics (sparse bands) or white noise (even bands);
/// `quiet` keeps only the first quarter loud (the rest −70 dBFS).
fn sig(secs: usize, noise: bool, quiet: bool, seed: u64) -> Vec<f32> {
    let fs = 44_100;
    let n = fs * secs;
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * n);
    for t in 0..n {
        let g = if quiet && t > n / 4 { 3e-4 } else { 1.0 };
        let v = if noise {
            0.1 * rng.gauss()
        } else {
            let ph = 2.0 * core::f32::consts::PI * 220.0 * t as f32 / fs as f32;
            0.2 * ph.sin() + 0.05 * (3.0 * ph).sin() + 1e-4 * rng.gauss()
        };
        out.push(g * v);
        out.push(g * v);
    }
    out
}

fn run(c: EncoderConfig, pcm: &[f32], dl: Option<i32>, hf: Option<u16>) -> Vec<u8> {
    let mut e = Encoder::new(c).unwrap();
    if let Some(dl) = dl {
        e.set_vbr_item_dl(dl).unwrap();
    }
    if let Some(h) = hf {
        e.set_vbr_hf_keep(h, 8000).unwrap();
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    if let Some(tag) = e.info_frame() {
        out[..tag.len()].copy_from_slice(tag);
    }
    out
}

/// The statistics: white noise has even bands (small spread) and is all active; a tone with
/// one harmonic is sparse (large spread); a mostly quiet item has a small active share; the
/// look-ahead limit reads only the head.
#[test]
fn s76_features() {
    let noise = item_features(&sig(3, true, false, 1), 2, 44_100, None);
    let tone = item_features(&sig(3, false, false, 2), 2, 44_100, None);
    assert!(noise.spread_db < 10.0, "{noise:?}");
    assert!(tone.spread_db > noise.spread_db + 20.0, "{tone:?}");
    assert!((noise.active - 1.0).abs() < 1e-6 && (tone.active - 1.0).abs() < 1e-6);
    let quiet = item_features(&sig(4, true, true, 3), 2, 44_100, None);
    assert!((quiet.active - 0.25).abs() < 0.03, "{quiet:?}");
    let head = item_features(&sig(4, true, true, 3), 2, 44_100, Some(44_100));
    assert!((head.active - 1.0).abs() < 1e-6 && head.frames < quiet.frames / 3);
    assert_eq!(
        item_features(&[0.0; 1000], 2, 44_100, None),
        ItemFeat::default()
    );
}

/// The plan: sparser → negative ΔL, quieter → negative, the base shift adds, the clamp holds,
/// the C68 gate follows `z_spread`.
#[test]
fn s76_plan() {
    let e = Elastic {
        a: 700,
        b: 200,
        d: -100,
        h: 1024,
        hf_hz: 8000,
        gate_m: -300,
        norm: NORM_S76,
        look_s: 0,
    };
    let at = |spread: f32, active: f32| {
        e.plan_of(ItemFeat {
            spread_db: spread,
            active,
            frames: 1,
        })
    };
    let mid = at(16.277, 0.897);
    assert_eq!((mid.dl, mid.h), (-100, 1024));
    let sparse = at(16.277 + 8.667, 0.897);
    assert_eq!(sparse.dl, -800);
    let dense = at(16.277 - 8.667, 0.897);
    assert_eq!((dense.dl, dense.h), (600, 0), "z −1 below the gate");
    assert_eq!(at(16.277, 0.897 - 0.190).dl, -300);
    assert_eq!(at(200.0, 0.0).dl, -crate::elastic::DL_MAX);
}

/// `set_vbr_item_dl(0)` keeps the default bytes, `dl` gives the bytes of `vbr_l = base + dl`;
/// the high-band keep changes a noisy item's bytes and grows it; setters refuse CBR, ABR,
/// out-of-range values and late calls.
#[test]
fn s76_setters() {
    let pcm = sig(2, true, false, 4);
    let def = run(vbr(2), &pcm, None, None);
    assert_eq!(run(vbr(2), &pcm, Some(0), None), def);
    let base = vbr(2).validate().unwrap().vbr_base_l().unwrap();
    let mut c = vbr(2);
    c.overrides.vbr_l = Some(base - 1000);
    assert_eq!(
        run(vbr(2), &pcm, Some(-1000), None),
        run(c, &pcm, None, None)
    );
    let hf = run(vbr(2), &pcm, None, Some(2048));
    assert_ne!(hf, def);
    assert!(hf.len() > def.len());
    let mut e = Encoder::new(EncoderConfig::cbr(44_100, 2, 128)).unwrap();
    assert_eq!(
        e.set_vbr_item_dl(1),
        Err(EncodeError::Unsupported(Feature::VbrRef))
    );
    assert_eq!(
        e.set_vbr_hf_keep(1024, 8000),
        Err(EncodeError::Unsupported(Feature::VbrRef))
    );
    let mut a = EncoderConfig::cbr(44_100, 2, 128);
    // Task E-91: V2's all3 is a later default — these ES tests measure on the off path.
    a.overrides.no_v2_all3 = true;
    a.mode = RateMode::Abr { kbps: 128 };
    let mut e = Encoder::new(a).unwrap();
    assert!(e.set_vbr_item_dl(1).is_err() && e.set_vbr_hf_keep(1024, 8000).is_err());
    let mut e = Encoder::new(vbr(2)).unwrap();
    assert!(e.set_vbr_item_dl(5000).is_err() && e.set_vbr_hf_keep(0, 8000).is_err());
    e.push(&pcm[..4410]).unwrap();
    assert!(e.set_vbr_item_dl(1).is_err() && e.set_vbr_hf_keep(1024, 8000).is_err());
}
