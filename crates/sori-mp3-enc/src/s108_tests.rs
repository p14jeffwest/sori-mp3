//! S-108 (design 10 §4.9): the reservoir census and policy — engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::{Encoder, EncoderConfig, InfoTagMode};

fn noise(secs: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    (0..2 * 44_100 * secs).map(|_| 0.1 * rng.gauss()).collect()
}

#[test]
fn s108_census_rows() {
    let mut c = EncoderConfig::cbr(44_100, 2, 192);
    c.info_tag = InfoTagMode::None;
    let pcm = noise(1, 3);
    let mut plain = Encoder::new(c).unwrap();
    let mut a = Vec::new();
    plain.push(&pcm).unwrap();
    plain.flush().unwrap();
    plain.drain_into(&mut a);
    let mut e = Encoder::new(c).unwrap();
    e.set_reservoir_census().unwrap();
    let mut b = Vec::new();
    e.push(&pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut b);
    assert_eq!(a, b);
    let rows = e.reservoir_census().unwrap();
    assert!(rows.len() > 30, "{}", rows.len());
    assert!(rows.iter().all(|r| r[3] + r[4] > 0 && r[7] > 0));
}

/// Steady tones with a burst of loud noise every half second (a dense need now and then).
fn bursts(secs: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for n in 0..44_100 * secs {
        let t = n as f32 / 44_100.0;
        let tone = 0.05 * (2.0 * core::f32::consts::PI * 330.0 * t).sin();
        let b = if n % 22_050 < 2_000 {
            0.4 * rng.gauss()
        } else {
            0.0
        };
        out.push(tone + b);
        out.push(tone - b);
    }
    out
}

fn run_need(pcm: &[f32], n: Option<crate::lab::S108Need>) -> (Vec<u8>, [u64; 4]) {
    let mut c = EncoderConfig::cbr(44_100, 2, 192);
    c.info_tag = InfoTagMode::None;
    let mut e = Encoder::new(c).unwrap();
    if let Some(n) = n {
        e.set_need_draw(n).unwrap();
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    (out, e.need_draw_stats())
}

/// C111 draws for dense units within its cap and changes the stream (CBR: the same frames);
/// without an allowance and a refill level it changes nothing.
#[test]
fn s108_need_draw() {
    let pcm = bursts(3, 9);
    let need = crate::lab::S108Need {
        usual: 200,
        cap: 2400,
        keep: 32,
        refill: 256,
        repay: 32,
        rise: None,
    };
    let (base, zero) = run_need(&pcm, None);
    let (drawn, st) = run_need(&pcm, Some(need));
    assert_eq!(zero, [0; 4]);
    assert!(st[0] > 0 && st[1] > 0, "{st:?}");
    assert!(st[1] <= st[0] * u64::from(need.cap));
    assert_ne!(base, drawn);
    assert_eq!(drawn.len(), base.len(), "CBR: the same frames");
    let off = crate::lab::S108Need {
        cap: 0,
        refill: 0,
        ..need
    };
    let (same, st) = run_need(&pcm, Some(off));
    assert_eq!((st[0], st[2]), (0, 0), "no allowance, no repayment");
    assert_eq!(base, same);
}
