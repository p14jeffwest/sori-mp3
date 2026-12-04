//! S-75 (design 12 §3.2.4.3, C65): the diffuse guard of the M/S correlation rule —
//! engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::stereo::diffuse::{Feat, Guard, Term};
use crate::stereo::ms_guard;
use crate::{
    CorrMeasure, EncodeError, Encoder, EncoderConfig, Feature, GranuleCorr, InfoTagMode, MsCorr,
};

const X20: MsCorr = MsCorr {
    measure: CorrMeasure::Joint,
    t: 20,
    h: 10,
    k: 1,
};

fn cfg() -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    c.info_tag = InfoTagMode::Placeholder;
    // E-73: CBR 128's default rule and guards off — the ES ran on main without them.
    c.overrides.no_cbr_ms_corr = true;
    c
}

/// Stereo, `secs` long: the first half a 300 Hz tone with a little decorrelated noise, the
/// second half independent white noise per channel (diffuse, flat).
fn sig(secs: usize, seed: u64) -> Vec<f32> {
    let fs = 44_100;
    let n = fs * secs;
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * n);
    for t in 0..n {
        if t < n / 2 {
            let tone = 0.3 * (2.0 * core::f32::consts::PI * 300.0 * t as f32 / fs as f32).sin();
            out.push(tone + 0.002 * rng.gauss());
            out.push(tone + 0.002 * rng.gauss());
        } else {
            out.push(0.1 * rng.gauss());
            out.push(0.1 * rng.gauss());
        }
    }
    out
}

fn guard(terms: &[(u8, bool, i32)]) -> Guard {
    let mut g = Guard {
        terms: [Term {
            feat: 0,
            ge: true,
            milli: 0,
        }; 2],
        n: u8::try_from(terms.len()).unwrap(),
    };
    for (t, &(feat, ge, milli)) in g.terms.iter_mut().zip(terms) {
        *t = Term { feat, ge, milli };
    }
    g
}

/// CBR 128 with an optional rule and guard, the feature trace and the class trace: bytes,
/// granule correlations, features, frame bits.
fn run(
    pcm: &[f32],
    rule: bool,
    gd: Option<Guard>,
) -> (Vec<u8>, Vec<GranuleCorr>, Vec<Feat>, Vec<u8>) {
    let mut e = Encoder::new(cfg()).unwrap();
    if rule {
        e.set_ms_corr(X20).unwrap();
    }
    if let Some(gd) = gd {
        e.set_ms_diffuse(gd).unwrap();
    }
    e.set_ms_corr_trace().unwrap();
    e.set_ms_diffuse_trace().unwrap();
    e.set_ms_guard_trace().unwrap();
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    if let Some(tag) = e.info_frame() {
        out[..tag.len()].copy_from_slice(tag);
    }
    let (c, f, b) = (
        e.take_ms_corr_trace(),
        e.take_ms_diffuse_trace(),
        e.take_ms_guard_trace(),
    );
    (out, c, f, b)
}

/// The features tell the tone half from the noise half: flatness and the high share low on
/// the tone, high on the noise; one feature line per correlation line; the trace alone keeps
/// the bytes.
#[test]
fn s75_features() {
    let pcm = sig(4, 0x7501);
    let (b_rule, ..) = run(&pcm, true, None);
    let mut plain = Encoder::new(cfg()).unwrap();
    plain.set_ms_corr(X20).unwrap();
    let mut want = Vec::new();
    plain.push(&pcm).unwrap();
    plain.flush().unwrap();
    plain.drain_into(&mut want);
    if let Some(tag) = plain.info_frame() {
        want[..tag.len()].copy_from_slice(tag);
    }
    assert_eq!(b_rule, want, "traces only");
    let (_, c, f, _) = run(&pcm, true, None);
    assert_eq!(c.len(), f.len());
    let n = f.len();
    let mean = |r: core::ops::Range<usize>, i: u8| {
        let k = r.len() as f32;
        r.map(|j| f[j].get(&c[j], i)).sum::<f32>() / k
    };
    let (tone, noise) = (n / 10..2 * n / 5, 3 * n / 5..9 * n / 10);
    assert!(
        mean(tone.clone(), 6) < 0.05,
        "tone sfm {}",
        mean(tone.clone(), 6)
    );
    assert!(
        mean(noise.clone(), 6) > 0.5,
        "noise sfm {}",
        mean(noise.clone(), 6)
    );
    assert!(mean(tone.clone(), 7) < 0.1 && mean(noise.clone(), 7) > 0.8);
    assert!(mean(noise.clone(), 5) < 1.0, "white noise ILD ≈ 0 dB");
    assert!(mean(noise, 9) > 0.9, "noise audible everywhere");
    for x in &f {
        assert!((0.0..=1.0).contains(&x.sfm) && (0.0..=1.0).contains(&x.hf));
    }
}

/// A guard that always holds keeps every judged frame M/S — the bytes of no rule (no silent
/// frame here); one that never holds = the rule alone; the noise-only guard forces exactly
/// the noise half; setters refuse bad use.
#[test]
fn s75_guard() {
    let pcm = sig(4, 0x7502);
    let (none, ..) = run(&pcm, false, None);
    let (rule, _, _, t_rule) = run(&pcm, true, None);
    assert!(
        t_rule.iter().any(|&b| b & ms_guard::LR != 0),
        "the rule codes L/R"
    );
    let (all, ..) = run(&pcm, true, Some(guard(&[(6, true, -1000)])));
    assert_eq!(all, none);
    let (never, ..) = run(&pcm, true, Some(guard(&[(6, false, -1000)])));
    assert_eq!(never, rule);
    let (_, _, _, t) = run(&pcm, true, Some(guard(&[(6, true, 300), (7, true, 500)])));
    let half = t.len() / 2;
    assert!(t[half + 10..].iter().all(|&b| b & ms_guard::LR == 0));
    assert!(t[half + 10..].iter().any(|&b| b & ms_guard::GUARDED != 0));
    assert!(t[..half - 10].iter().all(|&b| b & ms_guard::GUARDED == 0));
    let mut e = Encoder::new(cfg()).unwrap();
    let g = guard(&[(6, true, 100)]);
    assert_eq!(
        e.set_ms_diffuse(g),
        Err(EncodeError::Unsupported(Feature::MsCorr))
    );
    e.set_ms_corr(X20).unwrap();
    for bad in [
        guard(&[(11, true, 0)]),
        Guard { n: 0, ..g },
        Guard { n: 3, ..g },
    ] {
        assert_eq!(
            e.set_ms_diffuse(bad),
            Err(EncodeError::Unsupported(Feature::MsCorr))
        );
    }
    e.push(&pcm[..2 * 4410]).unwrap();
    assert_eq!(
        e.set_ms_diffuse(g),
        Err(EncodeError::Unsupported(Feature::MsCorr))
    );
    assert_eq!(
        e.set_ms_diffuse_trace(),
        Err(EncodeError::Unsupported(Feature::MsCorr))
    );
}
