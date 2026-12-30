//! Task E-06f (D-0172): the encoder default is `ms_stereo = MsRule` + `quant_shape = Auto`
//! (α ½ where 09 §6.10 allows it, α 1 bytes elsewhere without an error); the explicit
//! refusals stay. Byte pins of the new and old defaults are in `tests/e06f_default.rs`.
#![allow(
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]

extern crate std;
use std::vec;
use std::vec::Vec;

use crate::stream::{encode_to_vec, EncoderConfig, Preset};
use crate::{
    AthShape, AttackStereo, BandHysteresis, EncodeError, FastEnergy, Feature, GgSearch, HullGg1,
    HullShift, HullWiden, MsMaskMono, MsStereo, MsThreshold, NsProfile, OnsetGate, OnsetRule,
    Outer, Overrides, PsyModel, QuantSearch, QuantShape, SfCap, SfRepr, Sfb21Thr, Sfb21Weight,
    ShortBudgetWeight, ShortMask, ShortReservoirDraw, TemporalPost, Transform,
};

/// Every field of `Overrides::DEFAULT` after D-0172: the E-04g default
/// (`e04g_tests::EXPECTED`) with `ms_stereo = MsRule` and `quant_shape = Auto`.
const DEFAULT: Overrides = Overrides {
    flat_mask: false,
    long_blocks_only: false,
    block_switching: true,
    block_sequence: None,
    no_lowpass: false,
    gg_search: GgSearch::Smallest,
    quant_search: QuantSearch::Gain,
    hull_shift: HullShift::Zero,
    hull_widen: HullWiden::Legacy,
    hull_gg1: HullGg1::Search,
    band_hysteresis: BandHysteresis::Off,
    s_band_offset: 0,
    psy_model: PsyModel::Iso,
    fast_energy: FastEnergy::Mdct2Avg2,
    transform: Transform::Fast,
    ms_stereo: MsStereo::MsRule,
    ms_threshold: MsThreshold::MinLr,
    ms_mask_mono: MsMaskMono::Off,
    attack_alpha_db: 10,
    attack_pre_gate_db: Some(15),
    attack_run_cap: None,
    attack_stereo: AttackStereo::Or,
    attack_onset: OnsetRule::FluxMax,
    attack_onset_gate: OnsetGate::Off,
    temporal_post: TemporalPost::Off,
    ath_offset_db: 0,
    ath_shape: AthShape::Table,
    ns_offset: [0; 3],
    ns_profile: NsProfile::Off,
    tonality: None,
    sfb21_thr: Sfb21Thr::Ratio20,
    sfb21_weight: Sfb21Weight::One,
    outer: Outer::Draw,
    short_budget_weight: ShortBudgetWeight::W1_0,
    short_reservoir_draw: ShortReservoirDraw::Current,
    sf_repr: SfRepr::Rule,
    short_mask: ShortMask::Iso,
    hf_hole_fill: crate::HfHoleFill::Off,
    sf_smooth: crate::SfSmooth::Off,
    sf_cap: crate::SfCap::Clamp,
    #[cfg(feature = "experiments")]
    quantiser: crate::Quantiser::Iso,
    #[cfg(feature = "experiments")]
    start_reservoir: crate::StartReservoir::Off,
    quant_shape: crate::QuantShape::Auto,
    #[cfg(feature = "experiments")]
    quant_shape_hi: None,
    #[cfg(feature = "experiments")]
    gain_ms_mask: crate::stereo::GainMsMask::Ignore,
    #[cfg(feature = "experiments")]
    ms_bit_shift: None,
    gain_ms_split: crate::stereo::GainMsSplit::Equal,
    lsf_quant: crate::LsfQuant::Flat,
    #[cfg(feature = "experiments")]
    lsf_lowpass: crate::LsfLowpass::Table,
    #[cfg(feature = "experiments")]
    overflow_guard: None,
    #[cfg(feature = "experiments")]
    band_floor: None,
    no_region_search: false,
    pm_cap: None,
    #[cfg(feature = "experiments")]
    pm_gate: None,
    #[cfg(feature = "experiments")]
    ms_split_weight: crate::stereo::MsSplitWeight::Lines,
    #[cfg(feature = "experiments")]
    ms_hf_margin_db: 0,
    hf_cap_attack_guard: None,
    #[cfg(feature = "experiments")]
    hf_cap_attack_guard_h: 0,
    #[cfg(feature = "experiments")]
    attack_hf_tonal_guard: None,
    gg_shift: 0,
    energy_match: 0,
    no_energy_match: false,
    #[cfg(feature = "experiments")]
    quant_shape_short: None,
    #[cfg(feature = "experiments")]
    attack_cover_stop: false,
    #[cfg(feature = "experiments")]
    sbg_target: false,
    sbg_pre_boost: 0,
    #[cfg(feature = "experiments")]
    short_draw_gate_db: 0,
    #[cfg(feature = "experiments")]
    short_draw_start: 0,
    #[cfg(feature = "experiments")]
    attack_run_onset: false,
    attack_pre_gate_hf: None,
    rate_table: crate::RateTable::Auto,
    #[cfg(feature = "experiments")]
    vbr_l: None,
    #[cfg(feature = "experiments")]
    vbr_ref: crate::VbrRef::Max,
    #[cfg(feature = "experiments")]
    vbr_ref_cap: crate::LoopCap::DEFAULT,
    #[cfg(feature = "experiments")]
    vbr_ref_dense: None,
    #[cfg(feature = "experiments")]
    vbr_short_dl: 0,
    #[cfg(feature = "experiments")]
    vbr_l_mono: 0,
    #[cfg(feature = "experiments")]
    vbr_mono_seg_old: false,
    vbr_seg_v1: 0,
    vbr_dhgr: false,
    #[cfg(feature = "experiments")]
    vbr_l_schedule: None,
    #[cfg(feature = "experiments")]
    vbr_l_ms_slope: None,
    #[cfg(feature = "experiments")]
    vbr_c29_off: false,
    abr_knobs: crate::abr::AbrKnobs::DEFAULT,
    #[cfg(feature = "experiments")]
    em_off_switch: false,
    #[cfg(feature = "experiments")]
    em_draw_floor: 0,
    #[cfg(feature = "experiments")]
    em_dense_gate: 0,
    em_resv_gate: 0,
    no_96_bundle: false,
    no_v6_mono_column: false,
    no_v7_seg96: false,
    no_v4_c44: false,
    no_v6_c44: false,
    no_mono_bundle_key: false,
    no_vbr_t155: false,
    no_v5_t158: false,
    abr_inherit_segment: false,
    no_abr_inherit: false,
    no_abr_w4: false,
    no_abr_d2_128_160: false,
    no_abr_ms_corr: false,
    no_cbr_ms_corr: false,
    no_vbr_v1_gk: false,
    no_vbr_v4_gk: false,
    no_hf21: false,
    no_rescue: false,
    no_v2_all3: false,
    no_hf_keep: false,
    no_short_dl: false,
    no_c320_qc: false,
    no_c320_s40: false,
    no_v1_light: false,
    no_v1_short_guard: false,
    #[cfg(feature = "experiments")]
    abr_inherit_exclude: 0,
    #[cfg(feature = "experiments")]
    abr_cbr_budget: false,
    #[cfg(feature = "experiments")]
    abr_target_permille: 0,
    #[cfg(feature = "experiments")]
    abr_keep_reset: 0,
    #[cfg(feature = "experiments")]
    abr_guard_head: 0,
    abr_guard_short: 0,
    #[cfg(feature = "experiments")]
    abr_guard_emin: 0,
};

/// D-0172 ①③: only `ms_stereo` and `quant_shape` moved; `EncoderConfig::cbr` and `Default`
/// agree.
#[test]
fn default_fields() {
    assert_eq!(Overrides::DEFAULT, DEFAULT);
    assert_eq!(Overrides::default(), DEFAULT);
    assert_eq!(
        EncoderConfig::cbr(44_100, 2, 128)
            .with_output_rate(crate::RateSelect::Input)
            .overrides,
        DEFAULT
    );
    assert_eq!(
        EncoderConfig::cbr(22_050, 1, 64)
            .with_output_rate(crate::RateSelect::Input)
            .overrides,
        DEFAULT
    );
    assert!(!DEFAULT.is_experiment());
}

/// Stereo test signal: two detuned partials with noise, L/R slightly different.
pub(crate) fn input(fs: u32, nch: u8, n: usize, seed: u64) -> Vec<f32> {
    let mut s = seed | 1;
    let mut rnd = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        (s >> 40) as f32 / (1u64 << 24) as f32 - 0.5
    };
    let w = 2.0 * core::f32::consts::PI / fs as f32;
    let mut out = Vec::with_capacity(n * usize::from(nch));
    for i in 0..n {
        let t = i as f32;
        let a = 0.3 * (w * 440.0 * t).sin() + 0.1 * (w * 2_917.0 * t).sin() + 0.05 * rnd();
        out.push(a);
        if nch == 2 {
            out.push(0.8 * a + 0.1 * (w * 1_233.0 * t).sin() + 0.05 * rnd());
        }
    }
    out
}

fn enc(c: EncoderConfig, fs: u32, nch: u8) -> Result<Vec<u8>, EncodeError> {
    encode_to_vec(c, &input(fs, nch, fs as usize / 2, 5))
}

/// D-0172 ③: where 09 §6.10 refuses α, the default `Auto` gives the α 1 (`Mask`) bytes
/// without an error — LSF rates, `quant_search = Hull`, `sf_cap = Lower`; and the explicit
/// α ½ is refused there as before.
#[test]
fn auto_falls_back_to_mask() {
    let base = |fs: u32, nch: u8| {
        EncoderConfig::cbr(fs, nch, 64).with_output_rate(crate::RateSelect::Input)
    };
    // LSF.
    for (fs, nch) in [(22_050u32, 2u8), (24_000, 1), (16_000, 2)] {
        let a = enc(base(fs, nch), fs, nch).unwrap();
        let mut m = base(fs, nch);
        m.overrides.quant_shape = QuantShape::Mask;
        assert_eq!(a, enc(m, fs, nch).unwrap(), "{fs} {nch}");
        let mut h = base(fs, nch);
        h.overrides.quant_shape = QuantShape::HALF;
        assert_eq!(
            enc(h, fs, nch).err(),
            Some(EncodeError::Unsupported(Feature::QuantShapeLsf))
        );
    }
    // MPEG-1: α ½ is the default, so `Auto` ≠ `Mask` with the gain search …
    let a = enc(base(44_100, 2), 44_100, 2).unwrap();
    let mut m = base(44_100, 2);
    m.overrides.quant_shape = QuantShape::Mask;
    assert_ne!(a, enc(m, 44_100, 2).unwrap());
    let mut h = base(44_100, 2);
    h.overrides.quant_shape = QuantShape::HALF;
    assert_eq!(a, enc(h, 44_100, 2).unwrap());
    // … and `Auto` = `Mask` where α is refused (experiments: the hull search, `Flat`,
    // `quant_shape_hi`; always: `sf_cap = Lower`).
    let mut edits: Vec<fn(&mut Overrides)> = Vec::new();
    if crate::EXPERIMENTS {
        edits.push(|o| o.sf_cap = SfCap::Lower { max_units: 15 });
        edits.push(|o| o.quant_search = QuantSearch::Hull);
    }
    #[cfg(feature = "experiments")]
    {
        edits.push(|o| o.quantiser = crate::Quantiser::Flat);
        edits.push(|o| {
            o.quant_shape_hi = Some(crate::QuantShapeHi {
                lo: 2,
                hi: 6,
                b_hi: 14,
            });
        });
    }
    for (k, e) in edits.iter().enumerate() {
        let mut a = base(44_100, 2);
        e(&mut a.overrides);
        let mut m = a;
        m.overrides.quant_shape = QuantShape::Mask;
        assert_eq!(
            enc(a, 44_100, 2).unwrap(),
            enc(m, 44_100, 2).unwrap(),
            "edit {k}"
        );
        if k < 3 {
            let mut h = base(44_100, 2);
            e(&mut h.overrides);
            h.overrides.quant_shape = QuantShape::HALF;
            assert_eq!(
                enc(h, 44_100, 2).err(),
                Some(EncodeError::Unsupported(Feature::QuantShapeCombo)),
                "edit {k}"
            );
        }
    }
}

/// D-0172: `None` and eighths other than 4 still need `experiments`; `Mask`, α ½ and
/// `LrOnly`/`MsRule` do not.
#[test]
fn experiment_values() {
    let mut o = Overrides::DEFAULT;
    for q in [QuantShape::Auto, QuantShape::Mask, QuantShape::HALF] {
        o.quant_shape = q;
        assert!(!o.is_experiment(), "{q:?}");
    }
    for q in [QuantShape::None, QuantShape::Partial { eighths: 2 }] {
        o.quant_shape = q;
        assert!(o.is_experiment(), "{q:?}");
    }
    o.quant_shape = QuantShape::Auto;
    for (m, exp) in [
        (MsStereo::LrOnly, false),
        (MsStereo::MsRule, false),
        (MsStereo::MsAlways, true),
        (MsStereo::MsHull, true),
    ] {
        o.ms_stereo = m;
        assert_eq!(o.is_experiment(), exp, "{m:?}");
    }
}

/// D-0172 (E-06f ⑥): the new default with the hull path, the (d′) flags, the fast preset,
/// `sf_repr = Bits`, the other outer layers and mono input encodes without an error.
#[test]
fn default_combinations_encode() {
    type Edit = fn(&mut EncoderConfig);
    let mut cases: Vec<(&str, u8, Edit)> = vec![
        ("default stereo", 2, |_| {}),
        ("default mono", 1, |_| {}),
        ("fast preset", 2, |c| c.preset = Preset::Fast),
        ("fast preset mono", 1, |c| c.preset = Preset::Fast),
    ];
    if crate::EXPERIMENTS {
        cases.push(("hull", 2, |c| c.overrides.quant_search = QuantSearch::Hull));
        cases.push(("ms hull + hull", 2, |c| {
            c.overrides.quant_search = QuantSearch::Hull;
            c.overrides.ms_stereo = MsStereo::MsHull;
        }));
        cases.push(("sf_repr bits", 2, |c| c.overrides.sf_repr = SfRepr::Bits));
        cases.push(("fast v1", 2, |c| c.overrides.outer = Outer::FastV1));
        // `Normal` needs the hull search (`OuterNormalGain`, an existing refusal).
        cases.push(("normal outer", 2, |c| {
            c.overrides.outer = Outer::Normal;
            c.overrides.quant_search = QuantSearch::Hull;
        }));
        cases.push(("normal outer mono", 1, |c| {
            c.overrides.outer = Outer::Normal;
            c.overrides.quant_search = QuantSearch::Hull;
        }));
    }
    #[cfg(feature = "experiments")]
    cases.push(("(d′)", 2, |c| {
        c.overrides.ms_stereo = MsStereo::MsHull;
        c.overrides.quant_search = QuantSearch::Hull;
        c.overrides.hull_widen = HullWiden::FineAtZero;
        c.overrides.ms_mask_mono = MsMaskMono::ReassignGated { tau_db: 30 };
    }));
    for fs in [44_100u32, 48_000, 32_000, 22_050] {
        for (name, nch, edit) in &cases {
            // `FastV1`/`Normal` and `sf_repr = Bits` refuse LSF rates (existing refusals).
            if fs < 32_000
                && (name.contains("outer") || name.contains("v1") || name.contains("bits"))
            {
                continue;
            }
            let mut c = EncoderConfig::cbr(fs, *nch, 64).with_output_rate(crate::RateSelect::Input);
            edit(&mut c);
            let r = enc(c, fs, *nch);
            assert!(r.is_ok(), "{fs} {name}: {r:?}");
        }
    }
}

// ---------------------------------------------------------------------------------------
// corpus reports (T-04c 24 items under `refs/`, not committed)

/// The public 24 (T-59 `items-pub.txt`): `refs/odaq/corpus` 11 + `refs/extra/corpus` 13.
fn corpus() -> Vec<(std::string::String, std::path::PathBuf)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let list = std::fs::read_to_string(root.join("crates/conformance/results/t59/items-pub.txt"))
        .unwrap_or_default();
    list.lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|item| {
            ["refs/odaq/corpus", "refs/extra/corpus"]
                .iter()
                .map(|d| root.join(d).join(std::format!("{item}.wav")))
                .find(|p| p.exists())
                .map(|p| (item.into(), p))
        })
        .collect()
}

/// `(frames, M/S frames, switches, Σ part2_3_length, zero units, capacity bits)` — the
/// `conformance fill`/`x7` columns (`stereo::stream_stats` there).
fn stats(mp3: &[u8]) -> [u64; 6] {
    use sori_mp3_core::{FrameIter, InfoTag, SideInfo};
    let mut s = [0u64; 6];
    let mut last = None;
    for (k, f) in FrameIter::new(mp3).enumerate() {
        let h = &f.header;
        if k == 0 && InfoTag::parse_with_header(f.bytes, h).is_ok() {
            continue;
        }
        let si = SideInfo::parse_frame(h, f.bytes).expect("side info");
        let ms = h.ms_stereo();
        s[0] += 1;
        s[1] += u64::from(ms);
        s[2] += u64::from(last.is_some_and(|p| p != ms));
        last = Some(ms);
        for gr in 0..usize::from(si.granules()) {
            for ch in 0..usize::from(h.channels()) {
                let b = u64::from(si.gr[gr][ch].part2_3_length);
                s[3] += b;
                s[4] += u64::from(b == 0);
            }
        }
        s[5] += 8 * (f.bytes.len() - h.main_data_offset()) as u64;
    }
    s
}

/// E-06f ⑦: the new default reproduces T-59 branch (f) (`--ms rule --quant-shape 4 --blocks
/// on --attack-pre-gate 15`, encoder = main `61e23a70`, enc code unchanged up to E-06f's
/// base) — the `fill.tsv`/`x7.tsv` columns of `results/t59/pub/<kbps>/f/` (frames,
/// `Σ part2_3_length`, capacity, zero units, M/S frames, switches) for every public item
/// found under `refs/`.
/// `cargo test -p sori-mp3-enc --release --lib e06f_t59_repro -- --ignored --nocapture`
#[test]
#[ignore = "corpus report (refs/)"]
fn e06f_t59_repro() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../crates/conformance/results/t59/pub");
    let items = corpus();
    std::println!("{} items", items.len());
    let (mut same, mut all) = (0, 0);
    for kbps in [64u16, 128] {
        for (item, path) in &items {
            let Some((fs, nch, x)) = crate::e04b_tests::read_wav(path) else {
                continue;
            };
            let mp3 = encode_to_vec(
                EncoderConfig::cbr(fs, nch as u8, kbps).with_output_rate(crate::RateSelect::Input),
                &x,
            )
            .unwrap();
            let s = stats(&mp3);
            let d = root.join(std::format!("{kbps}/f"));
            let fill = std::fs::read_to_string(d.join(std::format!("{item}.fill.tsv")))
                .unwrap_or_default();
            let f: Vec<&str> = fill.lines().nth(1).unwrap_or("").split('\t').collect();
            let x7 =
                std::fs::read_to_string(d.join(std::format!("{item}.x7.tsv"))).unwrap_or_default();
            let x: Vec<&str> = x7.lines().nth(1).unwrap_or("").split('\t').collect();
            let want_fill = f.get(1..4).map(|v| v.join(" "));
            let got_fill = std::format!("{} {} {}", s[0], s[3], s[5]);
            let want_zero = f.get(6).copied();
            let want_ms = x.get(3..6).map(|v| v.join(" "));
            let got_ms = std::format!("{} {} {}", s[0], s[1], s[2]);
            let ok = want_fill.as_deref() == Some(got_fill.as_str())
                && want_zero == Some(std::format!("{}", s[4]).as_str())
                && (nch == 1 || want_ms.as_deref() == Some(got_ms.as_str()));
            all += 1;
            same += usize::from(ok);
            std::println!(
                "{kbps} {item}: {} — frames/used/capacity {got_fill} (t59 {want_fill:?}), zero {} ({want_zero:?}), frames/ms/switches {got_ms} (t59 {want_ms:?})",
                if ok { "same" } else { "DIFF" },
                s[4]
            );
        }
    }
    std::println!("same {same}/{all}");
    assert_eq!(same, all);
}

/// E-06f ⑧: new default vs old default (`LrOnly` + `Mask`) on the public 24 × CBR 64·128 —
/// M/S frame share and encode speed (× real time, one encode, release build).
/// `cargo test -p sori-mp3-enc --release --lib e06f_report -- --ignored --nocapture`
#[test]
#[ignore = "corpus report (refs/)"]
fn e06f_report() {
    let items = corpus();
    for kbps in [64u16, 128] {
        let mut tot = [[0f64; 3]; 2];
        std::println!("| item | kbps | M/S % new | ×rt old | ×rt new |");
        for (item, path) in &items {
            let Some((fs, nch, x)) = crate::e04b_tests::read_wav(path) else {
                continue;
            };
            let secs = x.len() as f64 / nch as f64 / f64::from(fs);
            let mut row = [0f64; 2];
            let mut ms = 0.0;
            for (k, old) in [true, false].into_iter().enumerate() {
                let mut c = EncoderConfig::cbr(fs, nch as u8, kbps)
                    .with_output_rate(crate::RateSelect::Input);
                if old {
                    c.overrides.ms_stereo = MsStereo::LrOnly;
                    c.overrides.quant_shape = QuantShape::Mask;
                }
                let t = std::time::Instant::now();
                let mp3 = encode_to_vec(c, &x).unwrap();
                let el = t.elapsed().as_secs_f64();
                row[k] = secs / el;
                let s = stats(&mp3);
                if !old {
                    ms = 100.0 * s[1] as f64 / s[0] as f64;
                }
                tot[k][0] += secs;
                tot[k][1] += el;
                if k == 1 {
                    tot[1][2] += ms;
                }
            }
            std::println!(
                "| {item} | {kbps} | {ms:.1} | {:.1} | {:.1} |",
                row[0],
                row[1]
            );
        }
        std::println!(
            "| **all** | {kbps} | {:.1} (mean) | {:.1} | {:.1} |",
            tot[1][2] / items.len() as f64,
            tot[0][0] / tot[0][1],
            tot[1][0] / tot[1][1]
        );
    }
}

/// E-06f ⑨: the new default × CBR 64/128 × 44.1/48/32 kHz stereo (+ 44.1 mono, LSF 22.05
/// stereo): two encodes and push sizes 1/577/4099 give the same bytes, M/S frames occur in
/// the stereo MPEG-1 runs, and our decoder and ffmpeg (when present) decode exactly N samples
/// without concealment.
#[test]
fn new_default_deterministic_and_decodable() {
    use crate::stream::{Encoder, InfoTagMode};
    let mut runs = vec![(44_100u32, 1u8, 64u16), (22_050, 2, 64)];
    for fs in [44_100u32, 48_000, 32_000] {
        for kbps in [64u16, 128] {
            runs.push((fs, 2, kbps));
        }
    }
    for (fs, nch, kbps) in runs {
        // Near-mono stereo (R = 0.9 L + a delayed copy at −20 dB) so the rule picks M/S.
        let mono = crate::e04g_tests::input(fs, 1, 20, 0x0e06_f001 + u64::from(fs));
        let n = mono.len();
        let pcm: Vec<f32> = if nch == 1 {
            mono
        } else {
            (0..n)
                .flat_map(|i| [mono[i], 0.9 * mono[i] + 0.1 * mono[(i + 211) % n]])
                .collect()
        };
        let c = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
        let mp3 = encode_to_vec(c, &pcm).unwrap();
        let tag = std::format!("{fs} {nch} {kbps}");
        assert_eq!(mp3, encode_to_vec(c, &pcm).unwrap(), "{tag}: two encodes");
        for step in [1usize, 577, 4099] {
            let mut c = c;
            c.info_tag = InfoTagMode::Placeholder;
            let mut e = Encoder::new(c).unwrap();
            let mut out = Vec::new();
            for part in pcm.chunks(step * usize::from(nch)) {
                e.push(part).unwrap();
                e.drain_into(&mut out);
            }
            e.flush().unwrap();
            e.drain_into(&mut out);
            let info = e.info_frame().unwrap();
            out[..info.len()].copy_from_slice(info);
            assert!(out == mp3, "{tag}: step {step}");
        }
        let s = stats(&mp3);
        if nch == 2 && fs >= 32_000 {
            assert!(s[1] > 0, "{tag}: no M/S frame");
        }
        std::println!("{tag}: M/S frames {}/{}", s[1], s[0]);
        crate::e04g_tests::decodes_to_n(&mp3, pcm.len(), &tag);
        match crate::e04_tests::ffmpeg_decode(&mp3, &std::format!("e06f_{fs}_{nch}_{kbps}.mp3")) {
            Some(y) => assert_eq!(y.len(), pcm.len(), "{tag}: ffmpeg length"),
            None => std::println!("E-06f {tag}: ffmpeg not found, skipped"),
        }
    }
}
