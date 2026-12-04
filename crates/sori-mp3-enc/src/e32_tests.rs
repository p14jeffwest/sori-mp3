//! E-32 (D-0249·D-0267): the CBR 256 stereo default takes C41 (`ath_shape = HfCap(5)`, T-110
//! `h5`) on top of E-30's `CMpA`. Checked on the filled overrides directly, both builds: what
//! is filled, what is not (C29, C39, C40, 320), and where.

use crate::psy::flags::AthShape;
use crate::stream::Overrides;
use crate::{Outer, Preset, RateMode, RateTable};

fn fill_p(preset: Preset, mode: RateMode, fs: u32, channels: u8, o: Overrides) -> Overrides {
    o.with_rate_table(preset, mode, fs, channels, false, true)
}

fn fill(kbps: u16, fs: u32, channels: u8, o: Overrides) -> Overrides {
    fill_p(Preset::Normal, RateMode::Cbr { kbps }, fs, channels, o)
}

/// Normal ∧ CBR 256 ∧ stereo ∧ 44.1/48 kHz: `HfCap(5)`; C29, C39, C40 stay at DEFAULT.
#[test]
fn hc5_at_256() {
    let d = Overrides::DEFAULT;
    for fs in [44_100, 48_000] {
        let o = fill(256, fs, 2, d);
        assert_eq!(o.ath_shape, AthShape::HfCap(5), "{fs}");
        assert_eq!(o.attack_pre_gate_hf, d.attack_pre_gate_hf, "{fs} C29");
        assert_eq!(o.gg_shift, d.gg_shift, "{fs} C39");
        #[cfg(feature = "experiments")]
        assert_eq!(o.energy_match, d.energy_match, "{fs} C40");
    }
}

/// 320 stereo keeps `ath_shape` at DEFAULT (B4 alone, E-29); so do mono 256, `Fast` 256,
/// 32 kHz, ABR 256, every VBR step and `RateTable::Off`.
#[test]
fn outside_keeps_ath_shape() {
    let d = Overrides::DEFAULT;
    let none = |o: Overrides, tag: &str| assert_eq!(o.ath_shape, d.ath_shape, "{tag}");
    for fs in [44_100, 48_000] {
        none(fill(320, fs, 2, d), "320");
        none(fill(256, fs, 1, d), "mono 256");
        none(
            fill_p(Preset::Fast, RateMode::Cbr { kbps: 256 }, fs, 2, d),
            "Fast 256",
        );
    }
    none(fill(256, 32_000, 2, d), "32 kHz");
    none(fill(224, 48_000, 2, d), "224");
    none(
        fill_p(Preset::Normal, RateMode::Abr { kbps: 256 }, 44_100, 2, d),
        "ABR",
    );
    for quality in 0..=9 {
        none(
            fill_p(Preset::Normal, RateMode::Vbr { quality }, 44_100, 2, d),
            "VBR",
        );
    }
    let mut off = d;
    off.rate_table = RateTable::Off;
    assert_eq!(fill(256, 44_100, 2, off), off, "Off");
}

/// An explicit `ath_shape` wins; `FastV1` takes `HfCap(5)` too (E-31's C41 precedent).
#[test]
fn explicit_wins_and_fast_v1() {
    let d = Overrides::DEFAULT;
    let mut e = d;
    e.ath_shape = AthShape::HfCap(10);
    assert_eq!(fill(256, 48_000, 2, e).ath_shape, AthShape::HfCap(10));
    let mut v1 = d;
    v1.outer = Outer::FastV1;
    assert_eq!(fill(256, 44_100, 2, v1).ath_shape, AthShape::HfCap(5));
}
