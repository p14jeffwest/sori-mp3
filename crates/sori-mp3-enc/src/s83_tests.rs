//! S-83 (design 14 §3.2.5): the VBR high-band hold and the sfb 17–21 on/off census —
//! engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use sori_mp3_dec::decode::decode_stream;

use crate::bandwidth::HfKeep;
use crate::e04_tests::Rng;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode, RateMode};

/// Stereo 44.1 kHz: a 440 Hz tone with a faint 14.5 kHz partial whose level wanders slowly
/// (the band near its quantisation threshold), plus a little noise.
fn sig(secs: usize, seed: u64, hf: f32) -> Vec<f32> {
    let fs = 44_100.0f32;
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for t in 0..44_100 * secs {
        let x = t as f32 / fs;
        let wander = 0.6 + 0.4 * (core::f32::consts::TAU * 0.7 * x).sin();
        let v = 0.3 * (core::f32::consts::TAU * 440.0 * x).sin()
            + hf * wander * (core::f32::consts::TAU * 14_500.0 * x).sin()
            + hf * 0.5 * wander * (core::f32::consts::TAU * 16_300.0 * x).sin()
            + 0.000_3 * rng.gauss();
        out.push(v);
        out.push(0.9 * v);
    }
    out
}

fn keep(lo: u8, age: u8, pull: u8, start: bool, floor: bool) -> HfKeep {
    HfKeep {
        lo,
        age,
        start,
        pull,
        floor,
    }
}

fn run(pcm: &[f32], q: u8, k: Option<HfKeep>, census: bool) -> (Vec<u8>, [u64; 3], u64) {
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    c.mode = RateMode::Vbr { quality: q };
    c.info_tag = InfoTagMode::None;
    // Task E-93 (D-0475): V0·V2·V4 hold by default — the S-83 arms start from the hold off.
    c.overrides.no_hf_keep = true;
    let mut e = Encoder::new(c).unwrap();
    if let Some(k) = k {
        e.set_hf_keep(k).unwrap();
    }
    if census {
        e.set_flip_census();
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    let st = e.stats();
    let flips = st.flip_census.iter().map(|r| r[5] + r[6]).sum();
    (out, st.keep_hits, flips)
}

/// Ranges and setter refusals; the census leaves the bytes alone.
#[test]
fn s83_ranges_and_census_identity() {
    assert!(keep(17, 8, 2, true, true).is_valid());
    for bad in [
        keep(13, 4, 0, true, false),
        keep(21, 4, 0, true, false),
        keep(17, 0, 0, true, false),
        keep(17, 9, 0, true, false),
        keep(17, 4, 9, true, false),
        keep(17, 4, 0, false, false),
    ] {
        assert!(!bad.is_valid(), "{bad:?}");
        let mut e = Encoder::new(EncoderConfig::cbr(44_100, 2, 128)).unwrap();
        assert!(matches!(
            e.set_hf_keep(bad),
            Err(EncodeError::Unsupported(Feature::BandFloor))
        ));
    }
    let pcm = sig(2, 0x8301, 0.002);
    let mut e = Encoder::new(EncoderConfig::cbr(44_100, 2, 128)).unwrap();
    e.push(&pcm[..2304]).unwrap();
    assert!(e.set_hf_keep(keep(17, 4, 0, true, false)).is_err());
    let mut lsf = Encoder::new(EncoderConfig::cbr(24_000, 2, 64)).unwrap();
    assert!(lsf.set_hf_keep(keep(17, 4, 0, true, false)).is_err());
    for q in [0, 2, 4] {
        assert_eq!(
            run(&pcm, q, None, false).0,
            run(&pcm, q, None, true).0,
            "V{q}"
        );
    }
}

/// The hold keeps the wandering high band on: (A) and (B) act, the flips fall, the stream
/// decodes, deterministic.
#[test]
fn s83_hold_acts() {
    let pcm = sig(3, 0x8302, 0.002);
    let (base, _, f0) = run(&pcm, 2, None, true);
    let (a, ha, fa) = run(&pcm, 2, Some(keep(17, 8, 2, true, true)), true);
    assert!(f0 > 0, "the band flips without the hold");
    assert!(ha[0] > 0, "{ha:?}");
    assert!(fa < f0, "{fa} {f0}");
    assert_ne!(a, base);
    assert_eq!(a, run(&pcm, 2, Some(keep(17, 8, 2, true, true)), true).0);
    let (_, hb, _) = run(&pcm, 2, Some(keep(17, 8, 0, false, true)), true);
    assert_eq!(hb[0], 0);
    assert!(decode_stream(&a).pcm.len() > 100_000);
}
