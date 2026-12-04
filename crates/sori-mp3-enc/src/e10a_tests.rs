//! E-10a tests: the design 16 "floor and time" flags — const tables against
//! `psy-flags-tables.txt`, `temporal_post` (§2.3 i–iii, PE and block decisions untouched),
//! `ath_offset_db`/`ath_shape` (§4.3 i–iii), `ns_offset` (§5), validation, round trips and
//! determinism, plus the `## 결과` measurement (ignored).

#![allow(
    clippy::manual_assert_eq,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::large_enum_variant,
    clippy::type_complexity,
    clippy::needless_range_loop
)]

extern crate std;

use alloc::vec;
use alloc::vec::Vec;
use std::println;

use sori_mp3_core::{BlockType, FrameIter, InfoTag, SideInfo};
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};

use crate::e04_tests::{coded_blocks, music_with_clicks, Rng};
use crate::psy::fast::{FastEnergy, FastPsy};
use crate::psy::flags::{
    factor, post_threshold, rows, Applied, AthShape, PsyFlags, TemporalPost, ATH_FACTOR, POST_CAP,
    POST_FALL, Q_MIN,
};
use crate::psy::tables::{self, TABLES};
use crate::psy::{Psy, PsyOut};
use crate::stream::{encode_to_vec, Encoder, EncoderConfig};
use crate::{EncodeError, Feature};

const TEXT: &str = include_str!("../../../docs/design/tables/psy-flags-tables.txt");
const MPEG1: [u32; 3] = [44_100, 48_000, 32_000];

fn rate_key(fs: u32) -> &'static str {
    match fs {
        48_000 => "48",
        44_100 => "44.1",
        _ => "32",
    }
}

fn flags(f: impl FnOnce(&mut PsyFlags)) -> PsyFlags {
    let mut p = PsyFlags::BASE;
    f(&mut p);
    p
}

fn iso(fs: u32, f: PsyFlags) -> Psy {
    let mut p = Psy::new(fs, 1).unwrap();
    assert!(p.set_flags(f));
    p
}

fn fast(fs: u32, f: PsyFlags) -> FastPsy {
    let mut p = FastPsy::new(fs, 1, FastEnergy::Mdct2Avg2, 4).unwrap();
    assert!(p.set_flags(f));
    p
}

/// One of the two models, fed granule by granule.
enum M {
    Iso(Psy),
    Fast(FastPsy, u64, crate::analysis::Analysis),
}

impl M {
    fn new(fast_model: bool, fs: u32, f: PsyFlags) -> Self {
        if fast_model {
            Self::Fast(fast(fs, f), 0, crate::analysis::Analysis::new())
        } else {
            Self::Iso(iso(fs, f))
        }
    }
    fn granule(&mut self, x: &[f32; 576]) -> PsyOut {
        match self {
            Self::Iso(p) => p.granule(0, x),
            Self::Fast(p, g, a) => {
                let mut sub = [[0.0f32; 32]; 18];
                for (t, s) in sub.iter_mut().enumerate() {
                    let slot: [f32; 32] = core::array::from_fn(|j| x[32 * t + j]);
                    *s = a.slot(&slot);
                }
                p.push(0, *g, &sub);
                let o = p.long(0, *g);
                *g += 1;
                o
            }
        }
    }
    fn work(&self) -> &crate::psy::Work {
        match self {
            Self::Iso(p) => &p.work,
            Self::Fast(p, _, _) => &p.work,
        }
    }
}

fn sine(n: usize, f: f32, amp: f32, fs: u32) -> Vec<f32> {
    (0..n)
        .map(|i| amp * (2.0 * core::f32::consts::PI * f * i as f32 / fs as f32).sin())
        .collect()
}

fn noise(n: usize, amp: f32, seed: u64) -> Vec<f32> {
    let mut r = Rng(seed);
    (0..n).map(|_| amp * r.gauss()).collect()
}

fn gran(x: &[f32], g: usize) -> [f32; 576] {
    core::array::from_fn(|i| x[576 * g + i])
}

/// Long partition whose FFT-line centre is nearest to `hz`.
fn partition_at(fs: u32, hz: f64) -> usize {
    let t = tables::for_rate(fs).unwrap();
    let mut start = 0usize;
    let mut best = (f64::INFINITY, 0);
    for (b, p) in t.long.iter().enumerate() {
        let n = usize::from(p.lines);
        let c = (start as f64 + (n as f64 - 1.0) / 2.0) * f64::from(fs) / 1024.0;
        if (c - hz).abs() < best.0 {
            best = ((c - hz).abs(), b);
        }
        start += n;
    }
    best.1
}

/// Rows `J`, `A`, `N` of the text file, bit for bit (16 §0.3).
#[test]
fn tables_match_text() {
    let (mut nj, mut na, mut nn) = (0, 0, 0);
    for line in TEXT.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        match f.first() {
            Some(&"J") => {
                let fs = MPEG1
                    .iter()
                    .copied()
                    .find(|&r| rate_key(r) == f[1])
                    .unwrap();
                let r = rows(fs).unwrap();
                let p: usize = f[2].parse().unwrap();
                let row = r.j_rows[usize::from(r.j_idx[p])];
                let want = [125, 250, 1000, 4000][usize::from(r.j_idx[p])];
                assert_eq!(f[3].parse::<u32>().unwrap(), want, "J {line}");
                for k in 0..3 {
                    let v: f32 = f[4 + k].parse().unwrap();
                    assert_eq!(v.to_bits(), row[k].to_bits(), "J {line}");
                }
                nj += 1;
            }
            Some(&"A") => {
                let k: i8 = f[1].parse().unwrap();
                let v: f32 = f[2].parse().unwrap();
                assert_eq!(v.to_bits(), factor(k).to_bits(), "A {line}");
                na += 1;
            }
            Some(&"N") => {
                let fs = MPEG1
                    .iter()
                    .copied()
                    .find(|&r| rate_key(r) == f[1])
                    .unwrap();
                let r = rows(fs).unwrap();
                let g = if f[2] == "long" { r.n_long } else { r.n_short };
                let want: Vec<u8> = f[3].bytes().map(|b| b - b'0').collect();
                assert_eq!(g, &want[..], "N {line}");
                nn += 1;
            }
            _ => {}
        }
    }
    // Every partition of the three rates has a J row; 19 A rows; 6 N rows.
    let parts: usize = MPEG1
        .iter()
        .map(|&fs| tables::for_rate(fs).unwrap().long.len())
        .sum();
    assert_eq!((nj, na, nn), (parts, 19, 6));
    assert_eq!(ATH_FACTOR.len(), 19);
    for &fs in &MPEG1 {
        let (t, r) = (tables::for_rate(fs).unwrap(), rows(fs).unwrap());
        assert_eq!(r.j_idx.len(), t.long.len());
        assert_eq!(r.n_long.len(), t.long.len());
        assert_eq!(r.n_short.len(), t.short.len());
    }
    for fs in [22_050, 24_000, 16_000] {
        assert!(rows(fs).is_none());
    }
}

/// `q_min` (16 §4.2) = least per-line `qthr` of each MPEG-1 table; `POST_CAP` = 10^1.5.
#[test]
fn q_min_and_cap() {
    for t in TABLES.iter().filter(|t| !t.lsf) {
        for parts in [t.long, t.short] {
            let m = parts
                .iter()
                .map(|p| p.qthr / f32::from(p.lines))
                .fold(f32::INFINITY, f32::min);
            assert_eq!(m.to_bits(), Q_MIN.to_bits(), "{} Hz", t.rate);
        }
    }
    assert_eq!(POST_CAP, 10f64.powf(1.5) as f32);
    assert_eq!(POST_FALL, 10f64.powf(-0.3) as f32);
}

/// Independent `f64` post-masked threshold (16 §2.2).
fn post_f64(eb: f32, eb1: f32, qthr: f32, thr: f32, j: [f32; 3]) -> f64 {
    let (a, b, c) = (f64::from(j[0]), f64::from(j[1]), f64::from(j[2]));
    let thr = f64::from(thr);
    // D-0103 (b) + D-0106 δ: energy must have fallen by more than 3 dB (the same f32
    // product as the coder — the condition, not the formula, is under test here).
    if eb1 <= 0.0 || eb >= eb1 * POST_FALL {
        return thr;
    }
    let lm = 10.0 * (f64::from(eb1) / f64::from(qthr)).log10();
    if lm <= c || b <= 0.0 {
        return thr;
    }
    let tp = f64::from(qthr) * 10f64.powf(a * b * (lm - c) / 10.0);
    thr.max(tp.min(thr * 10f64.powf(1.5)))
}

/// 16 §2.1–§2.2 on the formula: 1 kHz, 60 dB SL, 13.06 ms (44.1 kHz) → +22.8 dB above
/// `qthr` (R-06's 22.9 at 13 ms), capped at 15 dB above `thr`; nothing at or below `c`.
#[test]
fn post_formula() {
    let j = rows(44_100).unwrap().j_rows[2];
    let q = 2.0f32;
    let eb1 = q * 1e6; // 60 dB SL
    let m = f64::from(j[0]) * f64::from(j[1]) * (60.0 - f64::from(j[2]));
    assert!((m - 22.8).abs() < 0.05, "M {m}");
    // `thr` far below: capped at +15 dB over thr.
    let thr = q;
    let got = post_threshold(0.0, eb1, q, thr, j);
    assert_eq!(got, thr * POST_CAP);
    // `thr` 10 dB above qthr: the raw +22.8 dB applies (under the cap).
    let thr = 10.0 * q;
    let got = f64::from(post_threshold(0.0, eb1, q, thr, j));
    let want = f64::from(q) * 10f64.powf(m / 10.0);
    assert!(
        (10.0 * (got / want).log10()).abs() < 0.01,
        "{got} vs {want}"
    );
    // At or below c dB SL, silence before, a threshold already higher: unchanged.
    let at_c = q * 10f32.powf(j[2] / 10.0);
    assert_eq!(post_threshold(0.0, at_c, q, thr, j), thr);
    assert_eq!(post_threshold(0.0, 0.0, q, thr, j), thr);
    assert_eq!(post_threshold(0.0, eb1, q, 1e9, j), 1e9);
    // D-0103 (b) + D-0106 δ = 3 dB: no fall (same, louder, NaN), a fall of 3 dB or less
    // (tiny, 2.9 dB, exactly at the margin) → unchanged; a fall past 3 dB → applies.
    let thr = q;
    assert_eq!(post_threshold(eb1, eb1, q, thr, j), thr);
    assert_eq!(post_threshold(2.0 * eb1, eb1, q, thr, j), thr);
    assert_eq!(post_threshold(f32::NAN, eb1, q, thr, j), thr);
    assert_eq!(post_threshold(eb1 * 0.999, eb1, q, thr, j), thr);
    assert_eq!(post_threshold(eb1 * 0.513, eb1, q, thr, j), thr);
    assert_eq!(post_threshold(eb1 * POST_FALL, eb1, q, thr, j), thr);
    assert_eq!(post_threshold(eb1 * 0.49, eb1, q, thr, j), thr * POST_CAP);
}

/// 16 §2.3 (i), both models: a loud 1 kHz tone, cut, then quiet noise (−74 dB). In the first
/// granules after the cut the 1 kHz partition's threshold is raised (by ≤ 15 dB), every
/// partition matches the `f64` formula (≤ 0.01 dB), and the raise fades once the
/// previous granule is quiet too.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn post_after_cut_i() {
    for fast_model in [false, true] {
        for &fs in &MPEG1 {
            let t = tables::for_rate(fs).unwrap();
            let rr = rows(fs).unwrap();
            let p1k = partition_at(fs, 1000.0);
            let n = 576 * 12;
            let tone = sine(n, 1000.0, 0.5, fs);
            let quiet = noise(n, 0.0002, 7);
            let x: Vec<f32> = (0..n)
                .map(|i| if i < 576 * 6 { tone[i] } else { quiet[i] })
                .collect();
            let mut m = M::new(
                fast_model,
                fs,
                flags(|f| f.temporal_post = TemporalPost::Jesteadt),
            );
            let mut eb_prev = vec![0.0f32; t.long.len()];
            let mut raised = 0;
            for g in 0..12 {
                let out = m.granule(&gran(&x, g));
                let w = m.work();
                assert!(out.ratio_post.is_some());
                for (b, p) in t.long.iter().enumerate() {
                    let j = rr.j_rows[usize::from(rr.j_idx[b])];
                    let want = post_f64(w.eb[b], eb_prev[b], p.qthr, w.thr[b], j);
                    let got = f64::from(w.thr_post[b]);
                    assert!(got >= f64::from(w.thr[b]));
                    assert!(got <= f64::from(w.thr[b]) * 31.63);
                    let db = 10.0 * (got / want).log10();
                    assert!(db.abs() < 0.01, "fs {fs} g {g} p {b}: {got} vs {want}");
                }
                if g >= 6 && w.thr_post[p1k] > w.thr[p1k] {
                    raised += 1;
                }
                eb_prev.copy_from_slice(&w.eb);
            }
            assert!(
                raised >= 1,
                "fast {fast_model} fs {fs}: no raise after the cut"
            );
            println!("post (i) fast {fast_model} {fs}: raised in {raised} granules after the cut");
        }
    }
}

/// 16 §2.3 (ii) as S-22 words it (D-0103 (b) + D-0106 δ = 3 dB): a partition is raised only
/// in a granule where its energy fell by more than 3 dB — asserted for every
/// partition-granule. A stationary 1 kHz tone changes nothing at all (0 partitions); on
/// stationary white noise only the 125/250 Hz rows change (their 1–2-line partitions
/// fluctuate past any margin), the 1 kHz and 4 kHz rows keep the simultaneous threshold.
/// Both models × 44.1/48/32 kHz.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn post_stationary_ii() {
    for fast_model in [false, true] {
        for &fs in &MPEG1 {
            let rr = rows(fs).unwrap();
            for (name, x) in [
                ("noise", noise(576 * 16, 0.1, 11)),
                ("tone", sine(576 * 16, 1000.0, 0.3, fs)),
                // 1 kHz is a whole number of cycles per granule at 48/32 kHz (bit-identical
                // granules); 997 Hz is not at any rate — asserted for the reference model,
                // reported for the fast one.
                ("tone997", sine(576 * 16, 997.0, 0.3, fs)),
            ] {
                let mut m = M::new(
                    fast_model,
                    fs,
                    flags(|f| f.temporal_post = TemporalPost::Jesteadt),
                );
                let (mut changed, mut max_db, mut parts) = (0, 0.0f64, Vec::new());
                let (mut eb_prev, mut max_fall) = (Vec::new(), 0.0f64);
                let mut max_rel = f64::NEG_INFINITY;
                for g in 0..16 {
                    m.granule(&gran(&x, g));
                    let w = m.work();
                    let prev = core::mem::replace(&mut eb_prev, w.eb.clone());
                    // Warm-up: the fast model sees the signal through the analysis
                    // filterbank (481 samples of delay) and the 2-granule average.
                    if g < if fast_model { 5 } else { 3 } {
                        continue;
                    }
                    let peak = w.eb.iter().copied().fold(0.0f32, f32::max);
                    for b in 0..w.thr.len() {
                        if w.thr_post[b] != w.thr[b] {
                            max_rel = max_rel.max(10.0 * f64::from(w.eb[b] / peak).log10());
                            assert!(
                                w.eb[b] < prev[b] * POST_FALL,
                                "fast {fast_model} {fs} {name} p {b}"
                            );
                            let fall = 10.0 * f64::from(prev[b] / w.eb[b]).log10();
                            max_fall = max_fall.max(fall);
                            changed += 1;
                            max_db = max_db.max(10.0 * f64::from(w.thr_post[b] / w.thr[b]).log10());
                            if !parts.contains(&b) {
                                parts.push(b);
                            }
                            if name == "noise" {
                                assert!(rr.j_idx[b] < 2, "fast {fast_model} {fs} noise p {b}");
                            }
                        }
                    }
                }
                println!(
                    "post (ii) fast {fast_model} {fs} {name}: {changed} partition-granules raised, \
                     max {max_db:+.1} dB, largest fall {max_fall:.2} dB, highest eb {max_rel:.1} dB \
                     re the granule peak, partitions {parts:?}"
                );
                if name == "tone" && fast_model && fs == 44_100 {
                    // D-0117 (가): for the fast model, "no change" holds except in leakage
                    // partitions more than 55 dB under the granule peak. The 1 kHz tone at
                    // 44.1 kHz (13.06 cycles per granule) still raises 250 Hz / 1 kHz-row
                    // partitions that hold only filterbank/MDCT leakage, 60–94 dB under the
                    // tone, whose energy beats by more than 3 dB.
                    assert!(
                        max_rel < -55.0,
                        "fast 44.1 tone: raise in a partition {max_rel:.1} dB re peak"
                    );
                } else if name == "tone" || (name == "tone997" && !fast_model) {
                    assert_eq!(
                        changed, 0,
                        "fast {fast_model} {fs} {name}: stationary tone changed"
                    );
                }
            }
        }
    }
}

/// 16 §2.3 (iii) and §2.2: the encoder uses the post ratios only when the previous coded
/// granule is not SHORT (forced sequence with shorts), and never without the flag.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn post_after_short_iii() {
    use BlockType::{Normal as N, Short as S};
    let fs = 44_100;
    let seq: &'static [BlockType] = Vec::leak(
        (0..60)
            .map(|g| if g % 7 == 3 || g % 7 == 4 { S } else { N })
            .collect(),
    );
    let pcm = music_with_clicks(576 * 56, fs, 5);
    for (post, model) in [
        (TemporalPost::Jesteadt, crate::PsyModel::Iso),
        (TemporalPost::Jesteadt, crate::PsyModel::Fast),
        (TemporalPost::Off, crate::PsyModel::Iso),
    ] {
        let mut c = EncoderConfig::cbr(fs, 1, 128).with_output_rate(crate::RateSelect::Input);
        c.overrides.block_sequence = Some(seq);
        c.overrides.temporal_post = post;
        c.overrides.psy_model = model;
        let mut e = Encoder::new(c).unwrap();
        e.push(&pcm).unwrap();
        e.flush().unwrap();
        let fe = e.coder_mut();
        let (blocks, used) = (fe.blocks.clone(), fe.post_used.clone());
        assert_eq!(blocks.len(), used.len());
        assert!(blocks.contains(&S));
        for g in 0..blocks.len() {
            let prev_short = g > 0 && blocks[g - 1] == S;
            let want = post == TemporalPost::Jesteadt && !prev_short;
            assert_eq!(used[g], want, "{post:?} {model:?} granule {g}");
        }
    }
}

/// 16 §0.1 / D-0077 ①: PE is taken before post-masking — identical PE with and without
/// the flag, and the block switcher's decisions do not move (block switching on).
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn post_leaves_pe_and_blocks() {
    for fast_model in [false, true] {
        let fs = 44_100;
        let x = music_with_clicks(576 * 40, fs, 9);
        let mut a = M::new(fast_model, fs, PsyFlags::BASE);
        let mut b = M::new(
            fast_model,
            fs,
            flags(|f| f.temporal_post = TemporalPost::Jesteadt),
        );
        for g in 0..40 {
            let (oa, ob) = (a.granule(&gran(&x, g)), b.granule(&gran(&x, g)));
            assert_eq!(oa.pe.to_bits(), ob.pe.to_bits());
            assert_eq!(oa.ratio_l, ob.ratio_l);
            assert_eq!(oa.ratio_post, None);
        }
    }
    for &fs in &MPEG1 {
        for model in [crate::PsyModel::Iso, crate::PsyModel::Fast] {
            let pcm = crate::e04_tests::music_with_clicks(fs as usize * 3, fs, 3);
            let enc = |post| {
                let mut c =
                    EncoderConfig::cbr(fs, 1, 128).with_output_rate(crate::RateSelect::Input);
                c.overrides.block_switching = true;
                c.overrides.psy_model = model;
                c.overrides.temporal_post = post;
                coded_blocks(&encode_to_vec(c, &pcm).unwrap())
            };
            let (off, on) = (enc(TemporalPost::Off), enc(TemporalPost::Jesteadt));
            assert!(off.contains(&BlockType::Short), "{fs} {model:?}: no shorts");
            assert_eq!(off, on, "{fs} {model:?}");
        }
    }
}

/// 16 §4.3 (i): on silence the threshold is the floor — exactly `qthr · A[k]`, long and
/// short, both models.
#[test]
fn ath_offset_silence_i() {
    for fast_model in [false, true] {
        for &fs in &MPEG1 {
            let t = tables::for_rate(fs).unwrap();
            for k in [-12i8, -6, -3, 0, 3, 6] {
                let mut m = M::new(fast_model, fs, flags(|f| f.ath_offset_db = k));
                for _ in 0..3 {
                    m.granule(&[0.0; 576]);
                }
                let w = m.work();
                for (b, p) in t.long.iter().enumerate() {
                    assert_eq!(w.thr[b], p.qthr * factor(k), "{fs} k {k} p {b}");
                }
                if let M::Fast(f, _, _) = &mut m {
                    f.short(&[0.0; 576]);
                } else if let M::Iso(_) = m {
                    // The reference model computed its short windows in `granule`.
                }
                let w = m.work();
                for win in 0..3 {
                    for (b, p) in t.short.iter().enumerate() {
                        assert_eq!(w.thr_s[win][b], p.qthr * factor(k), "{fs} k {k} short {b}");
                    }
                }
            }
        }
    }
}

/// 16 §4.3 (ii): a 1 kHz tone at −90 dBFS (near the ATH): the 1 kHz partition's
/// threshold is the floor and moves by exactly `k` dB, and its sfb ratio moves with it.
#[test]
fn ath_offset_quiet_tone_ii() {
    for fast_model in [false, true] {
        for &fs in &MPEG1 {
            let p1k = partition_at(fs, 1000.0);
            let t = tables::for_rate(fs).unwrap();
            let sfb = t
                .long_sfb
                .iter()
                .position(|s| usize::from(s.bu) <= p1k && p1k <= usize::from(s.bo))
                .unwrap();
            let x = sine(576 * 6, 1000.0, 10f32.powf(-90.0 / 20.0), fs);
            let run = |k: i8| {
                let mut m = M::new(fast_model, fs, flags(|f| f.ath_offset_db = k));
                let mut out = PsyOut::zero();
                for g in 0..6 {
                    out = m.granule(&gran(&x, g));
                }
                (m.work().thr[p1k], m.work().eb[p1k], out.ratio_l[sfb])
            };
            let (thr0, eb0, r0) = run(0);
            assert!(eb0 > 0.0);
            assert_eq!(thr0, t.long[p1k].qthr, "{fs}: not at the floor");
            for k in [-6i8, -3, 3] {
                let (thr, _, r) = run(k);
                assert_eq!(thr, thr0 * factor(k), "{fs} k {k}");
                let d = 10.0 * f64::from(r / r0).log10();
                println!("ath (ii) fast {fast_model} {fs} k {k}: sfb {sfb} ratio {d:+.3} dB");
                assert!(
                    d.abs() > 0.2 && d.signum() == f64::from(k).signum(),
                    "{fs} k {k}"
                );
                assert!(d.abs() <= f64::from(k.abs()) + 0.01);
            }
        }
    }
}

/// 16 §4.3 (iii) and §4.2: `hf_cap(H)` floors = `min(qthr', n_p q_min 10^(H/10))` above
/// 2 kHz only; at 44.1 kHz H = 20 caps 5 long partitions, H = 30 caps 2 (16 §4.2 counts).
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn hf_cap_iii() {
    let counts = [
        (44_100u32, 20u8, 5usize),
        (48_000, 20, 5),
        (32_000, 20, 3),
        (44_100, 30, 2),
        (32_000, 30, 0),
    ];
    for (fs, h, want) in counts {
        let t = tables::for_rate(fs).unwrap();
        let a = Applied::new(t, flags(|f| f.ath_shape = AthShape::HfCap(h))).unwrap();
        let cap = Q_MIN * 10f32.powf(f32::from(h) / 10.0);
        let mut start = 0usize;
        let mut capped = 0;
        for (b, p) in t.long.iter().enumerate() {
            let n = usize::from(p.lines);
            let centre = (start as f64 + (n as f64 - 1.0) / 2.0) * f64::from(fs) / 1024.0;
            if centre > 2000.0 && p.qthr > f32::from(p.lines) * cap * 1.000_001 {
                capped += 1;
                let lim = f32::from(p.lines) * cap;
                assert!((a.qthr_l[b] / lim - 1.0).abs() < 1e-6, "{fs} {h} p {b}");
            } else {
                assert!((a.qthr_l[b] / p.qthr - 1.0).abs() < 1e-6, "{fs} {h} p {b}");
            }
            start += n;
        }
        assert_eq!(capped, want, "{fs} H {h}");
    }
    // 18 kHz at 44.1 kHz, H = 20: the model's floor is the cap.
    let p18 = partition_at(44_100, 18_000.0);
    let mut m = M::new(false, 44_100, flags(|f| f.ath_shape = AthShape::HfCap(20)));
    m.granule(&[0.0; 576]);
    let lines = tables::for_rate(44_100).unwrap().long[p18].lines;
    let lim = f32::from(lines) * Q_MIN * 100.0;
    assert!((m.work().thr[p18] / lim - 1.0).abs() < 1e-6);
}

/// 16 §5: on stationary white noise each group's `nbb` moves by exactly `o` dB (the
/// factor `A[−o]`), the other groups not at all — long and short, both models.
#[test]
fn ns_offset_groups() {
    for fast_model in [false, true] {
        for &fs in &MPEG1 {
            let rr = rows(fs).unwrap();
            let x = noise(576 * 4, 0.1, 21);
            for grp in 0..3 {
                for o in [-6i8, 3, 6] {
                    let mut f = PsyFlags::BASE;
                    f.ns_offset[grp] = o;
                    let mut a = M::new(fast_model, fs, PsyFlags::BASE);
                    let mut b = M::new(fast_model, fs, f);
                    for g in 0..4 {
                        a.granule(&gran(&x, g));
                        b.granule(&gran(&x, g));
                    }
                    let (wa, wb) = (a.work(), b.work());
                    for (p, &k) in rr.n_long.iter().enumerate() {
                        let want = if usize::from(k) == grp {
                            wa.nbb[p] * factor(-o)
                        } else {
                            wa.nbb[p]
                        };
                        assert_eq!(wb.nbb[p], want, "{fs} grp {grp} o {o} p {p}");
                    }
                    if let (M::Fast(fa, _, _), M::Fast(fb, _, _)) = (&mut a, &mut b) {
                        let xr: [f32; 576] = core::array::from_fn(|i| x[i]);
                        fa.short(&xr);
                        fb.short(&xr);
                    }
                    let (wa, wb) = (a.work(), b.work());
                    let t = tables::for_rate(fs).unwrap();
                    for win in 0..3 {
                        for (p, &k) in rr.n_short.iter().enumerate() {
                            let qa = wa.thr_s[win][p];
                            // Where nbb is above the floor, thr_s is nbb and moves by o dB.
                            if qa > t.short[p].qthr * 4.0 {
                                let want = if usize::from(k) == grp {
                                    10.0 * f64::from(o)
                                } else {
                                    0.0
                                };
                                let got = 100.0 * f64::from(qa / wb.thr_s[win][p]).log10();
                                assert!((got - want).abs() < 1e-3, "{fs} short {p}: {got}");
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Validation: defaults are the base model; out-of-range values and flags at LSF rates are
/// refused; base values at LSF rates are fine.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn validation() {
    let c = EncoderConfig::cbr(44_100, 2, 128).with_output_rate(crate::RateSelect::Input);
    assert_eq!(c.overrides.temporal_post, TemporalPost::Off);
    assert_eq!(c.overrides.ath_offset_db, 0);
    assert_eq!(c.overrides.ath_shape, AthShape::Table);
    assert_eq!(c.overrides.ns_offset, [0; 3]);
    let bad = |f: &dyn Fn(&mut EncoderConfig), fs: u32| {
        let mut c = EncoderConfig::cbr(fs, 1, 64).with_output_rate(crate::RateSelect::Input);
        f(&mut c);
        Encoder::new(c).err()
    };
    let range = Some(EncodeError::Unsupported(Feature::PsyFlagRange));
    assert_eq!(bad(&|c| c.overrides.ath_offset_db = -13, 44_100), range);
    assert_eq!(bad(&|c| c.overrides.ath_offset_db = 7, 44_100), range);
    assert_eq!(bad(&|c| c.overrides.ns_offset = [0, 7, 0], 44_100), range);
    assert_eq!(bad(&|c| c.overrides.ns_offset = [-7, 0, 0], 48_000), range);
    assert_eq!(bad(&|c| c.overrides.ath_offset_db = -12, 44_100), None);
    assert_eq!(bad(&|c| c.overrides.ns_offset = [6, -6, 0], 32_000), None);
    let lsf = Some(EncodeError::Unsupported(Feature::PsyFlagsLsf));
    for fs in [22_050, 24_000, 16_000] {
        assert_eq!(
            bad(&|c| c.overrides.temporal_post = TemporalPost::Jesteadt, fs),
            lsf
        );
        assert_eq!(bad(&|c| c.overrides.ath_offset_db = -3, fs), lsf);
        assert_eq!(
            bad(&|c| c.overrides.ath_shape = AthShape::HfCap(20), fs),
            lsf
        );
        assert_eq!(bad(&|c| c.overrides.ns_offset = [0, 0, 1], fs), lsf);
        assert_eq!(bad(&|_| {}, fs), None);
    }
    // The model refuses flags at LSF rates too (nothing changed).
    let mut p = Psy::new(22_050, 1).unwrap();
    assert!(!p.set_flags(flags(|f| f.ath_offset_db = -3)));
    assert!(p.set_flags(PsyFlags::BASE));
}

/// The flag settings of the round trips and the measurement.
fn settings() -> Vec<(&'static str, fn(&mut EncoderConfig))> {
    vec![
        ("temporal_post", |c| {
            c.overrides.temporal_post = TemporalPost::Jesteadt;
        }),
        ("ath_offset -3", |c| c.overrides.ath_offset_db = -3),
        ("ath_offset -6", |c| c.overrides.ath_offset_db = -6),
        ("hf_cap(20)", |c| {
            c.overrides.ath_shape = AthShape::HfCap(20);
        }),
        ("ns_offset [3,0,0]", |c| c.overrides.ns_offset = [3, 0, 0]),
        ("ns_offset [0,3,0]", |c| c.overrides.ns_offset = [0, 3, 0]),
        ("ns_offset [0,0,3]", |c| c.overrides.ns_offset = [0, 0, 3]),
    ]
}

fn decode(mp3: &[u8]) -> Vec<f32> {
    let opts = DecoderOptions {
        trim: Trim::Gapless,
        output_channels: None,
    };
    let d = decode_all(mp3, opts);
    assert_eq!(d.junk_bytes, 0, "junk");
    d.pcm
}

/// Each flag alone × CBR 64/128 × 44.1/48/32 kHz (stereo, both models): our decoder
/// decodes N samples per channel, two encodes give the same bytes, and the output differs
/// from the base model (the flag does something).
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn round_trips_each_flag() {
    for &fs in &MPEG1 {
        let n = fs as usize * 2;
        let a = music_with_clicks(n, fs, 1);
        let pcm: Vec<f32> = a
            .iter()
            .enumerate()
            .flat_map(|(i, &v)| [v, 0.7 * a[(i + 333) % n]])
            .collect();
        for kbps in [64u16, 128] {
            for model in [crate::PsyModel::Iso, crate::PsyModel::Fast] {
                let mut base =
                    EncoderConfig::cbr(fs, 2, kbps).with_output_rate(crate::RateSelect::Input);
                base.overrides.psy_model = model;
                // E-21 (D-0211 ②): written before the 128 segment's B4 values.
                base.overrides.rate_table = crate::RateTable::Off;
                let b0 = encode_to_vec(base, &pcm).unwrap();
                for (name, set) in settings() {
                    let mut c = base;
                    set(&mut c);
                    let x = encode_to_vec(c, &pcm).unwrap();
                    let y = encode_to_vec(c, &pcm).unwrap();
                    assert!(x == y, "{name} {fs} {kbps}: not deterministic");
                    let d = decode(&x);
                    assert_eq!(d.len(), 2 * n, "{name} {fs} {kbps}");
                    if name != "hf_cap(20)" {
                        // hf_cap only touches partitions the lowpass removes at ≤ 128 kbps.
                        assert!(x != b0, "{name} {fs} {kbps} {model:?}: same as base");
                    }
                }
            }
        }
    }
}

/// Mean `part2_3_length` per granule/channel and main-data fill (`part2_3` bits / all main
/// data bits) of a stream.
fn bit_use(mp3: &[u8]) -> (f64, f64) {
    let (mut p23, mut gc, mut total) = (0u64, 0u64, 0u64);
    for f in FrameIter::new(mp3) {
        if InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
            continue;
        }
        let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
        for gr in 0..usize::from(si.granules()) {
            for ch in 0..usize::from(si.channels()) {
                p23 += u64::from(si.gr[gr][ch].part2_3_length);
                gc += 1;
            }
        }
        let si_bytes = if f.header.mode == sori_mp3_core::ChannelMode::Mono {
            17
        } else {
            32
        } + if f.header.crc_protected { 2 } else { 0 };
        total += 8 * (f.bytes.len() as u64 - 4 - si_bytes);
    }
    (p23 as f64 / gc as f64, p23 as f64 / total as f64)
}

/// `## 결과` measurement: per flag, the mean `part2_3_length` change against the base model
/// and the fill (CBR 64/128/160/192, 44.1 kHz stereo, three items, `Iso` model), and the
/// model time per granule/channel (release). Release:
/// `cargo test --release -p sori-mp3-enc --lib e10a_report -- --ignored --nocapture`.
#[test]
#[ignore = "measurement report"]
fn e10a_report() {
    use std::time::Instant;
    let fs = 44_100;
    let n = fs as usize * 8;
    let a = music_with_clicks(n, fs, 1);
    let b = music_with_clicks(n, fs, 2);
    let mut r = Rng(4);
    // Decaying piano-like notes every 0.5 s (post-masking territory).
    let decay: Vec<f32> = (0..n)
        .map(|i| {
            let t = (i % (fs as usize / 2)) as f32 / fs as f32;
            let f = [261.6f32, 329.6, 392.0, 523.3][(i / (fs as usize / 2)) % 4];
            0.4 * (-t * 6.0).exp() * (2.0 * core::f32::consts::PI * f * i as f32 / fs as f32).sin()
                + 0.002 * r.gauss()
        })
        .collect();
    let quiet: Vec<f32> = a.iter().map(|v| 0.03 * v).collect();
    let items: Vec<(&str, Vec<f32>)> = vec![
        (
            "music",
            a.iter()
                .zip(&b)
                .flat_map(|(&x, &y)| [x, 0.6 * y + 0.4 * x])
                .collect(),
        ),
        ("decay", decay.iter().flat_map(|&v| [v, v * 0.9]).collect()),
        ("quiet", quiet.iter().flat_map(|&v| [v, v]).collect()),
    ];
    let mut all = vec![("base", (|_| {}) as fn(&mut EncoderConfig))];
    all.extend(settings());
    all.push(("hf_cap(30)", |c| {
        c.overrides.ath_shape = AthShape::HfCap(30);
    }));
    for kbps in [64u16, 128, 160, 192] {
        for (item, pcm) in &items {
            let mut base_p23 = 0.0;
            for (name, set) in &all {
                let mut c =
                    EncoderConfig::cbr(fs, 2, kbps).with_output_rate(crate::RateSelect::Input);
                set(&mut c);
                let mp3 = encode_to_vec(c, pcm).unwrap();
                let (p23, fill) = bit_use(&mp3);
                if *name == "base" {
                    base_p23 = p23;
                }
                println!(
                    "E-10a {kbps:>3} {item:<6} {name:<18}: part2_3 {p23:7.1}  {:+6.2} %  fill {:5.1} %",
                    100.0 * (p23 / base_p23 - 1.0),
                    100.0 * fill
                );
            }
        }
    }
    // Mask shift: mean over granules and long sfb 0..=20 of 10·log10(ratio_flag/ratio_base)
    // (the encoder uses the post set where the previous granule is not SHORT — all long
    // here), per item (left channel), both models.
    let fset: Vec<(&str, PsyFlags)> = vec![
        (
            "temporal_post",
            flags(|f| f.temporal_post = TemporalPost::Jesteadt),
        ),
        ("ath_offset -3", flags(|f| f.ath_offset_db = -3)),
        ("ath_offset -6", flags(|f| f.ath_offset_db = -6)),
        ("hf_cap(20)", flags(|f| f.ath_shape = AthShape::HfCap(20))),
        ("hf_cap(30)", flags(|f| f.ath_shape = AthShape::HfCap(30))),
        ("ns_offset [3,0,0]", flags(|f| f.ns_offset = [3, 0, 0])),
        ("ns_offset [0,3,0]", flags(|f| f.ns_offset = [0, 3, 0])),
        ("ns_offset [0,0,3]", flags(|f| f.ns_offset = [0, 0, 3])),
    ];
    for fast_model in [false, true] {
        for (item, pcm) in &items {
            let mono: Vec<f32> = pcm.iter().step_by(2).copied().collect();
            let grans = mono.len() / 576;
            let mut base = M::new(fast_model, fs, PsyFlags::BASE);
            let ref_out: Vec<PsyOut> = (0..grans).map(|g| base.granule(&gran(&mono, g))).collect();
            for (name, f) in &fset {
                let mut m = M::new(fast_model, fs, *f);
                let (mut sum, mut cnt, mut moved) = (0.0f64, 0u64, 0u64);
                for (g, r0) in ref_out.iter().enumerate() {
                    let o = m.granule(&gran(&mono, g));
                    let r = o.ratio_post.unwrap_or(o.ratio_l);
                    for b in 0..21 {
                        if r0.ratio_l[b] > 0.0 && r[b] > 0.0 {
                            let d = 10.0 * f64::from(r[b] / r0.ratio_l[b]).log10();
                            sum += d;
                            cnt += 1;
                            if d.abs() > 0.01 {
                                moved += 1;
                            }
                        }
                    }
                }
                println!(
                    "E-10a mask {} {item:<6} {name:<18}: mean {:+6.2} dB  moved {:5.1} % of sfb",
                    if fast_model { "fast" } else { "iso " },
                    sum / cnt as f64,
                    100.0 * moved as f64 / cnt as f64
                );
            }
        }
    }
    // Model time per granule/channel (best of 7), both models; the analysis filterbank of
    // the fast model is outside the timing.
    let mono: Vec<f32> = items[0].1.iter().step_by(2).copied().collect();
    let sub = crate::e04_tests::subbands(&mono);
    let grans = sub.len();
    for fast_model in [false, true] {
        for (name, f) in [
            ("base", PsyFlags::BASE),
            (
                "temporal_post",
                flags(|f| f.temporal_post = TemporalPost::Jesteadt),
            ),
            (
                "ath -6 + hf_cap(20)",
                flags(|f| {
                    f.ath_offset_db = -6;
                    f.ath_shape = AthShape::HfCap(20);
                }),
            ),
            ("ns_offset [3,3,3]", flags(|f| f.ns_offset = [3, 3, 3])),
        ] {
            let mut best = f64::INFINITY;
            for _ in 0..7 {
                let t = Instant::now();
                if fast_model {
                    let mut p = fast(fs, f);
                    for (g, s) in sub.iter().enumerate() {
                        p.push(0, g as u64, s);
                        core::hint::black_box(p.long(0, g as u64));
                    }
                } else {
                    let mut p = iso(fs, f);
                    for g in 0..grans {
                        core::hint::black_box(p.granule(0, &gran(&mono, g)));
                    }
                }
                best = best.min(t.elapsed().as_secs_f64());
            }
            println!(
                "E-10a model {} {name:<20}: {:6.2} µs/granule",
                if fast_model { "fast" } else { "iso " },
                1e6 * best / grans as f64
            );
        }
    }
}

/// The post-masked threshold without the fall margin (D-0103 (b) as E-10a merged it:
/// `eb < eb1`) — the "before δ" side of the E-04c report only.
fn post_threshold_no_margin(eb: f32, eb1: f32, qthr: f32, thr: f32, j: [f32; 3]) -> f32 {
    if eb < eb1 {
        // Same formula as the coder once the offset condition holds: an energy 0 is far
        // below `eb1 · POST_FALL` for any positive `eb1`.
        post_threshold(0.0, eb1, qthr, thr, j)
    } else {
        thr
    }
}

/// E-04c measurement (16 §2.2.1, D-0106): long-threshold shift of `temporal_post` before
/// (D-0103 (b), `eb < eb1`) and after the 3 dB fall margin, model level (every granule long),
/// both models, on the T-04c corpus (each channel). Share of partition-granules raised, mean
/// shift over all partition-granules and over the raised ones (dB of `thr_post / thr`).
/// `cargo test --release -p sori-mp3-enc --lib e04c_post_margin_report -- --ignored --nocapture`
#[test]
#[ignore = "needs the T-04c corpus under refs/"]
fn e04c_post_margin_report() {
    let items = crate::e04b_tests::corpus();
    assert!(!items.is_empty(), "no corpus");
    println!("| model | set | partition-granules | raised (b) | raised (b+δ) | mean shift (b) dB | (b+δ) | mean on raised (b) | (b+δ) |");
    for fast_model in [false, true] {
        // [sustained/attack] = (n, raised b, raised bδ, Σ dB b, Σ dB bδ)
        let mut acc = [(0usize, 0usize, 0usize, 0.0f64, 0.0f64); 2];
        for (name, fs, nch, x) in &items {
            let set = usize::from(crate::e04b_tests::ATTACK5.contains(&name.as_str()));
            let t = tables::for_rate(*fs).unwrap();
            let rr = rows(*fs).unwrap();
            for c in 0..*nch {
                let ch: Vec<f32> = x.iter().skip(c).step_by(*nch).copied().collect();
                let mut m = M::new(
                    fast_model,
                    *fs,
                    flags(|f| f.temporal_post = TemporalPost::Jesteadt),
                );
                let mut prev: Vec<f32> = Vec::new();
                for g in 0..ch.len() / 576 {
                    m.granule(&gran(&ch, g));
                    let w = m.work();
                    if g >= 5 {
                        for (b, p) in t.long.iter().enumerate() {
                            let j = rr.j_rows[usize::from(rr.j_idx[b])];
                            let old =
                                post_threshold_no_margin(w.eb[b], prev[b], p.qthr, w.thr[b], j);
                            let new = w.thr_post[b];
                            let a = &mut acc[set];
                            a.0 += 1;
                            if old != w.thr[b] {
                                a.1 += 1;
                                a.3 += 10.0 * f64::from(old / w.thr[b]).log10();
                            }
                            if new != w.thr[b] {
                                a.2 += 1;
                                a.4 += 10.0 * f64::from(new / w.thr[b]).log10();
                            }
                        }
                    }
                    prev.clone_from(&w.eb);
                }
            }
        }
        for (si, set) in ["sustained 19", "attack 5"].iter().enumerate() {
            let (n, rb, rd, sb, sd) = acc[si];
            println!(
                "| {} | {set} | {n} | {rb} ({:.1} %) | {rd} ({:.1} %) | {:.3} | {:.3} | {:.2} | {:.2} |",
                if fast_model { "fast" } else { "iso" },
                100.0 * rb as f64 / n as f64,
                100.0 * rd as f64 / n as f64,
                sb / n as f64,
                sd / n as f64,
                sb / rb.max(1) as f64,
                sd / rd.max(1) as f64
            );
        }
    }
}
