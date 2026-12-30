//! Task E-14 (design 09 §6.10, C14; D-0164 ②): `quant_shape = {Mask, None, Partial {
//! eighths }}` — the hand example, the enc test table ①–⑦ (with the D-0164 ② reading:
//! `k = 8` ≡ `rate::init`, `Partial{1..=7}`, refusal of `eighths ∉ 1..=7`) and the enc
//! measurement report (`#[ignore]`). Compiled with the `experiments` feature only.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    clippy::doc_markdown,
    clippy::uninlined_format_args,
    clippy::many_single_char_names,
    clippy::needless_range_loop
)]

extern crate std;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use std::println;

use sori_mp3_core::tables::ISO_BIG_VALUE_TABLES;
use sori_mp3_core::tables::SLEN_MPEG1;
use sori_mp3_core::{BlockType, FrameIter, InfoTag, SideInfo};
use sori_mp3_dec::granule::decode_main_data;
use sori_mp3_dec::reservoir::{Assembled, BitReservoir};
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};

use crate::e04_tests::ffmpeg_decode;
use crate::e05c_tests::t26_signal;
use crate::e05f_tests::{clap_signal, zeros_and_fill};
use crate::encoder::{flat_gain, Capture};
use crate::rate::{self, init_shaped, shaped_sf, Layout, MAX_BANDS};
use crate::{
    EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode, IsoParts, QuantSearch, QuantShape,
    Quantiser, SfCap,
};

/// Task E-94b (D-0487): the bytes pinned here predate the Huffman region search (on by
/// default since E-94b) and V2's SHORT-granule `ΔL` (E-95) — every encode of this file takes
/// their off paths (`no_region_search`, `no_short_dl`; `e94b_tests`·`e95_tests` pin the new bytes).
fn encode_to_vec(
    mut c: crate::stream::EncoderConfig,
    pcm: &[f32],
) -> Result<alloc::vec::Vec<u8>, crate::EncodeError> {
    c.overrides.no_region_search = true;
    c.overrides.no_short_dl = true;
    c.overrides.no_c320_qc = true;
    crate::stream::encode_to_vec(c, pcm)
}

/// Task E-94b (D-0487): [`crate::Encoder::new`] on this file's off path (as its
/// `encode_to_vec`).
fn encoder_new(mut c: crate::stream::EncoderConfig) -> Result<Encoder, crate::EncodeError> {
    c.overrides.no_region_search = true;
    c.overrides.no_short_dl = true;
    c.overrides.no_c320_qc = true;
    Encoder::new(c)
}

/// The α grid of the measurement (D-0164 ②): 0, ⅛, ¼, ½, 1.
const GRID: [QuantShape; 5] = [
    QuantShape::None,
    QuantShape::Partial { eighths: 1 },
    QuantShape::Partial { eighths: 2 },
    QuantShape::Partial { eighths: 4 },
    QuantShape::Mask,
];

fn shape_name(s: QuantShape) -> String {
    match s {
        QuantShape::Auto => "Auto".into(),
        QuantShape::Mask => "Mask(1)".into(),
        QuantShape::None => "None(0)".into(),
        QuantShape::Partial { eighths } => format!("{eighths}/8"),
    }
}

pub(crate) fn cfg(fs: u32, nch: u8, kbps: u16, shape: QuantShape) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
    c.overrides.quant_shape = shape;
    // E-06f (D-0172): measured with L/R (the default before D-0172).
    c.overrides.ms_stereo = crate::MsStereo::LrOnly;
    // E-33: the 128 default's C39 (shifted `init`) and C40 (lines after the fit) are not
    // part of these identities — the table-free path, as before E-21.
    c.overrides.rate_table = crate::RateTable::Off;
    c
}

/// Sfb table row of `fs`.
pub(crate) fn row_of(fs: u32) -> usize {
    crate::encoder::Config::new(1, fs, 128).unwrap().sfb_row
}

/// Encode `pcm` with the gain path's per-unit capture on.
pub(crate) fn captures(c: EncoderConfig, pcm: &[f32]) -> Vec<Capture> {
    let mut e = encoder_new(c).unwrap();
    e.coder_mut().capture = Some(Vec::new());
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.coder_mut().capture.take().unwrap()
}

/// Test inputs: the T-26 broadband stereo signal (mono: its left channel) and the clap
/// signal (attacks → SHORT granules).
pub(crate) fn inputs(fs: u32, nch: u8, secs: f32) -> [Vec<f32>; 2] {
    let st = t26_signal((secs * fs as f32) as usize, fs);
    let t = if nch == 2 {
        st
    } else {
        st.iter().step_by(2).copied().collect()
    };
    [t, clap_signal(secs, fs, usize::from(nch), 0.01)]
}

// ---------------------------------------------------------------------------------------
// hand example (09 §6.10 손계산 예, verify_quant_shape.py 1)

/// Long granule, non-zero bands sfb 2·7·13·18 with `e*` = (−30, −18, −28, −8): `ē` = −8,
/// `gg0` = 202, `d` = (22, 10, 20, 0). `eighths 4` (α = ½) gives sf (6, 3, 5, 0), scale 0;
/// the other rows of the table with `k = 2·quarters`.
#[test]
fn hand_example() {
    let lay = Layout::long(0);
    let mut zero = [true; MAX_BANDS];
    let mut es = [rate::E_MAX; MAX_BANDS];
    let bands = [2usize, 7, 13, 18];
    for (&b, e) in bands.iter().zip([-30, -18, -28, -8]) {
        zero[b] = false;
        es[b] = e;
    }
    let gg0 = 202u8;
    // (k, sf at the four bands, steps at gg0)
    let rows: [(u8, [u8; 4], [i32; 4]); 5] = [
        (0, [0, 0, 0, 0], [-8, -8, -8, -8]),
        (2, [3, 2, 3, 0], [-14, -12, -14, -8]),
        (4, [6, 3, 5, 0], [-20, -14, -18, -8]),
        (6, [9, 4, 7, 0], [-26, -16, -22, -8]),
        (8, [11, 5, 7, 0], [-30, -18, -22, -8]),
    ];
    for (k, want, steps) in rows {
        let (scale, sf) = shaped_sf(&lay, &zero, &es, gg0, k);
        assert!(!scale, "k {k}: scale 0");
        for (i, &b) in bands.iter().enumerate() {
            assert_eq!(sf[b], want[i], "k {k} sfb {b}");
            assert_eq!(i32::from(gg0) - 210 - 2 * i32::from(sf[b]), steps[i]);
        }
        for b in 0..MAX_BANDS {
            if !bands.contains(&b) {
                assert_eq!(sf[b], 0, "k {k}: band {b} not coded");
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// ② k = 8 ≡ `rate::init` and ④ `Partial{1..=7}` properties on real granules

/// Every captured unit (blocks on, long + short, 44.1/48/32 kHz, mono + stereo, broadband +
/// clap): `init_shaped(k = 8)` and the ★ line with `k = 8` are `rate::init` exactly; for
/// every `k` the steps, zero bands and `gg0` are `init`'s; `k = 0` is sf ≡ 0 / scale 0.
/// ④: `sf_b = min(⌈k·d_b/(8g)⌉, SFMAX_b)`, unclipped bands `0 ≤ target − step < g`
/// (`0 ≤ 8g·sf_b − k·d_b < 8g`), `g·sf_b` non-decreasing in `k`, zero and sf-less bands 0.
#[test]
fn k8_is_init_and_partial_properties() {
    let (mut long, mut short, mut clipped, mut scale1) = (0u64, 0u64, 0u64, [0u64; 9]);
    for fs in [44_100u32, 48_000, 32_000] {
        let row = row_of(fs);
        for nch in [1u8, 2] {
            for pcm in inputs(fs, nch, 2.0) {
                for c in captures(cfg(fs, nch, 128, QuantShape::Mask), &pcm) {
                    let lay = c.an.lay;
                    let init = c.init;
                    assert_eq!(rate::init(&c.an, &c.mask, row), init, "capture mask");
                    assert_eq!(init_shaped(&c.an, &c.mask, row, 8), init, "k = 8");
                    assert_eq!(
                        shaped_sf(&lay, &init.zero, &init.e_star, init.gg0, 8),
                        (init.scale, init.sf),
                        "★ line, k = 8"
                    );
                    if lay.is_short() {
                        short += 1;
                    } else {
                        long += 1;
                    }
                    let base = i32::from(init.gg0) - 210;
                    let mut prev = [0i32; MAX_BANDS];
                    for k in 0..=8u8 {
                        let s = init_shaped(&c.an, &c.mask, row, k);
                        assert_eq!(
                            (s.gg0, s.zero, s.e_star),
                            (init.gg0, init.zero, init.e_star)
                        );
                        assert_eq!(
                            (s.scale, s.sf),
                            shaped_sf(&lay, &init.zero, &init.e_star, init.gg0, k)
                        );
                        if k == 0 {
                            assert!(!s.scale && s.sf == [0; MAX_BANDS], "k = 0");
                        }
                        scale1[usize::from(k)] += u64::from(s.scale);
                        let g = if s.scale { 4 } else { 2 };
                        for b in 0..MAX_BANDS {
                            let v = i32::from(s.sf[b]);
                            if b >= lay.sf_bands() || init.zero[b] {
                                assert_eq!(v, 0, "k {k} band {b}: not coded");
                                continue;
                            }
                            let d = (base - lay.sbg_offset(b) - init.e_star[b]).max(0);
                            let kd = i32::from(k) * d;
                            let want = (kd + 8 * g - 1) / (8 * g);
                            let max = i32::from(lay.sfmax(b));
                            assert_eq!(v, want.min(max), "k {k} band {b}");
                            if want <= max {
                                let gap = 8 * g * v - kd;
                                assert!((0..8 * g).contains(&gap), "k {k} band {b}: {gap}");
                            } else {
                                clipped += 1;
                            }
                            assert!(g * v >= prev[b], "k {k} band {b}: monotone");
                            prev[b] = g * v;
                        }
                    }
                }
            }
        }
    }
    println!("E-14 ②④: units long {long} short {short}, clipped band·k {clipped}");
    println!("E-14 ②④: scale 1 per k 0..=8 {scale1:?}");
    assert!(long > 2000 && short > 100, "{long} {short}");
    assert!(scale1[8] > 0, "the scale rule is exercised");
}

// ---------------------------------------------------------------------------------------
// ③ None ≈ Flat

/// `None` units: sf ≡ 0, scale 0, part 2 = 0; on units the two quantisers see alike
/// (window gains 0, no zero band with energy — `Flat` has no zero bands) the `None` gain
/// search (09 §5.3) and the `Flat` bisection (09 §4) give the same gain on the same budget
/// in ≥ 99 % of them. Report: decoded SNR of the two streams.
#[test]
fn none_matches_flat() {
    let (mut same, mut compared, mut units) = (0u64, 0u64, 0u64);
    for fs in [44_100u32, 48_000] {
        let row = row_of(fs);
        for kbps in [64u16, 128] {
            for (i, pcm) in inputs(fs, 2, 2.0).into_iter().enumerate() {
                for c in captures(cfg(fs, 2, kbps, QuantShape::None), &pcm) {
                    units += 1;
                    assert!(!c.init.scale && c.init.sf == [0; MAX_BANDS]);
                    assert_eq!(c.sfc.part2, 0);
                    let lay = c.an.lay;
                    let holes = (0..lay.bands()).any(|b| c.init.zero[b] && c.an.energy[b] > 0.0);
                    if lay.sbg != [0; 3] || holes {
                        continue;
                    }
                    let f = rate::search_gg(&c.an, &c.sfc, c.gg0, c.budget, None, row);
                    if f.fallback {
                        continue;
                    }
                    compared += 1;
                    same += u64::from(f.gg == flat_gain(&c.an.x, c.budget, row, lay.block));
                }
                let n = |s| {
                    let mut c = cfg(fs, 2, kbps, s);
                    if s == QuantShape::Mask {
                        c.overrides.quantiser = Quantiser::Flat;
                    }
                    crate::e02_tests::snr(&pcm, &encode_to_vec(c, &pcm).unwrap(), 2)
                };
                println!(
                    "E-14 ③ {fs} {kbps} input {i}: SNR None {:.2} / Flat {:.2} dB",
                    n(QuantShape::None),
                    n(QuantShape::Mask)
                );
            }
        }
    }
    let r = same as f64 / compared.max(1) as f64;
    println!(
        "E-14 ③: units {units}, compared {compared}, same gain {same} ({:.2} %)",
        100.0 * r
    );
    assert!(compared * 2 > units, "{compared} of {units}");
    assert!(r >= 0.99, "{r}");
}

// ---------------------------------------------------------------------------------------
// ① default bytes, ⑤ budget and syntax, ⑦ determinism

/// E-06f (D-0172): the default `Auto` is α ½ at these rates — `Partial { eighths: 4 }` set
/// explicitly gives the default's bytes (the fingerprint tests cover the default itself in
/// both builds); `Mask` (the default before D-0172) changes them.
#[test]
fn mask_is_default_bytes() {
    for fs in [44_100u32, 32_000] {
        for nch in [1u8, 2] {
            let pcm = &inputs(fs, nch, 1.0)[1];
            let d = encode_to_vec(cfg(fs, nch, 128, QuantShape::Auto), pcm).unwrap();
            assert_eq!(
                encode_to_vec(cfg(fs, nch, 128, QuantShape::Partial { eighths: 4 }), pcm).unwrap(),
                d
            );
            assert_ne!(
                encode_to_vec(cfg(fs, nch, 128, QuantShape::Mask), pcm).unwrap(),
                d
            );
        }
    }
}

/// Per frame of `mp3` (the tag frame skipped): side info and the main data our decoder
/// reads; checks `part2_3_length ≤ 4095` = the bits read, |ix| ≤ 8206 and that every
/// frame's main data is there (the reservoir budget held).
pub(crate) fn check_syntax(mp3: &[u8], what: &str) -> (u64, u64) {
    let mut res = BitReservoir::new();
    let (mut granules, mut p23) = (0u64, 0u64);
    for (k, f) in FrameIter::new(mp3).enumerate() {
        if k == 0 && InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
            continue;
        }
        let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
        let Ok(Assembled::Ready(main)) = res.push(&f.header, f.bytes, &si) else {
            panic!("{what}: frame {k}: main data not ready");
        };
        let md = decode_main_data(&f.header, &si, &main, &ISO_BIG_VALUE_TABLES);
        assert!(!md.corrupt, "{what}: frame {k} corrupt");
        for gr in 0..2 {
            for ch in 0..usize::from(f.header.channels()) {
                let g = &si.gr[gr][ch];
                assert!(g.part2_3_length <= 4095);
                assert_eq!(md.granules[gr][ch].bits_used, g.part2_3_length, "{what}");
                assert!(md.granules[gr][ch]
                    .is
                    .iter()
                    .all(|&v| v.unsigned_abs() <= 8206));
                granules += 1;
                p23 += u64::from(g.part2_3_length);
            }
        }
    }
    (granules, p23)
}

/// ⑤: `None`, `Partial{1, 2, 4, 7}` × 64/128 × 44.1/48 kHz × mono/stereo × (broadband,
/// clap), blocks on: our decoder conceals nothing and returns N samples, the syntax and
/// budget hold; ffmpeg decodes the stereo 44.1 kHz streams without a message and with the
/// same length.
#[test]
fn streams_are_valid() {
    let shapes = [
        QuantShape::None,
        QuantShape::Partial { eighths: 1 },
        QuantShape::Partial { eighths: 2 },
        QuantShape::Partial { eighths: 4 },
        QuantShape::Partial { eighths: 7 },
    ];
    let mut streams = 0;
    for fs in [44_100u32, 48_000] {
        for nch in [1u8, 2] {
            for (i, pcm) in inputs(fs, nch, 1.5).into_iter().enumerate() {
                for kbps in [64u16, 128] {
                    for s in shapes {
                        let what = format!("{fs} {nch}ch {kbps} input {i} {}", shape_name(s));
                        let mp3 = encode_to_vec(cfg(fs, nch, kbps, s), &pcm).unwrap();
                        let d = decode_all(
                            &mp3,
                            DecoderOptions {
                                trim: Trim::Gapless,
                                output_channels: None,
                            },
                        );
                        assert!(
                            d.flags
                                .iter()
                                .all(|(_, f)| !f.concealed && !f.main_data_missing),
                            "{what}: concealed"
                        );
                        assert_eq!(d.pcm.len(), pcm.len(), "{what}: length");
                        check_syntax(&mp3, &what);
                        if fs == 44_100 && nch == 2 {
                            if let Some(y) = ffmpeg_decode(&mp3, "e14_stream.mp3") {
                                assert!(y.len() >= pcm.len(), "{what}: ffmpeg length");
                            }
                        }
                        streams += 1;
                    }
                }
            }
        }
    }
    assert_eq!(streams, 80);
}

/// ⑦: two encodes give the same bytes, and pushing in pieces of 1, 577 and 8195 samples
/// per channel gives the one-call bytes (`None`, `Partial{1}`, `Partial{4}`; stereo clap
/// with SHORT granules, 44.1 kHz 128 and 48 kHz 64).
#[test]
fn deterministic() {
    for (fs, kbps) in [(44_100u32, 128u16), (48_000, 64)] {
        let pcm = &inputs(fs, 2, 1.0)[1];
        for s in [
            QuantShape::None,
            QuantShape::Partial { eighths: 1 },
            QuantShape::Partial { eighths: 4 },
        ] {
            let c = cfg(fs, 2, kbps, s);
            let mp3 = encode_to_vec(c, pcm).unwrap();
            assert_eq!(mp3, encode_to_vec(c, pcm).unwrap());
            for step in [1usize, 577, 8195] {
                let mut c = c;
                c.info_tag = InfoTagMode::Placeholder;
                let mut e = encoder_new(c).unwrap();
                let mut out = Vec::new();
                for part in pcm.chunks(step * 2) {
                    e.push(part).unwrap();
                    e.drain_into(&mut out);
                }
                e.flush().unwrap();
                e.drain_into(&mut out);
                let tag = e.info_frame().unwrap();
                out[..tag.len()].copy_from_slice(tag);
                assert_eq!(out, mp3, "{fs} {kbps} {} step {step}", shape_name(s));
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// ⑥ refusals

/// 09 §6.10 조합 규칙: `Hull`·`IsoLoop`·`Flat`·LSF·`sf_cap = Lower` with a shape other
/// than `Mask`, and `eighths ∉ 1..=7`, are `Unsupported`; `Mask` with each of them and the
/// independent flags are accepted.
#[test]
fn refused() {
    let err = |c: EncoderConfig| encoder_new(c).err();
    let un = |f| Some(EncodeError::Unsupported(f));
    for k in [0u8, 8, 9, 255] {
        let c = cfg(44_100, 2, 128, QuantShape::Partial { eighths: k });
        assert_eq!(err(c), un(Feature::QuantShapeRange), "eighths {k}");
    }
    for s in [QuantShape::None, QuantShape::Partial { eighths: 3 }] {
        assert_eq!(err(cfg(22_050, 2, 64, s)), un(Feature::QuantShapeLsf));
        assert_eq!(err(cfg(24_000, 1, 32, s)), un(Feature::QuantShapeLsf));
        let combos: [fn(&mut EncoderConfig); 5] = [
            |c| c.overrides.quant_search = QuantSearch::Hull,
            |c| c.overrides.quant_search = QuantSearch::IsoLoop(IsoParts::Full),
            |c| c.overrides.quantiser = Quantiser::Flat,
            |c| c.overrides.sf_cap = SfCap::Lower { max_units: 2 },
            |c| c.overrides.sf_cap = SfCap::Lower { max_units: 15 },
        ];
        for (i, set) in combos.iter().enumerate() {
            let mut c = cfg(44_100, 2, 128, s);
            set(&mut c);
            assert_eq!(err(c), un(Feature::QuantShapeCombo), "combo {i}");
            // `Mask` with the same flag stays accepted.
            let mut c = cfg(44_100, 2, 128, QuantShape::Mask);
            set(&mut c);
            assert_eq!(err(c), None, "Mask + combo {i}");
        }
        // Independent flags (09 §6.10 표): accepted.
        let mut c = cfg(44_100, 2, 128, s);
        c.overrides.sf_repr = crate::SfRepr::Bits;
        c.overrides.sf_smooth = crate::SfSmooth::Equal;
        c.overrides.hf_hole_fill = crate::HfHoleFill::On { t_db: 6 };
        c.overrides.ms_stereo = crate::MsStereo::MsRule;
        assert_eq!(err(c), None);
    }
    // Feature-off builds have no field; `is_experiment` flags every non-`Mask` value.
    let mut o = crate::Overrides::DEFAULT;
    assert!(!o.is_experiment());
    o.quant_shape = QuantShape::None;
    assert!(o.is_experiment());
}

// ---------------------------------------------------------------------------------------
// measurement report (E-14 완료 조건 ⑥ — report only)

/// Part-2 bits of one granule/channel from the side info (MPEG-1, no mixed blocks).
fn part2_bits(si: &SideInfo, gr: usize, ch: usize) -> u32 {
    let g = &si.gr[gr][ch];
    let (s1, s2) = SLEN_MPEG1[usize::from(g.scalefac_compress)];
    let (s1, s2) = (u32::from(s1), u32::from(s2));
    if g.window_switching_flag && g.block_type == BlockType::Short {
        return 18 * s1 + 18 * s2;
    }
    let groups = [(0..6, s1), (6..11, s1), (11..16, s2), (16..21, s2)];
    groups
        .iter()
        .enumerate()
        .filter(|(i, _)| gr == 0 || !si.scfsi[ch][*i])
        .map(|(_, (r, s))| r.len() as u32 * s)
        .sum()
}

/// Σ part 2 / Σ `part2_3_length` (T-35), `scalefac_scale` share of coded units.
pub(crate) fn part2_share(mp3: &[u8]) -> (f64, f64) {
    let (mut p2, mut p23, mut scale, mut coded) = (0u64, 0u64, 0u64, 0u64);
    for (k, f) in FrameIter::new(mp3).enumerate() {
        if k == 0 && InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
            continue;
        }
        let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
        for gr in 0..2 {
            for ch in 0..usize::from(f.header.channels()) {
                let g = &si.gr[gr][ch];
                p23 += u64::from(g.part2_3_length);
                p2 += u64::from(part2_bits(&si, gr, ch));
                if g.part2_3_length > 0 {
                    coded += 1;
                    scale += u64::from(g.scalefac_scale);
                }
            }
        }
    }
    (
        p2 as f64 / p23.max(1) as f64,
        scale as f64 / coded.max(1) as f64,
    )
}

/// SNR of decoded `mp3` against `pcm` (gapless, whole file), dB.
pub(crate) fn snr_db(pcm: &[f32], mp3: &[u8]) -> f64 {
    let d = decode_all(
        mp3,
        DecoderOptions {
            trim: Trim::Gapless,
            output_channels: None,
        },
    );
    crate::e04_tests::snr_db(pcm, &d.pcm)
}

/// The α grid {0, ⅛, ¼, ½, 1} and `Flat` (V14) × CBR 64·128 on public items (first 10 s,
/// stereo: mono items as L = R at the file level), the default otherwise (blocks on, G 15,
/// `Gain`, `LrOnly`): decoded SNR, part-2 share, `scalefac_scale` share, bit usage, ×rt.
/// Items: `refs/extra/corpus` (make-extra-corpus.sh) and `refs/odaq/corpus`
/// (make-odaq-corpus.sh).
#[test]
#[ignore = "E-14 measurement report (needs the corpora; release build)"]
fn e14_report() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../refs");
    let items = [
        ("extra", "piano-vampire"),
        ("extra", "vocal-solo-vocalise"),
        ("odaq", "acoustic-guitar"),
        ("extra", "vocal-solo-tagalog-b"),
        ("extra", "vocal-solo-english"),
        ("extra", "rock-theme-song"),
        ("odaq", "attack-clapping"),
        ("odaq", "classical-violin"),
    ];
    let mut cols: Vec<(&str, Option<QuantShape>)> = GRID.iter().map(|&s| ("", Some(s))).collect();
    cols.push(("Flat", None));
    let mut sum: std::collections::BTreeMap<(u16, usize), [f64; 5]> =
        std::collections::BTreeMap::new();
    let mut found = 0;
    println!("| 항목 | kbps | 갈래 | SNR dB | part2 % | scale1 % | 사용 % | ×rt |");
    println!("|---|---|---|---|---|---|---|---|");
    for (set, item) in items {
        let path = root.join(format!("{set}/corpus/{item}.wav"));
        let Some((fs, nch, x)) = crate::e04b_tests::read_wav(&path) else {
            println!("{item}: missing");
            continue;
        };
        found += 1;
        let n = x.len().min(10 * fs as usize * nch) / nch;
        let pcm: Vec<f32> = (0..n)
            .flat_map(|i| {
                let l = x[i * nch];
                let r = if nch == 2 { x[i * nch + 1] } else { l };
                [l, r]
            })
            .collect();
        for kbps in [64u16, 128] {
            for (ci, (name, s)) in cols.iter().enumerate() {
                let mut c = cfg(fs, 2, kbps, s.unwrap_or(QuantShape::Mask));
                if s.is_none() {
                    c.overrides.quantiser = Quantiser::Flat;
                }
                let t0 = std::time::Instant::now();
                let mp3 = encode_to_vec(c, &pcm).unwrap();
                let secs = t0.elapsed().as_secs_f64();
                let rt = n as f64 / f64::from(fs) / secs;
                let snr = snr_db(&pcm, &mp3);
                let (p2, sc) = part2_share(&mp3);
                let (_, _, used) = zeros_and_fill(&mp3);
                let label = s.map_or_else(|| String::from(*name), shape_name);
                println!(
                    "| {item} | {kbps} | {label} | {snr:.2} | {:.2} | {:.1} | {:.1} | {rt:.0} |",
                    100.0 * p2,
                    100.0 * sc,
                    100.0 * used
                );
                let e = sum.entry((kbps, ci)).or_insert([0.0; 5]);
                e[0] += snr;
                e[1] += p2;
                e[2] += sc;
                e[3] += used;
                e[4] += 1.0;
            }
        }
    }
    println!();
    println!("| kbps | 갈래 | 평균 SNR dB | part2 % | scale1 % | 사용 % |");
    println!("|---|---|---|---|---|---|");
    for ((kbps, ci), v) in &sum {
        let (name, s) = cols[*ci];
        let label = s.map_or_else(|| String::from(name), shape_name);
        println!(
            "| {kbps} | {label} | {:.2} | {:.2} | {:.1} | {:.1} |",
            v[0] / v[4],
            100.0 * v[1] / v[4],
            100.0 * v[2] / v[4],
            100.0 * v[3] / v[4]
        );
    }
    println!("items found: {found}");
}
