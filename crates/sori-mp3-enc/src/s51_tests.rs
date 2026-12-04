//! S-51 (design 10 §4.8.7 C31): the draw strength gate of the 10 §4.8 SHORT draw rule —
//! engineering-sample tests.

#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]

extern crate std;

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::e07a_tests::{cfg, decode, run};
use crate::{
    EncodeError, Encoder, EncoderConfig, Feature, Overrides, ShortDrawRule, ShortReservoirDraw,
};

const R3: ShortReservoirDraw = ShortReservoirDraw::Rule(ShortDrawRule {
    rho: 4,
    cap: 4,
    stop: 0,
    repay: 1,
    keep: 0,
    target: true,
});

/// Noise floor `floor` with bursts of level `peak` (sharp rise, decaying), stereo
/// interleaved — `peak / floor` sets the (b2) ratio of every onset.
fn bursts(n: usize, fs: u32, floor: f32, peak: f32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut x: Vec<f32> = (0..n).map(|_| floor * rng.gauss()).collect();
    let mut t = 3000usize;
    while t + 6000 < n {
        for k in 0..5000 {
            x[t + k] += peak * rng.gauss() * (-(k as f32) / 1500.0).exp();
        }
        t += (fs as usize) / 4 + (rng.next() % 4000) as usize;
    }
    let mut out = Vec::with_capacity(2 * n);
    for v in x {
        out.push(v);
        out.push(v);
    }
    out
}

fn r3(gate: u8) -> EncoderConfig {
    cfg(44_100, 2, 128, |o: &mut Overrides| {
        o.short_reservoir_draw = R3;
        o.short_draw_gate_db = gate;
    })
}

/// Bytes, SHORT frames and bytes drawn of one encode.
fn enc(c: EncoderConfig, pcm: &[f32]) -> (Vec<u8>, usize, u64) {
    let (mp3, e) = run(c, pcm, None);
    let n = e.frame_log.iter().filter(|r| r.short).count();
    (mp3, n, e.stats().short_draw.drawn_bytes)
}

/// Gate off (0) = the rule's bytes (= the default `Overrides` field); sharp attacks
/// (≈ 50 dB) keep most of the draw under every gate (the detector's pre window can hold the
/// rise of an onset, so a few sharp runs measure lower), the SHORT frames stay.
#[test]
fn s51_off_and_sharp_attacks() {
    let fs = 44_100;
    let pcm = bursts(fs as usize * 4, fs, 0.0005, 0.4, 0x5101);
    let (_, n, drawn) = enc(r3(0), &pcm);
    assert!(n > 0 && drawn > 0, "SHORT frames {n}, drawn {drawn}");
    assert_eq!(Overrides::default().short_draw_gate_db, 0);
    for g in [20, 25, 30] {
        let (_, n1, d1) = enc(r3(g), &pcm);
        assert_eq!(n1, n, "gate {g}: block decision unchanged");
        assert!(
            5 * d1 >= 4 * drawn && d1 <= drawn,
            "gate {g}: drawn {d1} vs {drawn}"
        );
    }
}

/// Soft onsets (≈ 22 dB above the floor): SHORT blocks stay (the block decision is not
/// touched), the 30 dB gate stops the draw, the 20 dB one keeps it; deterministic, decodes.
#[test]
fn s51_soft_onsets_do_not_draw() {
    let fs = 44_100;
    let pcm = bursts(fs as usize * 4, fs, 0.02, 0.25, 0x5102);
    let (def, n0, d0) = enc(r3(0), &pcm);
    assert!(n0 > 0 && d0 > 0, "SHORT frames {n0}, drawn {d0}");
    let (a, n1, d1) = enc(r3(30), &pcm);
    assert_eq!(n1, n0, "block decision unchanged");
    assert!(d1 < d0, "drawn {d1} vs {d0}");
    assert_ne!(a, def);
    assert_eq!(a, enc(r3(30), &pcm).0, "deterministic");
    let _ = decode(&a);
    let (_, n2, d2) = enc(r3(20), &pcm);
    assert_eq!(n2, n0);
    assert!(
        d2 >= d1,
        "a lower gate draws at least as much: {d2} vs {d1}"
    );
}

/// Ranges: only 0/20/25/30, and only on top of a `Rule` draw.
#[test]
fn s51_ranges() {
    for g in [1u8, 15, 26, 40, 255] {
        let r = Encoder::new(r3(g));
        assert!(
            matches!(r, Err(EncodeError::Unsupported(Feature::ShortDrawRule))),
            "gate {g}"
        );
    }
    let no_rule = cfg(44_100, 2, 128, |o: &mut Overrides| {
        o.short_draw_gate_db = 25;
    });
    assert!(matches!(
        Encoder::new(no_rule),
        Err(EncodeError::Unsupported(Feature::ShortDrawRule))
    ));
    for g in [0u8, 20, 25, 30] {
        assert!(Encoder::new(r3(g)).is_ok(), "gate {g}");
    }
}
