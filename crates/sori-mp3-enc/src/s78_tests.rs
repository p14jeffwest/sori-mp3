//! S-78 (design 17 §10.22, C69): the G-k attack guard — a frame whose running SHORT granule
//! share has reached `θ` holds its G-k offset at or above the guard's floor. Engineering-sample
//! tests (the asymmetric tilt of the same ES has its tests in `s67_tests`, S-69).

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::vbr::GkAttack;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, GkTilt, InfoTagMode, RateMode};

/// Stereo, 44.1 kHz: a quiet tone bed (faded in over 0.5 s, no onset) with a sharp click every
/// `gap` seconds (0 = none).
fn sig(secs: usize, gap: f32, seed: u64) -> Vec<f32> {
    let fs = 44_100;
    let mut rng = Rng(seed);
    let period = (gap * fs as f32) as usize;
    let mut out = Vec::with_capacity(2 * fs * secs);
    for t in 0..fs * secs {
        let x = 2.0 * core::f32::consts::PI * 440.0 * t as f32 / fs as f32;
        let fade = (t as f32 / (fs / 2) as f32).min(1.0);
        let mut v = fade * (0.02 * x.sin() + 0.002 * rng.gauss());
        if period > 0 && t % period < 64 && t >= period {
            v += 0.8 * rng.gauss();
        }
        out.push(v);
        out.push(0.9 * v);
    }
    out
}

fn run(pcm: &[f32], g: Option<GkTilt>, a: Option<GkAttack>) -> (Vec<u8>, (u64, u64)) {
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    // Task E-91: V2's all3 is a later default — these ES tests measure on the off path.
    c.overrides.no_v2_all3 = true;
    c.mode = RateMode::Vbr { quality: 2 };
    c.info_tag = InfoTagMode::None;
    let mut e = Encoder::new(c).unwrap();
    if let Some(g) = g {
        e.set_vbr_gk(g).unwrap();
    }
    if let Some(a) = a {
        e.set_vbr_gk_attack(a).unwrap();
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    (out, e.stats().vbr_gk_att)
}

/// V2's S-77 tilt, its `k̄` raised so the test item starves (`ΔL < 0`).
const GK: GkTilt = GkTilt {
    beta: 1700,
    kbar: 30_000,
    prior: 32,
    back: 4352,
    fixed: None,
    tau: 0,
};

const fn att(theta: u16, prior: u8, floor: i16) -> GkAttack {
    GkAttack {
        theta,
        prior,
        floor,
    }
}

/// The running share's threshold (current frame counted, `n₀` prior frames at share 0), the
/// floor, the valid ranges.
#[test]
fn s78_attack_rule() {
    let a = att(30, 8, 509);
    // 2 granules per frame: 10 frames + 8 prior = 36 granule slots → 1.08 SHORT needed.
    assert!(!a.attack(1, 20, 2));
    assert!(a.attack(2, 20, 2));
    // exactly θ is an attack (≥)
    assert!(att(250, 0, 0).attack(1, 4, 2));
    assert!(!att(250, 0, 0).attack(0, 4, 2));
    // the prior delays the first attack frame
    assert!(att(30, 0, 0).attack(1, 2, 2));
    assert!(!att(30, 64, 0).attack(1, 2, 2));
    assert_eq!(a.guard(-700, true), 509);
    assert_eq!(a.guard(-700, false), -700);
    assert_eq!(a.guard(900, true), 900, "a coarser G-k move is kept");
    assert_eq!(att(30, 8, -300).guard(-700, true), -300);
    assert!(a.is_valid() && att(1, 0, -2048).is_valid() && att(500, 64, 2048).is_valid());
    for bad in [
        att(0, 8, 0),
        att(501, 8, 0),
        att(30, 65, 0),
        att(30, 8, 2049),
    ] {
        assert!(!bad.is_valid(), "{bad:?}");
    }
}

/// Bytes: a guard that never fires (no SHORT block, or `θ` out of reach, or a floor below every
/// `ΔL`) leaves G-k's bytes; on a click train it raises the starving item's frames (fewer
/// bytes); deterministic.
#[test]
fn s78_attack_bytes() {
    let tone = sig(3, 0.0, 0x7801);
    let clicks = sig(3, 0.12, 0x7802);
    let (g_tone, _) = run(&tone, Some(GK), None);
    let (t, st) = run(&tone, Some(GK), Some(att(30, 8, 509)));
    assert_eq!(t, g_tone, "no SHORT granule: no attack frame");
    assert_eq!(st, (0, 0));
    let (g_clk, _) = run(&clicks, Some(GK), None);
    let (off, _) = run(&clicks, None, None);
    assert!(g_clk.len() > off.len(), "the starving item codes finer");
    let (hi, st) = run(&clicks, Some(GK), Some(att(500, 8, 509)));
    assert_eq!((hi, st), (g_clk.clone(), (0, 0)), "θ out of reach");
    let (low, st) = run(&clicks, Some(GK), Some(att(1, 0, -2048)));
    assert_eq!(low, g_clk, "floor below every ΔL");
    assert!(st.0 > 0 && st.1 == 0, "{st:?}");
    let (a, st) = run(&clicks, Some(GK), Some(att(5, 8, 0)));
    assert!(st.0 > 0 && st.1 > 0, "{st:?}");
    assert!(a.len() < g_clk.len(), "held at L′: fewer bytes than G-k");
    // Floor 0 with no `--vbr-l` = today's `L` on the attack frames (all but the first few):
    // within frame packing of today's bytes.
    let r = a.len() as f64 / off.len() as f64;
    assert!(
        (r - 1.0).abs() < 0.005,
        "{} vs {} ({st:?})",
        a.len(),
        off.len()
    );
    assert_eq!(run(&clicks, Some(GK), Some(att(5, 8, 0))).0, a);
    let (b, _) = run(&clicks, Some(GK), Some(att(5, 8, 400)));
    assert!(b.len() < a.len(), "a higher floor codes coarser");
}

/// The setter needs a G-k tilt first, a valid guard, and no input yet.
#[test]
fn s78_attack_ranges() {
    let refused =
        |r: Result<(), EncodeError>| matches!(r, Err(EncodeError::Unsupported(Feature::VbrRef)));
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    // Task E-91: V2's all3 is a later default — these ES tests measure on the off path.
    c.overrides.no_v2_all3 = true;
    c.mode = RateMode::Vbr { quality: 3 };
    let mut e = Encoder::new(c).unwrap();
    assert!(refused(e.set_vbr_gk_attack(att(30, 8, 0))), "no tilt");
    e.set_vbr_gk(GK).unwrap();
    assert!(refused(e.set_vbr_gk_attack(att(0, 8, 0))));
    assert!(e.set_vbr_gk_attack(att(30, 8, 0)).is_ok());
    e.push(&[0.0; 2304]).unwrap();
    assert!(refused(e.set_vbr_gk_attack(att(30, 8, 0))), "after push");
}
