//! E-36 (D-0290): the CBR 192 default takes T-123 `dhgr` — C39 `gg_shift 4`, C41
//! `ath_shape HfCap(10)`, the S-59 attack guard g0 (`hf_cap_attack_guard Some(0)`) and C46
//! `short_reservoir_draw Rule { 6, 4, 0, 1 }` in place of r3. Checked on the filled overrides
//! directly, both builds: what is filled, where, and what an explicit value keeps.

use crate::psy::flags::AthShape;
use crate::stream::Overrides;
use crate::{
    Outer, Preset, PsyModel, RateMode, RateTable, SfCap, ShortDrawRule, ShortReservoirDraw,
};

const R6401: ShortReservoirDraw = ShortReservoirDraw::Rule(ShortDrawRule {
    rho: 6,
    cap: 4,
    stop: 0,
    repay: 1,
    keep: 0,
    target: true,
});

fn fill_p(preset: Preset, mode: RateMode, fs: u32, channels: u8, o: Overrides) -> Overrides {
    o.with_rate_table(preset, mode, fs, channels, false, true)
}

fn fill(kbps: u16, fs: u32, channels: u8, o: Overrides) -> Overrides {
    fill_p(Preset::Normal, RateMode::Cbr { kbps }, fs, channels, o)
}

fn has_bundle(o: &Overrides) -> bool {
    o.gg_shift == 4
        && o.ath_shape == AthShape::HfCap(10)
        && o.hf_cap_attack_guard == Some(0)
        && o.short_reservoir_draw == R6401
}

/// Normal ∧ CBR 192 ∧ 44.1/48 kHz, stereo and mono: all four values; C40 is not part of it.
#[test]
fn bundle_at_192() {
    let d = Overrides::DEFAULT;
    for fs in [44_100, 48_000] {
        for ch in [1, 2] {
            let o = fill(192, fs, ch, d);
            assert!(has_bundle(&o), "{fs} {ch}");
            assert_eq!(o.energy_match, d.energy_match, "{fs} {ch} C40");
        }
    }
}

/// Every other rate, `Fast`, 32 kHz, the LSF rates, ABR 192, every VBR step and
/// `RateTable::Off` keep g0 and the C46 rule out (the 128 bundle's r3 stays where it was).
#[test]
fn outside_keeps_defaults() {
    let d = Overrides::DEFAULT;
    let none = |o: Overrides, tag: &str| {
        assert_eq!(o.hf_cap_attack_guard, None, "{tag}");
        assert_ne!(o.short_reservoir_draw, R6401, "{tag}");
    };
    for fs in [44_100, 48_000] {
        for ch in [1, 2] {
            for kbps in [32, 64, 96, 112, 128, 160, 224, 256, 320] {
                // E-49 (D-0331): mono 96 takes the 192 bundle by its key row (`e49_tests`).
                let o = if kbps == 96 && ch == 1 {
                    Overrides {
                        no_mono_bundle_key: true,
                        ..d
                    }
                } else {
                    d
                };
                none(fill(kbps, fs, ch, o), "other rate");
            }
            let o = fill_p(Preset::Fast, RateMode::Cbr { kbps: 192 }, fs, ch, d);
            none(o, "Fast");
            assert_eq!((o.gg_shift, o.ath_shape), (0, AthShape::Table), "Fast");
            // E-42: ABR 192 inherits the 192 bundle by default — switched out here.
            let mut e11c = d;
            e11c.no_abr_inherit = true;
            let o = fill_p(Preset::Normal, RateMode::Abr { kbps: 192 }, fs, ch, e11c);
            none(o, "ABR");
            assert_eq!((o.gg_shift, o.ath_shape), (0, AthShape::Table), "ABR");
            for quality in 0..=9 {
                none(
                    fill_p(Preset::Normal, RateMode::Vbr { quality }, fs, ch, d),
                    "VBR",
                );
            }
        }
    }
    none(fill(192, 32_000, 2, d), "32 kHz");
    none(fill(160, 24_000, 2, d), "LSF");
    let mut off = d;
    off.rate_table = RateTable::Off;
    assert_eq!(fill(192, 44_100, 2, off), off, "Off");
    assert_eq!(fill(192, 48_000, 1, off), off, "Off mono");
}

/// Explicit values win; C39 only on the α combinations; g0 only on the reference model
/// without `temporal_post`; the rule only on `Draw` (`FastV1` takes DH + g0, as E-31's DH).
#[test]
fn explicit_and_conditions() {
    let d = Overrides::DEFAULT;
    let mut named = d;
    named.gg_shift = 2;
    named.ath_shape = AthShape::HfCap(20);
    named.hf_cap_attack_guard = Some(1);
    named.short_reservoir_draw = ShortReservoirDraw::Half;
    let got = fill(192, 48_000, 2, named);
    assert_eq!(
        (
            got.gg_shift,
            got.ath_shape,
            got.hf_cap_attack_guard,
            got.short_reservoir_draw
        ),
        (2, AthShape::HfCap(20), Some(1), ShortReservoirDraw::Half),
        "all four named"
    );
    let mut lower = d;
    lower.sf_cap = SfCap::Lower { max_units: 2 };
    let got = fill(192, 44_100, 1, lower);
    assert_eq!(got.gg_shift, 0, "outside α");
    assert_eq!(got.hf_cap_attack_guard, Some(0));
    let mut fast = d;
    fast.psy_model = PsyModel::Fast;
    assert_eq!(
        fill(192, 44_100, 2, fast).hf_cap_attack_guard,
        None,
        "fast model"
    );
    for ch in [1, 2] {
        let mut v1 = d;
        v1.outer = Outer::FastV1;
        let got = fill(192, 44_100, ch, v1);
        assert_eq!(got.gg_shift, 4, "FastV1 {ch}");
        assert_eq!(got.ath_shape, AthShape::HfCap(10), "FastV1 {ch}");
        assert_eq!(got.hf_cap_attack_guard, Some(0), "FastV1 {ch}");
        assert_eq!(
            got.short_reservoir_draw,
            ShortReservoirDraw::Current,
            "FastV1 {ch}"
        );
    }
}

/// An explicit guard stays an experiment value (needs the feature); the filled one is read in
/// both builds.
#[test]
fn explicit_guard_is_an_experiment() {
    let mut o = Overrides::DEFAULT;
    assert!(!o.is_experiment());
    o.hf_cap_attack_guard = Some(0);
    assert!(o.is_experiment());
}
