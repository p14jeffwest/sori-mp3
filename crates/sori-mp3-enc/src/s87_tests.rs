//! S-87 (design 14 §2.4.5, C78): the C70 attack-granule guard — engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::bandwidth::Hf21Guard;
use crate::e04_tests::Rng;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode, RateMode};

/// Stereo 44.1 kHz: noise with a bright high band and loud clicks every 0.1 s (SHORT granules).
fn sig(secs: usize, seed: u64) -> Vec<f32> {
    let fs = 44_100;
    let mut rng = Rng(seed);
    let (mut lp, mut prev) = (0.0f32, 0.0f32);
    let mut out = Vec::with_capacity(2 * fs * secs);
    for t in 0..fs * secs {
        let n = rng.gauss();
        lp = 0.97 * lp + 0.03 * n;
        let hp = n - prev;
        prev = n;
        let click = if t % 4410 < 40 {
            0.8 * rng.gauss()
        } else {
            0.0
        };
        let v = 0.2 * lp + 0.08 * hp + click;
        out.push(v);
        out.push(0.7 * v + 0.02 * rng.gauss());
    }
    out
}

/// `(bytes, C70 pulls, C78 skips)`; `hf21` = C70 pull cap (`None` off), `hold` the S-82 hold.
fn enc(
    c: EncoderConfig,
    hf21: Option<u8>,
    hold: Option<u8>,
    att: Option<u8>,
    pcm: &[f32],
) -> (Vec<u8>, u64, u64) {
    let mut c = c;
    c.info_tag = InfoTagMode::None;
    c.overrides.no_hf21 = true;
    let mut e = Encoder::new(c).unwrap();
    if let Some(l) = hf21 {
        e.set_hf21(12, false, l).unwrap();
    }
    if let Some(h) = hold {
        e.set_hf21_guard(Hf21Guard::new(h, None, None, false, false, false).unwrap())
            .unwrap();
    }
    if let Some(k) = att {
        e.set_hf21_attack(k).unwrap();
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    let st = e.stats();
    (out, st.hf21_pulls, st.hf21_att_skips)
}

/// Ranges; refused after a push and at LSF; without C70 the window changes nothing.
#[test]
fn s87_ranges_and_identity_without_c70() {
    let pcm = sig(2, 0x8701);
    let cbr = EncoderConfig::cbr(44_100, 2, 320);
    let mut e = Encoder::new(cbr).unwrap();
    assert!(matches!(
        e.set_hf21_attack(9),
        Err(EncodeError::Unsupported(Feature::BandFloor))
    ));
    assert!(e.set_hf21_attack(8).is_ok());
    e.push(&pcm[..2304]).unwrap();
    assert!(e.set_hf21_attack(2).is_err());
    let mut lsf = Encoder::new(EncoderConfig::cbr(24_000, 2, 64)).unwrap();
    assert!(lsf.set_hf21_attack(2).is_err());
    let (a, _, sa) = enc(cbr, None, None, None, &pcm);
    let (b, _, sb) = enc(cbr, None, None, Some(4), &pcm);
    assert_eq!(a, b);
    assert_eq!((sa, sb), (0, 0));
}

/// With C70 on: the window skips granules around the clicks' SHORT blocks and changes the
/// bytes; a wider window skips more; the frame sizes stay CBR; deterministic. With the S-82
/// hold the pulls only fall (the hold already stops them after a SHORT).
#[test]
fn s87_window_skips_attack_granules() {
    let pcm = sig(2, 0x8702);
    let mut cbr = EncoderConfig::cbr(44_100, 2, 320);
    // Task E-97: the knobs on the default before `s40` (as measured).
    cbr.overrides.no_c320_s40 = true;
    let (g, pg, _) = enc(cbr, Some(4), Some(2), None, &pcm);
    let (a2, p2, s2) = enc(cbr, Some(4), Some(2), Some(2), &pcm);
    let (a8, p8, s8) = enc(cbr, Some(4), Some(2), Some(8), &pcm);
    assert!(s2 > 0 && s8 > s2, "{s2} {s8}");
    assert!(p2 <= pg && p8 <= p2, "{pg} {p2} {p8}");
    assert_ne!(g, a2);
    assert_eq!(g.len(), a2.len());
    assert_eq!(a2, enc(cbr, Some(4), Some(2), Some(2), &pcm).0);
    assert_ne!(a2, a8);
    // ABR takes it too.
    let mut abr = cbr;
    abr.mode = RateMode::Abr { kbps: 256 };
    let (_, _, sa) = enc(abr, Some(4), None, Some(2), &pcm);
    assert!(sa > 0);
}

/// C79: the attack cut changes the bytes only through SHORT·START/STOP granules — a signal
/// without attacks keeps its bytes; with clicks they change at the same frame size. Refused
/// after a push, at LSF and for a rate without a table row.
#[test]
fn s87_attack_cut() {
    let run = |pcm: &[f32], hz: Option<u32>| {
        let mut c = EncoderConfig::cbr(44_100, 2, 320);
        c.info_tag = InfoTagMode::None;
        let mut e = Encoder::new(c).unwrap();
        if let Some(hz) = hz {
            e.set_attack_cut(hz).unwrap();
        }
        let mut out = Vec::new();
        e.push(pcm).unwrap();
        e.flush().unwrap();
        e.drain_into(&mut out);
        out
    };
    let clicks = sig(2, 0x8703);
    let a = run(&clicks, None);
    let b = run(&clicks, Some(16_000));
    assert_ne!(a, b);
    assert_eq!(a.len(), b.len());
    // A slowly faded-in tone pair (no attack): no SHORT granules, the same bytes.
    let calm: Vec<f32> = (0..44_100 * 2)
        .flat_map(|t| {
            let x = t as f32 / 44_100.0;
            let v = 0.2 * (x / 0.8).min(1.0) * (core::f32::consts::TAU * 440.0 * x).sin();
            [v, 0.9 * v]
        })
        .collect();
    assert_eq!(run(&calm, None), run(&calm, Some(16_000)));
    let mut e = Encoder::new(EncoderConfig::cbr(44_100, 2, 320)).unwrap();
    e.push(&clicks[..2304]).unwrap();
    assert!(e.set_attack_cut(16_000).is_err());
    let mut lsf = Encoder::new(EncoderConfig::cbr(24_000, 2, 64)).unwrap();
    assert!(lsf.set_attack_cut(10_000).is_err());
}
