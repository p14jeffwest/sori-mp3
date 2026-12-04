//! S-61 (design 12 §3.2.3): the S share of an M/S frame — C49 (S2 unit weight) and C50 (the
//! M unit's high-band margin) — engineering-sample tests.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names
)]

extern crate std;

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::e07a_tests::{cfg, decode, run};
use crate::rate::Layout;
use crate::stereo::{depth_weight, MsSplitWeight};
use crate::{EncodeError, Encoder, EncoderConfig, Feature, GainMsSplit, MsStereo, Overrides};

/// A centred vocal-like tone with bright hiss, plus a side signal: a decorrelated noise band
/// (reverb-like) in 1–8 kHz — L = M + S, R = M − S.
fn wide(n: usize, fs: u32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let (mut a, mut b, mut c) = (0.0f32, 0.0f32, 0.0f32);
    let mut out = Vec::with_capacity(2 * n);
    for t in 0..n {
        let ph = 2.0 * core::f32::consts::PI * 220.0 * t as f32 / fs as f32;
        let m = 0.2 * ph.sin() + 0.08 * (2.0 * ph).sin() + 0.04 * (3.0 * ph).sin();
        let w = rng.gauss();
        let hiss = w - a;
        a = w;
        // a crude band-pass: high-pass then low-pass
        let s0 = rng.gauss();
        b = 0.6 * b + 0.4 * (s0 - c);
        c = s0;
        let m = m + 0.01 * hiss;
        let s = 0.05 * b;
        out.push(m + s);
        out.push(m - s);
    }
    out
}

fn at(f: impl Fn(&mut Overrides)) -> EncoderConfig {
    cfg(44_100, 2, 192, |o: &mut Overrides| {
        o.ms_stereo = MsStereo::MsAlways;
        o.gain_ms_split = GainMsSplit::AudibleCapped;
        f(o);
    })
}

/// The depth weight in quarters: a band 3 dB over its mask counts `4 + ⌊2·log₂ 2⌋ = 6` per
/// line, a band far over is capped at `4·d`, a band at or under its mask counts 0.
#[test]
fn s61_depth_weight() {
    let lay = Layout::long(0);
    let n = |b: usize| lay.band(b).len() as u64;
    let e = [2.0f32, 1.0e6, 1.0, 0.5];
    let m = [1.0f32, 1.0, 1.0, 1.0];
    assert_eq!(depth_weight(&lay, &e, &m, 2), 6 * n(0) + 8 * n(1));
    assert_eq!(depth_weight(&lay, &e, &m, 3), 6 * n(0) + 12 * n(1));
}

/// Defaults are today's bytes; each knob changes the bytes of an M/S stream, decodes and is
/// deterministic.
#[test]
fn s61_bytes() {
    assert_eq!(Overrides::default().ms_split_weight, MsSplitWeight::Lines);
    assert_eq!(Overrides::default().ms_hf_margin_db, 0);
    let fs = 44_100;
    let pcm = wide(fs as usize * 2, fs, 0x6101);
    let def = run(at(|_| {}), &pcm, None).0;
    assert_eq!(
        run(
            at(|o| {
                o.ms_split_weight = MsSplitWeight::Lines;
                o.ms_hf_margin_db = 0;
            }),
            &pcm,
            None
        )
        .0,
        def
    );
    let arms: [(MsSplitWeight, u8); 7] = [
        (MsSplitWeight::Depth(2), 0),
        (MsSplitWeight::Depth(3), 0),
        (MsSplitWeight::Demand, 0),
        (MsSplitWeight::DemandS(3), 0),
        (MsSplitWeight::DemandS(6), 0),
        (MsSplitWeight::Lines, 3),
        (MsSplitWeight::Lines, 6),
    ];
    for (w, h) in arms {
        let c = || {
            at(move |o| {
                o.ms_split_weight = w;
                o.ms_hf_margin_db = h;
            })
        };
        let a = run(c(), &pcm, None).0;
        assert_ne!(a, def, "{w:?} {h}");
        assert_eq!(a, run(c(), &pcm, None).0, "deterministic");
        let _ = decode(&a);
    }
}

/// Refused: C49 without a weighted split, off-grid values.
#[test]
fn s61_ranges() {
    let refused = |c: EncoderConfig| {
        matches!(
            Encoder::new(c),
            Err(EncodeError::Unsupported(Feature::MsSideShare))
        )
    };
    assert!(refused(at(|o| {
        o.gain_ms_split = GainMsSplit::Equal;
        o.ms_split_weight = MsSplitWeight::Demand;
    })));
    for d in [0u8, 1, 4] {
        assert!(refused(at(|o| o.ms_split_weight = MsSplitWeight::Depth(d))));
    }
    for d in [0u8, 4] {
        assert!(refused(at(
            |o| o.ms_split_weight = MsSplitWeight::DemandS(d)
        )));
    }
    for h in [1u8, 4, 9] {
        assert!(refused(at(|o| o.ms_hf_margin_db = h)));
    }
    assert!(Encoder::new(at(|o| {
        o.ms_split_weight = MsSplitWeight::Depth(3);
        o.ms_hf_margin_db = 6;
    }))
    .is_ok());
}
