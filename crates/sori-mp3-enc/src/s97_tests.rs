//! S-97 (design 14 §2.4.14, C97·C98): the CBR 320 decision granule draw and S → M —
//! engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode, RateMode};

/// Stereo 44.1 kHz: a quiet bed, a loud wide-band burst every 0.3 s and a decaying tail, the
/// two channels partly different (M/S frames with an S side).
fn bursts(secs: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    let mut env = 0.0f32;
    for n in 0..44_100 * secs {
        if n % 13_230 == 0 {
            env = 0.9;
        }
        env *= 0.9995;
        let c = env * rng.gauss();
        let t = n as f32 / 44_100.0;
        let tone = 0.05 * (2.0 * core::f32::consts::PI * 440.0 * t).sin();
        out.push(tone + c + 0.002 * rng.gauss());
        out.push(0.8 * tone + 0.6 * c + 0.002 * rng.gauss());
    }
    out
}

fn cbr320() -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, 320);
    c.info_tag = InfoTagMode::None;
    c
}

fn run(
    c: EncoderConfig,
    pcm: &[f32],
    f: impl FnOnce(&mut Encoder),
) -> (Vec<u8>, [u64; 7], [u64; 3]) {
    let mut e = Encoder::new(c).unwrap();
    f(&mut e);
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    (out, e.s97_stats(), e.s98_stats())
}

/// Ranges and refusals.
#[test]
fn s97_ranges() {
    let mut e = Encoder::new(cbr320()).unwrap();
    for (d, r, f, c) in [
        (0, 8, 0, 8),
        (23, 8, 0, 8),
        (3, 0, 0, 8),
        (3, 9, 0, 8),
        (3, 8, 9, 8),
        (3, 8, 0, 0),
        (3, 8, 0, 33),
    ] {
        assert!(matches!(
            e.set_decision_draw(d, r, f, c),
            Err(EncodeError::Unsupported(Feature::ShortDrawRule))
        ));
    }
    assert!(e.set_decision_draw(3, 8, 0, 8).is_ok());
    assert!(matches!(
        e.set_s_to_m21(41, 4),
        Err(EncodeError::Unsupported(Feature::BandFloor))
    ));
    assert!(e.set_s_to_m21(12, 0).is_err() && e.set_s_to_m21(12, 9).is_err());
    assert!(e.set_s_to_m21(12, 4).is_ok());
    let mut v = EncoderConfig::cbr(44_100, 2, 128);
    v.mode = RateMode::Vbr { quality: 2 };
    let mut ve = Encoder::new(v).unwrap();
    assert!(ve.set_decision_draw(3, 8, 0, 8).is_err());
}

/// C97 grants extras only from the water (same CBR length), records them, and changes the
/// bytes of a stream with bursts; a frame never takes more than `8·(q + S)`.
#[test]
fn s97_decision_draw() {
    let pcm = bursts(3, 0x9701);
    let (a, _, _) = run(cbr320(), &pcm, |_| {});
    let (b, s, _) = run(cbr320(), &pcm, |e| e.set_decision_draw(1, 8, 0, 8).unwrap());
    assert_eq!(a.len(), b.len());
    assert_ne!(a, b);
    assert!(s[0] > 0 && s[1] > 0 && s[2] >= s[3], "{s:?}");
    assert_eq!(s[1], s[4] + s[5] + s[6]);
    // A floor of 8/10·Q_max leaves less water, so no more redone units than a floor of 0.
    let (_, s8, _) = run(cbr320(), &pcm, |e| e.set_decision_draw(1, 8, 8, 8).unwrap());
    assert!(s8[1] <= s[1], "{s8:?} {s:?}");
}

/// C98 moves S surplus in long M/S granules (same CBR length); a larger safety `delta`
/// moves no more than a smaller one.
#[test]
fn s97_s_to_m() {
    let pcm = bursts(3, 0x9702);
    let (a, _, _) = run(cbr320(), &pcm, |_| {});
    let (b, _, s4) = run(cbr320(), &pcm, |e| e.set_s_to_m21(4, 8).unwrap());
    let (_, _, s16) = run(cbr320(), &pcm, |e| e.set_s_to_m21(16, 8).unwrap());
    assert_eq!(a.len(), b.len());
    assert!(s4[0] > 0 && s4[1] > 0, "{s4:?}");
    assert_ne!(a, b);
    assert!(s16[2] <= s4[2], "{s16:?} {s4:?}");
}
