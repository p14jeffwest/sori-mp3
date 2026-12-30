//! S-121 C119 (design 14 §2.4.25): C98's S → M move in SHORT M/S granules — engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode};
use sori_mp3_core::BlockType::{Normal, Short, Start, Stop};

/// Stereo 44.1 kHz: a quiet tone pair with a thin side, and (with `hits`) a loud click every
/// half second — SHORT M/S granules with a cheap S.
fn clicks(secs: usize, seed: u64, hits: bool) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for n in 0..44_100 * secs {
        let t = n as f32 / 44_100.0;
        let mut m = 0.05 * (2.0 * core::f32::consts::PI * 440.0 * t).sin() + 0.005 * rng.gauss();
        if hits && n % 22_050 >= 11_000 && n % 22_050 < 11_064 {
            m += 0.6 * rng.gauss();
        }
        let s = 0.002 * rng.gauss();
        out.push(m + s);
        out.push(m - s);
    }
    out
}

fn run(pcm: &[f32], f: impl FnOnce(&mut Encoder)) -> (Vec<u8>, u64) {
    let mut c = EncoderConfig::cbr(44_100, 2, 320);
    c.info_tag = InfoTagMode::None;
    // Task E-97: the knobs on the default before `s40` (as measured).
    c.overrides.no_c320_s40 = true;
    let mut e = Encoder::new(c).unwrap();
    e.set_c98_census().unwrap();
    f(&mut e);
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    let moved = e
        .c98_census()
        .map_or(0, |v| v.iter().map(|r| u64::from(r[6])).sum());
    (out, moved)
}

#[test]
fn s121_range() {
    let mut e = Encoder::new(EncoderConfig::cbr(44_100, 2, 320)).unwrap();
    assert!(matches!(
        e.set_c98_short(31),
        Err(EncodeError::Unsupported(Feature::BandFloor))
    ));
    assert!(e.set_c98_short(4096).is_err() && e.set_c98_short(512).is_ok());
}

/// Off: NORMAL only with C110's cap. On: SHORT too, with its own cap; START/STOP never.
#[test]
fn s121_block_and_cap() {
    let mut e = Encoder::new(EncoderConfig::cbr(44_100, 2, 320)).unwrap();
    let normal_cap = e.coder_mut().c98_cap(Normal);
    assert!(e.coder_mut().c98_block(Normal) && !e.coder_mut().c98_block(Short));
    e.set_c98_short(700).unwrap();
    assert!(e.coder_mut().c98_block(Normal) && e.coder_mut().c98_block(Short));
    assert!(!e.coder_mut().c98_block(Start) && !e.coder_mut().c98_block(Stop));
    assert_eq!(e.coder_mut().c98_cap(Short), Some(700));
    assert_eq!(e.coder_mut().c98_cap(Normal), normal_cap);
}

/// Without SHORT granules the knob changes nothing; with clicks it moves more bits S → M.
#[test]
fn s121_moves_only_with_short() {
    let calm = clicks(1, 3, false);
    assert_eq!(
        run(&calm, |_| {}).0,
        run(&calm, |e| e.set_c98_short(4095).unwrap()).0
    );
    let hit = clicks(2, 3, true);
    let (base, m0) = run(&hit, |_| {});
    let (on, m1) = run(&hit, |e| e.set_c98_short(4095).unwrap());
    assert_ne!(base, on);
    assert!(m1 > m0, "more bits move ({m0} → {m1})");
}
