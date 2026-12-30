//! S-99 (design 14 §2.4.16, C101·C102·C103): attack mode step 1 — engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode, RateMode};

const PI2: f32 = 2.0 * core::f32::consts::PI;

/// Stereo 44.1 kHz noise clicks every `period` samples on a quiet bed.
fn clicks(secs: usize, period: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for n in 0..44_100 * secs {
        let c = if n % period < 150 {
            0.7 * rng.gauss()
        } else {
            0.0
        };
        out.push(0.002 * rng.gauss() + c);
        out.push(0.002 * rng.gauss() + 0.5 * c);
    }
    out
}

/// A sustained low chord (faded in, no attack) and, with `strikes`, bell-like
/// strikes of high partials (3.1 and 7.3 kHz, τ 0.3 s) every 0.4 s whose peak is only a few dB
/// over the chord — the R-59 glockenspiel pattern.
fn chord(secs: usize, strikes: bool, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    let period = 17_640;
    for n in 0..44_100 * secs {
        let t = n as f32 / 44_100.0;
        // A 1 s fade-in, so the stream start is no attack.
        let fade = t.min(1.0);
        let bed = 0.05
            * fade
            * ((PI2 * 220.0 * t).sin() + (PI2 * 277.0 * t).sin() + (PI2 * 330.0 * t).sin());
        let k = n % period;
        let s = if strikes && n >= period {
            let tk = k as f32 / 44_100.0;
            0.06 * (-tk / 0.3).exp() * ((PI2 * 3_100.0 * tk).sin() + (PI2 * 7_300.0 * tk).sin())
        } else {
            0.0
        };
        out.push(bed + s + 0.0005 * rng.gauss());
        out.push(bed + 0.8 * s + 0.0005 * rng.gauss());
    }
    out
}

fn v2() -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    c.mode = RateMode::Vbr { quality: 2 };
    c.info_tag = InfoTagMode::Placeholder;
    // Task E-95: C102 is V2's default since — the S-99 arms start from it off.
    c.overrides.no_short_dl = true;
    c
}

fn cbr(kbps: u16) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, kbps);
    c.info_tag = InfoTagMode::None;
    c
}

/// Encode `pcm` after `f`; the bytes, C101's counters and the SHORT granules coded.
fn run(c: EncoderConfig, pcm: &[f32], f: impl FnOnce(&mut Encoder)) -> (Vec<u8>, [u64; 2], u64) {
    let mut e = Encoder::new(c).unwrap();
    f(&mut e);
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    (out, e.s99_stats(), e.stats().short_draw.short_granules)
}

#[test]
fn s99_ranges() {
    let mut e = Encoder::new(cbr(320)).unwrap();
    assert!(matches!(
        e.set_attack_look(0, 8),
        Err(EncodeError::Unsupported(Feature::BandFloor))
    ));
    assert!(e.set_attack_look(9, 8).is_err() && e.set_attack_look(8, 33).is_err());
    assert!(e.set_attack_look(8, 8).is_ok());
    assert!(matches!(
        e.set_short_dl(768),
        Err(EncodeError::Unsupported(Feature::VbrRef))
    ));
    assert!(matches!(
        e.set_band_rise(15, 0),
        Err(EncodeError::Unsupported(Feature::AttackGateRange))
    ));
    assert!(e.set_band_rise(41, 2).is_err() && e.set_band_rise(15, 2).is_ok());
    let mut v = Encoder::new(v2()).unwrap();
    assert!(v.set_attack_look(8, 8).is_err(), "C101 is CBR only");
    assert!(v.set_short_dl(0).is_err() && v.set_short_dl(4097).is_err());
    assert!(v.set_short_dl(1536).is_ok() && v.set_band_rise(12, 2).is_ok());
}

/// C101: waiting for the look-ahead alone changes nothing (a stream without SHORT blocks codes
/// the same bytes); ahead of clicks the long frames give up bits (same CBR length, other
/// bytes), and the SHORT draw rule then finds a fuller reservoir.
#[test]
fn s99_look() {
    let calm = chord(3, false, 0x9901);
    let (a, _, sa) = run(cbr(320), &calm, |_| {});
    let (b, st, _) = run(cbr(320), &calm, |e| e.set_attack_look(8, 16).unwrap());
    assert_eq!(sa, 0, "no SHORT block in the calm chord");
    assert_eq!(a, b);
    assert_eq!(st, [0, 0]);
    let pcm = clicks(3, 13_000, 0x9902);
    let (c, _, _) = run(cbr(320), &pcm, |_| {});
    let (d, sd, _) = run(cbr(320), &pcm, |e| e.set_attack_look(8, 16).unwrap());
    assert!(sd[0] > 0 && sd[1] > 0, "{sd:?}");
    assert_eq!(c.len(), d.len());
    assert_ne!(c, d);
}

/// C102: the SHORT granules' ΔL only moves streams with SHORT blocks, and makes them larger.
#[test]
fn s99_short_dl() {
    let calm = chord(3, false, 0x9903);
    let (a, _, _) = run(v2(), &calm, |_| {});
    let (b, _, _) = run(v2(), &calm, |e| e.set_short_dl(1536).unwrap());
    assert_eq!(a, b);
    let pcm = clicks(3, 13_000, 0x9904);
    let (c, _, sc) = run(v2(), &pcm, |_| {});
    let (d, _, _) = run(v2(), &pcm, |e| e.set_short_dl(1536).unwrap());
    assert!(sc > 0);
    assert!(d.len() > c.len(), "{} {}", d.len(), c.len());
}

/// C103: strikes of high partials a few dB over a sustained chord — the default decision
/// misses most of them, the band-rise leg finds them; on the calm chord the leg fires only at
/// the stream start (slots before the stream are silence, as in (b2)).
#[test]
fn s99_band_rise() {
    let calm = chord(3, false, 0x9905);
    let (_, _, sb) = run(cbr(320), &calm, |e| e.set_band_rise(15, 2).unwrap());
    assert!(sb <= 2, "calm chord: {sb}");
    let pcm = chord(4, true, 0x9906);
    let (_, _, s0) = run(cbr(320), &pcm, |_| {});
    let (_, _, s1) = run(cbr(320), &pcm, |e| e.set_band_rise(15, 2).unwrap());
    assert!(s1 >= s0 + sb + 6, "SHORT granules {s0} → {s1}");
}
