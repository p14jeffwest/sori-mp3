//! S-107 (design 14 §2.4.24): C110 the per-granule cap of C98 — engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode};

/// Stereo 44.1 kHz: a tone pair with a quiet noisy side and a little air (cheap S, C98 moves).
fn thin(secs: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for n in 0..44_100 * secs {
        let t = n as f32 / 44_100.0;
        let m = 0.2 * (2.0 * core::f32::consts::PI * 440.0 * t).sin() + 0.03 * rng.gauss();
        let s = 0.004 * rng.gauss();
        out.push(m + s);
        out.push(m - s);
    }
    out
}

fn run(pcm: &[f32], f: impl FnOnce(&mut Encoder)) -> (Vec<u8>, u64, Vec<[u32; 10]>) {
    let mut c = EncoderConfig::cbr(44_100, 2, 320);
    c.info_tag = InfoTagMode::None;
    // Task E-96: these knobs are measured against the default before the QC bundle.
    c.overrides.no_c320_qc = true;
    let mut e = Encoder::new(c).unwrap();
    e.set_s_to_m21(8, 4).unwrap();
    e.set_c98_reuse(true).unwrap();
    e.set_c98_census().unwrap();
    f(&mut e);
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    let rows = e.c98_census().map(<[_]>::to_vec).unwrap_or_default();
    (out, e.c98_capped(), rows)
}

#[test]
fn s107_range() {
    let mut e = Encoder::new(EncoderConfig::cbr(44_100, 2, 320)).unwrap();
    assert!(matches!(
        e.set_c98_cap(31),
        Err(EncodeError::Unsupported(Feature::BandFloor))
    ));
    assert!(e.set_c98_cap(4096).is_err() && e.set_c98_cap(256).is_ok());
}

/// A cap above every move changes nothing; a small cap bounds every granule's move and cuts some.
#[test]
fn s107_cap_bounds_moves() {
    let pcm = thin(2, 5);
    let (base, cut0, rows) = run(&pcm, |_| {});
    let most = rows
        .iter()
        .filter(|r| r[1] == 0)
        .map(|r| r[6])
        .max()
        .unwrap();
    assert!(most > 64 && cut0 == 0, "C98 moves here ({most})");
    let (same, cut, _) = run(&pcm, |e| e.set_c98_cap(4095).unwrap());
    assert_eq!(base, same);
    assert_eq!(cut, 0);
    let (capped, cut, rows) = run(&pcm, |e| e.set_c98_cap(64).unwrap());
    assert!(cut > 0, "the cap cut a move");
    assert!(rows.iter().filter(|r| r[1] == 0).all(|r| r[6] <= 64));
    assert_ne!(base, capped);
}
