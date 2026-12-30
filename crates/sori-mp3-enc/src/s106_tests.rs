//! S-106 (design 14 §2.4.23): C108 the exposure hold of C98 — engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode};

/// Stereo 44.1 kHz: a centred tone with a little air, plus a tone panned `pan` (0 = centre,
/// 1 = left only) and an uncorrelated side of level `side`.
fn mix(secs: usize, pan: f32, side: f32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for n in 0..44_100 * secs {
        let t = n as f32 / 44_100.0;
        let c = 0.15 * (2.0 * core::f32::consts::PI * 440.0 * t).sin() + 0.02 * rng.gauss();
        let p = 0.15 * (2.0 * core::f32::consts::PI * 1_250.0 * t).sin();
        let s = side * rng.gauss();
        out.push(c + p * (1.0 + pan) / 2.0 + s);
        out.push(c + p * (1.0 - pan) / 2.0 - s);
    }
    out
}

fn cbr320() -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, 320);
    c.info_tag = InfoTagMode::None;
    c
}

fn run(pcm: &[f32], f: impl FnOnce(&mut Encoder)) -> (Vec<u8>, u64, [u64; 3]) {
    let mut e = Encoder::new(cbr320()).unwrap();
    f(&mut e);
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    (out, e.c98_expo_held(), e.s98_stats())
}

#[test]
fn s106_ranges() {
    let mut e = Encoder::new(cbr320()).unwrap();
    assert!(matches!(
        e.set_c98_expo(31),
        Err(EncodeError::Unsupported(Feature::BandFloor))
    ));
    assert!(e.set_c98_expo(0).is_ok() && e.set_c98_expo(30).is_ok());
}

/// A centred mix with a thin side is never exposed: C108 holds nothing and the bytes are C98's.
#[test]
fn s106_centred_not_held() {
    let pcm = mix(2, 0.0, 0.001, 5);
    let c98 = |e: &mut Encoder| {
        e.set_s_to_m21(8, 4).unwrap();
        e.set_c98_reuse(true).unwrap();
    };
    let (a, _, st) = run(&pcm, c98);
    let (b, held, _) = run(&pcm, |e| {
        c98(e);
        e.set_c98_expo(4).unwrap();
    });
    assert!(st[1] > 0, "C98 moved somewhere: {st:?}");
    assert_eq!(held, 0);
    assert_eq!(a, b);
}

/// A panned tone over a centred one exposes S in the weaker channel: C108 holds, more with a
/// larger `tau`, and a hold of every moved granule gives the bytes without C98.
#[test]
fn s106_panned_held_monotone() {
    let pcm = mix(2, 0.8, 0.001, 9);
    let c98 = |e: &mut Encoder| {
        e.set_s_to_m21(8, 4).unwrap();
        e.set_c98_reuse(true).unwrap();
    };
    let (_, _, st) = run(&pcm, c98);
    let (_, h2, s2) = run(&pcm, |e| {
        c98(e);
        e.set_c98_expo(2).unwrap();
    });
    let (_, h12, s12) = run(&pcm, |e| {
        c98(e);
        e.set_c98_expo(12).unwrap();
    });
    assert!(h12 >= h2 && h12 > 0, "held {h2} {h12}");
    assert!(
        s12[1] <= s2[1] && s2[1] <= st[1],
        "moved {st:?} {s2:?} {s12:?}"
    );
    let (none, _, _) = run(&pcm, |_| {});
    let (all, h30, s30) = run(&pcm, |e| {
        c98(e);
        e.set_c98_expo(30).unwrap();
    });
    if s30[1] == 0 {
        assert!(h30 > 0);
        assert_eq!(none, all);
    }
}

#[test]
fn s106_level_ranges() {
    let mut e = Encoder::new(cbr320()).unwrap();
    assert!(matches!(
        e.set_c98_level(0),
        Err(EncodeError::Unsupported(Feature::BandFloor))
    ));
    assert!(e.set_c98_level(101).is_err() && e.set_c98_level(80).is_ok());
}

/// C109: a level no reservoir reaches holds every C98 granule (the bytes without C98); a
/// level every frame meets holds none (C98's bytes); in between, the held count is monotone.
#[test]
fn s106_level_holds() {
    let pcm = mix(2, 0.3, 0.02, 13);
    let c98 = |e: &mut Encoder| {
        e.set_s_to_m21(8, 4).unwrap();
        e.set_c98_reuse(true).unwrap();
    };
    let run_l = |t: Option<u8>| {
        let mut e = Encoder::new(cbr320()).unwrap();
        c98(&mut e);
        if let Some(t) = t {
            e.set_c98_level(t).unwrap();
        }
        let mut out = Vec::new();
        e.push(&pcm).unwrap();
        e.flush().unwrap();
        e.drain_into(&mut out);
        (out, e.c98_level_held(), e.s98_stats())
    };
    let (none, _, _) = run(&pcm, |_| {});
    let (base, _, st) = run_l(None);
    let (all, h100, s100) = run_l(Some(100));
    let (low, h1, _) = run_l(Some(1));
    let (_, h82, _) = run_l(Some(82));
    assert!(
        st[1] > 0 && s100[1] == 0 && h100 > 0,
        "{st:?} {s100:?} {h100}"
    );
    assert_eq!(none, all);
    assert!(h1 <= h82 && h82 <= h100);
    if h1 == 0 {
        assert_eq!(low, base);
    }
}
