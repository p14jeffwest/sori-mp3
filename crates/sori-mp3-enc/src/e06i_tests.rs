//! Task E-06i: why S2 (`gain_ms_split = Audible`) and S1 (`ms_bit_shift`) lose on
//! `piano-regret` at 96·128 kbps against the default (f) (T-65, `baseline-quality.md` §3.50).
//! Diagnosis only — the production code is unchanged. The hooks below (read by
//! `FrameEncoder::code_staged` in test builds) log every frame of the gain search and,
//! when a test sets a counterfactual, make chosen granules keep the equal split of 09 §4
//! (the (f) share) instead of S2/S1. With nothing set they log nothing and change nothing.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    clippy::uninlined_format_args,
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    clippy::format_push_string
)]

extern crate std;
use core::cell::{Cell, RefCell};
use std::vec::Vec;

use sori_mp3_core::BlockType;

/// One frame of the gain search as the hooks saw it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FrameLog {
    pub ms: bool,
    pub budget_bits: u32,
    pub bt: [BlockType; 2],
    /// S2 weights `w_u` (units `2·gr + ch`), when S2 planned the frame.
    pub w: Option<[u64; 4]>,
    /// S1's `r = ΣE_S / Σ(E_M + E_S)` per granule, when S1 or S2 planned the frame.
    pub r: [Option<f64>; 2],
    /// Per unit `2·gr + ch`: audible lines (no SHORT weight; also for S1) and their
    /// line-weighted mean `10·log10(E/M)` dB (diagnosis only).
    pub diag: [(u64, f64); 4],
    /// Per (gr, ch): (remaining before the unit, unit budget, bits used).
    pub units: [[(u32, u32, u32); 2]; 2],
    /// Granules (bit `gr`) the counterfactual kept at the equal split.
    pub reverted: u8,
}

/// A counterfactual rule: which granules of the S2/S1 run keep the equal split.
#[derive(Clone, Debug, Default)]
pub(crate) enum Rule {
    /// None (the branch as built).
    #[default]
    Off,
    /// Every granule of every frame (must give the (f) bytes).
    All,
    /// An explicit per-frame granule mask (bit `gr`).
    List(Vec<u8>),
    /// M/S frames up to `n` frames after an L/R → M/S or M/S → L/R switch (0 = the
    /// switching frame only).
    AfterSwitch(usize),
    /// Granules where S has more audible lines than `k_pct`/100 × M's (`n_S > k·n_M`;
    /// 100 = S2 giving S more than M).
    SOverM(u32),
    /// Granules with `r > t` (S share of the granule energy; wide stereo).
    RAbove(f64),
}

std::thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
    static RULE: RefCell<Rule> = const { RefCell::new(Rule::Off) };
    static LOG: RefCell<Vec<FrameLog>> = const { RefCell::new(Vec::new()) };
}

/// Hook: a new gain-search frame; returns its index (`usize::MAX` when logging is off).
pub(crate) fn next_frame(
    ms: bool,
    budget_bits: u32,
    bt: [BlockType; 2],
    w: Option<[u64; 4]>,
    r: [Option<f64>; 2],
    diag: [(u64, f64); 4],
) -> usize {
    if !ON.with(Cell::get) {
        return usize::MAX;
    }
    LOG.with(|l| {
        let mut l = l.borrow_mut();
        let k = l.len();
        // Frames since the last mode switch (the first frame counts as a switch).
        let mut since = 0usize;
        let mut cur = ms;
        for f in l.iter().rev() {
            if f.ms != cur {
                break;
            }
            since += 1;
            cur = f.ms;
        }
        let switched_back = since; // frames of the same mode before this one
        let reverted = RULE.with(|rule| {
            let mut m = 0u8;
            for gr in 0..2 {
                let keep = match &*rule.borrow() {
                    Rule::Off => false,
                    Rule::All => true,
                    Rule::List(v) => v.get(k).is_some_and(|b| b & (1 << gr) != 0),
                    Rule::AfterSwitch(n) => ms && k > 0 && switched_back <= *n,
                    Rule::SOverM(k) => {
                        ms && 100 * diag[2 * gr + 1].0 > u64::from(*k) * diag[2 * gr].0
                    }
                    Rule::RAbove(t) => r[gr].is_some_and(|x| x > *t),
                };
                m |= u8::from(keep) << gr;
            }
            m
        });
        l.push(FrameLog {
            ms,
            budget_bits,
            bt,
            w,
            r,
            diag,
            units: [[(0, 0, 0); 2]; 2],
            reverted,
        });
        k
    })
}

/// Hook: does granule `gr` of frame `k` keep the equal split?
pub(crate) fn reverted(k: usize, gr: usize) -> bool {
    k != usize::MAX && LOG.with(|l| l.borrow()[k].reverted & (1 << gr) != 0)
}

/// Hook: one coded unit.
pub(crate) fn log_unit(k: usize, gr: usize, ch: usize, remaining: u32, budget: u32, bits: u32) {
    if k == usize::MAX {
        return;
    }
    LOG.with(|l| l.borrow_mut()[k].units[gr][ch] = (remaining, budget, bits));
}

/// Hook off ⇒ identical bytes and nothing logged (default build path).
#[cfg(feature = "experiments")]
#[test]
fn e06i_hook_off_is_identity() {
    use crate::stereo::GainMsSplit;
    use crate::stream::EncoderConfig;
    let fs = 44_100;
    let pcm = probe::wide_stereo(fs, 1.0);
    let mut c = EncoderConfig::cbr(fs, 2, 128).with_output_rate(crate::RateSelect::Input);
    // E-22: long frames only (the 128 segment's C29 leg adds SHORT granules here).
    c.overrides.rate_table = crate::RateTable::Off;
    c.overrides.gain_ms_split = GainMsSplit::Audible;
    let a = probe::encode(c, &pcm);
    let r = probe::run(c, &pcm, Rule::Off);
    assert!(r.frames.iter().any(|f| f.ms), "the input has M/S frames");
    // The diagnosis lines are S2's weights without the SHORT factor (long here: × 2).
    for f in r.frames.iter().filter(|f| f.ms) {
        let w = f.w.expect("S2 plans every M/S frame");
        for (u, (&wu, d)) in w.iter().zip(&f.diag).enumerate() {
            assert_eq!(wu, 2 * d.0, "unit {u}");
        }
    }
    assert_eq!(a, r.mp3, "logging alone changes nothing");
    assert!(r.frames.iter().all(|f| f.reverted == 0));
    LOG.with(|l| assert!(l.borrow().is_empty(), "off after the run"));
    // Rule::All on S2 = the default (f) bytes.
    let mut d = EncoderConfig::cbr(fs, 2, 128).with_output_rate(crate::RateSelect::Input);
    d.overrides.rate_table = crate::RateTable::Off;
    let f = probe::encode(d, &pcm);
    assert_ne!(f, a, "S2 takes effect on this input");
    let all = probe::run(c, &pcm, Rule::All);
    assert_eq!(f, all.mp3, "every granule at the equal split = (f)");
}

#[cfg(feature = "experiments")]
pub(crate) mod probe {
    extern crate std;
    use std::println;
    use std::string::String;
    use std::vec::Vec;

    use super::{FrameLog, Rule, LOG, ON, RULE};
    use crate::e06a_tests::decode;
    use crate::stereo::{GainMsSplit, MsBitShift};
    use crate::stream::{Encoder, EncoderConfig, InfoTagMode};
    use sori_mp3_core::BlockType;

    /// Encoder + decoder delay: output granule `g` is coded granule `g + LAG` (E-06c).
    const LAG: usize = 2;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Br {
        F,
        S2,
        S1,
    }

    pub(crate) fn cfg(fs: u32, kbps: u16, b: Br) -> EncoderConfig {
        let mut c = EncoderConfig::cbr(fs, 2, kbps).with_output_rate(crate::RateSelect::Input);
        match b {
            Br::F => {}
            Br::S2 => c.overrides.gain_ms_split = GainMsSplit::Audible,
            Br::S1 => {
                c.overrides.ms_bit_shift = Some(MsBitShift {
                    phi_max_pct: 50,
                    s_floor: 64,
                });
            }
        }
        c
    }

    pub(crate) fn encode(c: EncoderConfig, pcm: &[f32]) -> Vec<u8> {
        let mut c = c;
        c.info_tag = InfoTagMode::Placeholder;
        let mut e = Encoder::new(c).unwrap();
        e.push(pcm).unwrap();
        e.flush().unwrap();
        let mut out = Vec::new();
        e.drain_into(&mut out);
        if let Some(t) = e.info_frame() {
            out[..t.len()].copy_from_slice(t);
        }
        out
    }

    pub(crate) struct Run {
        pub mp3: Vec<u8>,
        pub frames: Vec<FrameLog>,
        pub y: Vec<f32>,
    }

    pub(crate) fn run(c: EncoderConfig, pcm: &[f32], rule: Rule) -> Run {
        LOG.with(|l| l.borrow_mut().clear());
        RULE.with(|r| *r.borrow_mut() = rule);
        ON.with(|o| o.set(true));
        let mp3 = encode(c, pcm);
        ON.with(|o| o.set(false));
        RULE.with(|r| *r.borrow_mut() = Rule::Off);
        let frames = LOG.with(|l| core::mem::take(&mut *l.borrow_mut()));
        let y = decode(&mp3);
        Run { mp3, frames, y }
    }

    /// A synthetic wide stereo (independent partial sets, ρ ≈ 0.5) for the hook tests.
    pub(crate) fn wide_stereo(fs: u32, secs: f32) -> Vec<f32> {
        let n = (secs * fs as f32) as usize;
        let mut v = Vec::with_capacity(2 * n);
        for i in 0..n {
            let t = i as f32 / fs as f32;
            let mut l = 0.0;
            let mut r = 0.0;
            for k in 1..12 {
                let f = 110.0 * k as f32;
                let a = 0.3 / k as f32;
                let env = 0.5 + 0.5 * libm_cos(2.0 * core::f32::consts::PI * 1.5 * t);
                l += a * env * libm_sin(2.0 * core::f32::consts::PI * f * t);
                r += a * libm_sin(2.0 * core::f32::consts::PI * f * 1.0013 * t + k as f32);
            }
            v.push(0.5 * (l + 0.6 * r));
            v.push(0.5 * (r + 0.6 * l));
        }
        v
    }

    fn libm_sin(x: f32) -> f32 {
        f64::from(x).sin() as f32
    }

    fn libm_cos(x: f32) -> f32 {
        f64::from(x).cos() as f32
    }

    /// Error energy per output granule (576 samples × 2 channels).
    fn gr_err(x: &[f32], y: &[f32]) -> Vec<f64> {
        x.chunks(1152)
            .zip(y.chunks(1152))
            .map(|(a, b)| {
                a.iter()
                    .zip(b)
                    .map(|(&p, &q)| f64::from(p - q).powi(2))
                    .sum()
            })
            .collect()
    }

    fn snr(x: &[f32], e: &[f64]) -> f64 {
        let s: f64 = x.iter().map(|&v| f64::from(v).powi(2)).sum();
        10.0 * (s / e.iter().sum::<f64>().max(1e-30)).log10()
    }

    fn db(e: f64) -> f64 {
        10.0 * (e / 1152.0).max(1e-20).log10()
    }

    /// Coded granule `c` → (frame, gr).
    fn fg(c: usize) -> (usize, usize) {
        (c / 2, c % 2)
    }

    /// ch1 share of a coded granule.
    fn share(f: &FrameLog, gr: usize) -> f64 {
        let (a, b) = (f.units[gr][0].2, f.units[gr][1].2);
        f64::from(b) / f64::from(a + b).max(1.0)
    }

    /// Mean ch1 share over all granules (as T-65 `ch1_share`, bits).
    fn mean_share(fr: &[FrameLog]) -> f64 {
        let (a, b) = fr.iter().fold((0u64, 0u64), |(a, b), f| {
            (
                a + u64::from(f.units[0][0].2 + f.units[1][0].2),
                b + u64::from(f.units[0][1].2 + f.units[1][1].2),
            )
        });
        b as f64 / (a + b).max(1) as f64
    }

    /// Frames since the last mode switch (0 = switching frame; frame 0 counts as one).
    fn since(fr: &[FrameLog]) -> Vec<usize> {
        let mut v = Vec::with_capacity(fr.len());
        for (k, f) in fr.iter().enumerate() {
            v.push(if k == 0 || fr[k - 1].ms != f.ms {
                0
            } else {
                v[k - 1] + 1
            });
        }
        v
    }

    fn read(name: &str) -> Option<(u32, Vec<f32>)> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../refs");
        [
            root.join("extra/corpus").join(std::format!("{name}.wav")),
            root.join("odaq/corpus").join(std::format!("{name}.wav")),
        ]
        .iter()
        .find_map(|p| crate::e04b_tests::read_wav(p))
        .filter(|w| w.1 == 2)
        .map(|w| (w.0, w.2))
    }

    /// Granule class of output granule `g` (by coded granule `c = g + LAG`).
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
    struct Class {
        ms: bool,
        since: u8,
        s_over_m: bool,
        short: bool,
    }

    fn class(fr: &[FrameLog], sn: &[usize], c: usize) -> Option<Class> {
        let (k, gr) = fg(c);
        let f = fr.get(k)?;
        Some(Class {
            ms: f.ms,
            since: sn[k].min(3) as u8,
            s_over_m: f.ms && f.diag[2 * gr + 1].0 > f.diag[2 * gr].0,
            short: f.bt[gr] == BlockType::Short,
        })
    }

    /// Diagnosis tables of one (kbps, branch) against (f): per class ΣΔ error, top
    /// granules, cumulative share. `wlog` = an S2 run's log for the audible lines.
    fn loss_table(x: &[f32], f: &Run, b: &Run, wlog: &[FrameLog], name: &str) -> Vec<usize> {
        use std::collections::BTreeMap;
        let (ef, eb) = (gr_err(x, &f.y), gr_err(x, &b.y));
        let n = ef.len().min(eb.len());
        let d: Vec<f64> = (0..n).map(|g| eb[g] - ef[g]).collect();
        let pos: f64 = d.iter().filter(|v| **v > 0.0).sum();
        let net: f64 = d.iter().sum();
        let sn = since(wlog);
        println!(
            "  {name}: SNR (f) {:.2} → {:.2} dB, ΣΔerr net {:.3e} (positive {:.3e}, negative {:.3e})",
            snr(x, &ef),
            snr(x, &eb),
            net,
            pos,
            net - pos
        );
        // Mode agreement between the runs.
        let same = f
            .frames
            .iter()
            .zip(&b.frames)
            .filter(|(p, q)| p.ms == q.ms)
            .count();
        println!(
            "    frames {} / {}, same M/S decision {}",
            f.frames.len(),
            b.frames.len(),
            same
        );
        // (count, Σd, Σd⁺, Σn_M, Σn_S, ΣSMR_M, ΣSMR_S, Σr)
        let mut cls: BTreeMap<Class, (u32, f64, f64, [f64; 5])> = BTreeMap::new();
        for g in 0..n {
            if let Some(k) = class(wlog, &sn, g + LAG) {
                let (fi, gr) = fg(g + LAG);
                let fl = &wlog[fi];
                let e = cls.entry(k).or_default();
                e.0 += 1;
                e.1 += d[g];
                e.2 += d[g].max(0.0);
                let dm = fl.diag[2 * gr];
                let ds = fl.diag[2 * gr + 1];
                e.3[0] += dm.0 as f64;
                e.3[1] += ds.0 as f64;
                e.3[2] += dm.1;
                e.3[3] += ds.1;
                e.3[4] += fl.r[gr].unwrap_or(0.0);
            }
        }
        println!(
            "    | 모드 | 전환 뒤 프레임 | n_S > n_M | SHORT | 그래뉼 | ΣΔ net / 전체 net | ΣΔ⁺ / 전체 ΣΔ⁺ | n_M | n_S | SMR_M dB | SMR_S dB | r |"
        );
        println!("    |---|---:|---|---|---:|---:|---:|---:|---:|---:|---:|---:|");
        for (k, v) in &cls {
            let c = f64::from(v.0);
            let st = if k.ms {
                std::format!(
                    "{:.0} | {:.0} | {:.1} | {:.1} | {:.3}",
                    v.3[0] / c,
                    v.3[1] / c,
                    v.3[2] / c,
                    v.3[3] / c,
                    v.3[4] / c
                )
            } else {
                String::from("— | — | — | — | —")
            };
            println!(
                "    | {} | {}{} | {} | {} | {} | {:.1} % | {:.1} % | {st} |",
                if k.ms { "MS" } else { "LR" },
                k.since,
                if k.since == 3 { "+" } else { "" },
                if k.s_over_m { "예" } else { "" },
                if k.short { "예" } else { "" },
                v.0,
                100.0 * v.1 / net,
                100.0 * v.2 / pos
            );
        }
        // Top granules by Δ.
        let mut idx: Vec<usize> = (0..n).collect();
        idx.sort_by(|&p, &q| d[q].total_cmp(&d[p]));
        let mut cum = 0.0;
        let mut k80 = 0;
        for (i, &g) in idx.iter().enumerate() {
            cum += d[g];
            if cum >= 0.8 * net && k80 == 0 {
                k80 = i + 1;
            }
        }
        println!(
            "    granules for ≥ 80 % of net ΣΔ (largest first): {k80} of {n} ({:.1} %)",
            100.0 * k80 as f64 / n as f64
        );
        println!("    top 12: out g (s) | err dB f → b | coded c: mode since bt | share f → b | n_M/n_S (SMR_M/SMR_S) | r | B_f f/b");
        for &g in idx.iter().take(12) {
            let c = g + LAG;
            let (k, gr) = fg(c);
            let (Some(pf), Some(pb), Some(pw)) = (f.frames.get(k), b.frames.get(k), wlog.get(k))
            else {
                continue;
            };
            let w = if pw.ms {
                std::format!(
                    "{}/{} ({:.1}/{:.1} dB)",
                    pw.diag[2 * gr].0,
                    pw.diag[2 * gr + 1].0,
                    pw.diag[2 * gr].1,
                    pw.diag[2 * gr + 1].1
                )
            } else {
                String::from("—")
            };
            println!(
                "     {g} ({:.3}) | {:.1} → {:.1} | {c}: {} {} {:?} | {:.3} → {:.3} | {w} | {} | {}/{}",
                (g * 576) as f64 / 44_100.0,
                db(ef[g]),
                db(eb[g]),
                if pw.ms { "MS" } else { "LR" },
                sn[k],
                pw.bt[gr],
                share(pf, gr),
                share(pb, gr),
                pw.r[gr].map_or(String::from("—"), |r| std::format!("{r:.3}")),
                pf.budget_bits,
                pb.budget_bits
            );
        }
        idx.truncate(k80);
        idx
    }

    /// Frame-level summary of a run.
    fn line(tag: &str, x: &[f32], r: &Run, f: &Run) -> (f64, f64) {
        let e = gr_err(x, &r.y);
        let ef = gr_err(x, &f.y);
        let s = snr(x, &e);
        let sf = snr(x, &ef);
        let rev: u32 = r
            .frames
            .iter()
            .map(|f| (f.reverted & 1) as u32 + ((f.reverted >> 1) & 1) as u32)
            .sum();
        let msg: u32 = r.frames.iter().map(|f| 2 * u32::from(f.ms)).sum();
        println!(
            "    {tag}: SNR {:.2} dB (Δ vs (f) {:+.2}), ch1 {:.3}, reverted granules {rev} / M/S granules {msg}",
            s,
            s - sf,
            mean_share(&r.frames)
        );
        (s, s - sf)
    }

    /// The E-06i report.
    /// `cargo test -p sori-mp3-enc --features experiments --release --lib e06i_report -- --ignored --nocapture`
    #[test]
    #[ignore = "corpus report (refs/extra, refs/odaq)"]
    fn e06i_report() {
        let Some((fs, x)) = read("piano-regret") else {
            println!("piano-regret missing");
            return;
        };
        for kbps in [128u16, 96] {
            println!("\n## piano-regret {kbps}");
            let f = run(cfg(fs, kbps, Br::F), &x, Rule::Off);
            let s2 = run(cfg(fs, kbps, Br::S2), &x, Rule::Off);
            let s1 = run(cfg(fs, kbps, Br::S1), &x, Rule::Off);
            let msf = f.frames.iter().filter(|q| q.ms).count();
            let sw = since(&f.frames).iter().filter(|&&v| v == 0).count();
            println!(
                "  (f) frames {} M/S {msf} switches {sw}, ch1 (f) {:.3} S2 {:.3} S1 {:.3}",
                f.frames.len(),
                mean_share(&f.frames),
                mean_share(&s2.frames),
                mean_share(&s1.frames)
            );
            let top2 = loss_table(&x, &f, &s2, &s2.frames, "S2 − (f)");
            let top1 = loss_table(&x, &f, &s1, &s2.frames, "S1 − (f)");
            // Counterfactuals.
            for (b, top, name) in [(Br::S2, &top2, "S2"), (Br::S1, &top1, "S1")] {
                println!("  counterfactual {name} (granules back to the equal split):");
                let base = if b == Br::S2 { &s2 } else { &s1 };
                line("as built", &x, base, &f);
                line("All", &x, &run(cfg(fs, kbps, b), &x, Rule::All), &f);
                for n in [0usize, 1, 3] {
                    let r = run(cfg(fs, kbps, b), &x, Rule::AfterSwitch(n));
                    line(&std::format!("ⓐ AfterSwitch({n})"), &x, &r, &f);
                }
                for k in [50u32, 75, 100, 150] {
                    let r = run(cfg(fs, kbps, b), &x, Rule::SOverM(k));
                    line(&std::format!("ⓑ SOverM({k} %)"), &x, &r, &f);
                }
                for t in [0.05, 0.1, 0.2, 0.3] {
                    let r = run(cfg(fs, kbps, b), &x, Rule::RAbove(t));
                    line(&std::format!("ⓑ′ RAbove({t})"), &x, &r, &f);
                }
                // The ≥ 80 % group: revert the coded granules c−1, c of each output granule.
                let mut m = std::vec![0u8; base.frames.len()];
                for &g in top {
                    for c in [g + LAG - 1, g + LAG] {
                        let (k, gr) = fg(c);
                        if k < m.len() {
                            m[k] |= 1 << gr;
                        }
                    }
                }
                let r = run(cfg(fs, kbps, b), &x, Rule::List(m));
                line("top ≥ 80 % group", &x, &r, &f);
                // ⓒ reservoir: frame budgets of the branch vs (f).
                let dd: Vec<i64> = base
                    .frames
                    .iter()
                    .zip(&f.frames)
                    .map(|(p, q)| i64::from(p.budget_bits) - i64::from(q.budget_bits))
                    .collect();
                let nz = dd.iter().filter(|v| **v != 0).count();
                let mean_abs = dd.iter().map(|v| v.abs() as f64).sum::<f64>() / dd.len() as f64;
                println!(
                    "    ⓒ B_f differs from (f) in {nz}/{} frames, mean |ΔB_f| {mean_abs:.1} bits",
                    dd.len()
                );
            }
        }
        // Diagnosis items: what the candidate rules keep of the S2/S1 gains.
        let diag = [
            "piano-regret",
            "brass-trumpet",
            "attack-clapping",
            "electronic-synth-dialogue",
            "strings-violin-solo",
            "speech-applause",
            "acoustic-guitar",
            "classical-violin",
        ];
        let rules: [(&str, Rule); 5] = [
            ("as built", Rule::Off),
            ("K1 SOverM(100)", Rule::SOverM(100)),
            ("K2 SOverM(75)", Rule::SOverM(75)),
            ("RAbove(0.1)", Rule::RAbove(0.1)),
            ("AfterSwitch(1)", Rule::AfterSwitch(1)),
        ];
        for b in [Br::S2, Br::S1] {
            println!("\n## {b:?}: ΔSNR vs (f) dB [ch1 share] — candidate gates");
            let mut head = String::from("| 항목 | kbps | (f) SNR [ch1] |");
            for (n, _) in &rules {
                head.push_str(&std::format!(" {n} |"));
            }
            println!("{head}");
            println!("|---|---:|---:|---:|---:|---:|---:|---:|");
            for item in diag {
                let Some((fs, x)) = read(item) else {
                    println!("| {item} | missing |");
                    continue;
                };
                for kbps in [64u16, 96, 128] {
                    let f = run(cfg(fs, kbps, Br::F), &x, Rule::Off);
                    let sf = snr(&x, &gr_err(&x, &f.y));
                    let mut row = std::format!(
                        "| {item} | {kbps} | {sf:.2} [{:.3}] |",
                        mean_share(&f.frames)
                    );
                    for (_, rule) in &rules {
                        let r = run(cfg(fs, kbps, b), &x, rule.clone());
                        let s = snr(&x, &gr_err(&x, &r.y));
                        row.push_str(&std::format!(
                            " {:+.2} [{:.3}] |",
                            s - sf,
                            mean_share(&r.frames)
                        ));
                    }
                    println!("{row}");
                }
            }
        }
    }

    /// Public 24 (stereo 20 + L = R vocals 4) × 64·96·128: ΔSNR vs (f) of S2, S2 + K1, S1,
    /// S1 + K1, S1 + K2 — mean, minimum item, and items below −1 dB (SNR proxy, not 2f).
    /// `cargo test -p sori-mp3-enc --features experiments --release --lib e06i_pub24 -- --ignored --nocapture`
    #[test]
    #[ignore = "corpus report (refs/extra, refs/odaq)"]
    fn e06i_pub24() {
        let items = [
            "classical-violin",
            "acoustic-guitar",
            "brass-trumpet",
            "vocal-choral",
            "speech-applause",
            "jazz-ensemble",
            "electronic-synth-dialogue",
            "attack-castanets",
            "attack-claves",
            "attack-clapping",
            "preecho-glockenspiel",
            "vocal-solo-english",
            "vocal-solo-tagalog-a",
            "vocal-solo-tagalog-b",
            "vocal-solo-vocalise",
            "rock-theme-song",
            "rock-metal-better-future",
            "rock-metal-boss-battle",
            "rock-fight-them",
            "piano-regret",
            "piano-vampire",
            "strings-violin-solo",
            "electronic-retrowave",
            "electronic-slipstream",
        ];
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../refs");
        let arms: [(&str, Br, Rule); 5] = [
            ("S2", Br::S2, Rule::Off),
            ("S2+K1", Br::S2, Rule::SOverM(100)),
            ("S1", Br::S1, Rule::Off),
            ("S1+K1", Br::S1, Rule::SOverM(100)),
            ("S1+K2", Br::S1, Rule::SOverM(75)),
        ];
        // (kbps, arm) → per item ΔSNR
        let mut d = std::collections::BTreeMap::<(u16, usize), Vec<(&str, f64)>>::new();
        for item in items {
            let p = if item.starts_with("vocal-solo") {
                root.join("extra/lr").join(std::format!("{item}.wav"))
            } else {
                let a = root.join("extra/corpus").join(std::format!("{item}.wav"));
                if a.exists() {
                    a
                } else {
                    root.join("odaq/corpus").join(std::format!("{item}.wav"))
                }
            };
            let Some((fs, 2, x)) = crate::e04b_tests::read_wav(&p) else {
                println!("{item}: missing");
                continue;
            };
            for kbps in [64u16, 96, 128] {
                let f = run(cfg(fs, kbps, Br::F), &x, Rule::Off);
                let sf = snr(&x, &gr_err(&x, &f.y));
                for (ai, (_, b, rule)) in arms.iter().enumerate() {
                    let r = run(cfg(fs, kbps, *b), &x, rule.clone());
                    let s = snr(&x, &gr_err(&x, &r.y));
                    d.entry((kbps, ai)).or_default().push((item, s - sf));
                }
            }
        }
        println!("| kbps | 갈래 | 평균 ΔSNR dB | 최저 (항목) | < −1 dB 항목 |");
        println!("|---:|---|---:|---|---|");
        for (&(kbps, ai), v) in &d {
            let mean = v.iter().map(|r| r.1).sum::<f64>() / v.len() as f64;
            let w = v.iter().min_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
            let bad: Vec<String> = v
                .iter()
                .filter(|r| r.1 < -1.0)
                .map(|r| std::format!("{} {:.2}", r.0, r.1))
                .collect();
            println!(
                "| {kbps} | {} | {mean:+.2} | {:+.2} ({}) | {} |",
                arms[ai].0,
                w.1,
                w.0,
                if bad.is_empty() {
                    String::from("없음")
                } else {
                    bad.join(", ")
                }
            );
        }
    }
}
