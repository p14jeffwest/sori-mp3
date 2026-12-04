//! E-29 (D-0249·D-0251): the 256·320 stereo default takes B4's four values only. r3, C29 and
//! S2 v2 (the rest of the 128 bundle) stay off there — checked on the filled overrides
//! directly, both builds.

use crate::stream::Overrides;
use crate::{NsProfile, NsScale, Outer, Preset, RateMode, RateTable, SfRepr, SfSmooth};

fn fill(preset: Preset, kbps: u16, fs: u32, channels: u8, o: Overrides) -> Overrides {
    o.with_rate_table(preset, RateMode::Cbr { kbps }, fs, channels, false, true)
}

/// Normal ∧ CBR 320 ∧ stereo ∧ 44.1/48 kHz: B4's four values, nothing else (256 has been
/// T-104 `CMpA` since E-30, `e30_tests`).
#[test]
fn b4_only_at_320() {
    let d = Overrides::DEFAULT;
    {
        let kbps: u16 = 320;
        for fs in [44_100, 48_000] {
            let o = fill(Preset::Normal, kbps, fs, 2, d);
            assert_eq!(
                o.sf_smooth,
                SfSmooth::Scfsi { margin_tenths: 30 },
                "{kbps} {fs}"
            );
            assert_eq!(o.sf_repr, SfRepr::Bits, "{kbps} {fs}");
            assert_eq!(o.ns_profile, NsProfile::Table(NsScale::Full), "{kbps} {fs}");
            assert_eq!(o.ath_offset_db, -6, "{kbps} {fs}");
            // Not r3, C29, S2 v2.
            assert_eq!(
                o.short_reservoir_draw, d.short_reservoir_draw,
                "{kbps} {fs} r3"
            );
            assert_eq!(
                o.attack_pre_gate_hf, d.attack_pre_gate_hf,
                "{kbps} {fs} C29"
            );
            assert_eq!(o.ms_stereo, d.ms_stereo, "{kbps} {fs} ms");
            assert_eq!(o.gain_ms_split, d.gain_ms_split, "{kbps} {fs} split");
            assert_eq!(o.sbg_pre_boost, d.sbg_pre_boost, "{kbps} {fs} sbg");
            assert_eq!(o.lsf_quant, d.lsf_quant, "{kbps} {fs} lsf");
            // Only those four fields differ from DEFAULT.
            let mut back = o;
            back.sf_smooth = d.sf_smooth;
            back.sf_repr = d.sf_repr;
            back.ns_profile = d.ns_profile;
            back.ath_offset_db = d.ath_offset_db;
            assert_eq!(back, d, "{kbps} {fs}: a fifth field was filled");
        }
    }
}

/// Outside: mono, `Fast`, 224, 32 kHz, `RateTable::Off` keep DEFAULT.
#[test]
fn outside_keeps_default() {
    let d = Overrides::DEFAULT;
    for kbps in [256, 320] {
        assert_eq!(fill(Preset::Normal, kbps, 44_100, 1, d), d, "{kbps} mono");
        assert_eq!(fill(Preset::Fast, kbps, 44_100, 2, d), d, "{kbps} Fast");
        assert_eq!(fill(Preset::Normal, kbps, 32_000, 2, d), d, "{kbps} 32 kHz");
        let mut off = d;
        off.rate_table = RateTable::Off;
        assert_eq!(
            fill(Preset::Normal, kbps, 48_000, 2, off),
            off,
            "{kbps} Off"
        );
    }
    assert_eq!(fill(Preset::Normal, 224, 44_100, 2, d), d, "224");
}

/// Explicit values win field by field; the `FastV1` outer layer takes the B4 values as at 128
/// (they are not `Draw`-only).
#[test]
fn explicit_wins_and_outer_layers() {
    let d = Overrides::DEFAULT;
    let mut e = d;
    e.ath_offset_db = -3;
    let o = fill(Preset::Normal, 320, 44_100, 2, e);
    assert_eq!(o.ath_offset_db, -3);
    assert_eq!(o.sf_repr, SfRepr::Bits);
    let mut v1 = d;
    v1.outer = Outer::FastV1;
    let o = fill(Preset::Normal, 320, 48_000, 2, v1);
    assert_eq!(o.sf_smooth, SfSmooth::Scfsi { margin_tenths: 30 });
    assert_eq!(o.short_reservoir_draw, d.short_reservoir_draw);
}
