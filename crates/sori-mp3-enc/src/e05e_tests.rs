//! E-05e crate-internal tests: `hull_widen` (design 09 §6.3.1), `ms_mask_mono` (design 12
//! §2.3.1) and the T-29 finding C probe (narrow-band low input, Hull at 128 kbps).

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::format_push_string,
    clippy::items_after_statements,
    clippy::doc_markdown,
    clippy::uninlined_format_args
)]

extern crate std;

use alloc::vec::Vec;
use std::println;

use crate::bandwidth::ZeroRule;
use crate::e05c_tests::t26_signal;
use crate::e06a_tests::frames;
use crate::hull::{
    fine_d, sf_window, slack_frame, zero_rule_points, HullGg1, HullShift, HullWiden, Point,
    QuantSearch, K_NORMAL, K_WIDE, PROBE,
};
use crate::stereo::{reassign_band, MsMaskMono, MsStereo, MsThreshold};
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};

use crate::stream::{encode_to_vec, Encoder, EncoderConfig, InfoTagMode};
use crate::{EncodeError, Feature};

std::thread_local! {
    /// `(J_LR, J_MS)` per granule of every `MsHull` decision (12 §9.1 ⑧).
    pub(crate) static J_GR_LOG: core::cell::RefCell<Vec<(f64, f64)>> = const { core::cell::RefCell::new(Vec::new()) };
}

/// The synthetic narrow-band low signal of `conformance/tests/t29_hull_narrowband.rs`
/// (three decaying notes, harmonics 1–6, −80 dB noise floor; stereo, R = 0.95·L).
pub(crate) fn t29_signal(n: usize, fs: u32) -> Vec<f32> {
    let notes = [293.66f64, 349.23, 440.0];
    let harm = [
        (1.0f64, 1.0f64),
        (2.0, 0.12),
        (3.0, 0.1),
        (4.0, 0.05),
        (5.0, 0.02),
        (6.0, 0.01),
    ];
    let mut s = 0x2901u64;
    let mut mono = Vec::with_capacity(n);
    for i in 0..n {
        let t = i as f64 / f64::from(fs);
        let mut x = 0.0;
        for (j, f0) in notes.iter().enumerate() {
            let on = j as f64 * 0.5;
            if t < on {
                continue;
            }
            let tt = t - on;
            let env = (-tt).exp();
            for (h, a) in harm {
                x += env * a * (2.0 * core::f64::consts::PI * f0 * h * tt).sin();
            }
        }
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let u = ((s >> 33) % 20_001) as f64 / 10_000.0 - 1.0;
        mono.push(x + 1.7e-4 * u);
    }
    let peak = mono.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    let g = 0.6 / peak;
    let mut out = Vec::with_capacity(2 * n);
    for v in mono {
        out.push((v * g) as f32);
        out.push((v * g * 0.95) as f32);
    }
    out
}

/// Error energy of `dec − src` in `lo..hi` Hz (Hann-windowed 1152-point DFT blocks, both
/// channels) relative to the source there, dB.
pub(crate) fn band_err_db(src: &[f32], dec: &[f32], fs: u32, lo: f64, hi: f64) -> f64 {
    let n = src.len().min(dec.len()) / 2;
    const N: usize = 1152;
    let k0 = (lo * N as f64 / f64::from(fs)) as usize;
    let k1 = (hi * N as f64 / f64::from(fs)) as usize;
    let w: Vec<f64> = (0..N)
        .map(|i| 0.5 - 0.5 * (2.0 * core::f64::consts::PI * i as f64 / N as f64).cos())
        .collect();
    let tw: Vec<(f64, f64)> = (0..N)
        .map(|i| {
            let a = 2.0 * core::f64::consts::PI * i as f64 / N as f64;
            (a.cos(), a.sin())
        })
        .collect();
    let (mut es, mut ee) = (0.0f64, 0.0f64);
    let mut start = 0;
    while start + N <= n {
        for ch in 0..2 {
            for k in k0..k1 {
                let (mut sr, mut si, mut er, mut ei) = (0.0, 0.0, 0.0, 0.0);
                for i in 0..N {
                    let (c, s) = tw[(i * k) % N];
                    let a = f64::from(src[2 * (start + i) + ch]) * w[i];
                    let d = f64::from(dec[2 * (start + i) + ch]) * w[i] - a;
                    sr += a * c;
                    si += a * s;
                    er += d * c;
                    ei += d * s;
                }
                es += sr * sr + si * si;
                ee += er * er + ei * ei;
            }
        }
        start += N;
    }
    10.0 * (ee / es).log10()
}

fn hull_cfg(fs: u32, kbps: u16, shift: HullShift) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, 2, kbps).with_output_rate(crate::RateSelect::Input);
    c.overrides.block_switching = false; // E-04g: written before D-0126
    c.overrides.quant_search = QuantSearch::Hull;
    c.overrides.hull_shift = shift;
    // E-06f (D-0172): written before the `MsRule` + α ½ default.
    c.overrides.ms_stereo = MsStereo::LrOnly;
    c.overrides.quant_shape = crate::QuantShape::Mask;
    c
}

fn decoded(c: EncoderConfig, pcm: &[f32]) -> Vec<f32> {
    let mp3 = encode_to_vec(c, pcm).unwrap();
    decode_all(
        &mp3,
        DecoderOptions {
            trim: Trim::Gapless,
            output_channels: None,
        },
    )
    .pcm
}

/// D-0122: with the `Log` start (the hull default) and with `Search`, the T-29 signal at
/// 48 kHz stereo 128 kbps keeps its 1–2 kHz band — Hull ≤ Gain + 10 dB (the
/// `t29_hull_narrowband` criterion, 1 s here) for every `hull_widen` (`hull_shift = Zero`);
/// the linear start does not (finding C).
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn finding_c_log_start_keeps_mid_band() {
    let fs = 48_000;
    let pcm = t29_signal(fs as usize, fs);
    let mut g = EncoderConfig::cbr(fs, 2, 128).with_output_rate(crate::RateSelect::Input);
    g.overrides.quant_search = QuantSearch::Gain;
    // E-06f (D-0172): written before the `MsRule` + α ½ default.
    g.overrides.ms_stereo = MsStereo::LrOnly;
    g.overrides.quant_shape = crate::QuantShape::Mask;
    let eg = band_err_db(&pcm, &decoded(g, &pcm), fs, 1000.0, 2000.0);
    for (gg1, w) in WIDEN.into_iter().map(|w| (HullGg1::Log, w)).chain([
        (HullGg1::Search, HullWiden::Legacy),
        (HullGg1::Linear, HullWiden::Legacy),
    ]) {
        let mut c = hull_cfg(fs, 128, HullShift::Zero);
        c.overrides.hull_widen = w;
        c.overrides.hull_gg1 = gg1;
        let e = band_err_db(&pcm, &decoded(c, &pcm), fs, 1000.0, 2000.0);
        std::println!("{gg1:?} {w:?}: Hull {e:.1} dB vs Gain {eg:.1} dB");
        if gg1 == HullGg1::Linear {
            assert!(e > eg + 10.0, "finding C no longer reproduces: {e} vs {eg}");
        } else {
            assert!(e <= eg + 10.0, "{gg1:?} {w:?}: {e} vs {eg}");
        }
    }
}

/// Finding C probe (T-29): per hull variant the 1–2 kHz error and the band picture of the
/// bands that hold 1–2 kHz at 48 kHz (long sfb 8–12).
#[test]
#[ignore = "probe — cargo test --release -p sori-mp3-enc --lib e05e_probe_finding_c -- --ignored --nocapture"]
fn e05e_probe_finding_c() {
    let fs = 48_000;
    let pcm = t29_signal(fs as usize * 3, fs);
    for kbps in [64u16, 128] {
        let mut g = EncoderConfig::cbr(fs, 2, kbps).with_output_rate(crate::RateSelect::Input);
        g.overrides.quant_search = QuantSearch::Gain;
        let eg = band_err_db(&pcm, &decoded(g, &pcm), fs, 1000.0, 2000.0);
        println!("{kbps} Gain 1-2k {eg:.1} dB");
        for shift in [
            HullShift::Zero,
            HullShift::Centered,
            HullShift::Headroom,
            HullShift::SlackRerun,
        ] {
            let c = hull_cfg(fs, kbps, shift);
            let e = band_err_db(&pcm, &decoded(c, &pcm), fs, 1000.0, 2000.0);
            PROBE.with(|v| v.borrow_mut().clear());
            let mut enc = Encoder::new(c).unwrap();
            enc.push(&pcm).unwrap();
            enc.flush().unwrap();
            let rows = PROBE.with(|v| v.borrow().clone());
            let co = enc.coder_mut();
            let used: u64 = co.hull_log.iter().map(|s| u64::from(s.used)).sum();
            let bud: u64 = co.hull_log.iter().map(|s| u64::from(s.budget)).sum();
            let no_edge = co.hull_log.iter().filter(|s| s.no_edge).count();
            println!(
                "{kbps} {shift:?} 1-2k {e:.1} dB  used/budget {:.3}  no_edge {}/{}",
                used as f64 / bud as f64,
                no_edge,
                co.hull_log.len()
            );
            for b in 6..14u8 {
                let sel: Vec<_> = rows.iter().filter(|r| r.b == b && r.energy > 0.0).collect();
                let n = sel.len().max(1) as f64;
                let zero = sel.iter().filter(|r| r.zero).count() as f64 / n;
                let only0 = sel.iter().filter(|r| r.len == 1).count() as f64 / n;
                let dz = sel
                    .iter()
                    .map(|r| 10.0 * f64::from(r.d_zero).log10())
                    .sum::<f64>()
                    / n;
                let df = sel
                    .iter()
                    .map(|r| 10.0 * f64::from(r.d_fine.max(1e-30)).log10())
                    .sum::<f64>()
                    / n;
                let sfi = sel.iter().map(|r| f64::from(r.sf_init)).sum::<f64>() / n;
                let at = sel.iter().map(|r| f64::from(r.at)).sum::<f64>() / n;
                let ln = sel.iter().map(|r| f64::from(r.len)).sum::<f64>() / n;
                let fl = sel.iter().map(|r| f64::from(r.floor)).sum::<f64>() / n;
                let rf = sel.iter().map(|r| f64::from(r.r_fine)).sum::<f64>() / n;
                println!(
                    "   b{b:2} zero {:.2} only0 {:.2} D0 {dz:+.1} Dfine {df:+.1} sf_init {sfi:.1} len {ln:.1} at {at:.1} floor {fl:.1} Rfine {rf:.0}",
                    zero, only0
                );
            }
            let lam: Vec<f64> = rows.iter().filter(|r| r.b == 0).map(|r| r.lambda).collect();
            let mut l2 = lam.clone();
            l2.sort_by(f64::total_cmp);
            if !l2.is_empty() {
                println!("   λ median {:.3e}", l2[l2.len() / 2]);
            }
        }
    }
}

/// Finding C probe 2: the linear start gain `gg1` against the full gain search, and the
/// 1–2 kHz error, bits used and quantisations of each [`HullGg1`] rule (D-0122).
#[test]
#[ignore = "probe"]
fn e05e_probe_finding_c_gg1() {
    let fs = 48_000;
    let pcm = t29_signal(fs as usize * 3, fs);
    for kbps in [64u16, 128] {
        let mut c = hull_cfg(fs, kbps, HullShift::Zero);
        c.overrides.hull_gg1 = HullGg1::Linear;
        let mut enc = Encoder::new(c).unwrap();
        enc.coder_mut().hull_gg1_err = Some(Vec::new());
        enc.push(&pcm).unwrap();
        enc.flush().unwrap();
        let mut v = enc.coder_mut().hull_gg1_err.take().unwrap();
        v.sort_unstable();
        let n = v.len();
        println!(
            "{kbps} gg1 − search_gg: n {n} p10 {} p50 {} p90 {} min {}",
            v[n / 10],
            v[n / 2],
            v[9 * n / 10],
            v[0]
        );
        for rule in [HullGg1::Linear, HullGg1::Log, HullGg1::Search] {
            let mut c2 = c;
            c2.info_tag = crate::stream::InfoTagMode::Placeholder;
            c2.overrides.hull_gg1 = rule;
            let mut enc = Encoder::new(c2).unwrap();
            let mut out = Vec::new();
            enc.push(&pcm).unwrap();
            enc.flush().unwrap();
            enc.drain_into(&mut out);
            let tag = enc.info_frame().unwrap();
            out[..tag.len()].copy_from_slice(tag);
            let d = decode_all(
                &out,
                DecoderOptions {
                    trim: Trim::Gapless,
                    output_channels: None,
                },
            )
            .pcm;
            let used: u64 = enc
                .coder_mut()
                .hull_log
                .iter()
                .map(|s| u64::from(s.used))
                .sum();
            let bud: u64 = enc
                .coder_mut()
                .hull_log
                .iter()
                .map(|s| u64::from(s.budget))
                .sum();
            let co = enc.coder_mut();
            let q: u64 = co.hull_log.iter().map(|s| u64::from(s.quantizations)).sum();
            let fr = co.hull_log.len().max(1) as f64;
            println!(
                "{kbps} {rule:?} 1-2k {:.1} dB used {:.3} quantisations/frame {:.1}",
                band_err_db(&pcm, &d, fs, 1000.0, 2000.0),
                used as f64 / bud as f64,
                q as f64 / fr
            );
        }
    }
}

const WIDEN: [HullWiden; 3] = [
    HullWiden::Legacy,
    HullWiden::NoWidenAtZero,
    HullWiden::FineAtZero,
];

/// 09 §9 ⑥b: `d_c = min(K_W/2, ⌊gg1/g⌋, min_b (sf_init_b + min(K_N/2, SFMAX_b − sf_init_b)))`
/// at its boundaries.
#[test]
fn fine_d_formula() {
    // K_W/2 binds.
    assert_eq!(fine_d(170, 2, [(9, 15)].into_iter()), 6);
    // The keep term: sf_init + K_N/2 (3) …
    assert_eq!(fine_d(170, 2, [(9, 15), (2, 7)].into_iter()), 5);
    assert_eq!(fine_d(170, 2, [(0, 15)].into_iter()), 3);
    // … or SFMAX itself when sf_init is within K_N/2 of it.
    assert_eq!(fine_d(170, 4, [(5, 7)].into_iter()), 6);
    assert_eq!(fine_d(170, 4, [(4, 5)].into_iter()), 5);
    assert_eq!(fine_d(170, 4, [(0, 0)].into_iter()), 0);
    // ⌊gg1/g⌋ binds (gg_c ≥ 0 on the g grid).
    assert_eq!(fine_d(9, 4, [(9, 15)].into_iter()), 2);
    assert_eq!(fine_d(8, 4, [(9, 15)].into_iter()), 2);
    assert_eq!(fine_d(7, 2, [(9, 15)].into_iter()), 3);
    assert_eq!(fine_d(1, 2, [(9, 15)].into_iter()), 0);
    assert_eq!(fine_d(0, 4, [(9, 15)].into_iter()), 0);
    // No band with energy: the first two terms.
    assert_eq!(fine_d(170, 2, core::iter::empty()), 6);
    assert_eq!(fine_d(6, 4, core::iter::empty()), 1);
    // The constants of 09 §6.3.1.
    assert_eq!((K_NORMAL, K_WIDE), (6, 12));
}

/// 09 §9 ⑥b: per band, the `FineAtZero` window (`K = 12`, `gg_c = gg1 − g·d_c`) holds the
/// finest point of the `K = 6` `Zero` window and a finer one — the script's 48 cases
/// (g 2/4 × SFMAX 7/15 × every sf_init, beside a band at sf_init 9 / SFMAX 15, gg1 170) —
/// and keeps the old point for every gg1 (a finer one whenever `d_c > 0`).
#[test]
fn fine_window_keeps_and_refines() {
    let step = |gg: i32, g: i32, s: i32| gg - 210 - g * s;
    let mut cases = 0;
    for gg1 in [0, 1, 3, 9, 40, 170, 255] {
        for g in [2, 4] {
            for sfmax in [7, 15] {
                for sf in 0..=sfmax {
                    let d = fine_d(gg1, g, [(sf, sfmax), (9, 15)].into_iter());
                    let (_, hi0) = sf_window(sf, sfmax, K_NORMAL, 0);
                    let old = step(gg1, g, hi0);
                    let gg = gg1 - g * d;
                    assert!(gg >= 0);
                    let (lo, hi) = sf_window(sf, sfmax, K_WIDE, -d);
                    // The old finest step is `s = hi0 − d` in the new grid, inside [lo, hi].
                    let s_old = (gg - 210 - old) / g;
                    assert_eq!(step(gg, g, s_old), old);
                    assert!(
                        (lo..=hi).contains(&s_old),
                        "gg1 {gg1} g {g} SFMAX {sfmax} sf {sf}: old point s {s_old} not in [{lo}, {hi}]"
                    );
                    let fine = step(gg, g, hi);
                    if d > 0 {
                        assert!(
                            fine < old,
                            "gg1 {gg1} g {g} SFMAX {sfmax} sf {sf}: not finer"
                        );
                    } else {
                        assert!(fine <= old);
                    }
                    if gg1 == 170 {
                        assert!(fine < old);
                        cases += 1;
                    }
                }
            }
        }
    }
    assert_eq!(cases, 48);
}

/// 09 §9 ⑥b: `slack_frame = (λ* = 0) ∧ (R_est < B_f)`.
#[test]
fn slack_frame_rule() {
    assert!(slack_frame(false, 99, 100));
    assert!(slack_frame(false, 0, 1));
    assert!(!slack_frame(false, 100, 100));
    assert!(!slack_frame(false, 101, 100));
    assert!(!slack_frame(true, 50, 100));
    assert!(!slack_frame(true, 100, 100));
}

/// The frame records follow 09 §6.3.1 on real frames: a slack first sweep is rebuilt finer
/// once (`FineAtZero`), not widened (`NoWidenAtZero`), or left to the λ rule (`Legacy`);
/// only `FineAtZero` rebuilds finer, and only slack frames.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn widen_follows_slack_frames() {
    let mut slack_seen = [0usize; 3];
    for (fs, kbps) in [(48_000u32, 128u16), (44_100, 64), (32_000, 128)] {
        let pcm = t26_signal(fs as usize, fs);
        for (i, w) in WIDEN.into_iter().enumerate() {
            let mut c = hull_cfg(fs, kbps, HullShift::Zero);
            c.overrides.hull_widen = w;
            let mut enc = Encoder::new(c).unwrap();
            enc.push(&pcm).unwrap();
            enc.flush().unwrap();
            for st in &enc.coder_mut().hull_log {
                assert!(st.used <= st.budget);
                slack_seen[i] += usize::from(st.slack);
                match w {
                    HullWiden::Legacy => assert!(!st.fine),
                    HullWiden::NoWidenAtZero => {
                        assert!(!st.fine);
                        if st.slack {
                            assert!(!st.widened && st.no_edge && st.est < i64::from(st.budget));
                        }
                    }
                    HullWiden::FineAtZero => {
                        assert_eq!(st.fine, st.slack, "{st:?}");
                        if st.fine {
                            assert!(st.widened);
                        }
                    }
                }
            }
        }
    }
    assert!(
        slack_seen.iter().all(|&n| n > 0),
        "no slack frame: {slack_seen:?}"
    );
}

/// 12 §9.1 ⑧: the band masks of `reassign`, the boundaries `E = m` included.
#[test]
fn reassign_band_branches() {
    // S at or under m → S zero, M gets 2m − E_S.
    assert_eq!(reassign_band(10.0, 0.0, 4.0), (8.0, 4.0, false, true));
    assert_eq!(reassign_band(10.0, 1.0, 4.0), (7.0, 4.0, false, true));
    assert_eq!(reassign_band(10.0, 4.0, 4.0), (4.0, 4.0, false, true));
    // Both under m: S is checked first.
    assert_eq!(reassign_band(2.0, 3.0, 4.0), (5.0, 4.0, false, true));
    // M at or under m (S above) → M zero, S gets 2m − E_M.
    assert_eq!(reassign_band(4.0, 10.0, 4.0), (4.0, 4.0, true, false));
    assert_eq!(reassign_band(0.5, 10.0, 4.0), (4.0, 7.5, true, false));
    // Both above → min_lr.
    assert_eq!(reassign_band(4.5, 10.0, 4.0), (4.0, 4.0, false, false));
    // Silent band, zero mask.
    assert_eq!(reassign_band(0.0, 0.0, 0.0), (0.0, 0.0, false, true));
}

/// 12 §9.1 ⑧: the noise bound `N_M + N_S ≤ 2m` (the zero-coded side's noise is its energy,
/// the other side's at most its mask) over random bands, near-mono S included.
#[test]
fn reassign_noise_bound_random() {
    let mut s = 0x05e1u64;
    let mut next = || {
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (s >> 11) as f64 / (1u64 << 53) as f64
    };
    let mut zeroed = [0usize; 3];
    for i in 0..100_000 {
        let lg = |u: f64| (10f64).powf(u * 12.0 - 6.0) as f32;
        let m = lg(next());
        let e_m = lg(next());
        let e_s = if i % 3 == 0 {
            e_m * 1e-4 * next() as f32
        } else {
            lg(next())
        };
        let (mm, ms, zm, zs) = reassign_band(e_m, e_s, m);
        let (n_m, n_s) = match (zm, zs) {
            (false, true) => (f64::from(mm), f64::from(e_s)),
            (true, false) => (f64::from(e_m), f64::from(ms)),
            _ => (f64::from(mm), f64::from(ms)),
        };
        zeroed[if zs { 2 } else { usize::from(zm) }] += 1;
        let bound = 2.0 * f64::from(m);
        assert!(
            n_m + n_s <= bound * (1.0 + 1e-6),
            "E_M {e_m} E_S {e_s} m {m}: {n_m} + {n_s} > {bound}"
        );
        assert!(mm >= m && ms >= m && !(zm && zs));
    }
    assert!(zeroed.iter().all(|&n| n > 1000), "{zeroed:?}");
}

/// 12 §9.1 ⑧: a zero-coded band's candidates are band zero alone, with its own `D`; on a
/// near-mono stream (R = 0.95·L, `MsAlways`, `Reassign`) every S band with `E_S ≤ m` has
/// the one-point hull and codes zero.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn reassign_zero_only_candidates() {
    let mut pts = [
        Point {
            r: 0,
            d: 0.7,
            e: i32::MAX,
        },
        Point {
            r: 30,
            d: 0.1,
            e: -20,
        },
        Point {
            r: 50,
            d: 0.01,
            e: -24,
        },
    ];
    let only = zero_rule_points(&mut pts, ZeroRule::Only);
    assert_eq!(only.len(), 1);
    assert_eq!((only[0].r, only[0].d), (0, 0.7));

    let fs = 48_000;
    let pcm = t29_signal(fs as usize, fs);
    let mut c = hull_cfg(fs, 128, HullShift::Zero);
    c.overrides.ms_stereo = MsStereo::MsAlways;
    c.overrides.ms_mask_mono = MsMaskMono::Reassign;
    PROBE.with(|v| v.borrow_mut().clear());
    let mut enc = Encoder::new(c).unwrap();
    enc.push(&pcm).unwrap();
    enc.flush().unwrap();
    let rows = PROBE.with(|v| core::mem::take(&mut *v.borrow_mut()));
    let mut n = 0;
    for r in rows.iter().filter(|r| r.c % 2 == 1 && r.energy > 0.0) {
        if r.energy <= r.mask {
            assert!(r.len == 1 && r.zero, "{r:?}");
            n += 1;
        }
    }
    assert!(n > 100, "{n}");
}

/// L = R signal: a sine pair or white noise, the same on both channels.
fn lr_equal(fs: u32, secs: usize, noise: bool) -> Vec<f32> {
    let mut s = 0x05e2u64;
    (0..fs as usize * secs)
        .flat_map(|i| {
            let v = if noise {
                s = s
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                0.3 * (((s >> 33) % 20_001) as f32 / 10_000.0 - 1.0)
            } else {
                let t = i as f32 / fs as f32;
                0.4 * (2.0 * core::f32::consts::PI * 1000.0 * t).sin()
                    + 0.1 * (2.0 * core::f32::consts::PI * 3150.0 * t).sin()
            };
            [v, v]
        })
        .collect()
}

/// 12 §9.1 ⑧: L = R sine and white noise (44.1/48 kHz, CBR 96/128, `MsHull` and
/// `MsHullUncapped`) with `Reassign`: every granule `J_MS < J_LR`, every frame M/S, no
/// switch, and S codes nothing.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn reassign_lr_equal_all_ms() {
    let mut total = 0;
    for fs in [44_100u32, 48_000] {
        for noise in [false, true] {
            let pcm = lr_equal(fs, 2, noise);
            for (kbps, ms, rule) in [96u16, 128].into_iter().flat_map(|k| {
                [MsStereo::MsHull, MsStereo::MsHullUncapped]
                    .into_iter()
                    .flat_map(move |m| [(k, m, HullGg1::Linear), (k, m, HullGg1::Log)])
            }) {
                {
                    let mut c = hull_cfg(fs, kbps, HullShift::Zero);
                    c.overrides.ms_stereo = ms;
                    c.overrides.hull_gg1 = rule;
                    c.overrides.ms_mask_mono = MsMaskMono::Reassign;
                    J_GR_LOG.with(|v| v.borrow_mut().clear());
                    let mut enc = Encoder::new(c).unwrap();
                    enc.push(&pcm).unwrap();
                    enc.flush().unwrap();
                    let st = enc.stats();
                    let j = J_GR_LOG.with(|v| core::mem::take(&mut *v.borrow_mut()));
                    let tag = alloc::format!("{fs} noise {noise} {kbps} {ms:?} {rule:?}");
                    // No hull decision when no frame has taken an edge yet (no λ: the rule decides).
                    // A silent granule (the encoder delay at the start) has J = 0 in both modes.
                    let live: Vec<_> = j.iter().filter(|(l, _)| *l > 0.0).collect();
                    assert!(j.iter().all(|(l, m)| *l > 0.0 || *m == 0.0), "{tag}");
                    let worst = live.iter().map(|(l, m)| m / l).fold(0.0f64, f64::max);
                    std::println!("{tag}: granules {} worst J_MS/J_LR {worst:.4}", live.len());
                    assert!(live.iter().all(|(l, m)| m < l), "{tag}: worst {worst}");
                    // The J comparison count is the linear start's (the `Log` start leaves
                    // more frames under budget with no edge taken, where the rule decides).
                    if rule == HullGg1::Linear {
                        total += live.len();
                    }
                    assert_eq!(st.ms_frames, st.frames, "{tag}");
                    assert_eq!(st.ms_switches, 0, "{tag}");
                    let mp3 = encode_to_vec(c, &pcm).unwrap();
                    for (_, mx, p23) in frames(&mp3) {
                        assert_eq!(mx & 2, 2, "{tag}");
                        assert!(p23.iter().all(|g| g[1] == 0), "{tag}: S coded");
                    }
                }
            }
        }
    }
    assert!(total > 1500, "hull decisions {total}");
}

/// `j1_mld` with `Reassign` behaves as `j1_mld` with `Off` (both refused until J1 exists —
/// 12 §2.3.1: `reassign` applies to `min_lr` only).
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn reassign_ignored_with_j1_mld() {
    let pcm = lr_equal(44_100, 1, false);
    for m in [MsMaskMono::Off, MsMaskMono::Reassign] {
        let mut c = hull_cfg(44_100, 128, HullShift::Zero);
        c.overrides.ms_stereo = MsStereo::MsHull;
        c.overrides.ms_threshold = MsThreshold::J1Mld;
        c.overrides.ms_mask_mono = m;
        assert_eq!(
            encode_to_vec(c, &pcm).err(),
            Some(EncodeError::Unsupported(Feature::MsJ1Mld))
        );
    }
}

/// The configurations of the decode/determinism checks: every `hull_widen` (L/R), every
/// `ms_mask_mono` (with `MsHull`), every `hull_gg1` (D-0122).
fn flag_cases() -> Vec<(HullWiden, MsMaskMono, MsStereo, HullGg1)> {
    let mut v: Vec<_> = WIDEN
        .into_iter()
        .map(|w| (w, MsMaskMono::Off, MsStereo::LrOnly, HullGg1::Log))
        .collect();
    for m in [MsMaskMono::Off, MsMaskMono::Reassign] {
        v.push((HullWiden::FineAtZero, m, MsStereo::MsHull, HullGg1::Log));
    }
    v.push((
        HullWiden::Legacy,
        MsMaskMono::Reassign,
        MsStereo::MsHullUncapped,
        HullGg1::Log,
    ));
    for g in [HullGg1::Linear, HullGg1::Search] {
        v.push((HullWiden::Legacy, MsMaskMono::Off, MsStereo::LrOnly, g));
    }
    v.push((
        HullWiden::FineAtZero,
        MsMaskMono::Reassign,
        MsStereo::MsHull,
        HullGg1::Search,
    ));
    v
}

/// Every new value × CBR 64/128 × 44.1/48/32 kHz stereo (+ 24 kHz mono LSF): frame budget,
/// 4095 bits, our decoder decodes exactly N samples without concealment, a second encode
/// gives the same bytes.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn every_value_decodes_within_budget() {
    for (w, m, ms, g) in flag_cases() {
        let mut runs: Vec<(u32, u8, u16)> = Vec::new();
        for fs in [44_100u32, 48_000, 32_000] {
            for kbps in [64u16, 128] {
                runs.push((fs, 2, kbps));
            }
        }
        runs.push((24_000, 1, 64));
        for (fs, nch, kbps) in runs {
            let st = t26_signal(fs as usize * 4 / 10, fs);
            let pcm: Vec<f32> = if nch == 2 {
                st
            } else {
                st.iter().step_by(2).copied().collect()
            };
            let mut c =
                EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
            c.overrides.quant_search = QuantSearch::Hull;
            c.overrides.hull_widen = w;
            c.overrides.ms_mask_mono = m;
            c.overrides.ms_stereo = ms;
            c.overrides.hull_gg1 = g;
            let tag = alloc::format!("{w:?} {m:?} {ms:?} {g:?} {fs} {nch} {kbps}");
            let mut enc = Encoder::new(c).unwrap();
            enc.push(&pcm).unwrap();
            enc.flush().unwrap();
            let co = enc.coder_mut();
            assert!(co.hull_log.iter().all(|s| s.used <= s.budget), "{tag}");
            assert!(
                co.log.iter().all(|g| g.used <= crate::hull::MAX_PART23),
                "{tag}"
            );
            let mp3 = encode_to_vec(c, &pcm).unwrap();
            assert_eq!(mp3, encode_to_vec(c, &pcm).unwrap(), "{tag}");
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
                "{tag}: concealed"
            );
            assert_eq!(d.pcm.len(), pcm.len(), "{tag}");
        }
    }
}

/// D-0012: pieces of 1, 577 and 8195 samples give the whole-buffer bytes for every new value.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn every_value_deterministic_any_pieces() {
    let fs = 44_100;
    let pcm = t26_signal(fs as usize / 2, fs);
    for (w, m, ms, g) in flag_cases() {
        let mut c = hull_cfg(fs, 128, HullShift::Zero);
        c.overrides.hull_widen = w;
        c.overrides.ms_mask_mono = m;
        c.overrides.ms_stereo = ms;
        c.overrides.hull_gg1 = g;
        let whole = encode_to_vec(c, &pcm).unwrap();
        for piece in [1usize, 577, 8195] {
            let mut c = c;
            c.info_tag = InfoTagMode::Placeholder;
            let mut enc = Encoder::new(c).unwrap();
            let mut out = Vec::new();
            for p in pcm.chunks(piece * 2) {
                enc.push(p).unwrap();
                enc.drain_into(&mut out);
            }
            enc.flush().unwrap();
            enc.drain_into(&mut out);
            let tag = enc.info_frame().unwrap();
            out[..tag.len()].copy_from_slice(tag);
            assert_eq!(out, whole, "{w:?} {m:?} {ms:?} {g:?} piece {piece}");
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Acc {
    frames: u64,
    no_edge: u64,
    slack: u64,
    widened: u64,
    fine: u64,
    fallback: u64,
    quant: u64,
    used: u64,
    budget: u64,
    nmr: (u64, f64),
    hi: (u64, f64),
    mid: (u64, f64),
}

impl Acc {
    fn add(&mut self, c: &mut crate::encoder::FrameEncoder) {
        for st in &c.hull_log {
            self.frames += 1;
            self.no_edge += u64::from(st.no_edge);
            self.slack += u64::from(st.slack);
            self.widened += u64::from(st.widened);
            self.fine += u64::from(st.fine);
            self.fallback += u64::from(st.fallback);
            self.quant += u64::from(st.quantizations);
        }
        for g in &c.log {
            self.used += u64::from(g.used);
            self.budget += u64::from(g.budget);
            for (a, b) in [
                (&mut self.nmr, g.nmr_mask),
                (&mut self.hi, g.nmr_mask_hi),
                (&mut self.mid, g.nmr_mask_mid),
            ] {
                a.0 += u64::from(b.0);
                a.1 += b.1;
            }
        }
    }
    fn merge(&mut self, o: &Self) {
        self.frames += o.frames;
        self.no_edge += o.no_edge;
        self.slack += o.slack;
        self.widened += o.widened;
        self.fine += o.fine;
        self.fallback += o.fallback;
        self.quant += o.quant;
        self.used += o.used;
        self.budget += o.budget;
        for (a, b) in [
            (&mut self.nmr, o.nmr),
            (&mut self.hi, o.hi),
            (&mut self.mid, o.mid),
        ] {
            a.0 += b.0;
            a.1 += b.1;
        }
    }
    fn avg(v: (u64, f64)) -> f64 {
        v.1 / v.0.max(1) as f64
    }
    fn pct(&self, n: u64) -> f64 {
        100.0 * n as f64 / self.frames.max(1) as f64
    }
}

type Branch = Option<(HullShift, HullWiden, HullGg1)>;

/// `Gain`; `Zero` × every `hull_widen` × `Linear`/`Log` (D-0122); `Zero + Legacy +
/// Search`; `Headroom` × every `hull_widen` with the `Log` default.
fn branches() -> Vec<(alloc::string::String, Branch)> {
    let mut v = std::vec![(alloc::string::String::from("Gain"), None)];
    for g in [HullGg1::Linear, HullGg1::Log] {
        for w in WIDEN {
            v.push((
                alloc::format!("Zero+{w:?}+{g:?}"),
                Some((HullShift::Zero, w, g)),
            ));
        }
    }
    v.push((
        alloc::string::String::from("Zero+Legacy+Search"),
        Some((HullShift::Zero, HullWiden::Legacy, HullGg1::Search)),
    ));
    for w in WIDEN {
        v.push((
            alloc::format!("Headroom+{w:?}+Log"),
            Some((HullShift::Headroom, w, HullGg1::Log)),
        ));
    }
    v
}

fn branch_cfg(fs: u32, nch: u8, kbps: u16, b: Branch) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
    if let Some((s, w, g)) = b {
        c.overrides.quant_search = QuantSearch::Hull;
        c.overrides.hull_shift = s;
        c.overrides.hull_widen = w;
        c.overrides.hull_gg1 = g;
    }
    c
}

/// The task's measurement (E-05c form): E-05b's five items × 4 s × mono/stereo (44.1 kHz),
/// the T-26 signal and the T-29 signal (48 kHz stereo), CBR 64/128; `Gain` and `Hull` ×
/// `hull_shift` `Zero`/`Headroom` × every `hull_widen`. Then `ms_mask_mono` on L = R.
#[test]
#[ignore = "report — cargo test --release -p sori-mp3-enc --lib e05e_report -- --ignored --nocapture"]
fn e05e_report() {
    use crate::e05a_tests::{items, mono_or_stereo};
    let fs = 44_100u32;
    let all = items(fs as usize * 4, fs);
    let mut sets: Vec<(&str, u32, u8, Vec<f32>)> = Vec::new();
    for (name, x) in &all {
        for nch in [1u8, 2] {
            sets.push((name, fs, nch, mono_or_stereo(x, nch)));
        }
    }
    sets.push(("t26", 48_000, 2, t26_signal(48_000 * 4, 48_000)));
    sets.push(("t29", 48_000, 2, t29_signal(48_000 * 3, 48_000)));
    let br = branches();
    let mut tot: Vec<Vec<Acc>> = std::vec![std::vec![Acc::default(); br.len()]; 2];
    println!("| item | ch | kbps | branch | used % | NMR Δ | 1–2 kHz Δ | >4 kHz Δ | no-edge % | K=12 % | fine % |");
    println!("|---|---|---|---|---|---|---|---|---|---|---|");
    for (name, fs, nch, pcm) in &sets {
        for (ki, kbps) in [64u16, 128].into_iter().enumerate() {
            let mut row = std::vec![Acc::default(); br.len()];
            for (i, (_, b)) in br.iter().enumerate() {
                let mut enc = Encoder::new(branch_cfg(*fs, *nch, kbps, *b)).unwrap();
                enc.push(pcm).unwrap();
                enc.flush().unwrap();
                row[i].add(enc.coder_mut());
            }
            if *name == "t29" || *name == "t26" {
                for (i, a) in row.iter().enumerate() {
                    println!(
                        "| {name} | {nch} | {kbps} | {} | {:.1} | {:+.2} | {:+.2} | {:+.2} | {:.1} | {:.1} | {:.1} |",
                        br[i].0,
                        100.0 * a.used as f64 / a.budget.max(1) as f64,
                        Acc::avg(a.nmr) - Acc::avg(row[0].nmr),
                        Acc::avg(a.mid) - Acc::avg(row[0].mid),
                        Acc::avg(a.hi) - Acc::avg(row[0].hi),
                        a.pct(a.no_edge),
                        a.pct(a.widened),
                        a.pct(a.fine)
                    );
                }
            }
            for (t, a) in tot[ki].iter_mut().zip(&row) {
                t.merge(a);
            }
        }
    }
    println!();
    println!("| kbps | branch | used/budget % | NMR dB (Δ Gain) | 1–2 kHz (Δ) | >4 kHz (Δ) | no-edge % | slack % | K=12 % | fine % | fallback % | quant/frame |");
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|");
    for (ki, kbps) in [64, 128].into_iter().enumerate() {
        let g = tot[ki][0];
        for (i, a) in tot[ki].iter().enumerate() {
            println!(
                "| {kbps} | {} | {:.1} | {:+.2} ({:+.2}) | {:+.2} ({:+.2}) | {:+.2} ({:+.2}) | {:.1} | {:.1} | {:.1} | {:.1} | {:.2} | {:.1} |",
                br[i].0,
                100.0 * a.used as f64 / a.budget.max(1) as f64,
                Acc::avg(a.nmr),
                Acc::avg(a.nmr) - Acc::avg(g.nmr),
                Acc::avg(a.mid),
                Acc::avg(a.mid) - Acc::avg(g.mid),
                Acc::avg(a.hi),
                Acc::avg(a.hi) - Acc::avg(g.hi),
                a.pct(a.no_edge),
                a.pct(a.slack),
                a.pct(a.widened),
                a.pct(a.fine),
                a.pct(a.fallback),
                a.quant as f64 / a.frames.max(1) as f64,
            );
        }
    }
    // Speed (native, --release): 10 s stereo 44.1 kHz at 128 kbps.
    let x = &all[1].1;
    let mut long = Vec::new();
    while long.len() < fs as usize * 10 {
        long.extend_from_slice(x);
    }
    let pcm = mono_or_stereo(&long, 2);
    for (label, b) in &br {
        let c = branch_cfg(fs, 2, 128, *b);
        let t = std::time::Instant::now();
        let _ = encode_to_vec(c, &pcm).unwrap();
        let s = t.elapsed().as_secs_f64();
        println!(
            "speed {label}: {:.1}× real time",
            (long.len() as f64 / f64::from(fs)) / s
        );
    }
    // T-29 signal: 1–2 kHz decoded error per branch (DFT, both channels; dB re source).
    let fs2 = 48_000;
    let t29 = t29_signal(fs2 as usize * 3, fs2);
    for kbps in [64u16, 128] {
        for (label, b) in &br {
            let e = band_err_db(
                &t29,
                &decoded(branch_cfg(fs2, 2, kbps, *b), &t29),
                fs2,
                1000.0,
                2000.0,
            );
            println!("t29 {kbps} {label}: 1–2 kHz error {e:.1} dB");
        }
    }
    // ms_mask_mono on L = R (the T-26 signal's left channel copied, 4 s).
    println!();
    println!("| fs | kbps | ms | mask | M/S % | switches/s | S p23 = 0 % |");
    println!("|---|---|---|---|---|---|---|");
    for fs in [44_100u32, 48_000] {
        let st = t26_signal(fs as usize * 4, fs);
        let pcm: Vec<f32> = st.iter().step_by(2).flat_map(|&v| [v, v]).collect();
        for kbps in [96u16, 128] {
            for ms in [MsStereo::MsHull, MsStereo::MsHullUncapped] {
                for m in [MsMaskMono::Off, MsMaskMono::Reassign] {
                    let mut c = hull_cfg(fs, kbps, HullShift::Zero);
                    c.overrides.ms_stereo = ms;
                    c.overrides.ms_mask_mono = m;
                    let mut enc = Encoder::new(c).unwrap();
                    enc.push(&pcm).unwrap();
                    enc.flush().unwrap();
                    let s = enc.stats();
                    let mp3 = encode_to_vec(c, &pcm).unwrap();
                    let fr = frames(&mp3);
                    let gr: Vec<u16> = fr.iter().flat_map(|f| f.2.iter().map(|g| g[1])).collect();
                    let z = gr.iter().filter(|&&p| p == 0).count();
                    println!(
                        "| {fs} | {kbps} | {ms:?} | {m:?} | {:.1} | {:.2} | {:.1} |",
                        100.0 * s.ms_frames as f64 / s.frames as f64,
                        s.ms_switches as f64 / 4.0,
                        100.0 * z as f64 / gr.len() as f64
                    );
                }
            }
        }
    }
}
