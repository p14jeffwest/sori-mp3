//! S-98 (design 14 §2.4.15, C99·C100): the guards of the two one-item arms — engineering-sample
//! tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode, RateMode};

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

/// Stereo tone with a wide side whose level steps up 4 dB every 0.25 s (no attack switch).
fn steps(secs: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for n in 0..44_100 * secs {
        let t = n as f32 / 44_100.0;
        let g = if (n / 11_025) % 2 == 0 { 0.1 } else { 0.16 };
        let a = (2.0 * core::f32::consts::PI * 660.0 * t).sin();
        let b = (2.0 * core::f32::consts::PI * 990.0 * t).sin();
        out.push(g * (a + 0.3 * b) + 0.001 * rng.gauss());
        out.push(g * (a - 0.3 * b) + 0.001 * rng.gauss());
    }
    out
}

fn v2() -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    c.mode = RateMode::Vbr { quality: 2 };
    c.info_tag = InfoTagMode::Placeholder;
    c
}

fn cbr320() -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, 320);
    c.info_tag = InfoTagMode::None;
    c
}

fn run(c: EncoderConfig, pcm: &[f32], f: impl FnOnce(&mut Encoder)) -> (Vec<u8>, [u64; 3]) {
    let mut e = Encoder::new(c).unwrap();
    f(&mut e);
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    (out, e.s98_gate_stats())
}

#[test]
fn s98_ranges() {
    let mut e = Encoder::new(v2()).unwrap();
    assert!(matches!(
        e.set_dense_gate(0),
        Err(EncodeError::Unsupported(Feature::QuantShapeCombo))
    ));
    assert!(e.set_dense_gate(33).is_err() && e.set_dense_gate(4).is_ok());
    assert!(matches!(
        e.set_move_guard(0),
        Err(EncodeError::Unsupported(Feature::BandFloor))
    ));
    assert!(e.set_move_guard(41).is_err() && e.set_move_guard(3).is_ok());
}

/// C99: attacks far apart never trip the gate (the attack-shape bytes); attacks a few
/// granules apart do, and change the bytes.
#[test]
fn s98_dense_gate() {
    let far = clicks(3, 22_050, 0x9801);
    let (a, _) = run(v2(), &far, |e| e.set_attack_shape(Some(6), None).unwrap());
    let (b, sb) = run(v2(), &far, |e| {
        e.set_attack_shape(Some(6), None).unwrap();
        e.set_dense_gate(4).unwrap();
    });
    assert_eq!(a, b);
    assert!(sb[0] == 0 && sb[1] > 0, "{sb:?}");
    let near = clicks(3, 2_600, 0x9802);
    let (c, _) = run(v2(), &near, |e| e.set_attack_shape(Some(6), None).unwrap());
    let (d, sd) = run(v2(), &near, |e| {
        e.set_attack_shape(Some(6), None).unwrap();
        e.set_dense_gate(8).unwrap();
    });
    assert!(sd[0] > 0 && sd[0] <= sd[1], "{sd:?}");
    assert_ne!(c, d);
}

/// C100: a 40 dB guard holds only the stream's first granule on a stepped tone (it rises from
/// nothing); a 1 dB guard also holds the stepped granules and changes the bytes (same CBR
/// length).
#[test]
fn s98_move_guard() {
    let pcm = steps(3, 0x9803);
    let (a, _) = run(cbr320(), &pcm, |e| e.set_s_to_m21(8, 4).unwrap());
    let (b, sb) = run(cbr320(), &pcm, |e| {
        e.set_s_to_m21(8, 4).unwrap();
        e.set_move_guard(40).unwrap();
    });
    assert_eq!(a.len(), b.len());
    assert!(sb[2] <= 1, "{sb:?}");
    let (c, sc) = run(cbr320(), &pcm, |e| {
        e.set_s_to_m21(8, 4).unwrap();
        e.set_move_guard(1).unwrap();
    });
    assert!(sc[2] > sb[2] + 4, "{sc:?}");
    assert_eq!(a.len(), c.len());
    assert_ne!(a, c);
}
