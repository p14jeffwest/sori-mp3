//! E-31 (D-0249·D-0264): the CBR 160 stereo default takes C39 (`gg_shift = 4`, 09 §6.13.1)
//! and C41 (`ath_shape = HfCap(10)`) on top of E-28's bundle. Checked on the filled overrides
//! directly, both builds: what is filled, what is not (C40, 128·192), and where.

use crate::psy::flags::AthShape;
use crate::stream::Overrides;
use crate::{Outer, Preset, RateMode, RateTable, SfCap};

fn fill_mode(mode: RateMode, fs: u32, channels: u8, o: Overrides) -> Overrides {
    o.with_rate_table(Preset::Normal, mode, fs, channels, false, true)
}

fn fill(kbps: u16, fs: u32, channels: u8, o: Overrides) -> Overrides {
    fill_mode(RateMode::Cbr { kbps }, fs, channels, o)
}

/// Normal ∧ CBR 160 ∧ stereo ∧ 44.1/48 kHz: E-28's 128 bundle (unchanged — as 192) plus
/// `gg_shift = 4` and `ath_shape = HfCap(10)`, nothing else.
#[test]
fn c39_c41_at_160() {
    let d = Overrides::DEFAULT;
    for fs in [44_100, 48_000] {
        let o = fill(160, fs, 2, d);
        assert_eq!(o.gg_shift, 4, "{fs}");
        assert_eq!(o.ath_shape, AthShape::HfCap(10), "{fs}");
        // C40 is not part of it (#311).
        #[cfg(feature = "experiments")]
        assert_eq!(o.energy_match, d.energy_match, "{fs} C40");
        // The rest is 192's bundle field for field (without E-36's four 192 values).
        let mut back = o;
        back.gg_shift = d.gg_shift;
        back.ath_shape = d.ath_shape;
        let mut f192 = fill(192, fs, 2, d);
        f192.gg_shift = d.gg_shift;
        f192.ath_shape = d.ath_shape;
        f192.hf_cap_attack_guard = d.hf_cap_attack_guard;
        assert_ne!(
            f192.short_reservoir_draw, back.short_reservoir_draw,
            "{fs}: r3 vs C46"
        );
        f192.short_reservoir_draw = back.short_reservoir_draw;
        assert_eq!(back, f192, "{fs}: a third field differs from 192");
    }
}

/// 128 keeps `ath_shape` at DEFAULT (it takes C39 + C40 since E-33, `e33_tests.rs`); 192
/// takes C39 + C41 since E-36 (`e36_tests.rs`) but not C40.
#[test]
fn not_at_128_192() {
    let d = Overrides::DEFAULT;
    for fs in [44_100, 48_000] {
        assert_eq!(fill(128, fs, 2, d).ath_shape, d.ath_shape, "128 {fs}");
        assert_eq!(fill(192, fs, 2, d).energy_match, d.energy_match, "192 {fs}");
    }
}

/// Outside: mono, `Fast`, 32 kHz, LSF, every other CBR rate, VBR (V1·V2 share the 160 key),
/// ABR and `RateTable::Off`.
#[test]
fn outside_keeps_the_two_fields() {
    let d = Overrides::DEFAULT;
    let none = |o: Overrides, tag: &str| {
        assert_eq!(o.gg_shift, d.gg_shift, "{tag}");
        assert_eq!(o.ath_shape, d.ath_shape, "{tag}");
    };
    none(fill(160, 44_100, 1, d), "mono");
    none(
        d.with_rate_table(
            Preset::Fast,
            RateMode::Cbr { kbps: 160 },
            44_100,
            2,
            false,
            true,
        ),
        "Fast",
    );
    none(fill(160, 32_000, 2, d), "32 kHz");
    none(fill(160, 22_050, 2, d), "22.05 kHz");
    for kbps in [32, 64, 96, 112, 224, 320] {
        none(fill(kbps, 44_100, 2, d), "other rate");
    }
    // 128 takes C39 since E-33 (`e33_tests.rs`), but not C41.
    assert_eq!(fill(128, 44_100, 2, d).ath_shape, d.ath_shape, "128");
    // 256 takes `HfCap(5)` since E-32 (`e32_tests.rs`), but not C39.
    assert_eq!(fill(256, 44_100, 2, d).gg_shift, d.gg_shift, "256");
    for quality in 0..=9 {
        none(fill_mode(RateMode::Vbr { quality }, 44_100, 2, d), "VBR");
    }
    // E-50: ABR 160 inherits CBR 160 (T-146 `d2`); its off switch keeps ABR's own key.
    let no_d2 = Overrides {
        no_abr_d2_128_160: true,
        ..d
    };
    none(
        fill_mode(RateMode::Abr { kbps: 160 }, 44_100, 2, no_d2),
        "ABR",
    );
    let mut off = d;
    off.rate_table = RateTable::Off;
    assert_eq!(fill(160, 48_000, 2, off), off, "Off");
}

/// Explicit values win field by field; C39 is not filled where its own check would refuse it
/// (`sf_cap = Lower`); the `FastV1` outer layer takes both (E-29's precedent: not `Draw`-only).
#[test]
fn explicit_wins_combinations_and_outer_layers() {
    let d = Overrides::DEFAULT;
    let mut both = d;
    both.gg_shift = 2;
    both.ath_shape = AthShape::HfCap(20);
    let o = fill(160, 44_100, 2, both);
    assert_eq!((o.gg_shift, o.ath_shape), (2, AthShape::HfCap(20)));
    let mut cap = d;
    cap.ath_shape = AthShape::HfCap(30);
    let o = fill(160, 44_100, 2, cap);
    assert_eq!((o.gg_shift, o.ath_shape), (4, AthShape::HfCap(30)));
    let mut lower = d;
    lower.sf_cap = SfCap::Lower { max_units: 2 };
    let o = fill(160, 48_000, 2, lower);
    assert_eq!(
        (o.gg_shift, o.ath_shape),
        (0, AthShape::HfCap(10)),
        "sf_cap Lower"
    );
    let mut v1 = d;
    v1.outer = Outer::FastV1;
    let o = fill(160, 48_000, 2, v1);
    assert_eq!(
        (o.gg_shift, o.ath_shape),
        (4, AthShape::HfCap(10)),
        "FastV1"
    );
}

/// An explicit `gg_shift` stays an experiment value (needs the feature); the filled one is
/// read in both builds.
#[test]
fn explicit_gg_shift_is_an_experiment() {
    let mut o = Overrides::DEFAULT;
    assert!(!o.is_experiment());
    o.gg_shift = 4;
    assert!(o.is_experiment());
}
