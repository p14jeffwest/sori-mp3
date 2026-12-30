//! S-122 C120 (design 11 §2.6.16): the sub-block rise leg of the block decision — tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode};

/// Stereo 44.1 kHz: a ringing 660 Hz tone that steps up by `step_db` every 0.4 s (no silence
/// before the step — a weak attack over its own ring).
fn steps(secs: usize, step_db: f32) -> Vec<f32> {
    let mut rng = Rng(5);
    let up = 10f32.powf(step_db / 20.0);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for n in 0..44_100 * secs {
        let t = n as f32 / 44_100.0;
        let ph = n % 17_640;
        let a = if ph < 8_820 { 0.03 } else { 0.03 * up };
        let x = a * (2.0 * core::f32::consts::PI * 660.0 * t).sin() + 0.0005 * rng.gauss();
        out.push(x);
        out.push(x);
    }
    out
}

fn run(pcm: &[f32], db: Option<u8>) -> Vec<u8> {
    let mut c = EncoderConfig::cbr(44_100, 2, 320);
    c.info_tag = InfoTagMode::None;
    let mut e = Encoder::new(c).unwrap();
    if let Some(d) = db {
        e.set_sub_rise(d).unwrap();
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    out
}

#[test]
fn s122_range() {
    let mut e = Encoder::new(EncoderConfig::cbr(44_100, 2, 320)).unwrap();
    assert!(matches!(
        e.set_sub_rise(2),
        Err(EncodeError::Unsupported(Feature::AttackGateRange))
    ));
    assert!(e.set_sub_rise(31).is_err() && e.set_sub_rise(10).is_ok());
}

/// A 9 dB step over the ring: a 6 dB threshold sees it, a 20 dB one does not (bytes as off).
#[test]
fn s122_sees_weak_step() {
    let pcm = steps(2, 9.0);
    let off = run(&pcm, None);
    assert_eq!(off, run(&pcm, Some(20)));
    assert_ne!(off, run(&pcm, Some(6)));
}
