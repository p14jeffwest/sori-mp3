//! E-33 (D-0277): the CBR 128 default takes T-112 `128-d33pg` — C39 `gg_shift 4`, Ⓟ+a2
//! (`tonality = PredMdct`, `pm_cap = TbFloor(2)`), C40 `energy_match 10` (C33's lowpass is
//! `EncoderConfig::lowpass_hz`, filled by `validate`). Checked on the filled overrides
//! directly, both builds: what is filled, where, and what an explicit value keeps.

use crate::psy::flags::{PmCap, Tonality};
use crate::stream::Overrides;
use crate::{Outer, Preset, PsyModel, RateMode, RateTable, SfCap};

fn fill_p(preset: Preset, mode: RateMode, fs: u32, channels: u8, o: Overrides) -> Overrides {
    o.with_rate_table(preset, mode, fs, channels, false, true)
}

fn fill(kbps: u16, fs: u32, channels: u8, o: Overrides) -> Overrides {
    fill_p(Preset::Normal, RateMode::Cbr { kbps }, fs, channels, o)
}

fn has_bundle(o: &Overrides) -> bool {
    o.gg_shift == 4
        && o.tonality == Some(Tonality::PredMdct)
        && o.pm_cap == Some(PmCap::TbFloor(2))
        && o.energy_match == 10
}

/// Normal ∧ CBR 128 ∧ 44.1/48 kHz, stereo and mono: all four override values.
#[test]
fn bundle_at_128() {
    let d = Overrides::DEFAULT;
    for fs in [44_100, 48_000] {
        for ch in [1, 2] {
            assert!(has_bundle(&fill(128, fs, ch, d)), "{fs} {ch}");
        }
    }
}

/// Every other rate, `Fast`, 32 kHz, the LSF rates, ABR 128, every VBR step (V3's key is
/// 128) and `RateTable::Off` keep the four at DEFAULT.
#[test]
fn outside_keeps_defaults() {
    let d = Overrides::DEFAULT;
    let none = |o: Overrides, tag: &str| {
        assert_eq!(o.tonality, d.tonality, "{tag}");
        assert_eq!(o.pm_cap, d.pm_cap, "{tag}");
        assert_eq!(o.energy_match, d.energy_match, "{tag}");
    };
    for fs in [44_100, 48_000] {
        for ch in [1, 2] {
            for kbps in [32, 64, 96, 112, 160, 192, 256, 320] {
                // E-43: mono 96 at 44.1/48 kHz takes T-138 G1a (`e43_tests`).
                if kbps == 96 && ch == 1 {
                    continue;
                }
                // E-49: mono 64·112 take the 128 bundle by the mono key (`e49_tests`).
                if (kbps == 64 || kbps == 112) && ch == 1 {
                    let off = Overrides {
                        no_mono_bundle_key: true,
                        ..d
                    };
                    none(fill(kbps, fs, ch, off), "mono key off");
                    continue;
                }
                none(fill(kbps, fs, ch, d), "other rate");
            }
            none(
                fill_p(Preset::Fast, RateMode::Cbr { kbps: 128 }, fs, ch, d),
                "Fast",
            );
            // E-50: ABR 128 inherits CBR 128 (T-146 `d2`); its off switch keeps ABR's key.
            let no_d2 = Overrides {
                no_abr_d2_128_160: true,
                ..d
            };
            none(
                fill_p(Preset::Normal, RateMode::Abr { kbps: 128 }, fs, ch, no_d2),
                "ABR",
            );
            for quality in 0..=9 {
                none(
                    fill_p(Preset::Normal, RateMode::Vbr { quality }, fs, ch, d),
                    "VBR",
                );
            }
        }
    }
    none(fill(128, 32_000, 2, d), "32 kHz");
    none(fill(128, 24_000, 2, d), "LSF");
    let mut off = d;
    off.rate_table = RateTable::Off;
    assert_eq!(fill(128, 44_100, 2, off), off, "Off");
}

/// `no_energy_match` keeps C40 out, the rest is filled (D-0266 ②).
#[test]
fn no_energy_match_keeps_c40_out() {
    let mut o = Overrides::DEFAULT;
    o.no_energy_match = true;
    let f = fill(128, 44_100, 2, o);
    assert_eq!(f.energy_match, 0);
    assert_eq!(f.gg_shift, 4);
    assert_eq!(f.pm_cap, Some(PmCap::TbFloor(2)));
}

/// Explicit values win; a2 only with Ⓟ; Ⓟ only on the reference model; C39·C40 only on the
/// α combinations; `FastV1` takes the bundle (E-31's precedent).
#[test]
fn explicit_and_conditions() {
    let d = Overrides::DEFAULT;
    let mut named = d;
    named.gg_shift = 2;
    named.energy_match = 5;
    named.pm_cap = Some(PmCap::NoiseCap(1));
    let got = fill(128, 48_000, 2, named);
    assert_eq!((got.gg_shift, got.energy_match), (2, 5));
    assert_eq!(got.pm_cap, Some(PmCap::NoiseCap(1)));
    let mut chaos = d;
    chaos.tonality = Some(Tonality::ChaosFft);
    let got = fill(128, 44_100, 2, chaos);
    assert_eq!(got.tonality, Some(Tonality::ChaosFft));
    assert_eq!(got.pm_cap, None, "no a2 without Ⓟ");
    assert_eq!(got.energy_match, 10);
    let mut fast = d;
    fast.psy_model = PsyModel::Fast;
    let got = fill(128, 44_100, 2, fast);
    assert_eq!((got.tonality, got.pm_cap), (None, None), "fast model");
    let mut lower = d;
    lower.sf_cap = SfCap::Lower { max_units: 2 };
    let got = fill(128, 44_100, 2, lower);
    assert_eq!((got.gg_shift, got.energy_match), (0, 0), "outside α");
    assert_eq!(got.tonality, Some(Tonality::PredMdct));
    let mut v1 = d;
    v1.outer = Outer::FastV1;
    assert!(has_bundle(&fill(128, 44_100, 1, v1)), "FastV1");
}

/// For the VBR/ABR ≡ CBR comparisons (`e11b`, `e11c`): the CBR 128 `Config` with the
/// caller-mode values of E-33 taken back out (C39, Ⓟ+a2, C40) and its band set to `got`'s
/// (VBR/ABR keep the segment key's table row; CBR 128 runs C33's 17 kHz).
pub(crate) fn undo_d33pg(want: &mut crate::encoder::Config, got: &crate::encoder::Config) {
    assert_eq!(want.gg_shift, 4, "CBR 128 C39");
    assert_eq!(want.energy_match, 10, "CBR 128 C40");
    assert_eq!(want.pm_cap, Some(PmCap::TbFloor(2)), "CBR 128 a2");
    assert_eq!(
        want.psy_flags.tonality,
        Some(Tonality::PredMdct),
        "CBR 128 Ⓟ"
    );
    assert_eq!(
        crate::bandwidth::cut_hz(want.header.sample_rate_hz(), want.cut.long),
        crate::bandwidth::cut_hz(
            want.header.sample_rate_hz(),
            crate::bandwidth::Cutoff::from_hz(want.header.sample_rate_hz(), 17_000)
                .unwrap()
                .long
        ),
        "CBR 128 C33"
    );
    want.gg_shift = 0;
    want.energy_match = 0;
    want.pm_cap = None;
    want.psy_flags.tonality = None;
    want.cut = got.cut;
    want.lowpass_tag = got.lowpass_tag;
}
