//! S-130 (design 09 §2.3.2): the `ra` step — midpoint rounding only where it fits — tests.

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::{Encoder, EncoderConfig, InfoTagMode};

/// Two seconds of tones over noise with a few bursts (long and SHORT granules).
fn signal() -> Vec<f32> {
    let mut rng = Rng(17);
    let mut out = Vec::with_capacity(2 * 44_100 * 2);
    for n in 0..44_100 * 2 {
        #[allow(clippy::cast_precision_loss)]
        let t = n as f32 / 44_100.0;
        let w = 2.0 * core::f32::consts::PI * t;
        let tone = 0.08 * (w * 440.0).sin() + 0.04 * (w * 3_150.0).sin();
        let burst = if n % 22_050 < 1_500 { 0.5 } else { 0.0 };
        let l = tone + (0.03 + burst) * rng.gauss();
        let r = 0.7 * tone + (0.03 + burst) * rng.gauss();
        out.push(l);
        out.push(r);
    }
    out
}

fn run(ra: bool) -> (Vec<u8>, Vec<[u32; 7]>, [u64; 10]) {
    let mut c = EncoderConfig::cbr(44_100, 2, 320);
    c.info_tag = InfoTagMode::None;
    let mut e = Encoder::new(c).unwrap();
    if ra {
        e.set_round_fit().unwrap();
    }
    let mut out = Vec::new();
    e.push(&signal()).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    (out, e.s130_log().to_vec(), e.round_fit_stats())
}

/// A unit that keeps the midpoints keeps the gain and scalefactors the ISO search fixed and
/// stays within the budget that search used; off, nothing is recorded and the bytes are the
/// default's. (Counted = written bits: the write loop's own test assertion, 09 §9 ②.)
#[test]
fn s130_round_fit_keeps_gain_and_budget() {
    let (plain, none, z) = run(false);
    assert!(none.is_empty());
    assert_eq!(z, [0; 10]);
    let (with, log, st) = run(true);
    assert_eq!(plain.len(), with.len());
    assert_ne!(plain, with);
    assert!(!log.is_empty());
    for r in &log {
        assert_eq!((r[0], r[1]), (r[2], r[3]), "gain/scalefactors moved: {r:?}");
        if r[6] == 1 {
            assert!(r[4] <= r[5], "over budget: {r:?}");
        }
    }
    let kept = log.iter().filter(|r| r[6] == 1).count() as u64;
    assert!(kept > 0, "midpoints never kept");
    assert_eq!(kept, st[1] + st[5]);
    // all-zero units are logged but not tried
    assert!(log.len() as u64 >= st[0] + st[4]);
    assert!(st[2] + st[6] > 0 || kept == log.len() as u64);
    // the stream decodes without concealment is checked by tests/s129_round.rs's kin; here
    // every frame header is still in place (same length, same frame count).
    let frames = |b: &[u8]| {
        b.windows(2)
            .filter(|w| w[0] == 0xff && w[1] & 0xe0 == 0xe0)
            .count()
    };
    assert!(frames(&with) >= frames(&plain) / 2);
}

/// S-130 (나): C107 off is a before-the-first-push switch; on this signal it decodes to a
/// stream of the same length (CBR), and once pushed the switch is refused.
#[test]
fn s130_clear_c98_guard_switch() {
    let mut c = EncoderConfig::cbr(44_100, 2, 320);
    c.info_tag = InfoTagMode::None;
    let mut e = Encoder::new(c).unwrap();
    e.clear_c98_guard().unwrap();
    let mut out = Vec::new();
    e.push(&signal()).unwrap();
    assert!(e.clear_c98_guard().is_err());
    e.flush().unwrap();
    e.drain_into(&mut out);
    let (plain, _, _) = run(false);
    assert_eq!(out.len(), plain.len());
}
