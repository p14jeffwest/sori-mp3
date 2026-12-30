//! E-04g crate-internal tests (D-0126 ③): block switching on by default again with the (b2)
//! pre-gate at G = 15 — the other fields unchanged, the combinations with the hull path /
//! `MsHull` / `sf_repr = Bits` / the fast preset, determinism and decodability of the new
//! default, and the enc-side measurement (SHORT granule share, speed).

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::too_many_lines,
    clippy::format_push_string
)]

extern crate std;

use alloc::format;
use alloc::vec::Vec;
use std::println;

use sori_mp3_core::BlockType;
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};

use crate::blocks::coded_block_types;
use crate::e04_tests::{burst, ffmpeg_decode, music_with_clicks};
use crate::stream::{encode_to_vec, Encoder, EncoderConfig, InfoTagMode, Preset};
use crate::{
    AthShape, AttackStereo, BandHysteresis, EncodeError, FastEnergy, Feature, GgSearch, HullGg1,
    HullShift, HullWiden, MsMaskMono, MsStereo, MsThreshold, NsProfile, OnsetGate, OnsetRule,
    Outer, Overrides, PsyModel, QuantSearch, SfRepr, Sfb21Thr, Sfb21Weight, ShortBudgetWeight,
    ShortMask, ShortReservoirDraw, TemporalPost, Transform,
};

/// Every field of main `1f0ecaa`'s `Overrides::DEFAULT` (the base of E-04g), with only the
/// two D-0126 ③ fields changed (plus `ns_profile`, added by E-10d after `1f0ecaa`, at its
/// default `Off`).
const EXPECTED: Overrides = Overrides {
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
    ms_stereo: MsStereo::LrOnly,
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
    quant_shape: crate::QuantShape::Mask,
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

/// D-0126 ③: `block_switching = true`, `attack_pre_gate_db = Some(15)`, nothing else moved;
/// `EncoderConfig::cbr` and `Default` agree. E-06f (D-0172) moved `ms_stereo` and
/// `quant_shape` since (`e06f_tests::default_fields`); with those two at their E-04g values
/// the rest is unchanged.
#[test]
fn default_fields() {
    let mut d = Overrides::DEFAULT;
    d.ms_stereo = MsStereo::LrOnly;
    d.quant_shape = crate::QuantShape::Mask;
    assert_eq!(d, EXPECTED);
    assert_eq!(Overrides::default(), Overrides::DEFAULT);
    assert_eq!(
        EncoderConfig::cbr(44_100, 2, 128)
            .with_output_rate(crate::RateSelect::Input)
            .overrides,
        Overrides::DEFAULT
    );
    assert_eq!(
        EncoderConfig::cbr(22_050, 1, 64)
            .with_output_rate(crate::RateSelect::Input)
            .overrides,
        Overrides::DEFAULT
    );
}

/// Music with clicks and castanet-like bursts (SHORT blocks in use), interleaved.
pub(crate) fn input(fs: u32, nch: u8, secs_x10: usize, seed: u64) -> Vec<f32> {
    let n = fs as usize * secs_x10 / 10;
    let mut x = music_with_clicks(n, fs, seed);
    for k in 0..(secs_x10 / 2) {
        burst(&mut x, fs as usize / 9 + k * fs as usize / 6, 0.9, fs);
    }
    if nch == 1 {
        return x;
    }
    x.iter()
        .enumerate()
        .flat_map(|(i, &v)| [v, 0.7 * x[(i + 211) % n]])
        .collect()
}

fn shorts(mp3: &[u8]) -> usize {
    coded_block_types(mp3)
        .iter()
        .filter(|&&t| t == BlockType::Short)
        .count()
}

pub(crate) fn decodes_to_n(mp3: &[u8], n: usize, tag: &str) {
    let d = decode_all(
        mp3,
        DecoderOptions {
            trim: Trim::Gapless,
            output_channels: None,
        },
    );
    assert!(
        d.flags
            .iter()
            .all(|(_, f)| !f.concealed && !f.main_data_missing),
        "{tag}: concealed"
    );
    assert_eq!(d.pcm.len(), n, "{tag}: our decoder length");
}

/// The new default with the hull search, `MsHull`, `sf_repr = Bits` and the fast preset
/// encodes without error (SHORT blocks in use) and decodes to N samples; the refusal rules
/// are unchanged (`short_budget_weight ≠ 1` with the hull search).
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn combinations_encode() {
    type Edit = fn(&mut EncoderConfig);
    let edits: [(&str, Edit); 7] = [
        ("default", |_| {}),
        ("hull", |c| c.overrides.quant_search = QuantSearch::Hull),
        ("mshull+hull", |c| {
            c.overrides.quant_search = QuantSearch::Hull;
            c.overrides.ms_stereo = MsStereo::MsHull;
        }),
        ("bits", |c| c.overrides.sf_repr = SfRepr::Bits),
        ("hull+bits", |c| {
            c.overrides.quant_search = QuantSearch::Hull;
            c.overrides.sf_repr = SfRepr::Bits;
        }),
        ("fast", |c| c.preset = Preset::Fast),
        ("fast+bits+hull", |c| {
            c.preset = Preset::Fast;
            c.overrides.sf_repr = SfRepr::Bits;
            c.overrides.quant_search = QuantSearch::Hull;
        }),
    ];
    for (fs, nch, kbps) in [(44_100u32, 2u8, 64u16), (44_100, 2, 128), (48_000, 1, 96)] {
        let pcm = input(fs, nch, 15, 0x0e04_9001);
        for (name, edit) in edits {
            let mut c =
                EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
            edit(&mut c);
            let mp3 = encode_to_vec(c, &pcm).unwrap();
            let tag = format!("{name} {fs} {nch} {kbps}");
            assert!(shorts(&mp3) > 0, "{tag}: SHORT blocks");
            decodes_to_n(&mp3, pcm.len(), &tag);
        }
    }
    let mut c = EncoderConfig::cbr(44_100, 2, 128).with_output_rate(crate::RateSelect::Input);
    c.overrides.quant_search = QuantSearch::Hull;
    c.overrides.short_budget_weight = ShortBudgetWeight::W1_5;
    assert_eq!(
        Encoder::new(c).err(),
        Some(EncodeError::Unsupported(Feature::ShortWeightHull))
    );
    let mut c = EncoderConfig::cbr(44_100, 2, 128).with_output_rate(crate::RateSelect::Input);
    c.overrides.attack_pre_gate_db = Some(16);
    assert_eq!(
        Encoder::new(c).err(),
        Some(EncodeError::Unsupported(Feature::AttackGateRange))
    );
}

/// The new default × CBR 64/128 × 44.1/48/32 kHz stereo (+ mono 44.1 and LSF 22.05): two
/// encodes and push sizes 1/577/4099 give the same bytes; our decoder (and ffmpeg when
/// present) decodes to exactly N samples.
#[test]
fn new_default_deterministic_and_decodable() {
    let mut runs = alloc::vec![(44_100u32, 1u8, 64u16), (22_050, 2, 64)];
    for fs in [44_100u32, 48_000, 32_000] {
        for kbps in [64u16, 128] {
            runs.push((fs, 2, kbps));
        }
    }
    for (fs, nch, kbps) in runs {
        let pcm = input(fs, nch, 20, 0x0e04_9002 + u64::from(fs));
        let c = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
        let mp3 = encode_to_vec(c, &pcm).unwrap();
        let tag = format!("{fs} {nch} {kbps}");
        assert_eq!(mp3, encode_to_vec(c, &pcm).unwrap(), "{tag}: two encodes");
        assert!(shorts(&mp3) > 0, "{tag}: SHORT blocks");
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
        decodes_to_n(&mp3, pcm.len(), &tag);
        match ffmpeg_decode(&mp3, &format!("e04g_{fs}_{nch}_{kbps}.mp3")) {
            Some(y) => assert_eq!(y.len(), pcm.len(), "{tag}: ffmpeg length"),
            None => println!("E-04g {tag}: ffmpeg not found, skipped"),
        }
    }
}

/// E-04g measurement (enc side): T-04c corpus × CBR 64/128, new default (block switching on,
/// (b2) G 15) vs the former default (`block_switching = false`) — SHORT granule share
/// (granules of channel 0; both channels share the type) for the sustained 19 and the attack
/// 5 apart, and the real-time factor (test build, compare within a run). Reference row:
/// block switching on with the gate off (the explicit `on` before D-0126).
/// `cargo test --release -p sori-mp3-enc --lib e04g_report -- --ignored --nocapture`
#[test]
#[ignore = "needs the T-04c corpus under refs/"]
fn e04g_report() {
    let items = crate::e04b_tests::corpus();
    assert!(!items.is_empty(), "no corpus");
    println!("E-04g corpus: {} items", items.len());
    println!("| kbps | variant | SHORT sustained 19 | SHORT attack 5 | SHORT all | ×realtime |");
    let mut per_item = std::string::String::new();
    for kbps in [64u16, 128] {
        // [variant][set] = (short, granules); [variant] = (secs, audio secs)
        let mut cnt = [[(0usize, 0usize); 2]; 3];
        let mut time = [(0f64, 0f64); 3];
        for (name, fs, nch, x) in &items {
            let set = usize::from(crate::e04b_tests::ATTACK5.contains(&name.as_str()));
            per_item += &format!("| {kbps} | {name} |");
            for (v, (on, gate)) in [(false, Some(15)), (true, Some(15)), (true, None)]
                .into_iter()
                .enumerate()
            {
                let mut c = EncoderConfig::cbr(*fs, *nch as u8, kbps)
                    .with_output_rate(crate::RateSelect::Input);
                c.overrides.block_switching = on;
                c.overrides.attack_pre_gate_db = gate;
                let t = std::time::Instant::now();
                let mp3 = encode_to_vec(c, x).unwrap();
                time[v].0 += t.elapsed().as_secs_f64();
                time[v].1 += x.len() as f64 / (*nch as f64 * f64::from(*fs));
                let b = coded_block_types(&mp3);
                let s = b.iter().filter(|&&t| t == BlockType::Short).count();
                cnt[v][set].0 += s;
                cnt[v][set].1 += b.len();
                per_item += &format!(" {:.2} |", 100.0 * s as f64 / b.len().max(1) as f64);
            }
            per_item += "\n";
        }
        for (v, name) in [
            "old default (off)",
            "new default (on, G 15)",
            "on, gate off (ref.)",
        ]
        .into_iter()
        .enumerate()
        {
            let pct = |(s, n): (usize, usize)| 100.0 * s as f64 / n.max(1) as f64;
            let all = (cnt[v][0].0 + cnt[v][1].0, cnt[v][0].1 + cnt[v][1].1);
            println!(
                "| {kbps} | {name} | {:.2} % ({}/{}) | {:.2} % ({}/{}) | {:.2} % | {:.1} |",
                pct(cnt[v][0]),
                cnt[v][0].0,
                cnt[v][0].1,
                pct(cnt[v][1]),
                cnt[v][1].0,
                cnt[v][1].1,
                pct(all),
                time[v].1 / time[v].0
            );
        }
    }
    println!("\n| kbps | item | SHORT % old | SHORT % new | SHORT % on, gate off |");
    println!("{per_item}");
}
