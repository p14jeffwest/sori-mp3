//! E-30 (D-0249·D-0263): the 256 stereo default = T-104 `CMpA` — B4 with ATH −12, r3 and
//! `MsAlways`; C29, S2's split, the quantiser-shape and the G/sbg flags stay off — checked on
//! the filled overrides directly, both builds.

use crate::psy::flags::AthShape;
use crate::stream::Overrides;
use crate::{
    MsStereo, NsProfile, NsScale, Outer, Preset, RateMode, RateTable, SfRepr, SfSmooth,
    ShortDrawRule, ShortReservoirDraw,
};

fn fill(preset: Preset, mode: RateMode, fs: u32, channels: u8, o: Overrides) -> Overrides {
    o.with_rate_table(preset, mode, fs, channels, false, true)
}

const R3: ShortReservoirDraw = ShortReservoirDraw::Rule(ShortDrawRule {
    rho: 4,
    cap: 4,
    stop: 0,
    repay: 1,
    keep: 0,
    target: true,
});

/// Normal ∧ CBR 256 ∧ stereo ∧ 44.1/48 kHz: exactly B4 (ATH −12) + r3 + `MsAlways` (+ E-32's
/// `HfCap(5)`).
#[test]
fn cmpa_at_256() {
    let d = Overrides::DEFAULT;
    for fs in [44_100, 48_000] {
        let o = fill(Preset::Normal, RateMode::Cbr { kbps: 256 }, fs, 2, d);
        assert_eq!(o.sf_smooth, SfSmooth::Scfsi { margin_tenths: 30 }, "{fs}");
        assert_eq!(o.sf_repr, SfRepr::Bits, "{fs}");
        assert_eq!(o.ns_profile, NsProfile::Table(NsScale::Full), "{fs}");
        assert_eq!(o.ath_offset_db, -12, "{fs}");
        assert_eq!(o.short_reservoir_draw, R3, "{fs}");
        assert_eq!(o.ms_stereo, MsStereo::MsAlways, "{fs}");
        // E-32 (D-0267): + C41 `HfCap(5)`.
        assert_eq!(o.ath_shape, AthShape::HfCap(5), "{fs}");
        // Not turned on: C29, S2's split, quantiser shape, sbg, G (gg shift / energy match).
        assert_eq!(o.attack_pre_gate_hf, d.attack_pre_gate_hf, "{fs} C29");
        assert_eq!(o.gain_ms_split, d.gain_ms_split, "{fs} split");
        assert_eq!(o.quant_shape, d.quant_shape, "{fs} quant_shape");
        assert_eq!(o.sbg_pre_boost, d.sbg_pre_boost, "{fs} sbg");
        #[cfg(feature = "experiments")]
        {
            assert_eq!(o.gg_shift, d.gg_shift, "{fs} gg_shift");
            assert_eq!(o.energy_match, d.energy_match, "{fs} energy_match");
        }
        // Only those six fields differ from DEFAULT.
        let mut back = o;
        back.sf_smooth = d.sf_smooth;
        back.sf_repr = d.sf_repr;
        back.ns_profile = d.ns_profile;
        back.ath_offset_db = d.ath_offset_db;
        back.short_reservoir_draw = d.short_reservoir_draw;
        back.ms_stereo = d.ms_stereo;
        back.ath_shape = d.ath_shape;
        assert_eq!(back, d, "{fs}: an eighth field was filled");
    }
}

/// Outside: 320 (B4 alone, ATH −6), mono, `Fast`, 224, 32 kHz, ABR/VBR, `RateTable::Off`.
#[test]
fn outside() {
    let d = Overrides::DEFAULT;
    let cbr = RateMode::Cbr { kbps: 256 };
    let o = fill(Preset::Normal, RateMode::Cbr { kbps: 320 }, 44_100, 2, d);
    assert_eq!(o.ath_offset_db, -6);
    assert_eq!(o.ms_stereo, d.ms_stereo);
    assert_eq!(o.short_reservoir_draw, d.short_reservoir_draw);
    assert_eq!(fill(Preset::Normal, cbr, 44_100, 1, d), d, "mono");
    assert_eq!(fill(Preset::Fast, cbr, 44_100, 2, d), d, "Fast");
    assert_eq!(fill(Preset::Normal, cbr, 32_000, 2, d), d, "32 kHz");
    let o224 = fill(Preset::Normal, RateMode::Cbr { kbps: 224 }, 44_100, 2, d);
    assert_eq!(o224, d, "224");
    let mut off = d;
    off.rate_table = RateTable::Off;
    assert_eq!(fill(Preset::Normal, cbr, 48_000, 2, off), off, "Off");
    // ABR 256 (refused by the encoder anyway) keeps E-29's row: B4 with −6, no r3/M/S.
    let abr = fill(Preset::Normal, RateMode::Abr { kbps: 256 }, 44_100, 2, d);
    assert_eq!(abr.ath_offset_db, -6, "ABR");
    assert_eq!(abr.ms_stereo, d.ms_stereo, "ABR");
    assert_eq!(abr.short_reservoir_draw, d.short_reservoir_draw, "ABR");
}

/// Explicit values win field by field; `FastV1` takes B4 with ATH −12 but not r3/`MsAlways`.
#[test]
fn explicit_wins_and_outer_layers() {
    let d = Overrides::DEFAULT;
    let cbr = RateMode::Cbr { kbps: 256 };
    let mut e = d;
    e.ath_offset_db = -6;
    e.ms_stereo = MsStereo::LrOnly;
    let o = fill(Preset::Normal, cbr, 44_100, 2, e);
    assert_eq!(o.ath_offset_db, -6);
    assert_eq!(o.ms_stereo, MsStereo::LrOnly);
    assert_eq!(o.short_reservoir_draw, R3);
    let mut v1 = d;
    v1.outer = Outer::FastV1;
    let o = fill(Preset::Normal, cbr, 48_000, 2, v1);
    assert_eq!(o.ath_offset_db, -12);
    assert_eq!(o.sf_repr, SfRepr::Bits);
    assert_eq!(o.short_reservoir_draw, d.short_reservoir_draw);
    assert_eq!(o.ms_stereo, d.ms_stereo);
}
