//! S-125 kr (design 09 §6.15): S-123 ⓑ rests on a granule with its own rise — tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode};

/// Stereo 44.1 kHz: a ringing 660 Hz tone with 5.1 kHz partial that steps up by `step_db`
/// every 0.4 s — a weak attack (below the 15 dB gate) that stays in long blocks.
fn steps(secs: usize, step_db: f32) -> Vec<f32> {
    let mut rng = Rng(11);
    let up = 10f32.powf(step_db / 20.0);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for n in 0..44_100 * secs {
        let t = n as f32 / 44_100.0;
        let a = if n % 17_640 < 8_820 { 0.03 } else { 0.03 * up };
        let x = a * (2.0 * core::f32::consts::PI * 660.0 * t).sin()
            + 0.3 * a * (2.0 * core::f32::consts::PI * 5_100.0 * t).sin()
            + 0.0005 * rng.gauss();
        out.push(x);
        out.push(0.9 * x);
    }
    out
}

fn run(pcm: &[f32], rest: Option<u8>) -> (Vec<u8>, u64) {
    let mut c = EncoderConfig::cbr(44_100, 2, 320);
    c.info_tag = InfoTagMode::None;
    // Task E-97: the knobs on the default before `s40` (as measured).
    c.overrides.no_c320_s40 = true;
    let mut e = Encoder::new(c).unwrap();
    e.set_gg_driven(true, 12, 4).unwrap();
    if let Some(r) = rest {
        e.set_gg_rest(r).unwrap();
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    let n = e.s125_rested();
    (out, n)
}

#[test]
fn s125_range() {
    let mut e = Encoder::new(EncoderConfig::cbr(44_100, 2, 320)).unwrap();
    assert!(matches!(
        e.set_gg_rest(0),
        Err(EncodeError::Unsupported(Feature::BandFloor))
    ));
    assert!(e.set_gg_rest(31).is_err() && e.set_gg_rest(6).is_ok());
}

/// A 10 dB step: a 6 dB rest skips ⓑ on the step granules (bytes change, same length);
/// a 30 dB rest never fires (bytes as plain ⓑ).
#[test]
fn s125_rests_on_own_rise() {
    let pcm = steps(2, 10.0);
    let (once, n0) = run(&pcm, None);
    let (r30, n30) = run(&pcm, Some(30));
    let (r6, n6) = run(&pcm, Some(6));
    assert_eq!(n0, 0);
    assert_eq!(n30, 0);
    assert_eq!(once, r30);
    assert!(n6 > 0, "no unit rested");
    assert_ne!(once, r6);
    assert_eq!(once.len(), r6.len());
}
