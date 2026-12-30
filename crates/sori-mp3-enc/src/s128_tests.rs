//! S-128 (design 10 §4.9.1): the C112 per-frame record — tests.

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::{Encoder, EncoderConfig, InfoTagMode};

/// Steady tone with a loud noise burst every half second.
fn bursts(secs: usize) -> Vec<f32> {
    let mut rng = Rng(9);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for n in 0..44_100 * secs {
        #[allow(clippy::cast_precision_loss)]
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

fn run(census: bool) -> (Vec<u8>, Vec<[u32; 5]>, [u64; 4]) {
    let mut c = EncoderConfig::cbr(44_100, 2, 320);
    c.info_tag = InfoTagMode::None;
    let mut e = Encoder::new(c).unwrap();
    e.set_need_draw(crate::lab::S108Need {
        usual: 0,
        cap: 3200,
        keep: 64,
        refill: 400,
        repay: 16,
        rise: Some(crate::lab::RiseTable {
            edges: [15, 20, 30],
            bits: [800, 800, 800],
        }),
    })
    .unwrap();
    if census {
        e.set_reservoir_census().unwrap();
    }
    let mut out = Vec::new();
    e.push(&bursts(3)).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    (out, e.take_rise_draws(), e.need_draw_stats())
}

/// The record is measurement only (same bytes), one row per frame, and its drawn/repaid sums
/// equal the C112 counters; a draw never exceeds what was asked.
#[test]
fn s128_rise_draw_record() {
    let (plain, none, _) = run(false);
    let (with, rows, stats) = run(true);
    assert!(none.is_empty());
    assert_eq!(plain, with);
    assert!(!rows.is_empty());
    let drawn: u64 = rows.iter().map(|r| u64::from(r[1])).sum();
    let repaid: u64 = rows.iter().map(|r| u64::from(r[2])).sum();
    assert!(drawn > 0, "no draw");
    assert_eq!((drawn, repaid), (stats[1], stats[3]));
    assert!(rows.iter().all(|r| r[1] <= r[0] && r[4] <= 1));
}
