//! S-54 (design 14 §3.2.3, C38): the 'band off' floor of the high M bands — engineering-sample
//! tests.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::similar_names,
    clippy::unnecessary_wraps
)]

extern crate std;

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::e07a_tests::{cfg, decode, run};
use crate::{BandFloor, EncodeError, Encoder, EncoderConfig, Feature, Overrides};

/// A loud low tone with a quiet broadband floor (the floor's high bands sit under the mask),
/// the same in both channels (M/S frames, S silent).
fn tone_and_floor(n: usize, fs: u32, floor: f32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * n);
    for t in 0..n {
        let ph = 2.0 * core::f32::consts::PI * 440.0 * t as f32 / fs as f32;
        let v = 0.3 * libm_sin(ph) + floor * rng.gauss();
        out.push(v);
        out.push(v);
    }
    out
}

fn libm_sin(x: f32) -> f32 {
    x.sin()
}

fn c128(f: Option<BandFloor>) -> EncoderConfig {
    cfg(44_100, 2, 128, |o: &mut Overrides| o.band_floor = f)
}

const fn bf(theta_half: bool, delta_db: u8, scale: bool) -> Option<BandFloor> {
    Some(BandFloor {
        theta_half,
        delta_db,
        scale,
    })
}

/// Off (`None`, the default) is today's bytes.
#[test]
fn s54_off_is_default() {
    let fs = 44_100;
    let pcm = tone_and_floor(fs as usize * 2, fs, 0.002, 0x5401);
    assert_eq!(Overrides::default().band_floor, None);
    assert_eq!(
        run(c128(None), &pcm, None).0,
        run(cfg(44_100, 2, 128, |_| {}), &pcm, None).0
    );
}

/// On the quiet floor: candidates appear; with the `scale` reach bands are kept (more than
/// without it), the granules switch to `scalefac_scale = 1`, the bytes change, decode and are
/// deterministic; Δ 30 takes at least the candidates of Δ 20.
#[test]
fn s54_floor_keeps_bands() {
    let fs = 44_100;
    let pcm = tone_and_floor(fs as usize * 3, fs, 0.002, 0x5402);
    let def = run(c128(None), &pcm, None).0;
    let count = |f| {
        let (mp3, mut e) = run(c128(f), &pcm, None);
        let c = e.coder_mut().band_floor;
        (mp3, c.2, c.3, c.4)
    };
    let (a, kept_sf, cand20, _) = count(bf(false, 20, false));
    let (b, kept_sc, cand20s, scaled) = count(bf(false, 20, true));
    assert!(cand20 > 0 && cand20s > 0, "candidates {cand20} / {cand20s}");
    assert!(
        kept_sc > kept_sf && scaled > 0,
        "kept {kept_sf} → {kept_sc}, scaled {scaled}"
    );
    assert_ne!(b, def);
    assert_eq!(b, count(bf(false, 20, true)).0, "deterministic");
    let _ = decode(&b);
    let _ = decode(&a);
    let (_, _, cand30, _) = count(bf(false, 30, true));
    assert!(cand30 >= cand20s, "Δ 30 {cand30} vs Δ 20 {cand20s}");
    let (h, _, _, _) = count(bf(true, 20, true));
    let _ = decode(&h);
}

/// Δ only 20 / 30, MPEG-1 only.
#[test]
fn s54_ranges() {
    for d in [0u8, 10, 25, 40] {
        let r = Encoder::new(c128(bf(false, d, false)));
        assert!(
            matches!(r, Err(EncodeError::Unsupported(Feature::BandFloor))),
            "Δ {d}"
        );
    }
    for d in [20u8, 30] {
        for (t, s) in [(false, false), (true, false), (false, true), (true, true)] {
            assert!(Encoder::new(c128(bf(t, d, s))).is_ok());
        }
    }
    let lsf = cfg(22_050, 2, 64, |o: &mut Overrides| {
        o.band_floor = bf(false, 20, false);
    });
    assert!(matches!(
        Encoder::new(lsf),
        Err(EncodeError::Unsupported(Feature::BandFloor))
    ));
}
