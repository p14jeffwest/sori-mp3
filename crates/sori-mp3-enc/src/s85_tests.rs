//! S-85 (design 11 §2.6.12, C77): the block decision's (b2) gate — the lone-attack pass and
//! the lower thresholds — engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::attack::AttackInfo;
use crate::blocks::{pre_gate_low_of_db, Gates, GreedyDecider};
use crate::e04_tests::Rng;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode};

/// A clear attack whose (b2) ratio is `post/pre` (`pre` 1).
fn attack(post: f32) -> AttackInfo {
    AttackInfo {
        onset: Some(9),
        r: 1000.0,
        phi: 1000.0,
        anchor: 9,
        gate_post: post,
        gate_pre: 1.0,
        ..AttackInfo::NONE
    }
}

fn att(d: &mut GreedyDecider, a: AttackInfo) -> bool {
    d.gated(&[a, AttackInfo::NONE], [0.0, 0.0])[0].att
}

/// The lone pass: a gated-out attack passes after more than `k` attack-free granules, not
/// inside a run; a passing attack resets the count; thresholds 3–20 dB.
#[test]
fn s85_lone_rule() {
    let gates = Gates {
        pre_gate: pre_gate_low_of_db(15),
        pre_gate_lone: Some(2),
        ..Gates::DEFAULT
    };
    let mut d = GreedyDecider::with(2, gates);
    let busy = attack(10.0); // 10 dB < 15 dB
    assert!(att(&mut d, busy), "first: no attack before");
    assert!(!att(&mut d, busy), "1 granule after an attack");
    assert!(!att(&mut d, AttackInfo::NONE));
    assert!(!att(&mut d, AttackInfo::NONE));
    assert!(att(&mut d, busy), "3 attack-free granules > 2");
    assert!(
        att(&mut d, attack(100.0)),
        "the (b2) ratio itself still passes"
    );
    assert!(!att(&mut d, busy));
    let mut plain = GreedyDecider::with(
        2,
        Gates {
            pre_gate_lone: None,
            ..gates
        },
    );
    assert!(!att(&mut plain, busy));
    for (db, v) in [
        (3u8, 1.995_262_3f32),
        (6, 3.981_071_7),
        (9, 7.943_282),
        (12, 15.848_932),
    ] {
        assert!((pre_gate_low_of_db(db).unwrap() - v).abs() < 1e-5);
    }
    assert!(pre_gate_low_of_db(15).is_some() && pre_gate_low_of_db(20).is_some());
    assert!(pre_gate_low_of_db(7).is_none());
}

fn sig(secs: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for t in 0..44_100 * secs {
        let x = t as f32 / 44_100.0;
        let tap = if t % 9_000 < 200 {
            0.6 * rng.gauss()
        } else {
            0.0
        };
        let v = 0.2 * (core::f32::consts::TAU * 660.0 * x).sin() + 0.02 * rng.gauss() + tap;
        out.push(v);
        out.push(0.9 * v);
    }
    out
}

fn run(pcm: &[f32], g: Option<(Option<u8>, Option<u8>)>) -> Vec<u8> {
    let mut c = EncoderConfig::cbr(44_100, 2, 320);
    c.info_tag = InfoTagMode::None;
    let mut e = Encoder::new(c).unwrap();
    if let Some((db, lone)) = g {
        e.set_pre_gate(db, lone).unwrap();
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    out
}

/// Ranges and refusals; 15 dB and no lone pass keeps the bytes; the knobs act; deterministic.
#[test]
fn s85_setter() {
    let mut e = Encoder::new(EncoderConfig::cbr(44_100, 2, 320)).unwrap();
    for (db, lone) in [(Some(7), None), (None, Some(0)), (None, Some(9))] {
        assert!(matches!(
            e.set_pre_gate(db, lone),
            Err(EncodeError::Unsupported(Feature::AttackGateRange))
        ));
    }
    let pcm = sig(3, 0x8501);
    let mut p = Encoder::new(EncoderConfig::cbr(44_100, 2, 320)).unwrap();
    p.push(&pcm[..2304]).unwrap();
    assert!(p.set_pre_gate(None, Some(2)).is_err());
    let mut lsf = Encoder::new(EncoderConfig::cbr(24_000, 2, 64)).unwrap();
    assert!(lsf.set_pre_gate(None, Some(2)).is_err());
    let base = run(&pcm, None);
    assert_eq!(base, run(&pcm, Some((Some(15), None))));
    let lone = run(&pcm, Some((None, Some(2))));
    let low = run(&pcm, Some((Some(3), None)));
    assert!(
        lone != base || low != base,
        "the gate knobs act on a busy-floor tap signal"
    );
    assert_eq!(lone, run(&pcm, Some((None, Some(2)))));
}
