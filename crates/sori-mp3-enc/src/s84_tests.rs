//! S-84 (design 09 §6.10.4, C76): the attack granules' own quantisation shaping —
//! engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use sori_mp3_dec::decode::decode_stream;

use crate::e04_tests::Rng;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode, RateMode};

/// Stereo 44.1 kHz: a quiet 300 Hz tone with loud noise bursts every 0.25 s (`clicks`).
fn sig(secs: usize, seed: u64, clicks: bool) -> Vec<f32> {
    let fs = 44_100.0f32;
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for t in 0..44_100 * secs {
        let x = t as f32 / fs;
        let burst = if clicks && t % 11_025 < 300 {
            0.7 * rng.gauss() * (1.0 - (t % 11_025) as f32 / 300.0)
        } else {
            0.0
        };
        let v = 0.05 * (core::f32::consts::TAU * 300.0 * x).sin() + burst;
        out.push(v);
        out.push(0.8 * v);
    }
    out
}

fn run(pcm: &[f32], mode: RateMode, shape: Option<(Option<u8>, Option<u8>)>) -> Vec<u8> {
    let mut c = EncoderConfig::cbr(44_100, 2, 192);
    c.mode = mode;
    c.info_tag = InfoTagMode::None;
    let mut e = Encoder::new(c).unwrap();
    if let Some((s, t)) = shape {
        e.set_attack_shape(s, t).unwrap();
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    out
}

/// Ranges and refusals; `(None, None)` keeps the bytes.
#[test]
fn s84_ranges_and_identity() {
    let mut e = Encoder::new(EncoderConfig::cbr(44_100, 2, 192)).unwrap();
    assert!(matches!(
        e.set_attack_shape(Some(9), None),
        Err(EncodeError::Unsupported(Feature::QuantShapeCombo))
    ));
    assert!(e.set_attack_shape(None, Some(9)).is_err());
    assert!(e.set_attack_shape(Some(0), Some(8)).is_ok());
    let pcm = sig(2, 0x8401, true);
    let mut p = Encoder::new(EncoderConfig::cbr(44_100, 2, 192)).unwrap();
    p.push(&pcm[..2304]).unwrap();
    assert!(p.set_attack_shape(Some(0), None).is_err());
    let mut lsf = Encoder::new(EncoderConfig::cbr(24_000, 2, 64)).unwrap();
    assert!(lsf.set_attack_shape(Some(0), None).is_err());
    let cbr = RateMode::Cbr { kbps: 192 };
    assert_eq!(run(&pcm, cbr, None), run(&pcm, cbr, Some((None, None))));
}

/// With attacks: SHORT α 0 (CBR) and α ¾ (VBR) change the bytes, decode, deterministic.
#[test]
fn s84_shapes_act() {
    let pcm = sig(3, 0x8403, true);
    for (mode, k) in [
        (RateMode::Cbr { kbps: 192 }, 0u8),
        (RateMode::Vbr { quality: 2 }, 6),
    ] {
        let base = run(&pcm, mode, None);
        let s = run(&pcm, mode, Some((Some(k), None)));
        assert_ne!(base, s, "{mode:?}");
        assert_eq!(s, run(&pcm, mode, Some((Some(k), None))));
        assert!(decode_stream(&s).pcm.len() > 100_000);
    }
}
