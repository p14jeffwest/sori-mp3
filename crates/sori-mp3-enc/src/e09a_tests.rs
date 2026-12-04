//! E-09a tests (design 15 §7 ①②③⑦, task E-09a): the MDCT-domain model — NORM MDCT
//! reuse, the MDST table and the partition map against the design scripts, the MDST error,
//! κ, determinism, decodability, and the reports (sfb thresholds vs the reference model,
//! speed). The default output (`Iso`) is pinned in `tests/e09a_default_md5.rs`.

#![allow(
    clippy::format_push_string,
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::needless_range_loop
)]

extern crate std;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use std::println;

use sori_mp3_core::BlockType;
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};

use crate::analysis::Analysis;
use crate::e04_tests::{
    attack_item, click, coded_blocks, ffmpeg_decode, music_with_clicks, snr_db, Rng, RATES,
};
use crate::encoder::{BlockMode, Config, FrameEncoder};
use crate::hybrid::{invert, mdct36, norm_mdct_of, GranuleSubbands, Hybrid};
use crate::psy::fast::{
    edges, flatness_windows, mdst_estimate, near_edges, FastEnergy, FastPsy, LineMap, PsyModel,
    KAPPA, MDST_ES,
};
use crate::psy::tables;
use crate::psy::{Psy, PsyOut, LONG_SFB};
use crate::stream::Encoder;
use crate::window::ENC_WIN_LONG;
use crate::xform::Transform;
use crate::{encode_to_vec, EncoderConfig, InfoTagMode};

const ENERGIES: [FastEnergy; 3] = [
    FastEnergy::Mdct2,
    FastEnergy::Mdct2Avg2,
    FastEnergy::Mdct2PlusMdstEst,
];

fn ename(e: FastEnergy) -> &'static str {
    match e {
        FastEnergy::Mdct2 => "mdct2",
        FastEnergy::Mdct2Avg2 => "mdct2_avg2",
        FastEnergy::Mdct2PlusMdstEst => "mdct2_plus_mdst_est",
    }
}

fn fast_cfg(fs: u32, nch: u8, kbps: u16, e: FastEnergy) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
    c.overrides.psy_model = PsyModel::Fast;
    c.overrides.fast_energy = e;
    c
}

fn stereo(mono: &[f32]) -> Vec<f32> {
    let n = mono.len();
    mono.iter()
        .enumerate()
        .flat_map(|(i, &v)| [v, 0.7 * mono[(i + 101) % n]])
        .collect()
}

/// Subband samples of one granule.
fn analyse(a: &mut Analysis, x: &[f32; 576]) -> GranuleSubbands {
    let mut sub: GranuleSubbands = [[0.0; 32]; 18];
    for (t, s) in sub.iter_mut().enumerate() {
        let slot: [f32; 32] = core::array::from_fn(|j| x[32 * t + j]);
        *s = a.slot(&slot);
    }
    sub
}

fn granule_of(x: &[f32], g: usize) -> [f32; 576] {
    core::array::from_fn(|i| x.get(576 * g + i).copied().unwrap_or(0.0))
}

// ---------------------------------------------------------------------------------------
// D-0070 ①: one analysis MDCT, shared with NORM blocks

/// The reused path is bit-identical to computing the NORM MDCT again.
#[test]
fn norm_reuse_is_bit_identical() {
    // E-09c: for both transforms.
    for tf in [Transform::Reference, Transform::Fast] {
        norm_reuse_case(tf);
    }
}

fn norm_reuse_case(tf: Transform) {
    let x = music_with_clicks(576 * 40, 44_100, 3);
    let mut a = Analysis::new();
    let (mut h1, mut h2) = (Hybrid::with(tf), Hybrid::with(tf));
    let mut prev = [[0.0f32; 18]; 32];
    for g in 0..40 {
        let sub = analyse(&mut a, &granule_of(&x, g));
        let cur = invert(&sub);
        let pre = norm_mdct_of(&prev, &cur, tf);
        prev = cur;
        let r1 = h1.granule(&sub, BlockType::Normal);
        let r2 = h2.granule_norm_from(&sub, &pre);
        assert!(
            r1.iter().zip(&r2).all(|(p, q)| p.to_bits() == q.to_bits()),
            "granule {g}"
        );
        // Both hybrids carry on identically into a non-NORM block.
        if g % 7 == 6 {
            let s1 = h1.granule(&sub, BlockType::Start);
            let s2 = h2.granule(&sub, BlockType::Start);
            assert_eq!(s1, s2);
            prev = cur;
        }
    }
    assert_eq!(h2.mdcts, 40 / 7);
}

/// With the fast model the coding hybrid computes MDCTs only for non-NORM blocks; the
/// model computes one per granule and channel.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn fast_model_computes_one_mdct_per_norm_block() {
    let n = 576 * 60;
    let pcm = stereo(&music_with_clicks(n, 44_100, 5));
    for (blocks, all_norm) in [(BlockMode::Long, true), (BlockMode::Auto, false)] {
        for e in ENERGIES {
            let mut cfg = Config::new(2, 44_100, 128).unwrap();
            cfg.psy_model = PsyModel::Fast;
            cfg.fast_energy = e;
            cfg.blocks = blocks;
            let mut fe = FrameEncoder::new(cfg);
            let mut out = Vec::new();
            for f in pcm.chunks(1152 * 2) {
                fe.encode_frame(f, &mut out);
            }
            let target = 2 * fe.fed_frames() as usize;
            while fe.blocks.len() < target {
                fe.feed_zero_granule();
                while fe.ready() {
                    fe.code_own_frame(&mut out);
                }
            }
            let non_norm = fe
                .blocks
                .iter()
                .filter(|&&b| b != BlockType::Normal)
                .count() as u64;
            assert_eq!(fe.hybrid_mdcts(), 2 * non_norm, "{blocks:?} {e:?}");
            if all_norm {
                assert_eq!(fe.hybrid_mdcts(), 0);
            } else {
                assert!(non_norm > 0, "{e:?}: no switching in the test signal");
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// 15 §6.3: tables against the design scripts

const MDST_TXT: &str = include_str!("../../../docs/design/tables/fast-psy-mdst.txt");
const C7C8: &str = include_str!("../../../docs/design/tables/psy-c7-c8.txt");

/// `MDST_ES` = `fast-psy-mdst.txt` (54 rows, order, f32 bits; the bits are the rounding of
/// the f64 column).
#[test]
fn mdst_table_equals_design_file() {
    let rows: Vec<(u8, u8, f64, u32)> = MDST_TXT
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            (
                f[0].parse().unwrap(),
                f[1].parse().unwrap(),
                f[2].parse().unwrap(),
                u32::from_str_radix(f[3].trim_start_matches("0x"), 16).unwrap(),
            )
        })
        .collect();
    assert_eq!(rows.len(), MDST_ES.len());
    for (k, (&(r, c, bits), &(fr, fc, v, fb))) in MDST_ES.iter().zip(&rows).enumerate() {
        assert_eq!((r, c, bits), (fr, fc, fb), "row {k}");
        assert_eq!(f32::from_bits(bits), v as f32, "row {k}");
    }
    // Pattern of 15 §2.2: diagonal ±0.637…, ±2 diagonals ±0.211…, boundary entries.
    for &(r, c, bits) in &MDST_ES {
        let v = f32::from_bits(bits).abs();
        let d = (i32::from(r) - i32::from(c)).abs();
        assert!(d == 0 || d == 1 || d == 2, "{r} {c}");
        assert!((v - if d == 0 { 0.637_428_5 } else { 0.211_389_17 }).abs() < 1e-6);
    }
}

/// Per-line partition weights of `verify_fast_psy.py`'s `part_map` (f64, no split): line
/// `j` → `(p, overlap)` for every partition with a positive overlap.
fn script_part_map(widths: &[usize], ratio: f64, lines: usize) -> Vec<Vec<(usize, f64)>> {
    let mut e = Vec::new();
    let mut s = 0usize;
    for &w in widths {
        e.push(((s as f64 - 0.5) * ratio, ((s + w) as f64 - 0.5) * ratio));
        s += w;
    }
    (0..lines)
        .map(|j| {
            e.iter()
                .enumerate()
                .filter_map(|(p, &(a, b))| {
                    let ov = ((j + 1) as f64).min(b) - (j as f64).max(a);
                    (ov > 0.0).then_some((p, ov))
                })
                .collect()
        })
        .collect()
}

/// 15 §6.3, §7 (script 3): the initialisation's line map equals the script's overlap
/// weights on every line of the six tables, except the long half-split lines (15 §3.2),
/// which are exactly ½/½ across the edge; the half-split edge counts are the script's
/// (MPEG-1: 44.1 kHz 3, 48 kHz 8, 32 kHz 7); ≤ 2 partitions and total weight ≤ 1 per
/// line, 1 below the top partition's edge.
#[test]
fn line_map_equals_script() {
    // C7 rows of the design file: widths per (rate, kind), as the script reads them.
    let mut widths: Vec<((String, String), Vec<usize>)> = Vec::new();
    for l in C7C8.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.first() == Some(&"C7") {
            let key = (String::from(f[1]), String::from(f[2]));
            let w: usize = f[4].parse().unwrap();
            match widths.iter_mut().find(|(k, _)| *k == key) {
                Some((_, v)) => v.push(w),
                None => widths.push((key, vec![w])),
            }
        }
    }
    assert_eq!(widths.len(), 6);
    for ((rate, kind), w) in &widths {
        let fs = match rate.as_str() {
            "32" => 32_000,
            "44.1" => 44_100,
            _ => 48_000,
        };
        let t = tables::for_rate(fs).unwrap();
        let long = kind == "long";
        let parts = if long { t.long } else { t.short };
        assert_eq!(
            parts
                .iter()
                .map(|p| usize::from(p.lines))
                .collect::<Vec<_>>(),
            *w
        );
        let (ratio, lines) = if long {
            (1152.0 / 1024.0, 576)
        } else {
            (384.0 / 256.0, 192)
        };
        let want = script_part_map(w, ratio, lines);
        let map = LineMap::new(parts, ratio, lines, long);
        let split: Vec<(usize, usize)> = if long {
            near_edges(&edges(parts, ratio))
        } else {
            Vec::new()
        };
        if long {
            let expect = match fs {
                44_100 => 3,
                48_000 => 8,
                _ => 7,
            };
            assert_eq!(split.len(), expect, "{rate} long half-split edges");
        }
        let top = edges(parts, ratio).last().unwrap().1;
        for j in 0..lines {
            let mut got: Vec<(usize, f32)> = Vec::new();
            let p = usize::from(map.part[j]);
            if map.w0[j] != 0.0 {
                got.push((p, map.w0[j]));
            }
            if map.w1[j] != 0.0 {
                got.push((p + 1, map.w1[j]));
            }
            assert!(got.len() <= 2);
            let sum: f32 = got.iter().map(|g| g.1).sum();
            assert!(sum <= 1.0);
            if ((j + 1) as f64) <= top {
                assert_eq!(sum, 1.0, "{rate} {kind} line {j}");
            }
            // The last edge near a boundary wins (edges are processed in ascending order).
            let at = |m: usize| j + 1 == 18 * m || j == 18 * m;
            if let Some(&(sp, _)) = split.iter().rev().find(|&&(_, m)| at(m)) {
                assert_eq!(got, [(sp - 1, 0.5), (sp, 0.5)], "{rate} split line {j}");
            } else {
                let w: Vec<(usize, f32)> = want[j].iter().map(|&(p, v)| (p, v as f32)).collect();
                assert_eq!(got, w, "{rate} {kind} line {j}");
                // Weights are multiples of 1/16: exact in f32.
                assert!(want[j].iter().all(|&(_, v)| f64::from(v as f32) == v));
            }
        }
        // Flatness windows: ≥ 8 lines (or the whole table), covering the partition.
        if long {
            for (p, &(lo, hi)) in flatness_windows(parts, ratio, lines).iter().enumerate() {
                assert!(hi >= lo && hi - lo + 1 >= 8, "{rate} partition {p}");
                for j in 0..lines {
                    if want[j].iter().any(|&(q, _)| q == p) {
                        assert!((usize::from(lo)..=usize::from(hi)).contains(&j));
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// 15 §7 ②: MDST estimate error

/// 15 §7 ② (script 1c, R-06a §5): random subband sinusoids, 300 of them, granules 1..=5 of
/// 7 — error energy / MDST energy of the sparse estimate = −26.6 dB ± 0.5. `X` is the
/// encoder's own `f32` MDCT (window with 1/9 folded in), the true MDST is `f64`.
#[test]
fn mdst_estimate_error_reproduces_r06a() {
    let pi = core::f64::consts::PI;
    let mut rng = Rng(0x0e09_a002);
    let (mut num, mut den) = (0.0f64, 0.0f64);
    for _ in 0..300 {
        let u = |r: &mut Rng| f64::from(r.uniform()) + 0.5;
        let om = 0.01 + u(&mut rng) * (pi - 0.02);
        let ph = u(&mut rng) * 2.0 * pi;
        let z: Vec<f64> = (0..18 * 8).map(|n| (om * n as f64 + ph).cos()).collect();
        let mut xs = Vec::new();
        let mut ss = Vec::new();
        for t in 0..7 {
            let seg = &z[18 * t..18 * t + 36];
            let zz: [f32; 36] = core::array::from_fn(|k| seg[k] as f32 * ENC_WIN_LONG[0][k]);
            xs.push(mdct36(&zz));
            ss.push(
                (0..18)
                    .map(|i| {
                        (0..36)
                            .map(|k| {
                                let w = (pi / 36.0 * (k as f64 + 0.5)).sin() / 9.0;
                                w * seg[k]
                                    * (pi / 72.0 * (2 * k + 19) as f64 * (2 * i + 1) as f64).sin()
                            })
                            .sum::<f64>()
                    })
                    .collect::<Vec<f64>>(),
            );
        }
        for t in 1..6 {
            let s = mdst_estimate(&xs[t - 1], &xs[t], &xs[t + 1]);
            for i in 0..18 {
                num += (f64::from(s[i]) - ss[t][i]).powi(2);
                den += ss[t][i].powi(2);
            }
        }
    }
    let err = 10.0 * (num / den).log10();
    println!("E-09a 15 §7 ②: sparse MDST estimate error {err:.2} dB (R-06a −26.6)");
    assert!((err + 26.6).abs() <= 0.5, "{err:.2} dB");
}

// ---------------------------------------------------------------------------------------
// 15 §7 ③: κ

/// Run the reference model and the fast model side by side on mono `x` (44.1/48/32 kHz),
/// granule-aligned; `f(g, iso, fast, iso_eb, fast_eb)` for every granule both have.
fn side_by_side(
    fs: u32,
    x: &[f32],
    e: FastEnergy,
    mut f: impl FnMut(usize, &PsyOut, &PsyOut, &[f32], &[f32]),
) {
    let granules = x.len() / 576;
    let mut iso = Psy::new(fs, 1).unwrap();
    let mut fast = FastPsy::new(fs, 1, e, 4).unwrap();
    let mut a = Analysis::new();
    let mut pending: Option<(PsyOut, Vec<f32>)> = None;
    for g in 0..granules {
        let pcm = granule_of(x, g);
        let io = iso.granule(0, &pcm);
        let ieb = iso.work.eb.clone();
        fast.push(0, g as u64, &analyse(&mut a, &pcm));
        if e.lag() == 0 {
            let fo = fast.long(0, g as u64);
            f(g, &io, &fo, &ieb, &fast.work.eb);
        } else {
            if g > 0 {
                let fo = fast.long(0, g as u64 - 1);
                let (pio, pieb) = pending.take().unwrap();
                f(g - 1, &pio, &fo, &pieb, &fast.work.eb);
            }
            pending = Some((io, ieb));
        }
    }
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    percentile(v, 50.0)
}

/// Linear-interpolated percentile of a sorted slice.
fn percentile(v: &[f64], q: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    let pos = q / 100.0 * (v.len() - 1) as f64;
    let (i, fr) = (pos.floor() as usize, pos - pos.floor());
    if i + 1 < v.len() {
        v[i] * (1.0 - fr) + v[i + 1] * fr
    } else {
        v[i]
    }
}

/// 15 §7 ③: white noise — partition energy `eb_fast` (κ-scaled MDCT) vs the reference
/// model's FFT `eb`, mean over granules per partition; the median over partitions of the
/// dB ratio is 0 ± 0.5 dB for every energy estimate and the three MPEG-1 rates
/// (`mdct2_plus_mdst_est` with the ½ of D-0089).
#[test]
fn kappa_matches_fft_energy_on_white_noise() {
    for fs in [44_100u32, 48_000, 32_000] {
        let mut rng = Rng(u64::from(fs) | 1);
        let x: Vec<f32> = (0..576 * 80).map(|_| 0.1 * rng.gauss()).collect();
        for e in ENERGIES {
            let np = tables::for_rate(fs).unwrap().long.len();
            let (mut si, mut sf) = (vec![0.0f64; np], vec![0.0f64; np]);
            side_by_side(fs, &x, e, |g, _, _, ieb, feb| {
                if g >= 4 {
                    for p in 0..np {
                        si[p] += f64::from(ieb[p]);
                        sf[p] += f64::from(feb[p]);
                    }
                }
            });
            let mut d: Vec<f64> = (0..np)
                .filter(|&p| si[p] > 0.0 && sf[p] > 0.0)
                .map(|p| 10.0 * (sf[p] / si[p]).log10())
                .collect();
            let m = median(&mut d);
            println!(
                "E-09a 15 §7 ③ {fs} Hz {}: eb_fast/eb_iso median {m:+.3} dB (5 % {:+.2}, 95 % {:+.2})",
                ename(e),
                percentile(&d, 5.0),
                percentile(&d, 95.0)
            );
            assert!(m.abs() <= 0.5, "{fs} {e:?}: {m:+.3} dB");
        }
    }
    assert_eq!(KAPPA, 3.0 * 33_554_432.0);
}

// ---------------------------------------------------------------------------------------
// 15 §7 ⑦: determinism

/// 15 §7 ⑦: `Fast` with each energy, three push piece sizes → the same bytes.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn fast_output_independent_of_push_pieces() {
    let fs = 44_100u32;
    let n = fs as usize * 2;
    let pcm = stereo(&music_with_clicks(n, fs, 11));
    for e in ENERGIES {
        let cfg = fast_cfg(fs, 2, 128, e);
        let whole = encode_to_vec(cfg, &pcm).unwrap();
        for piece in [1usize, 577, 4096 * 2 + 3] {
            let mut c = cfg;
            c.info_tag = InfoTagMode::Placeholder;
            let mut enc = Encoder::new(c).unwrap();
            let mut out = Vec::new();
            for p in pcm.chunks(piece) {
                enc.push(p).unwrap();
                enc.drain_into(&mut out);
            }
            enc.flush().unwrap();
            enc.drain_into(&mut out);
            let tag = enc.info_frame().unwrap();
            out[..tag.len()].copy_from_slice(tag);
            assert_eq!(out, whole, "{e:?} piece {piece}");
        }
        println!(
            "E-09a 15 §7 ⑦ {}: {} bytes, identical for pieces 1 / 577 / 8195",
            ename(e),
            whole.len()
        );
    }
}

// ---------------------------------------------------------------------------------------
// decodability

/// `Fast` streams decode without errors and with N samples (gapless) in our decoder and in
/// ffmpeg: 6 rates × mono/stereo × CBR 64/128 with the default fast energy, and the other
/// two energies at the MPEG-1 rates (LSF granules use no model yet: the setting must not
/// break them either).
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn fast_streams_decode() {
    let opts = DecoderOptions {
        trim: Trim::Gapless,
        output_channels: None,
    };
    let mut cases = Vec::new();
    for fs in RATES {
        for nch in [1u8, 2] {
            for kbps in [64u16, 128] {
                cases.push((fs, nch, kbps, FastEnergy::Mdct2Avg2));
                if fs >= 32_000 && kbps == 128 {
                    cases.push((fs, nch, kbps, FastEnergy::Mdct2));
                    cases.push((fs, nch, kbps, FastEnergy::Mdct2PlusMdstEst));
                }
            }
        }
    }
    for (fs, nch, kbps, e) in cases {
        let n = fs as usize - 333;
        let mono = music_with_clicks(n, fs, u64::from(fs) + u64::from(kbps));
        let pcm = if nch == 1 {
            mono.clone()
        } else {
            stereo(&mono)
        };
        let mp3 = encode_to_vec(fast_cfg(fs, nch, kbps, e), &pcm).unwrap();
        let d = decode_all(&mp3, opts);
        let ctx = format!("{fs} Hz {nch} ch {kbps} kbps {}", ename(e));
        assert_eq!(d.pcm.len(), n * usize::from(nch), "{ctx}: gapless length");
        for (_, f) in &d.flags {
            assert!(
                !f.crc_failed
                    && !f.side_info_rejected
                    && !f.main_data_missing
                    && f.corrupt_granules == 0,
                "{ctx}: {f:?}"
            );
        }
        let blocks = coded_blocks(&mp3);
        let shorts = blocks.iter().filter(|&&b| b == BlockType::Short).count();
        let snr = snr_db(&pcm, &d.pcm);
        let ff = ffmpeg_decode(&mp3, &format!("e09a_{fs}_{nch}_{kbps}_{}.mp3", ename(e)));
        if let Some(y) = &ff {
            assert_eq!(
                y.len(),
                n * usize::from(nch),
                "{ctx}: ffmpeg gapless length"
            );
        }
        println!(
            "E-09a decode {ctx}: N ok, SHORT {shorts}/{}, SNR {snr:.1} dB, ffmpeg {}",
            blocks.len(),
            ff.map_or("skipped", |_| "ok")
        );
    }
}

// ---------------------------------------------------------------------------------------
// reports (`cargo test --release -p sori-mp3-enc e09a -- --ignored --nocapture`)

/// Synthetic signals of 15 §7 ① at 44.1 kHz (mono, 4 s).
fn report_signals(fs: u32) -> Vec<(&'static str, Vec<f32>)> {
    let n = fs as usize * 4;
    let mut rng = Rng(0x0e09_a001);
    let noise: Vec<f32> = (0..n).map(|_| 0.1 * rng.gauss()).collect();
    let pi2 = 2.0 * core::f32::consts::PI;
    let tones: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f32 / fs as f32;
            0.3 * (pi2 * 1000.3 * t).sin() + 0.3 * (pi2 * 5123.0 * t).sin()
        })
        .collect();
    let mut clicks: Vec<f32> = (0..n).map(|_| 0.001 * rng.gauss()).collect();
    let mut at = 1000;
    while at + 64 < n {
        click(&mut clicks, at, 0.7);
        at += fs as usize / 20;
    }
    let (harp, _) = attack_item(1, n, fs, &mut rng);
    vec![
        ("white noise", noise),
        ("tones 1/5 kHz", tones),
        ("click train", clicks),
        ("harpsichord", harp),
    ]
}

/// 15 §7 ① (report): `fast − iso` long sfb 0..=20 ratio dB, cells with
/// `en_iso ≥ max en_iso − 60 dB` (max over the item), per signal and energy: median, IQR,
/// 5/95 percentiles; then per sfb over all four signals with the alarm rule (|median| >
/// 1.5 dB or the 90 % range beyond ±6 dB).
#[test]
#[ignore = "report (15 §7 ①); run with --ignored --nocapture"]
fn sfb_threshold_report() {
    let fs = 44_100;
    let sig = report_signals(fs);
    for e in ENERGIES {
        let mut per_sfb: Vec<Vec<f64>> = vec![Vec::new(); LONG_SFB];
        println!("E-09a 15 §7 ① {} (fast − iso, dB):", ename(e));
        println!("| 신호 | 칸 | 중앙값 | IQR | 5 % | 95 % |");
        println!("|---|---|---|---|---|---|");
        for (name, x) in &sig {
            let mut cells: Vec<(f64, f64)> = Vec::new(); // (en_iso, d)
            let mut emax = 0.0f64;
            side_by_side(fs, x, e, |g, io, fo, _, _| {
                if g < 3 {
                    return;
                }
                for s in 0..LONG_SFB {
                    let en = f64::from(io.en_l[s]);
                    emax = emax.max(en);
                    let (ri, rf) = (f64::from(io.ratio_l[s]), f64::from(fo.ratio_l[s]));
                    if ri > 0.0 && rf > 0.0 {
                        cells.push((en, 10.0 * (rf / ri).log10()));
                    }
                }
            });
            // Second pass with the item's maximum known.
            let floor = emax * 1e-6;
            let mut d: Vec<f64> = cells.iter().filter(|c| c.0 >= floor).map(|c| c.1).collect();
            let m = median(&mut d);
            println!(
                "| {name} | {} | {m:+.2} | {:.2} | {:+.2} | {:+.2} |",
                d.len(),
                percentile(&d, 75.0) - percentile(&d, 25.0),
                percentile(&d, 5.0),
                percentile(&d, 95.0)
            );
            side_by_side(fs, x, e, |g, io, fo, _, _| {
                if g < 3 {
                    return;
                }
                for s in 0..LONG_SFB {
                    let (ri, rf) = (f64::from(io.ratio_l[s]), f64::from(fo.ratio_l[s]));
                    if ri > 0.0 && rf > 0.0 && f64::from(io.en_l[s]) >= floor {
                        per_sfb[s].push(10.0 * (rf / ri).log10());
                    }
                }
            });
        }
        let mut line = String::from("  sfb medians:");
        let mut alarms = Vec::new();
        for (s, v) in per_sfb.iter_mut().enumerate() {
            let m = median(v);
            let (p5, p95) = (percentile(v, 5.0), percentile(v, 95.0));
            line.push_str(&format!(" {s}:{m:+.1}"));
            if m.abs() > 1.5 || p5 < -6.0 || p95 > 6.0 {
                alarms.push(format!(
                    "sfb {s} (median {m:+.1}, 5 % {p5:+.1}, 95 % {p95:+.1})"
                ));
            }
        }
        println!("{line}");
        println!(
            "  alarms: {}",
            if alarms.is_empty() {
                String::from("none")
            } else {
                alarms.join("; ")
            }
        );
    }
}

/// Speed (report): release, 10 s stereo 44.1 kHz 128 kbps — whole encode `Iso` vs `Fast`
/// with each energy (real-time factor), the model alone per granule/channel, and the SHORT
/// block share on the E-04 attack items with each model.
#[test]
#[ignore = "report (speed, SHORT share); run in release with --ignored --nocapture"]
fn speed_and_short_share_report() {
    use std::time::Instant;
    let fs = 44_100u32;
    let secs = 10.0;
    let n = (secs * fs as f64) as usize;
    let mono = music_with_clicks(n, fs, 21);
    let pcm = stereo(&mono);
    let mut runs = vec![(
        String::from("iso"),
        EncoderConfig::cbr(fs, 2, 128).with_output_rate(crate::RateSelect::Input),
    )];
    for e in ENERGIES {
        runs.push((format!("fast {}", ename(e)), fast_cfg(fs, 2, 128, e)));
    }
    for (name, cfg) in &runs {
        let mut best = f64::MAX;
        for _ in 0..3 {
            let t = Instant::now();
            let mp3 = encode_to_vec(*cfg, &pcm).unwrap();
            best = best.min(t.elapsed().as_secs_f64());
            assert!(!mp3.is_empty());
        }
        println!(
            "E-09a speed {name}: {best:.3} s for {secs} s → {:.1}× real time",
            secs / best
        );
    }
    // Model alone, mono, granule by granule (FastPsy: analysis MDCT `push` + `long`).
    let granules = n / 576;
    let subs: Vec<GranuleSubbands> = {
        let mut a = Analysis::new();
        (0..granules)
            .map(|g| analyse(&mut a, &granule_of(&mono, g)))
            .collect()
    };
    let t = Instant::now();
    let mut iso = Psy::new(fs, 1).unwrap();
    let mut acc = 0.0f32;
    for g in 0..granules {
        acc += iso.granule(0, &granule_of(&mono, g)).pe;
    }
    let t_iso = t.elapsed().as_secs_f64();
    println!(
        "E-09a model iso: {:.2} µs/granule (pe sum {acc:.0})",
        1e6 * t_iso / granules as f64
    );
    for e in ENERGIES {
        let mut fast = FastPsy::new(fs, 1, e, 4).unwrap();
        let t = Instant::now();
        for (g, s) in subs.iter().enumerate() {
            fast.push(0, g as u64, s);
        }
        let t_mdct = t.elapsed().as_secs_f64();
        let mut fast = FastPsy::new(fs, 1, e, granules + 2).unwrap();
        for (g, s) in subs.iter().enumerate() {
            fast.push(0, g as u64, s);
        }
        let t = Instant::now();
        let mut acc = 0.0f32;
        for g in 0..granules - 1 {
            acc += fast.long(0, g as u64).pe;
        }
        let t_model = t.elapsed().as_secs_f64();
        println!(
            "E-09a model fast {}: {:.2} µs/granule = {:.3} of iso (+ analysis MDCT {:.2} µs, shared with NORM blocks) (pe sum {acc:.0})",
            ename(e),
            1e6 * t_model / granules as f64,
            t_model / t_iso,
            1e6 * t_mdct / granules as f64
        );
    }
    for (name, cfg) in &runs {
        println!(
            "E-09a state bytes {name}: {}",
            Encoder::limits(cfg).unwrap().state_bytes
        );
    }
    // The `ln` kernel dominates the flatness (15 §6.1): its cost per call.
    let t = Instant::now();
    let mut acc = 0.0f32;
    for k in 0..1_000_000u32 {
        acc += sori_mp3_core::fmath::ln_f32(1.0 + k as f32 * 1e-3);
    }
    println!(
        "E-09a ln_f32: {:.1} ns/call (sum {acc:.0})",
        1e3 * t.elapsed().as_secs_f64()
    );
    // SHORT share per model on the E-04 ⑦ attack items.
    let names = ["castanets", "harpsichord", "claps", "drum", "glockenspiel"];
    let mut rng = Rng(0x0e04_0007);
    for (kind, name) in names.iter().enumerate() {
        let (m, _) = attack_item(kind, fs as usize * 3, fs, &mut rng);
        let pcm: Vec<f32> = m.iter().flat_map(|&v| [v, 0.8 * v]).collect();
        let mut row = String::new();
        for (label, cfg) in [
            (
                "iso",
                EncoderConfig::cbr(fs, 2, 128).with_output_rate(crate::RateSelect::Input),
            ),
            ("fast avg2", fast_cfg(fs, 2, 128, FastEnergy::Mdct2Avg2)),
            (
                "fast mdst",
                fast_cfg(fs, 2, 128, FastEnergy::Mdct2PlusMdstEst),
            ),
        ] {
            let mp3 = encode_to_vec(cfg, &pcm).unwrap();
            let b = coded_blocks(&mp3);
            let s = b.iter().filter(|&&x| x == BlockType::Short).count();
            row.push_str(&format!(
                " {label} {:.0} %",
                100.0 * s as f64 / b.len() as f64
            ));
        }
        println!("E-09a SHORT share {name:12} 128 kbps:{row}");
    }
}
