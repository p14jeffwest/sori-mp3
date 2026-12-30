//! S-123 (design 09 §6.14): gain-driven scalefactors — tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode};

fn tones(secs: usize) -> Vec<f32> {
    let mut rng = Rng(9);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for n in 0..44_100 * secs {
        let t = n as f32 / 44_100.0;
        let x = 0.2 * (2.0 * core::f32::consts::PI * 330.0 * t).sin()
            + 0.05 * (2.0 * core::f32::consts::PI * 5_100.0 * t).sin()
            + 0.01 * rng.gauss();
        out.push(x);
        out.push(0.9 * x + 0.003 * rng.gauss());
    }
    out
}

fn run(pcm: &[f32], set: Option<(bool, u8, u8)>) -> Vec<u8> {
    let mut c = EncoderConfig::cbr(44_100, 2, 320);
    c.info_tag = InfoTagMode::None;
    let mut e = Encoder::new(c).unwrap();
    if let Some((o, lo, hi)) = set {
        e.set_gg_driven(o, lo, hi).unwrap();
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    out
}

#[test]
fn s123_range() {
    let mut e = Encoder::new(EncoderConfig::cbr(44_100, 2, 320)).unwrap();
    assert!(matches!(
        e.set_gg_driven(false, 41, 4),
        Err(EncodeError::Unsupported(Feature::BandFloor))
    ));
    assert!(e.set_gg_driven(true, 12, 4).is_ok());
}

/// `sf_b(gg)` is 0 where the plain step is `m` under the mask step and grows by one per `g`
/// finer… coarser gains (the closed form of 09 §6.14).
#[test]
fn s123_sf_closed_form() {
    use crate::rate::{Init, Layout, MAX_BANDS};
    use crate::s123::{sf_at, Margins};
    let lay = Layout::long(0); // row 0 = 44.1 kHz
    let init = Init {
        gg0: 150,
        scale: false,
        sf: [0; MAX_BANDS],
        zero: [false; MAX_BANDS],
        e_star: [-60; MAX_BANDS],
    };
    let m = Margins {
        lo: 0,
        hi: 0,
        keep_scale: false,
    };
    // gg − 210 = −60: every step at its mask step → 0.
    assert!(sf_at(&lay, &init, 150, m, 44_100).1[..lay.sf_bands()]
        .iter()
        .all(|&s| s == 0));
    // 3 steps coarser → ⌈3/2⌉ = 2.
    assert!(sf_at(&lay, &init, 153, m, 44_100).1[..lay.sf_bands()]
        .iter()
        .all(|&s| s == 2));
    // a margin of 4 asks for ⌈4/2⌉ = 2 at the mask gain.
    let m4 = Margins {
        lo: 4,
        hi: 4,
        keep_scale: false,
    };
    assert!(sf_at(&lay, &init, 150, m4, 44_100).1[..lay.sf_bands()]
        .iter()
        .all(|&s| s == 2));
}

/// Both forms code, and change the bytes of a long-block signal.
#[test]
fn s123_codes() {
    let pcm = tones(1);
    let base = run(&pcm, None);
    let e = run(&pcm, Some((false, 12, 4)));
    let o = run(&pcm, Some((true, 12, 4)));
    assert!(!e.is_empty() && !o.is_empty());
    assert_ne!(base, e);
    assert_eq!(base.len(), e.len());
}
