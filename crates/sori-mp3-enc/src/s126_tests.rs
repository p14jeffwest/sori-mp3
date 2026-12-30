//! S-126 (design 12 §3.2.5): the level ① `ρ` thresholds — rule table and the encoder flag.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::stereo::{GranuleStats, RhoRule, StereoState};
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode};

fn stats(p: f64, rho: f64, e_m: f64, e_s: f64) -> GranuleStats {
    GranuleStats {
        p,
        rho_sq: rho * rho.abs(),
        e_m,
        e_s,
        e_lr: e_m + e_s,
    }
}

const M0: RhoRule = RhoRule {
    on: None,
    off: None,
};
const M9: RhoRule = RhoRule {
    on: Some(0.81),
    off: Some(0.7225),
};
const MF: RhoRule = RhoRule {
    on: Some(0.64),
    off: None,
};

/// Rule table: (stats, on/off under DEFAULT, M0, M9, MF).
#[test]
fn s126_rule_table() {
    let c = stats(0.0, 0.87, 1.0, 1.0); // C only (ρ 0.87, no 6 dB, p 0)
    let c95 = stats(0.0, 0.95, 1.0, 1.0);
    let keep = stats(0.5, 0.8, 1.0, 1.0); // off blocked only by |ρ| > 0.75
    let a = stats(0.7, 0.0, 1.0, 1.0);
    let b = stats(0.0, 0.0, 1.0, 0.25);
    for (g, r, on, off) in [
        (c, RhoRule::DEFAULT, true, false),
        (c, M0, false, true),
        (c, M9, false, false),
        (c95, M9, true, false),
        (c, MF, true, true),
        (keep, RhoRule::DEFAULT, true, false),
        (keep, M0, false, true),
        (keep, M9, false, true),
        (keep, MF, true, true),
        (a, M0, true, false),
        (b, M0, true, false),
    ] {
        assert_eq!(
            (g.rule_on_with(r), g.rule_off_with(r)),
            (on, off),
            "{g:?} {r:?}"
        );
    }
    // DEFAULT is the 12 §3.2 rule.
    for g in [c, c95, keep, a, b] {
        assert_eq!(g.rule_on_with(RhoRule::DEFAULT), g.rule_on());
        assert_eq!(g.rule_off_with(RhoRule::DEFAULT), g.rule_off());
    }
    // From M/S past the hold, a C-only frame stays M/S under DEFAULT and leaves under M0.
    let st = StereoState {
        ms: true,
        ms_age: 5,
        ..StereoState::default()
    };
    assert!(st.fast(&[c, c]));
    assert!(!st.fast_with(&[c, c], M0));
    assert_eq!(st.fast_with(&[c, c], MF), !c.rule_off_with(MF));
}

fn enc(pcm: &[f32], rho: Option<(Option<f64>, Option<f64>)>) -> (Vec<u8>, usize) {
    let mut c = EncoderConfig::cbr(44_100, 2, 320);
    c.info_tag = InfoTagMode::None;
    // Task E-97: the knobs on the default before `s40` (as measured).
    c.overrides.no_c320_s40 = true;
    c.overrides.ms_stereo = crate::MsStereo::MsRule;
    let mut e = Encoder::new(c).unwrap();
    if let Some((on, off)) = rho {
        e.set_ms_rho(on, off).unwrap();
    }
    e.set_ms_stats_trace().unwrap();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    let mut out = Vec::new();
    e.drain_into(&mut out);
    let ms = e.take_ms_stats_trace().iter().filter(|t| t.1).count();
    (out, ms)
}

/// A one-sided correlated tone (R = 0.25·L, 12 dB apart, ρ = 1): M/S only through ρ.
/// Dropping ρ codes it L/R; the default rule codes it M/S; range errors.
#[test]
fn s126_encoder_flag() {
    let pcm: Vec<f32> = (0..44_100)
        .flat_map(|n| {
            let x = 0.3 * (2.0 * core::f32::consts::PI * 440.0 * n as f32 / 44_100.0).sin();
            [x, 0.25 * x]
        })
        .collect();
    let (d, ms_d) = enc(&pcm, None);
    let (k, ms_k) = enc(&pcm, Some((Some(0.64), Some(0.5625))));
    let (z, ms_z) = enc(&pcm, Some((None, None)));
    assert_eq!(d, k, "explicit default = default bytes");
    assert_eq!(ms_d, ms_k);
    assert!(ms_d > 30, "default: M/S through ρ ({ms_d})");
    assert_eq!(ms_z, 0, "ρ dropped: L/R");
    assert_ne!(d, z);
    let mut e = Encoder::new(EncoderConfig::cbr(44_100, 2, 320)).unwrap();
    assert!(matches!(
        e.set_ms_rho(Some(1.5), None),
        Err(EncodeError::Unsupported(Feature::MsCorr))
    ));
}
