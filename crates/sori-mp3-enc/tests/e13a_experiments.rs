//! Task E-13a (D-0138 ①): the experiment values of `Overrides` sit behind the feature
//! `experiments`. Without it, `EncoderConfig` validation refuses each of them with
//! `Unsupported(Feature::Experiments)`; with it, they are accepted as before. The defaults,
//! the diagnostic switches and the numeric flags stay available in both builds.
//!
//! Run the build without the feature on its own with
//! `cargo test -p sori-mp3-enc --release` (inside the workspace, `cargo test --workspace`
//! unifies features and `conformance` turns `experiments` on).

#![allow(clippy::too_many_lines)] // one flat list of experiment values

use sori_mp3_enc::{
    lab::{
        AthShape, AttackStereo, EncoderConfig, FastGg, GgSearch, HfHoleFill, MsMaskMono, MsStereo,
        NsProfile, NsScale, OnsetGate, OnsetRule, Outer, Overrides, PsyModel, QuantSearch, SfCap,
        SfRepr, SfSmooth, Sfb21Thr, Sfb21Weight, ShortBudgetWeight, ShortMask, ShortReservoirDraw,
        TemporalPost, Tonality,
    },
    Encoder,
};

/// One override per experiment value (each changes exactly one field from the default).
fn experiments() -> Vec<(&'static str, Overrides)> {
    vec![
        (
            "sf_smooth Equal",
            with(|o| {
                o.sf_smooth = SfSmooth::Equal;
            }),
        ),
        (
            "sf_smooth Scfsi",
            with(|o| {
                o.sf_smooth = SfSmooth::Scfsi { margin_tenths: 5 };
            }),
        ),
        (
            "sf_cap Lower",
            with(|o| {
                o.sf_cap = SfCap::Lower { max_units: 15 };
            }),
        ),
        (
            "hf_hole_fill On",
            with(|o| {
                o.hf_hole_fill = HfHoleFill::On { t_db: 6 };
            }),
        ),
        (
            "quant_search Hull",
            with(|o| {
                o.quant_search = QuantSearch::Hull;
            }),
        ),
        (
            "gg_search Fast",
            with(|o| {
                o.gg_search = GgSearch::Fast(FastGg::default());
            }),
        ),
        (
            "psy_model Fast",
            with(|o| {
                o.psy_model = PsyModel::Fast;
            }),
        ),
        (
            "ms_stereo MsHull",
            with(|o| {
                o.ms_stereo = MsStereo::MsHull;
            }),
        ),
        (
            "ms_stereo MsAlways",
            with(|o| {
                o.ms_stereo = MsStereo::MsAlways;
            }),
        ),
        (
            "ms_mask_mono Reassign",
            with(|o| {
                o.ms_mask_mono = MsMaskMono::Reassign;
            }),
        ),
        (
            "temporal_post Jesteadt",
            with(|o| {
                o.temporal_post = TemporalPost::Jesteadt;
            }),
        ),
        (
            "ath_shape HfCap",
            with(|o| {
                o.ath_shape = AthShape::HfCap(20);
            }),
        ),
        (
            "ns_profile Table",
            with(|o| {
                o.ns_profile = NsProfile::Table(NsScale::Full);
            }),
        ),
        (
            "tonality PredMdct",
            with(|o| {
                o.tonality = Some(Tonality::PredMdct);
            }),
        ),
        (
            "sfb21_thr Extrapolate",
            with(|o| {
                o.sfb21_thr = Sfb21Thr::Extrapolate;
            }),
        ),
        (
            "sfb21_weight Table",
            with(|o| {
                o.sfb21_weight = Sfb21Weight::Table;
            }),
        ),
        (
            "attack_run_cap 2",
            with(|o| {
                o.attack_run_cap = Some(2);
            }),
        ),
        (
            "attack_stereo Both",
            with(|o| {
                o.attack_stereo = AttackStereo::Both;
            }),
        ),
        (
            "attack_onset HalfMax",
            with(|o| {
                o.attack_onset = OnsetRule::HalfMax;
            }),
        ),
        (
            "attack_onset_gate NoPeOnly",
            with(|o| {
                o.attack_onset_gate = OnsetGate::NoPeOnly;
            }),
        ),
        (
            "outer FastV1",
            with(|o| {
                o.outer = Outer::FastV1;
            }),
        ),
        (
            "short_budget_weight W2_0",
            with(|o| {
                o.short_budget_weight = ShortBudgetWeight::W2_0;
            }),
        ),
        (
            "short_reservoir_draw Half",
            with(|o| {
                o.short_reservoir_draw = ShortReservoirDraw::Half;
            }),
        ),
        (
            "sf_repr Bits",
            with(|o| {
                o.sf_repr = SfRepr::Bits;
            }),
        ),
        (
            "short_mask LongFloor",
            with(|o| {
                o.short_mask = ShortMask::LongFloor;
            }),
        ),
    ]
}

/// The defaults with `f` applied (`Overrides` is `non_exhaustive`).
fn with(f: impl FnOnce(&mut Overrides)) -> Overrides {
    let mut o = Overrides::DEFAULT;
    f(&mut o);
    o
}

fn cfg(o: Overrides) -> EncoderConfig {
    EncoderConfig {
        overrides: o,
        ..EncoderConfig::cbr(44_100, 2, 128).with_output_rate(sori_mp3_enc::lab::RateSelect::Input)
    }
}

#[test]
fn defaults_and_plain_switches_are_not_experiments() {
    let d = Overrides::DEFAULT;
    assert!(!d.is_experiment());
    for o in [
        with(|o| {
            o.block_switching = false;
        }),
        with(|o| {
            o.long_blocks_only = true;
        }),
        with(|o| {
            o.flat_mask = true;
        }),
        with(|o| {
            o.no_lowpass = true;
        }),
        with(|o| {
            o.attack_pre_gate_db = None;
        }),
        with(|o| {
            o.attack_alpha_db = 13;
        }),
        with(|o| {
            o.ath_offset_db = -3;
        }),
        with(|o| {
            o.ns_offset = [1, 0, -1];
        }),
        // Fields read only on an experiment path.
        with(|o| {
            o.quant_search = QuantSearch::Gain;
            o.s_band_offset = 1;
        }),
    ] {
        assert!(!o.is_experiment(), "{o:?}");
        assert!(Encoder::new(cfg(o)).is_ok(), "{o:?}");
    }
    for (name, o) in experiments() {
        assert!(o.is_experiment(), "{name}");
    }
}

#[cfg(not(feature = "experiments"))]
#[test]
fn experiments_refused_without_the_feature() {
    for (name, o) in experiments() {
        assert_eq!(
            Encoder::new(cfg(o)).err(),
            Some(sori_mp3_enc::EncodeError::Unsupported(
                sori_mp3_enc::lab::Feature::Experiments
            )),
            "{name}"
        );
    }
}

#[cfg(feature = "experiments")]
#[test]
fn experiments_accepted_with_the_feature() {
    for (name, o) in experiments() {
        assert!(Encoder::new(cfg(o)).is_ok(), "{name}");
    }
}
