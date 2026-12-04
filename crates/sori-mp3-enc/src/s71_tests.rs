//! S-71 (design 12 §3.2.4, C65): the M/S correlation rule — engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::{
    encode_to_vec, CorrMeasure, EncodeError, Encoder, EncoderConfig, Feature, GranuleCorr,
    InfoTagMode, MsCorr, RateMode,
};

/// Stereo, `secs` long: a 300 Hz tone in both channels with the same 2–8 kHz noise
/// (`spaced = false`) or independent noise per channel (`spaced = true` — the decorrelated
/// upper band of a spaced microphone pair, 12 §3.2.4).
pub(crate) fn sig(secs: usize, spaced: bool, seed: u64) -> Vec<f32> {
    let fs = 44_100;
    let n = fs * secs;
    let mut rng = Rng(seed);
    let (mut hl, mut hr) = (0f32, 0f32);
    let mut out = Vec::with_capacity(2 * n);
    for t in 0..n {
        let ph = 2.0 * core::f32::consts::PI * 300.0 * t as f32 / fs as f32;
        let tone = 0.3 * ph.sin();
        // First difference of white noise: a rising (high-pass) spectrum.
        let (a, b) = (rng.gauss(), if spaced { rng.gauss() } else { 0.0 });
        let (nl, nr) = (a - hl, if spaced { b - hr } else { a - hl });
        hl = a;
        hr = if spaced { b } else { a };
        out.push(tone + 0.05 * nl);
        out.push(tone + 0.05 * nr);
    }
    out
}

fn cfg(mode: RateMode) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    c.mode = mode;
    c.info_tag = InfoTagMode::Placeholder;
    // E-62: ABR 128's default rule off — the S-71 ES ran on main without it.
    c.overrides.no_abr_ms_corr = true;
    // E-73: and CBR 128's (rule and guards).
    c.overrides.no_cbr_ms_corr = true;
    c
}

/// The streaming encode of `encode_to_vec` with an optional rule and the trace, plus the
/// rule's frames and the trace.
fn run(
    mode: RateMode,
    pcm: &[f32],
    rule: Option<MsCorr>,
) -> (Vec<u8>, (u64, u64), Vec<GranuleCorr>) {
    let mut enc = Encoder::new(cfg(mode)).unwrap();
    if let Some(r) = rule {
        enc.set_ms_corr(r).unwrap();
    }
    enc.set_ms_corr_trace().unwrap();
    let mut out = Vec::new();
    enc.push(pcm).unwrap();
    enc.flush().unwrap();
    enc.drain_into(&mut out);
    if let Some(tag) = enc.info_frame() {
        out[..tag.len()].copy_from_slice(tag);
    }
    let n = enc.ms_corr_frames();
    (out, n, enc.take_ms_corr_trace())
}

const ABR128: RateMode = RateMode::Abr { kbps: 128 };
const CBR128: RateMode = RateMode::Cbr { kbps: 128 };

/// Default bytes: the trace alone, and a rule that can never fire (`t` = −100: no
/// correlation is below −1), give `encode_to_vec`'s bytes at ABR 128 and CBR 128 (the S2
/// cells, M/S every frame) — the rule judges every frame and codes none L/R.
#[test]
fn s71_default_bytes() {
    let pcm = sig(4, true, 0x7101);
    for mode in [ABR128, CBR128] {
        let def = encode_to_vec(cfg(mode), &pcm).unwrap();
        let (tr, n0, t0) = run(mode, &pcm, None);
        assert_eq!(tr, def, "{mode:?} trace only");
        assert_eq!(n0, (0, 0));
        assert!(!t0.is_empty() && t0.len() % 2 == 0);
        let never = MsCorr {
            measure: CorrMeasure::Joint,
            t: -100,
            h: 0,
            k: 1,
        };
        let (b, n, t) = run(mode, &pcm, Some(never));
        assert_eq!(b, def, "{mode:?} t = −100");
        assert_eq!(n.1, 0);
        assert!(n.0 > 0 && 2 * n.0 == t.len() as u64, "{n:?} {}", t.len());
        assert_eq!(t, t0, "{mode:?} same trace");
    }
}

/// The measures: the spaced signal's correlated low tone carries most energy (`ρ̄_w` high)
/// while its audible lines and its energy above 1 kHz are decorrelated (`ρ̄_n`, `ρ̄_h`
/// low); the coincident one is correlated on all. The rule `x:20:10` codes the spaced
/// signal mostly L/R and the coincident one M/S every frame, and changes only the spaced
/// bytes; an entry run of 16 frames delays the first L/R frame by at most 16 frames.
#[test]
fn s71_rule_follows_correlation() {
    let rule = MsCorr {
        measure: CorrMeasure::Joint,
        t: 20,
        h: 10,
        k: 1,
    };
    let med = |t: &[GranuleCorr], m: CorrMeasure| {
        let mut v: Vec<f32> = t.iter().map(|g| g.of(m)).collect();
        v.sort_by(f32::total_cmp);
        v[v.len() / 2]
    };
    for (spaced, seed) in [(true, 0x7102), (false, 0x7103)] {
        let pcm = sig(4, spaced, seed);
        let (bytes, frames, trace) = run(ABR128, &pcm, Some(rule));
        let (rw, rn, rh) = (
            med(&trace, CorrMeasure::Weighted),
            med(&trace, CorrMeasure::Lines),
            med(&trace, CorrMeasure::High),
        );
        let def = encode_to_vec(cfg(ABR128), &pcm).unwrap();
        if spaced {
            assert!(rw > 0.8 && rn < 0.2 && rh < 0.2, "{rw} {rn} {rh}");
            assert!(frames.1 * 10 > frames.0 * 8, "{frames:?}");
            assert_ne!(bytes, def);
            // 2바퀴 entry run: 16 frames under `t` before the first L/R frame.
            let k16 = MsCorr { k: 16, ..rule };
            let (_, f16, _) = run(ABR128, &pcm, Some(k16));
            assert!(
                f16.1 < frames.1 && f16.1 + 16 >= frames.1,
                "{f16:?} {frames:?}"
            );
        } else {
            assert!(rw > 0.99 && rn > 0.99 && rh > 0.99, "{rw} {rn} {rh}");
            assert_eq!(frames.1, 0, "{frames:?}");
            assert_eq!(bytes, def);
        }
    }
}

/// The rule's own decision: L/R only when every granule is under `t`, back to M/S only
/// when one reaches `t + h`; and the setters' refusals (`t`, `h`, `k` out of range, after
/// the first push).
#[test]
fn s71_candidate_and_refusals() {
    let r = MsCorr {
        measure: CorrMeasure::Lines,
        t: 20,
        h: 10,
        k: 1,
    };
    let g = |v: f32| GranuleCorr {
        rho_n: v,
        ..GranuleCorr::default()
    };
    assert!(!r.ms_candidate(&[g(0.1), g(0.19)], true));
    assert!(r.ms_candidate(&[g(0.1), g(0.2)], true));
    assert!(!r.ms_candidate(&[g(0.25), g(0.29)], false));
    assert!(r.ms_candidate(&[g(0.1), g(0.3)], false));
    for bad in [(101, 0, 1), (-101, 0, 1), (0, 51, 1), (0, 0, 0), (0, 0, 17)] {
        let b = MsCorr {
            t: bad.0,
            h: bad.1,
            k: bad.2,
            ..r
        };
        assert!(!b.is_valid());
        let mut enc = Encoder::new(cfg(ABR128)).unwrap();
        assert_eq!(
            enc.set_ms_corr(b),
            Err(EncodeError::Unsupported(Feature::MsCorr))
        );
    }
    let mut enc = Encoder::new(cfg(ABR128)).unwrap();
    enc.push(&sig(1, true, 1)).unwrap();
    assert_eq!(
        enc.set_ms_corr(r),
        Err(EncodeError::Unsupported(Feature::MsCorr))
    );
    assert_eq!(
        enc.set_ms_corr_trace(),
        Err(EncodeError::Unsupported(Feature::MsCorr))
    );
}
