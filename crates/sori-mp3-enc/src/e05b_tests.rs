//! E-05b crate-internal tests: the normal preset's quantisation (design 09 §6,
//! [`QuantSearch::Hull`]) — hull properties, sweep monotonicity, budget, `scfsi`,
//! determinism, block switching — and the measurement report of the task's `## 결과`
//! (`--ignored`).

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    clippy::cast_possible_wrap,
    clippy::many_single_char_names,
    clippy::too_many_lines
)]

extern crate std;

use alloc::vec::Vec;
use std::println;

use sori_mp3_core::{FrameIter, InfoTag, SideInfo};

use crate::blocks::coded_block_types;
use crate::e02_tests::{snr, Rng};
use crate::e05a_tests::{items, mono_or_stereo};
use crate::encoder::GranuleLog;
use crate::hull::{lower_hull, HullStats, Point, QuantSearch, MAX_PART23};
use crate::rate::{represent, with_scfsi, Scalefac};
use crate::stream::{encode_to_vec, Encoder, EncoderConfig, InfoTagMode, Overrides};
use crate::BlockType;

std::thread_local! {
    /// `gg1 − gg*` of budget-bound units collected by [`run_with`] (D-0092 ①).
    static GG1_ERR: core::cell::RefCell<Vec<i32>> = const { core::cell::RefCell::new(Vec::new()) };
}

fn hull_cfg(fs: u32, nch: u8, kbps: u16) -> EncoderConfig {
    let mut cfg = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
    cfg.overrides = Overrides {
        quant_search: QuantSearch::Hull,
        ..Overrides::default()
    };
    cfg
}

/// One stream encode: bytes, per-granule logs, per-frame hull records.
fn run(cfg: EncoderConfig, pcm: &[f32]) -> (Vec<u8>, Vec<GranuleLog>, Vec<HullStats>) {
    run_with(cfg, pcm, 0)
}

fn run_with(
    cfg: EncoderConfig,
    pcm: &[f32],
    exp: u8,
) -> (Vec<u8>, Vec<GranuleLog>, Vec<HullStats>) {
    let mut enc = Encoder::new(cfg).unwrap();
    enc.coder_mut().hull_centre_search = exp & 1 != 0;
    enc.coder_mut().hull_no_shift = exp & 2 != 0;
    if exp & 4 != 0 {
        enc.coder_mut().hull_gg1_err = Some(Vec::new());
    }
    enc.push(pcm).unwrap();
    enc.flush().unwrap();
    let mut out = Vec::new();
    enc.drain_into(&mut out);
    let c = enc.coder_mut();
    if let Some(e) = c.hull_gg1_err.take() {
        GG1_ERR.with(|v| v.borrow_mut().extend(e));
    }
    let log = core::mem::take(&mut c.log);
    let hl = core::mem::take(&mut c.hull_log);
    (out, log, hl)
}

/// `scfsi` flags set in a stream's side info (granule 1 groups, all channels).
fn scfsi_groups(mp3: &[u8]) -> (u32, u32) {
    let (mut on, mut frames) = (0, 0);
    for f in FrameIter::new(mp3) {
        if InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
            continue;
        }
        let Ok(si) = SideInfo::parse_frame(&f.header, f.bytes) else {
            continue;
        };
        frames += 1;
        on += si.scfsi.iter().flatten().filter(|&&v| v).count() as u32;
    }
    (on, frames)
}

/// 09 §9 ⑥: the hull is convex (slopes strictly decreasing), has no dominated point, uses
/// input points only, and every input point lies on or above it.
#[test]
fn hull_convex_undominated_and_below_every_point() {
    let mut rng = Rng(0xe05b);
    for case in 0..20_000u32 {
        let n = 1 + (rng.next() % 14) as usize;
        let mut pts = [Point { r: 0, d: 0.0, e: 0 }; 14];
        for (k, p) in pts.iter_mut().enumerate().take(n) {
            // Small integer ranges so equal R and equal D happen often.
            p.r = (rng.next() % 40) as u32;
            p.d = (rng.next() % 30) as f32 * 0.25;
            p.e = k as i32;
        }
        let pts = &pts[..n];
        let (h, len) = lower_hull(pts);
        let h = &h[..len];
        assert!(len >= 1, "case {case}");
        for w in h.windows(2) {
            assert!(w[0].r < w[1].r && w[0].d > w[1].d, "case {case}: {h:?}");
        }
        for w in h.windows(3) {
            let m0 = f64::from(w[0].d - w[1].d) / f64::from(w[1].r - w[0].r);
            let m1 = f64::from(w[1].d - w[2].d) / f64::from(w[2].r - w[1].r);
            assert!(m0 > m1, "case {case}: not convex {h:?}");
        }
        for q in h {
            assert!(pts.contains(q), "case {case}");
        }
        for p in pts {
            // Hull value at p.r (piecewise linear; beyond the last point its D).
            let lim = match h.iter().position(|q| q.r >= p.r) {
                None => f64::from(h[len - 1].d),
                Some(0) => f64::from(h[0].d),
                Some(i) => {
                    let (a, b) = (h[i - 1], h[i]);
                    f64::from(a.d)
                        + f64::from(b.d - a.d) * f64::from(p.r - a.r) / f64::from(b.r - a.r)
                }
            };
            if p.r >= h[0].r {
                assert!(
                    f64::from(p.d) >= lim - 1e-9,
                    "case {case}: {p:?} under {h:?}"
                );
            }
        }
        // The cheapest input R is on the hull (smallest D among those).
        let rmin = pts.iter().map(|p| p.r).min().unwrap();
        assert_eq!(h[0].r, rmin, "case {case}");
    }
}

/// `scfsi` (09 §6.5): only whole equal groups, only with equal `scalefac_scale` and
/// `preflag`, and only when part 2 shrinks; the steps (`exponent`) stay the same.
#[test]
fn scfsi_shares_equal_groups_only() {
    let mut a = [0u8; 39];
    for (b, v) in a.iter_mut().enumerate().take(21) {
        *v = [3, 1, 0, 7, 2][b % 5];
    }
    let gr0 = represent(&a, false);
    let mut b = a;
    b[7] = 5; // group 1 differs
    b[18] = 1; // group 3 differs
    let gr1 = represent(&b, false);
    let s = with_scfsi(&gr1, &gr0);
    assert_eq!(s.scfsi, [true, false, true, false]);
    assert!(s.part2 < gr1.part2);
    for band in 0..22 {
        assert_eq!(s.exponent(150, band), gr1.exponent(150, band));
    }
    // Different scalefac_scale or preflag: no sharing.
    let gr1s = represent(&b, true);
    assert_eq!(with_scfsi(&gr1s, &gr0).scfsi, [false; 4]);
    let mut pre = [0u8; 39];
    for (band, v) in pre.iter_mut().enumerate().take(21) {
        *v = sori_mp3_core::tables::PRETAB[band] + 2;
    }
    let p1 = represent(&pre, false);
    assert!(p1.preflag);
    assert_eq!(with_scfsi(&p1, &gr0).scfsi, [false; 4]);
    // Short blocks never share.
    let short = Scalefac { short: true, ..gr0 };
    assert_eq!(with_scfsi(&short, &gr0).scfsi, [false; 4]);
    // Identical granules share everything; part 2 drops to 0.
    let all = with_scfsi(&gr0, &gr0);
    assert_eq!((all.scfsi, all.part2), ([true; 4], 0));
}

/// 09 §9 ⑥: no frame over its budget, no unit over 4095 bits, the sweep's estimated rate
/// never rises as edges are taken — real granules (thousands) × 64/96/128/192 kbps × mono
/// and stereo; every unit's predicted bits were also checked against the bits written
/// (09 §9 ② — assertion in the frame coder). The streams decode.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn hull_budget_monotone_and_decodes() {
    let fs = 44_100u32;
    let n = fs as usize * 3 / 2;
    let all = items(n, fs);
    let (mut units, mut frames, mut scfsi_on) = (0usize, 0usize, 0u32);
    for (name, x) in all
        .iter()
        .filter(|(nm, _)| ["pop", "drums", "chords"].contains(nm))
    {
        for nch in [1u8, 2] {
            let pcm = mono_or_stereo(x, nch);
            for kbps in [64u16, 96, 128, 192] {
                let (mp3, log, hl) = run(hull_cfg(fs, nch, kbps), &pcm);
                assert!(!hl.is_empty());
                for (f, st) in hl.iter().enumerate() {
                    assert!(
                        st.used <= st.budget,
                        "{name} {nch} {kbps} frame {f}: {st:?}"
                    );
                    assert!(st.monotone, "{name} {nch} {kbps} frame {f}");
                    assert!(st.gap <= 3 && st.relax <= 64);
                }
                for g in &log {
                    assert!(g.used <= MAX_PART23);
                }
                units += log.len();
                frames += hl.len();
                scfsi_on += scfsi_groups(&mp3).0;
                let s = snr(&pcm, &mp3, usize::from(nch));
                assert!(s > 5.0, "{name} {nch} ch {kbps}: SNR {s:.1} dB");
            }
        }
    }
    println!("hull: {units} units, {frames} frames, scfsi groups {scfsi_on}");
    assert!(units > 2000);
    assert!(scfsi_on > 0, "stationary items should share some groups");
}

/// D-0012: the same bytes on a second run and for push pieces of 1, 577 and 8195
/// samples; the output differs from the default (`Gain`) path.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn hull_output_deterministic_any_pieces() {
    let fs = 44_100u32;
    let x = items(fs as usize, fs).swap_remove(1).1;
    for (nch, kbps) in [(2u8, 128u16), (1, 64)] {
        let pcm = mono_or_stereo(&x, nch);
        let cfg = hull_cfg(fs, nch, kbps);
        let whole = encode_to_vec(cfg, &pcm).unwrap();
        assert_eq!(whole, encode_to_vec(cfg, &pcm).unwrap());
        for piece in [1usize, 577, 8195] {
            let mut c = cfg;
            c.info_tag = InfoTagMode::Placeholder;
            let mut enc = Encoder::new(c).unwrap();
            let mut out = Vec::new();
            for c in pcm.chunks(piece * usize::from(nch)) {
                enc.push(c).unwrap();
                enc.drain_into(&mut out);
            }
            enc.flush().unwrap();
            enc.drain_into(&mut out);
            let tag = enc.info_frame().unwrap();
            out[..tag.len()].copy_from_slice(tag);
            assert_eq!(out, whole, "{nch} ch piece {piece}");
        }
        let default = encode_to_vec(
            EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input),
            &pcm,
        )
        .unwrap();
        assert_ne!(default, whole);
    }
}

/// With block switching on (E-04f flag), short blocks go through the hull as
/// `(short sfb, window)` bands (09 §6.8, 11 §7.4): budget kept, stream decodes, SHORT
/// granules present, round-trip SNR near the default search's.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn hull_with_block_switching() {
    let fs = 44_100u32;
    let x = items(fs as usize * 2, fs).swap_remove(3).1; // attack
    for nch in [1u8, 2] {
        let pcm = mono_or_stereo(&x, nch);
        let mut cfg = hull_cfg(fs, nch, 128);
        cfg.overrides.block_switching = true;
        let (mp3, _log, hl) = run(cfg, &pcm);
        for st in &hl {
            assert!(st.used <= st.budget, "{st:?}");
        }
        let shorts = coded_block_types(&mp3)
            .iter()
            .filter(|&&b| b == BlockType::Short)
            .count();
        assert!(shorts > 0);
        // The bursts are noise: compare with the default search on the same blocks.
        let mut gain = cfg;
        gain.overrides.quant_search = QuantSearch::Gain;
        let g = encode_to_vec(gain, &pcm).unwrap();
        let (s, sg) = (
            snr(&pcm, &mp3, usize::from(nch)),
            snr(&pcm, &g, usize::from(nch)),
        );
        assert!(
            s > sg - 1.0,
            "{nch} ch: SNR Hull {s:.1} dB, Gain {sg:.1} dB"
        );
    }
}

// ---------------------------------------------------------------------------------------
// Measurement (task `## 결과`): `cargo test --release -p sori-mp3-enc e05b_report --
// --ignored --nocapture`

#[derive(Default)]
struct Acc {
    frames: u64,
    gap: [u64; 4],
    relax: u64,
    relax_max: u32,
    fallback: u64,
    capped: u64,
    widened: u64,
    units: u64,
    q: u64,
    lines: u64,
    nmr_bands: u64,
    nmr_sum: f64,
    used: u64,
    budget: u64,
}

impl Acc {
    fn add(&mut self, log: &[GranuleLog], hl: &[HullStats]) {
        for st in hl {
            self.frames += 1;
            self.gap[st.gap as usize] += 1;
            self.relax += u64::from(st.relax > 0);
            self.relax_max = self.relax_max.max(st.relax);
            self.fallback += u64::from(st.fallback);
            self.capped += u64::from(st.capped);
            self.widened += u64::from(st.widened);
            self.q += u64::from(st.quantizations);
            self.lines += u64::from(st.cand_lines);
        }
        for g in log {
            self.units += 1;
            if hl.is_empty() {
                self.q += u64::from(g.quantizations);
            }
            self.nmr_bands += u64::from(g.nmr_mask.0);
            self.nmr_sum += g.nmr_mask.1;
            self.used += u64::from(g.used);
            self.budget += u64::from(g.budget);
        }
    }
    fn nmr(&self) -> f64 {
        self.nmr_sum / self.nmr_bands.max(1) as f64
    }
}

/// Experiment of the report's last two columns: 1 = centre on the 09 §5.3 search, 2 = no
/// window shift, 3 = both.
const EXP: u8 = 2;

#[test]
#[ignore = "report"]
fn e05b_report() {
    let fs = 44_100u32;
    let n = fs as usize * 4;
    let all = items(n, fs);
    println!(
        "| item | ch | kbps | NMR Gain dB | NMR Hull dB | Δ dB | bits/unit Gain | Hull | \
         Δ (experiment) dB | bits/unit |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|");
    let mut tot_g = Acc::default();
    let mut tot_h = Acc::default();
    let mut tot_c = Acc::default();
    for (name, x) in &all {
        for nch in [1u8, 2] {
            let pcm = mono_or_stereo(x, nch);
            for kbps in [64u16, 96, 128, 192] {
                let (_, lg, _) = run(
                    EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input),
                    &pcm,
                );
                let (_, lh, hh) = run_with(hull_cfg(fs, nch, kbps), &pcm, 4);
                let (_, lc, hc) = run_with(hull_cfg(fs, nch, kbps), &pcm, EXP);
                let mut c = Acc::default();
                c.add(&lc, &hc);
                tot_c.add(&lc, &hc);
                let mut g = Acc::default();
                let mut h = Acc::default();
                g.add(&lg, &[]);
                h.add(&lh, &hh);
                tot_g.add(&lg, &[]);
                tot_h.add(&lh, &hh);
                println!(
                    "| {name} | {nch} | {kbps} | {:+.2} | {:+.2} | {:+.2} | {:.0} | {:.0} | {:+.2} \
                     | {:.0} |",
                    g.nmr(),
                    h.nmr(),
                    h.nmr() - g.nmr(),
                    g.used as f64 / g.units as f64,
                    h.used as f64 / h.units as f64,
                    c.nmr() - g.nmr(),
                    c.used as f64 / c.units as f64,
                );
            }
        }
    }
    println!(
        "experiment: NMR {:+.2} dB (Δ {:+.2}); gap {:?}; fallback {}; bits/unit {:.0} \
         (Gain {:.0}, Hull {:.0})",
        tot_c.nmr(),
        tot_c.nmr() - tot_g.nmr(),
        tot_c.gap,
        tot_c.fallback,
        tot_c.used as f64 / tot_c.units as f64,
        tot_g.used as f64 / tot_g.units as f64,
        tot_h.used as f64 / tot_h.units as f64,
    );
    let err = GG1_ERR.with(|v| v.borrow().clone());
    let within = err.iter().filter(|e| e.abs() <= 1).count();
    let mean_abs = err.iter().map(|e| f64::from(e.abs())).sum::<f64>() / err.len().max(1) as f64;
    println!(
        "D-0092 ①: budget-bound units {}, |gg1 − gg*| ≤ 1 step {:.1} %, mean |err| {mean_abs:.2}",
        err.len(),
        100.0 * within as f64 / err.len().max(1) as f64
    );
    let f = tot_h.frames as f64;
    let mean_gap = (tot_h.gap[1] + 2 * tot_h.gap[2] + 3 * tot_h.gap[3]) as f64 / f.max(1.0);
    println!(
        "all: NMR Gain {:+.2} dB, Hull {:+.2} dB (Δ {:+.2}); frames {}; gap 0/1/2/3 = {:?} \
         (mean {mean_gap:.2}); Δ relax {:.1} % (max {}); fallback {:.2} %; capped {}; \
         K widened {:.1} %; quantisations/unit Gain {:.2} Hull {:.2}",
        tot_g.nmr(),
        tot_h.nmr(),
        tot_h.nmr() - tot_g.nmr(),
        tot_h.frames,
        tot_h.gap,
        100.0 * tot_h.relax as f64 / f,
        tot_h.relax_max,
        100.0 * tot_h.fallback as f64 / f,
        tot_h.capped,
        100.0 * tot_h.widened as f64 / f,
        tot_g.q as f64 / tot_g.units as f64,
        (tot_h.q as f64 + tot_h.lines as f64 / 576.0) / tot_h.units as f64,
    );
    // Speed (native, run with --release): 10 s stereo 44.1 kHz at 128 kbps.
    let x = &all[1].1;
    let mut long = Vec::new();
    while long.len() < fs as usize * 10 {
        long.extend_from_slice(x);
    }
    let pcm = mono_or_stereo(&long, 2);
    for (label, cfg) in [
        (
            "Gain",
            EncoderConfig::cbr(fs, 2, 128).with_output_rate(crate::RateSelect::Input),
        ),
        ("Hull", hull_cfg(fs, 2, 128)),
    ] {
        let t = std::time::Instant::now();
        let out = encode_to_vec(cfg, &pcm).unwrap();
        let s = t.elapsed().as_secs_f64();
        println!(
            "speed {label}: {:.1}× real time ({} bytes)",
            (long.len() as f64 / f64::from(fs)) / s,
            out.len()
        );
    }
}
