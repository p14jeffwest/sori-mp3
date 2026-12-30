//! S-127 (design 11 §2.6.17): the C120 leg asking the granule's own (b2) ratio, and the (b2)
//! threshold as any dB — tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode};

/// Stereo 44.1 kHz: a ringing 660 Hz tone stepping up by `step_db` every 0.4 s.
fn steps(secs: usize, step_db: f32) -> Vec<f32> {
    let mut rng = Rng(5);
    let up = 10f32.powf(step_db / 20.0);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for n in 0..44_100 * secs {
        let t = n as f32 / 44_100.0;
        let a = if n % 17_640 < 8_820 { 0.03 } else { 0.03 * up };
        let x = a * (2.0 * core::f32::consts::PI * 660.0 * t).sin() + 0.0005 * rng.gauss();
        out.push(x);
        out.push(x);
    }
    out
}

fn run(pcm: &[f32], sub: Option<u8>, gate: Option<u8>, b2: Option<u8>) -> Vec<u8> {
    let mut c = EncoderConfig::cbr(44_100, 2, 320);
    c.info_tag = InfoTagMode::None;
    c.overrides.attack_pre_gate_db = Some(15);
    let mut e = Encoder::new(c).unwrap();
    if let Some(d) = sub {
        e.set_sub_rise(d).unwrap();
    }
    if let Some(d) = gate {
        e.set_sub_gate(d).unwrap();
    }
    if let Some(d) = b2 {
        e.set_pre_gate_db(d).unwrap();
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    out
}

#[test]
fn s127_range() {
    let mut e = Encoder::new(EncoderConfig::cbr(44_100, 2, 320)).unwrap();
    // The sub gate needs the C120 leg on first.
    assert!(matches!(
        e.set_sub_gate(12),
        Err(EncodeError::Unsupported(Feature::AttackGateRange))
    ));
    assert!(e.set_pre_gate_db(2).is_err() && e.set_pre_gate_db(31).is_err());
    assert!(e.set_pre_gate_db(12).is_ok());
    e.set_sub_rise(10).unwrap();
    assert!(e.set_sub_gate(2).is_err() && e.set_sub_gate(12).is_ok());
}

/// `set_pre_gate_db(15)` is the config's 15 dB gate (same bytes). A 9 dB step: the C120 leg
/// alone changes the bytes; asking the step's (b2) ratio to pass 30 dB takes it back to off.
#[test]
fn s127_gates() {
    let pcm = steps(2, 9.0);
    let off = run(&pcm, None, None, None);
    assert_eq!(off, run(&pcm, None, None, Some(15)));
    let b6 = run(&pcm, Some(6), None, None);
    assert_ne!(off, b6);
    assert_eq!(off, run(&pcm, Some(6), Some(30), None));
}
