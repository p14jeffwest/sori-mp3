//! S-105 (design 14 §2.4.22): C98's speed path (the same bytes) and C107 the L/R-noise guard —
//! engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode};

/// Stereo 44.1 kHz: a tone pair with a wide noisy side and a little air (M/S granules).
fn wide(secs: usize, side: f32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for n in 0..44_100 * secs {
        let t = n as f32 / 44_100.0;
        let m = 0.2 * (2.0 * core::f32::consts::PI * 440.0 * t).sin() + 0.02 * rng.gauss();
        let s = side * rng.gauss();
        out.push(m + s);
        out.push(m - s);
    }
    out
}

fn cbr320() -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, 320);
    c.info_tag = InfoTagMode::None;
    // Task E-96: these knobs are measured against the default before the QC bundle.
    c.overrides.no_c320_qc = true;
    c
}

fn run(pcm: &[f32], f: impl FnOnce(&mut Encoder)) -> (Vec<u8>, u64, Vec<[u32; 10]>) {
    let mut e = Encoder::new(cbr320()).unwrap();
    f(&mut e);
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    let rows = e.c98_census().map(<[_]>::to_vec).unwrap_or_default();
    (out, e.c98_held(), rows)
}

#[test]
fn s105_ranges() {
    let mut e = Encoder::new(cbr320()).unwrap();
    assert!(matches!(
        e.set_c98_guard(0),
        Err(EncodeError::Unsupported(Feature::BandFloor))
    ));
    assert!(e.set_c98_guard(41).is_err() && e.set_c98_guard(5).is_ok());
    assert!(e.set_c98_reuse(true).is_ok() && e.set_c98_census().is_ok());
}

/// ①: the speed path (and the census, and C107's kept M preparation with a guard that never
/// holds) give C98's bytes.
#[test]
fn s105_reuse_same_bytes() {
    for side in [0.002, 0.05] {
        let pcm = wide(2, side, 7);
        let (a, _, _) = run(&pcm, |e| e.set_s_to_m21(8, 4).unwrap());
        let (b, _, _) = run(&pcm, |e| {
            e.set_s_to_m21(8, 4).unwrap();
            e.set_c98_reuse(true).unwrap();
        });
        let (c, _, rows) = run(&pcm, |e| {
            e.set_s_to_m21(8, 4).unwrap();
            e.set_c98_reuse(true).unwrap();
            e.set_c98_census().unwrap();
        });
        assert_eq!(a, b);
        assert_eq!(a, c);
        assert!(
            rows.iter().any(|r| r[1] == 0 && r[6] > 0),
            "C98 moved somewhere"
        );
    }
}

/// ②: C107 holds the move where S costs as much as M at its own mask level (a dense wide side),
/// and the held granules are those whose census need ratio is at least `k/8`.
#[test]
fn s105_guard_holds_dense_side() {
    let pcm = wide(2, 0.08, 11);
    let (base, _, rows) = run(&pcm, |e| {
        e.set_s_to_m21(8, 4).unwrap();
        e.set_c98_reuse(true).unwrap();
        e.set_c98_census().unwrap();
    });
    let dense = rows
        .iter()
        .filter(|r| r[1] == 0 && r[6] > 0 && r[9] > 0 && 8 * u64::from(r[5]) >= 4 * u64::from(r[9]))
        .count();
    let (g, held, _) = run(&pcm, |e| {
        e.set_s_to_m21(8, 4).unwrap();
        e.set_c98_reuse(true).unwrap();
        e.set_c98_guard(4).unwrap();
    });
    assert!(dense > 0 && held > 0, "dense {dense} held {held}");
    assert_ne!(base, g);
    // A thin side: S is cheap next to M, nothing is held.
    let pcm = wide(2, 0.0005, 11);
    let (_, held, _) = run(&pcm, |e| {
        e.set_s_to_m21(8, 4).unwrap();
        e.set_c98_guard(8).unwrap();
    });
    assert_eq!(held, 0);
}
