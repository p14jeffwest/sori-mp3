//! Task E-14b (design 09 §6.10.1, C23; D-0164 ③): `quant_shape_hi = Some(QuantShapeHi {
//! lo, hi, b_hi })` — the hand example (`verify_quant_shape.py` 3), the enc test table ①–⑦
//! of 09 §6.10.1 and the enc measurement report (`#[ignore]`). Compiled with the
//! `experiments` feature only; the E-14 helpers (`e14_tests`) are shared.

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

use sori_mp3_core::tables::{ISO_BIG_VALUE_TABLES, SFB_LONG, SFB_SHORT};
use sori_mp3_core::{BlockType, FrameIter, InfoTag, SideInfo};
use sori_mp3_dec::granule::decode_main_data;
use sori_mp3_dec::reservoir::{Assembled, BitReservoir};
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};

use crate::e04_tests::ffmpeg_decode;
use crate::e05f_tests::zeros_and_fill;
use crate::e14_tests::{captures, check_syntax, inputs, part2_share, row_of, snr_db};
use crate::rate::{self, grouped_sf, init_grouped, init_shaped, shaped_sf, Layout, MAX_BANDS};
use crate::{
    encode_to_vec, EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode, IsoParts,
    QuantSearch, QuantShape, QuantShapeHi, Quantiser, SfCap,
};

/// The two C23 side branches of T-53 (09 §6.10.2): H1 (0, 4, 14), H2 (0, 8, 14).
const H1: QuantShapeHi = QuantShapeHi {
    lo: 0,
    hi: 4,
    b_hi: 14,
};
const H2: QuantShapeHi = QuantShapeHi {
    lo: 0,
    hi: 8,
    b_hi: 14,
};

const fn qh(lo: u8, hi: u8, b_hi: u8) -> QuantShapeHi {
    QuantShapeHi { lo, hi, b_hi }
}

fn cfg_hi(fs: u32, nch: u8, kbps: u16, h: Option<QuantShapeHi>) -> EncoderConfig {
    // E-06f (D-0172): measured with L/R and α 1 elsewhere (the default before D-0172).
    let mut c = cfg_shape(fs, nch, kbps, QuantShape::Mask);
    c.overrides.quant_shape_hi = h;
    c
}

fn cfg_shape(fs: u32, nch: u8, kbps: u16, s: QuantShape) -> EncoderConfig {
    crate::e14_tests::cfg(fs, nch, kbps, s)
}

fn hi_name(h: QuantShapeHi) -> String {
    format!("({}, {}, {})", h.lo, h.hi, h.b_hi)
}

// ---------------------------------------------------------------------------------------
// hand example (09 §6.10.1 손계산 예, verify_quant_shape.py 3) and the short edge table

/// Long granule, non-zero bands sfb 2·7 | 15·18 with `e*` = (−30, −18, −28, −8), `b_hi` =
/// 14: `ē` = −8, `gg0` = 202, `d` = (22, 10, 20, 0); (0, 4) → sf (0, 0 | 5, 0), (0, 8) →
/// (0, 0 | 7, 0) with sfb 15 clamped 10 → 7, (4, 4) → (6, 3 | 5, 0) = `Partial{4}`. And
/// `b^s_hi` = 7 for `b_hi` = 14 at 44.1/48/32 kHz (the table of 09 §6.10.1, with the
/// start frequencies in Hz).
#[test]
fn hand_example_and_short_edge() {
    let lay = Layout::long(0);
    let mut zero = [true; MAX_BANDS];
    let mut es = [rate::E_MAX; MAX_BANDS];
    let bands = [2usize, 7, 15, 18];
    for (&b, e) in bands.iter().zip([-30, -18, -28, -8]) {
        zero[b] = false;
        es[b] = e;
    }
    let gg0 = 202u8;
    let rows: [(QuantShapeHi, [u8; 4]); 3] = [
        (qh(0, 4, 14), [0, 0, 5, 0]),
        (qh(0, 8, 14), [0, 0, 7, 0]),
        (qh(4, 4, 14), [6, 3, 5, 0]),
    ];
    for (h, want) in rows {
        let (scale, sf) = grouped_sf(&lay, &zero, &es, gg0, h);
        assert!(!scale, "{}: scale 0", hi_name(h));
        let got: Vec<u8> = bands.iter().map(|&b| sf[b]).collect();
        assert_eq!(got, want, "{}", hi_name(h));
        for b in 0..MAX_BANDS {
            if !bands.contains(&b) {
                assert_eq!(sf[b], 0);
            }
        }
    }
    assert_eq!(
        grouped_sf(&lay, &zero, &es, gg0, qh(4, 4, 14)),
        shaped_sf(&lay, &zero, &es, gg0, 4)
    );
    // sfb 15 (SFMAX 7) wants ⌈8·20/16⌉ = 10 under (0, 8): the one clamped band.
    assert_eq!((8 * 20 + 15) / 16, 10);
    for (fs, long_hz, short_hz) in [
        (44_100u32, 4210u32, 4593u32),
        (48_000, 4416, 4750),
        (32_000, 3500, 3500),
    ] {
        let row = row_of(fs);
        let s = qh(0, 8, 14).short_edge(row);
        assert_eq!(s, 7, "{fs}");
        assert_eq!(u32::from(SFB_LONG[row][14]) * fs / 1152, long_hz, "{fs}");
        assert_eq!(u32::from(SFB_SHORT[row][7]) * fs / 384, short_hz, "{fs}");
        assert!(
            3 * SFB_SHORT[row][6] < SFB_LONG[row][14],
            "{fs}: 6 starts below"
        );
    }
}

// ---------------------------------------------------------------------------------------
// ④ unit properties on real granules (and the (k, k) / (8, 8) identities at the unit level)

/// Every captured unit (blocks on, long + short, 44.1/48/32 kHz, mono + stereo, broadband +
/// clap) × `b_hi` ∈ {1, 7, 14, 20}: the group choice is long `b_hi` / short `b^s_hi`;
/// `(k, k)` = `init_shaped(k)` (so `(8, 8)` = `rate::init`, `(0, 0)` = sf ≡ 0); the steps,
/// zero bands and `gg0` are `init`'s; per band `sf_b = min(⌈k_g·d_b/(8g)⌉, SFMAX_b)` with
/// its group `k_g`, unclipped bands `0 ≤ 8g·sf_b − k_g·d_b < 8g`; `g·sf_b` non-decreasing in
/// `k_lo` (k_hi fixed) and in `k_hi` (k_lo fixed).
#[test]
fn grouped_properties() {
    let (mut units, mut short, mut clipped, mut viol) = (0u64, 0u64, 0u64, 0u64);
    for fs in [44_100u32, 48_000, 32_000] {
        let row = row_of(fs);
        for nch in [1u8, 2] {
            for pcm in inputs(fs, nch, 1.5) {
                for c in captures(cfg_shape(fs, nch, 128, QuantShape::Mask), &pcm) {
                    let lay = c.an.lay;
                    let init = c.init;
                    units += 1;
                    short += u64::from(lay.is_short());
                    for b_hi in [1u8, 7, 14, 20] {
                        let edge = if lay.is_short() {
                            qh(0, 0, b_hi).short_edge(row)
                        } else {
                            usize::from(b_hi)
                        };
                        if lay.is_short() && b_hi == 14 {
                            assert_eq!(edge, 7);
                        }
                        for b in 0..lay.bands() {
                            let sfb = if lay.is_short() { b / 3 } else { b };
                            let want = if sfb < edge { 3 } else { 5 };
                            assert_eq!(qh(3, 5, b_hi).k_of(&lay, b), want, "b_hi {b_hi} b {b}");
                        }
                        for k in 0..=8u8 {
                            let g = init_grouped(&c.an, &c.mask, row, qh(k, k, b_hi));
                            assert_eq!(g, init_shaped(&c.an, &c.mask, row, k), "(k, k) {k}");
                        }
                        let base = i32::from(init.gg0) - 210;
                        // k_lo sweep with k_hi fixed, then k_hi sweep with k_lo fixed.
                        for (sweep_lo, fixed) in [(true, 0u8), (true, 4), (false, 0), (false, 8)] {
                            let mut prev = [0i32; MAX_BANDS];
                            for k in 0..=8u8 {
                                let h = if sweep_lo {
                                    qh(k, fixed, b_hi)
                                } else {
                                    qh(fixed, k, b_hi)
                                };
                                let s = init_grouped(&c.an, &c.mask, row, h);
                                assert_eq!(
                                    (s.gg0, s.zero, s.e_star),
                                    (init.gg0, init.zero, init.e_star)
                                );
                                let g = if s.scale { 4 } else { 2 };
                                for b in 0..MAX_BANDS {
                                    let v = i32::from(s.sf[b]);
                                    if b >= lay.sf_bands() || init.zero[b] {
                                        assert_eq!(v, 0);
                                        continue;
                                    }
                                    let kg = i32::from(h.k_of(&lay, b));
                                    let d = (base - lay.sbg_offset(b) - init.e_star[b]).max(0);
                                    let want = (kg * d + 8 * g - 1) / (8 * g);
                                    let max = i32::from(lay.sfmax(b));
                                    assert_eq!(v, want.min(max), "{} band {b}", hi_name(h));
                                    if want <= max {
                                        let gap = 8 * g * v - kg * d;
                                        if !(0..8 * g).contains(&gap) {
                                            viol += 1;
                                        }
                                    } else {
                                        clipped += 1;
                                    }
                                    if g * v < prev[b] {
                                        viol += 1;
                                    }
                                    prev[b] = g * v;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    println!(
        "E-14b ④: units {units} (short {short}), clipped band·value {clipped}, violations {viol}"
    );
    assert!(units > 1500 && short > 50, "{units} {short}");
    assert_eq!(viol, 0);
}

// ---------------------------------------------------------------------------------------
// ① ② ③ bytes

/// ① `quant_shape_hi = None` set explicitly is the default's bytes (the fingerprint tests
/// cover the default itself in both builds). ② `(8, 8, b)` = `Mask` and ③ `(k, k, b)` =
/// `Partial{k}`, `(0, 0, b)` = `None`, byte for byte — 64/128 × 44.1/48 kHz × mono/stereo
/// (blocks on, the clap input with SHORT granules); ③ at two of the configurations for
/// every `k`, the others `k` ∈ {0, 1, 4, 7}. A non-trivial pair differs.
#[test]
fn bytes_identities() {
    let mut n = 0;
    for fs in [44_100u32, 48_000] {
        for nch in [1u8, 2] {
            let pcm = &inputs(fs, nch, 1.0)[1];
            for kbps in [64u16, 128] {
                let enc = |c: EncoderConfig| encode_to_vec(c, pcm).unwrap();
                let mask = enc(cfg_shape(fs, nch, kbps, QuantShape::Mask));
                assert_eq!(
                    enc(cfg_hi(fs, nch, kbps, None)),
                    mask,
                    "① {fs} {nch} {kbps}"
                );
                for b_hi in [1u8, 14, 20] {
                    assert_eq!(
                        enc(cfg_hi(fs, nch, kbps, Some(qh(8, 8, b_hi)))),
                        mask,
                        "② {fs} {nch} {kbps} b_hi {b_hi}"
                    );
                    n += 1;
                }
                let full = (fs, nch) == (44_100, 2) || (fs, nch, kbps) == (48_000, 1, 64);
                let ks: &[u8] = if full {
                    &[0, 1, 2, 3, 4, 5, 6, 7]
                } else {
                    &[0, 1, 4, 7]
                };
                for &k in ks {
                    let s = if k == 0 {
                        QuantShape::None
                    } else {
                        QuantShape::Partial { eighths: k }
                    };
                    let want = enc(cfg_shape(fs, nch, kbps, s));
                    for b_hi in [7u8, 14] {
                        assert_eq!(
                            enc(cfg_hi(fs, nch, kbps, Some(qh(k, k, b_hi)))),
                            want,
                            "③ {fs} {nch} {kbps} k {k} b_hi {b_hi}"
                        );
                        n += 1;
                    }
                }
                assert_ne!(enc(cfg_hi(fs, nch, kbps, Some(H1))), mask, "H1 = Mask");
            }
        }
    }
    println!("E-14b ①②③: {n} identities");
}

// ---------------------------------------------------------------------------------------
// ⑤ budget, syntax, decode; ⑦ determinism

/// ⑤: H1 (0, 4, 14) and H2 (0, 8, 14) × 64/128 × 44.1/48 kHz × mono/stereo × (broadband,
/// clap), blocks on: our decoder conceals nothing and returns N samples, the syntax and
/// budget hold (09 §6.10 ⑤ checks); ffmpeg decodes the stereo 44.1 kHz streams.
#[test]
fn streams_are_valid() {
    let mut streams = 0;
    for fs in [44_100u32, 48_000] {
        for nch in [1u8, 2] {
            for (i, pcm) in inputs(fs, nch, 1.5).into_iter().enumerate() {
                for kbps in [64u16, 128] {
                    for h in [H1, H2] {
                        let what = format!("{fs} {nch}ch {kbps} input {i} {}", hi_name(h));
                        let mp3 = encode_to_vec(cfg_hi(fs, nch, kbps, Some(h)), &pcm).unwrap();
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
                            if let Some(y) = ffmpeg_decode(&mp3, "e14b_stream.mp3") {
                                assert!(y.len() >= pcm.len(), "{what}: ffmpeg length");
                            }
                        }
                        streams += 1;
                    }
                }
            }
        }
    }
    assert_eq!(streams, 32);
}

/// ⑦: two encodes give the same bytes, and pushing in pieces of 1, 577 and 8195 samples
/// per channel gives the one-call bytes (H1, H2; stereo clap, 44.1 kHz 128 and 48 kHz 64).
#[test]
fn deterministic() {
    for (fs, kbps) in [(44_100u32, 128u16), (48_000, 64)] {
        let pcm = &inputs(fs, 2, 1.0)[1];
        for h in [H1, H2] {
            let c = cfg_hi(fs, 2, kbps, Some(h));
            let mp3 = encode_to_vec(c, pcm).unwrap();
            assert_eq!(mp3, encode_to_vec(c, pcm).unwrap());
            for step in [1usize, 577, 8195] {
                let mut c = c;
                c.info_tag = InfoTagMode::Placeholder;
                let mut e = Encoder::new(c).unwrap();
                let mut out = Vec::new();
                for part in pcm.chunks(step * 2) {
                    e.push(part).unwrap();
                    e.drain_into(&mut out);
                }
                e.flush().unwrap();
                e.drain_into(&mut out);
                let tag = e.info_frame().unwrap();
                out[..tag.len()].copy_from_slice(tag);
                assert_eq!(out, mp3, "{fs} {kbps} {} step {step}", hi_name(h));
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// ⑥ refusals

/// 09 §6.10.1 플래그와 조합: `lo`/`hi` > 8 and `b_hi` ∉ 1..=20 → `QuantShapeHiRange`;
/// with `quant_shape ≠ Mask` → `QuantShapeBoth`; LSF → `QuantShapeLsf`; `Hull`·`IsoLoop`·
/// `Flat`·`sf_cap = Lower` → `QuantShapeCombo`; the independent flags are accepted, and
/// `is_experiment` flags any `Some`.
#[test]
fn refused() {
    let err = |c: EncoderConfig| Encoder::new(c).err();
    let un = |f| Some(EncodeError::Unsupported(f));
    for h in [
        qh(9, 0, 14),
        qh(0, 9, 14),
        qh(255, 8, 14),
        qh(0, 4, 0),
        qh(0, 4, 21),
        qh(0, 4, 255),
    ] {
        assert_eq!(
            err(cfg_hi(44_100, 2, 128, Some(h))),
            un(Feature::QuantShapeHiRange)
        );
    }
    for h in [qh(0, 0, 1), qh(8, 8, 20), H1] {
        assert_eq!(err(cfg_hi(44_100, 2, 128, Some(h))), None, "{}", hi_name(h));
    }
    for s in [QuantShape::None, QuantShape::Partial { eighths: 4 }] {
        let mut c = cfg_hi(44_100, 2, 128, Some(H1));
        c.overrides.quant_shape = s;
        assert_eq!(err(c), un(Feature::QuantShapeBoth));
    }
    for h in [H1, qh(8, 8, 14)] {
        assert_eq!(
            err(cfg_hi(22_050, 2, 64, Some(h))),
            un(Feature::QuantShapeLsf)
        );
        assert_eq!(
            err(cfg_hi(24_000, 1, 32, Some(h))),
            un(Feature::QuantShapeLsf)
        );
        let combos: [fn(&mut EncoderConfig); 5] = [
            |c| c.overrides.quant_search = QuantSearch::Hull,
            |c| c.overrides.quant_search = QuantSearch::IsoLoop(IsoParts::Full),
            |c| c.overrides.quantiser = Quantiser::Flat,
            |c| c.overrides.sf_cap = SfCap::Lower { max_units: 2 },
            |c| c.overrides.sf_cap = SfCap::Lower { max_units: 15 },
        ];
        for (i, set) in combos.iter().enumerate() {
            let mut c = cfg_hi(44_100, 2, 128, Some(h));
            set(&mut c);
            assert_eq!(err(c), un(Feature::QuantShapeCombo), "combo {i}");
        }
        let mut c = cfg_hi(44_100, 2, 128, Some(h));
        c.overrides.sf_repr = crate::SfRepr::Bits;
        c.overrides.sf_smooth = crate::SfSmooth::Equal;
        c.overrides.hf_hole_fill = crate::HfHoleFill::On { t_db: 6 };
        c.overrides.ms_stereo = crate::MsStereo::MsRule;
        assert_eq!(err(c), None);
    }
    let mut o = crate::Overrides::DEFAULT;
    assert!(!o.is_experiment());
    o.quant_shape_hi = Some(qh(8, 8, 14));
    assert!(o.is_experiment());
}

// ---------------------------------------------------------------------------------------
// measurement report (E-14b 완료 조건 ⑤ — report only)

/// Long granule-channel bands sfb 14–20 that decode all zero though they lie below the
/// granule's last non-zero line ("holes" above 4.2 kHz), over all such bands below it:
/// `(holes, bands)`.
fn hi_holes(mp3: &[u8]) -> (u64, u64) {
    let mut res = BitReservoir::new();
    let (mut holes, mut bands) = (0u64, 0u64);
    for (k, f) in FrameIter::new(mp3).enumerate() {
        if k == 0 && InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
            continue;
        }
        let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
        let Ok(Assembled::Ready(main)) = res.push(&f.header, f.bytes, &si) else {
            continue;
        };
        let md = decode_main_data(&f.header, &si, &main, &ISO_BIG_VALUE_TABLES);
        let row = sori_mp3_core::tables::sfb_table_index(&f.header);
        for gr in 0..2 {
            for ch in 0..usize::from(f.header.channels()) {
                let g = &si.gr[gr][ch];
                if g.window_switching_flag && g.block_type == BlockType::Short {
                    continue;
                }
                let is = &md.granules[gr][ch].is;
                let Some(last) = is.iter().rposition(|&v| v != 0) else {
                    continue;
                };
                for b in 14..=20 {
                    let (lo, hi) = (
                        usize::from(SFB_LONG[row][b]),
                        usize::from(SFB_LONG[row][b + 1]),
                    );
                    if hi > last {
                        break;
                    }
                    bands += 1;
                    holes += u64::from(is[lo..hi].iter().all(|&v| v == 0));
                }
            }
        }
    }
    (holes, bands)
}

/// H1·H2 against `Mask`, `Partial{1}` and `None` × CBR 64·128 on the E-14 items (first
/// 10 s, stereo: mono items as L = R at the file level), the default otherwise (blocks on,
/// G 15, `Gain`, `LrOnly`): decoded SNR, part-2 share, sfb 14–20 hole share, bit usage.
/// Items: `refs/extra/corpus` (make-extra-corpus.sh) and `refs/odaq/corpus`
/// (make-odaq-corpus.sh).
#[test]
#[ignore = "E-14b measurement report (needs the corpora; release build)"]
fn e14b_report() {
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
    let names = ["Mask", "1/8", "None", "H1 (0,4,14)", "H2 (0,8,14)"];
    let mk = |fs: u32, kbps: u16, i: usize| -> EncoderConfig {
        match i {
            0 => cfg_shape(fs, 2, kbps, QuantShape::Mask),
            1 => cfg_shape(fs, 2, kbps, QuantShape::Partial { eighths: 1 }),
            2 => cfg_shape(fs, 2, kbps, QuantShape::None),
            3 => cfg_hi(fs, 2, kbps, Some(H1)),
            _ => cfg_hi(fs, 2, kbps, Some(H2)),
        }
    };
    let mut sum: std::collections::BTreeMap<(u16, usize), [f64; 5]> =
        std::collections::BTreeMap::new();
    let mut found = 0;
    println!("| 항목 | kbps | 갈래 | SNR dB | part2 % | sfb≥14 0 밴드 % | 사용 % |");
    println!("|---|---|---|---|---|---|---|");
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
            for (ci, name) in names.iter().enumerate() {
                let mp3 = encode_to_vec(mk(fs, kbps, ci), &pcm).unwrap();
                let snr = snr_db(&pcm, &mp3);
                let (p2, _) = part2_share(&mp3);
                let (h, b) = hi_holes(&mp3);
                let hole = h as f64 / b.max(1) as f64;
                let (_, _, used) = zeros_and_fill(&mp3);
                println!(
                    "| {item} | {kbps} | {name} | {snr:.2} | {:.2} | {:.2} | {:.1} |",
                    100.0 * p2,
                    100.0 * hole,
                    100.0 * used
                );
                let e = sum.entry((kbps, ci)).or_insert([0.0; 5]);
                e[0] += snr;
                e[1] += p2;
                e[2] += hole;
                e[3] += used;
                e[4] += 1.0;
            }
        }
    }
    println!();
    println!("| kbps | 갈래 | 평균 SNR dB | part2 % | sfb≥14 0 밴드 % | 사용 % |");
    println!("|---|---|---|---|---|---|");
    for ((kbps, ci), v) in &sum {
        println!(
            "| {kbps} | {} | {:.2} | {:.2} | {:.2} | {:.1} |",
            names[*ci],
            v[0] / v[4],
            100.0 * v[1] / v[4],
            100.0 * v[2] / v[4],
            100.0 * v[3] / v[4]
        );
    }
    println!("items found: {found}");
}
