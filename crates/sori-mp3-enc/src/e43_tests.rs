//! E-43 (D-0307 ③·D-0310): the CBR 96 default takes T-138 G1a — PDG (Ⓟ+a2
//! `tonality = PredMdct`, `pm_cap = TbFloor(2)`, C39 `gg_shift 4`, C40 `energy_match 10`) and
//! the C40 reservoir gate `em_resv_gate 1` — on the 32 kHz stream of a 44.1/48 kHz stereo
//! input and on a mono 44.1/48 kHz input. Checked on the filled overrides and on `validate`, both builds: what is filled,
//! where, what the off switch and an explicit value keep, and that ABR 96 stays E-42's.

use crate::psy::flags::{PmCap, Tonality};
use crate::stream::Overrides;
use crate::{EncodeError, EncoderConfig, Outer, Preset, PsyModel, RateMode, RateTable, SfCap};

/// `with_rate_table` on the 32 kHz stream `RateSelect::Auto` takes for a 44.1/48 kHz input.
fn fill_s32(preset: Preset, mode: RateMode, channels: u8, o: Overrides) -> Overrides {
    o.with_rate_table(preset, mode, 32_000, channels, true, true)
}

fn cbr96(o: Overrides) -> Overrides {
    fill_s32(Preset::Normal, RateMode::Cbr { kbps: 96 }, 2, o)
}

fn has_g1a(o: &Overrides) -> bool {
    o.gg_shift == 4
        && o.tonality == Some(Tonality::PredMdct)
        && o.pm_cap == Some(PmCap::TbFloor(2))
        && o.energy_match == 10
        && o.em_resv_gate == 1
}

fn has_none(o: &Overrides) -> bool {
    let d = Overrides::DEFAULT;
    o.gg_shift == d.gg_shift
        && o.tonality == d.tonality
        && o.pm_cap == d.pm_cap
        && o.energy_match == d.energy_match
        && o.em_resv_gate == d.em_resv_gate
}

/// Normal ∧ CBR 96 ∧ the 32 kHz stream of a resampled stereo input, or mono at 44.1/48 kHz:
/// all five values.
#[test]
fn g1a_at_96() {
    let d = Overrides::DEFAULT;
    assert!(has_g1a(&cbr96(d)));
    // E-49 (D-0331): mono 96 takes its key row (192 less ATH −6, no PDG96) — G1a only with
    // the key switched off.
    let off = Overrides {
        no_mono_bundle_key: true,
        ..d
    };
    for fs in [44_100, 48_000] {
        let o = off.with_rate_table(
            Preset::Normal,
            RateMode::Cbr { kbps: 96 },
            fs,
            1,
            false,
            true,
        );
        assert!(has_g1a(&o), "mono {fs}");
    }
}

/// Stereo 96 on a 44.1/48 kHz stream, a native 32 kHz input (stereo and mono), the LSF rates,
/// `Fast`, ABR 96 (E-42 inherits CBR 96's fills — not G1a), every VBR step (V5·V6 key 96),
/// other CBR rates and `RateTable::Off` keep the five at DEFAULT.
#[test]
fn outside_keeps_defaults() {
    let d = Overrides::DEFAULT;
    let cbr = |kbps| RateMode::Cbr { kbps };
    for fs in [44_100, 48_000] {
        let o = d.with_rate_table(Preset::Normal, cbr(96), fs, 2, false, true);
        assert!(has_none(&o), "{fs} stereo input rate kept");
        for kbps in [64, 80, 112, 128] {
            let o = d.with_rate_table(Preset::Normal, cbr(kbps), fs, 1, false, true);
            assert!(!has_g1a(&o), "mono {fs} CBR {kbps}");
            // E-49: mono 64·80·112 take their key's stereo bundle; without it, none.
            let off = Overrides {
                no_mono_bundle_key: true,
                ..d
            };
            let o = off.with_rate_table(Preset::Normal, cbr(kbps), fs, 1, false, true);
            assert!(has_none(&o) || kbps == 128, "mono {fs} CBR {kbps} key off");
        }
        let a = d.with_rate_table(
            Preset::Normal,
            RateMode::Abr { kbps: 96 },
            fs,
            1,
            false,
            true,
        );
        assert!(has_none(&a), "mono ABR 96 {fs}");
    }
    let native = d.with_rate_table(Preset::Normal, cbr(96), 32_000, 2, false, true);
    assert!(has_none(&native), "native 32 kHz");
    assert!(
        has_none(&fill_s32(Preset::Normal, cbr(96), 1, d)),
        "mono 32 kHz"
    );
    assert!(has_none(&fill_s32(Preset::Fast, cbr(96), 2, d)), "Fast");
    for kbps in [80, 88, 96, 100, 104, 112] {
        let a = fill_s32(Preset::Normal, RateMode::Abr { kbps }, 2, d);
        // E-42 inherits from 96 up; below 96 the pre-E-42 path (E-46, D-0316 ②).
        assert_eq!(
            a.abr_inherit_segment,
            kbps >= 96,
            "ABR {kbps} inherits (E-42/E-46)"
        );
        assert!(has_none(&a), "ABR {kbps}");
    }
    for quality in 0..=9 {
        let v = fill_s32(Preset::Normal, RateMode::Vbr { quality }, 2, d);
        assert!(has_none(&v), "V{quality}");
    }
    for kbps in [64, 80, 112] {
        assert!(has_none(&cbr96_at(kbps)), "CBR {kbps}");
    }
    for fs in [22_050, 24_000] {
        let o = d.with_rate_table(Preset::Normal, cbr(96), fs, 2, true, true);
        assert!(has_none(&o), "LSF {fs}");
    }
    let mut off = d;
    off.rate_table = RateTable::Off;
    assert_eq!(cbr96(off), off, "Off");
}

fn cbr96_at(kbps: u16) -> Overrides {
    fill_s32(
        Preset::Normal,
        RateMode::Cbr { kbps },
        2,
        Overrides::DEFAULT,
    )
}

/// D-0266 ②: `no_96_bundle` keeps all of G1a out (the rest of the 96 bundle stays);
/// `no_energy_match` keeps C40 and its gate out, the rest of PDG is filled.
#[test]
fn off_switches() {
    let d = Overrides::DEFAULT;
    let mut no = d;
    no.no_96_bundle = true;
    let f = cbr96(no);
    assert!(has_none(&f), "no_96_bundle");
    let mut on = cbr96(d);
    on.gg_shift = f.gg_shift;
    on.tonality = f.tonality;
    on.pm_cap = f.pm_cap;
    on.energy_match = f.energy_match;
    on.em_resv_gate = f.em_resv_gate;
    on.no_96_bundle = true;
    assert_eq!(on, f, "only the five fields differ");
    let mut nem = d;
    nem.no_energy_match = true;
    let f = cbr96(nem);
    assert_eq!((f.energy_match, f.em_resv_gate), (0, 0), "no_energy_match");
    assert_eq!(f.gg_shift, 4);
    assert_eq!(f.tonality, Some(Tonality::PredMdct));
    assert_eq!(f.pm_cap, Some(PmCap::TbFloor(2)));
}

/// Explicit values win; a2 only with Ⓟ; Ⓟ only on the reference model; C39·C40 (and so
/// the gate) only on the α combinations — E-33's conditions.
#[test]
fn explicit_and_conditions() {
    let d = Overrides::DEFAULT;
    let mut named = d;
    named.gg_shift = 2;
    named.energy_match = 5;
    named.em_resv_gate = 3;
    named.pm_cap = Some(PmCap::NoiseCap(1));
    let got = cbr96(named);
    assert_eq!(
        (got.gg_shift, got.energy_match, got.em_resv_gate),
        (2, 5, 3)
    );
    assert_eq!(got.pm_cap, Some(PmCap::NoiseCap(1)));
    let mut chaos = d;
    chaos.tonality = Some(Tonality::ChaosFft);
    let got = cbr96(chaos);
    assert_eq!(got.tonality, Some(Tonality::ChaosFft));
    assert_eq!(got.pm_cap, None, "no a2 without Ⓟ");
    assert_eq!((got.energy_match, got.em_resv_gate), (10, 1));
    let mut fast = d;
    fast.psy_model = PsyModel::Fast;
    let got = cbr96(fast);
    assert_eq!((got.tonality, got.pm_cap), (None, None), "fast model");
    let mut lower = d;
    lower.sf_cap = SfCap::Lower { max_units: 2 };
    let got = cbr96(lower);
    assert_eq!(
        (got.gg_shift, got.energy_match, got.em_resv_gate),
        (0, 0, 0),
        "outside α"
    );
    assert_eq!(got.tonality, Some(Tonality::PredMdct));
    let mut v1 = d;
    v1.outer = Outer::FastV1;
    // FastV1 has no 32 kHz stream (`s32_stream_rate` asks for `Draw`), but the fill itself
    // does not look at the outer layer (E-33's precedent).
    assert!(has_g1a(&cbr96(v1)), "fill on FastV1");
}

/// `validate`: the CBR 96 stereo default from 44.1/48 kHz runs G1a on the 32 kHz stream, mono
/// on the input rate; `no_96_bundle` = no G1a there; ABR 96 has none.
#[cfg(feature = "resample")]
#[test]
fn validate_runs_g1a() {
    for fs in [44_100, 48_000] {
        let c = EncoderConfig::cbr(fs, 2, 96).validate().unwrap();
        assert_eq!(c.header.sample_rate_hz(), 32_000, "{fs}");
        assert_eq!((c.gg_shift, c.energy_match, c.em_resv_gate), (4, 10, 1));
        assert_eq!(c.pm_cap, Some(PmCap::TbFloor(2)));
        assert_eq!(c.psy_flags.tonality, Some(Tonality::PredMdct));
        let mut off = EncoderConfig::cbr(fs, 2, 96);
        off.overrides.no_96_bundle = true;
        let o = off.validate().unwrap();
        assert_eq!(o.header.sample_rate_hz(), 32_000);
        assert_eq!((o.gg_shift, o.energy_match, o.em_resv_gate), (0, 0, 0));
        assert_eq!((o.pm_cap, o.psy_flags.tonality), (None, None));
        // E-49: mono 96's G1a is behind the key switch now.
        let mut mono = EncoderConfig::cbr(fs, 1, 96);
        mono.overrides.no_mono_bundle_key = true;
        let mono = mono.validate().unwrap();
        assert_eq!(mono.header.sample_rate_hz(), fs, "mono");
        assert_eq!(
            (mono.gg_shift, mono.energy_match, mono.em_resv_gate),
            (4, 10, 1)
        );
        let mut abr = EncoderConfig::cbr(fs, 2, 96);
        abr.mode = RateMode::Abr { kbps: 96 };
        let a = abr.validate().unwrap();
        assert_eq!(a.header.sample_rate_hz(), 32_000, "ABR 96 s32");
        assert_eq!((a.gg_shift, a.energy_match, a.em_resv_gate), (0, 0, 0));
        assert_eq!((a.pm_cap, a.psy_flags.tonality), (None, None), "ABR 96");
    }
}

/// D-0138 ①: an explicit gate is an experiment value — refused without the feature,
/// accepted (1..=8) with it.
#[test]
fn explicit_gate_needs_experiments() {
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    c.overrides.em_resv_gate = 2;
    let r = c.validate();
    if crate::EXPERIMENTS {
        assert_eq!(r.unwrap().em_resv_gate, 2);
    } else {
        assert!(matches!(r, Err(EncodeError::Unsupported(_))), "{r:?}");
    }
}

/// For the VBR/ABR ≡ CBR comparisons (`e11b`, `e11c`): the CBR 96 32 kHz `Config` with the
/// caller-mode values of E-43 taken back out (C39, Ⓟ+a2, C40, the gate).
pub(crate) fn undo_pdg96(want: &mut crate::encoder::Config) {
    assert_eq!(want.gg_shift, 4, "CBR 96 C39");
    assert_eq!(want.energy_match, 10, "CBR 96 C40");
    assert_eq!(want.em_resv_gate, 1, "CBR 96 gate");
    assert_eq!(want.pm_cap, Some(PmCap::TbFloor(2)), "CBR 96 a2");
    assert_eq!(
        want.psy_flags.tonality,
        Some(Tonality::PredMdct),
        "CBR 96 Ⓟ"
    );
    want.gg_shift = 0;
    want.energy_match = 0;
    want.em_resv_gate = 0;
    want.pm_cap = None;
    want.psy_flags.tonality = None;
}
