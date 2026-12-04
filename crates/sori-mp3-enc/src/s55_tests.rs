//! S-55 (design 09 §6.13, C39·C40): the gain–scalefactor shift and the
//! energy-matched rounding of the high bands — engineering-sample tests.

#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]

extern crate std;

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::e07a_tests::{cfg, decode, run};
use crate::{EncodeError, Encoder, EncoderConfig, Feature, Overrides};

/// A low tone, a mid noise band and a quiet broadband floor, the same in both channels.
fn music(n: usize, fs: u32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * n);
    let mut lp = 0.0f32;
    for t in 0..n {
        let ph = 2.0 * core::f32::consts::PI * 330.0 * t as f32 / fs as f32;
        let w = rng.gauss();
        lp = 0.7 * lp + 0.3 * w;
        let v = 0.25 * ph.sin() + 0.05 * lp + 0.004 * rng.gauss();
        out.push(v);
        out.push(v);
    }
    out
}

fn c128(f: impl Fn(&mut Overrides)) -> EncoderConfig {
    cfg(44_100, 2, 128, |o: &mut Overrides| f(o))
}

/// Off is today's bytes; Δ = 1 equals Δ = 0 and Δ = 3 equals Δ = 2 (same `k = ⌊Δ/g⌋` at
/// `g ∈ {2, 4}` — the search settles the gain); Δ = 2 changes the bytes, decodes and is
/// deterministic.
#[test]
fn s55_gg_shift() {
    let fs = 44_100;
    let pcm = music(fs as usize * 2, fs, 0x5501);
    assert_eq!(Overrides::default().gg_shift, 0);
    assert_eq!(Overrides::default().energy_match, 0);
    let def = run(c128(|_| {}), &pcm, None).0;
    let at = |d: u8| run(c128(|o| o.gg_shift = d), &pcm, None).0;
    assert_eq!(at(0), def);
    let d2 = at(2);
    assert_ne!(d2, def);
    assert_eq!(at(3), d2);
    assert_eq!(at(2), d2, "deterministic");
    let _ = decode(&d2);
    let _ = decode(&at(4));
}

/// The energy match proposes lines and the bit guard keeps a prefix; θ 1 dB proposes no more
/// than θ ½ dB; the bytes change, decode and are deterministic.
#[test]
fn s55_energy_match() {
    let fs = 44_100;
    let pcm = music(fs as usize * 2, fs, 0x5502);
    let def = run(c128(|_| {}), &pcm, None).0;
    let at = |t: u8| {
        let (mp3, mut e) = run(c128(|o| o.energy_match = t), &pcm, None);
        let c = e.coder_mut().energy_match;
        (mp3, c.0, c.1)
    };
    let (a, prop5, kept5) = at(5);
    let (b, prop10, kept10) = at(10);
    assert!(
        prop5 > 0 && kept5 > 0 && kept5 <= prop5,
        "θ ½: {kept5} of {prop5}"
    );
    assert!(
        prop10 <= prop5 && kept10 <= prop10,
        "θ 1: {kept10} of {prop10}"
    );
    assert_ne!(a, def);
    assert_eq!(a, at(5).0, "deterministic");
    let _ = decode(&a);
    let _ = decode(&b);
}

/// Ranges: Δ ≤ 6, θ ∈ {0, 5, 10}, MPEG-1 only.
#[test]
fn s55_ranges() {
    for d in [7u8, 10, 255] {
        let r = Encoder::new(c128(|o| o.gg_shift = d));
        assert!(
            matches!(r, Err(EncodeError::Unsupported(Feature::BandFloor))),
            "Δ {d}"
        );
    }
    for t in [1u8, 7, 20] {
        let r = Encoder::new(c128(|o| o.energy_match = t));
        assert!(
            matches!(r, Err(EncodeError::Unsupported(Feature::BandFloor))),
            "θ {t}"
        );
    }
    for d in 0..=6u8 {
        for t in [0u8, 5, 10] {
            assert!(Encoder::new(c128(|o| {
                o.gg_shift = d;
                o.energy_match = t;
            }))
            .is_ok());
        }
    }
    let lsf = cfg(22_050, 2, 64, |o: &mut Overrides| o.gg_shift = 2);
    assert!(matches!(
        Encoder::new(lsf),
        Err(EncodeError::Unsupported(Feature::BandFloor))
    ));
}
