//! E-05c crate-internal tests: the hull window shift `h` (design 09 §6.1.1) and the
//! T-26 finding A probe.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::format_push_string
)]

extern crate std;

use alloc::vec::Vec;
use std::println;

use crate::hull::{HullShift, QuantSearch, PROBE};
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};

use crate::stream::{encode_to_vec, Encoder, EncoderConfig, InfoTagMode};

/// The synthetic broadband stereo signal of `conformance/tests/t26_hull_band_holes.rs`.
pub(crate) fn t26_signal(n: usize, fs: u32) -> Vec<f32> {
    let mut s = 0x2601u64;
    let mut out = Vec::with_capacity(2 * n);
    let mut lp = [0.0f32; 2];
    for i in 0..n {
        let t = i as f32 / fs as f32;
        for (ch, l) in lp.iter_mut().enumerate() {
            s = s
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let u = ((s >> 33) % 20_001) as f32 / 10_000.0 - 1.0;
            *l = 0.6 * *l + 0.4 * u;
            let mut x = 0.08 * *l + 0.02 * u;
            for h in 1..=12u8 {
                let f = 330.0 * f32::from(h) + ch as f32 * 2.0;
                x += 0.12 / f32::from(h) * (2.0 * core::f32::consts::PI * f * t).sin();
            }
            out.push(x);
        }
    }
    out
}

std::thread_local! {
    /// `(J_LR, J_MS, λ)` of every `MsHull` decision (finding B probe).
    pub(crate) static J_LOG: core::cell::RefCell<Vec<(f64, f64, f64)>> = const { core::cell::RefCell::new(Vec::new()) };
}

const ALL: [HullShift; 5] = [
    HullShift::Centered,
    HullShift::Zero,
    HullShift::SlackRerun,
    HullShift::Headroom,
    HullShift::ErrorAdaptive,
];

fn cfg(fs: u32, nch: u8, kbps: u16, mode: HullShift) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
    c.overrides.quant_search = QuantSearch::Hull;
    c.overrides.hull_shift = mode;
    c
}

/// The interleaved T-26 signal (stereo) or its left channel.
fn input(fs: u32, nch: u8, secs_x10: usize) -> Vec<f32> {
    let st = t26_signal(fs as usize * secs_x10 / 10, fs);
    if nch == 2 {
        st
    } else {
        st.iter().step_by(2).copied().collect()
    }
}

/// Every `hull_shift` × CBR 64/128 × 44.1/48/32 kHz stereo (+ 24 kHz mono LSF, where the
/// Hull path is not used): the frame budget and 4095 bits hold, the stream decodes with
/// our decoder to exactly N samples, and a second encode gives the same bytes.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn every_shift_decodes_within_budget() {
    let mut reruns = 0usize;
    for mode in ALL {
        let mut runs: Vec<(u32, u8, u16)> = Vec::new();
        for fs in [44_100u32, 48_000, 32_000] {
            for kbps in [64u16, 128] {
                runs.push((fs, 2, kbps));
            }
        }
        runs.push((24_000, 1, 64));
        for (fs, nch, kbps) in runs {
            let pcm = input(fs, nch, 4);
            let c = cfg(fs, nch, kbps, mode);
            let mut enc = Encoder::new(c).unwrap();
            enc.push(&pcm).unwrap();
            enc.flush().unwrap();
            let mp3 = encode_to_vec(c, &pcm).unwrap();
            let co = enc.coder_mut();
            for st in &co.hull_log {
                assert!(st.used <= st.budget, "{mode:?} {fs} {kbps}: {st:?}");
                reruns += usize::from(st.rerun);
                if mode != HullShift::SlackRerun {
                    assert!(!st.rerun);
                }
            }
            assert!(co.log.iter().all(|g| g.used <= crate::hull::MAX_PART23));
            assert_eq!(mp3, encode_to_vec(c, &pcm).unwrap(), "{mode:?} {fs} {kbps}");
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
                "{mode:?} {fs} {kbps}: concealed"
            );
            assert_eq!(d.pcm.len(), pcm.len(), "{mode:?} {fs} {kbps}");
        }
    }
    assert!(reruns > 0, "SlackRerun should rerun somewhere");
}

/// D-0012 with every shift (`ErrorAdaptive` keeps history): push pieces of 1, 577 and 8195
/// samples give the whole-buffer bytes.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn every_shift_deterministic_any_pieces() {
    let fs = 44_100;
    let pcm = input(fs, 2, 5);
    for mode in ALL {
        let c = cfg(fs, 2, 128, mode);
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
            assert_eq!(out, whole, "{mode:?} piece {piece}");
        }
    }
}

/// T-26 finding A in the crate: on the T-26 signal (48 kHz stereo 128) the default shift
/// codes the bands 11–20 like [`HullShift::Zero`] — few band-zero choices — where
/// [`HullShift::Centered`] zeroes most of them.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn slack_rerun_keeps_high_bands() {
    let fs = 48_000;
    let pcm = input(fs, 2, 10);
    let zero_share = |mode| {
        PROBE.with(|v| v.borrow_mut().clear());
        let _ = encode_to_vec(cfg(fs, 2, 128, mode), &pcm).unwrap();
        let rows = PROBE.with(|v| core::mem::take(&mut *v.borrow_mut()));
        let hi: Vec<_> = rows
            .iter()
            .filter(|x| (11..=20).contains(&x.b) && x.energy > 0.0)
            .collect();
        hi.iter().filter(|x| x.zero).count() as f64 / hi.len() as f64
    };
    let centered = zero_share(HullShift::Centered);
    let slack = zero_share(HullShift::SlackRerun);
    println!("bands 11–20 zeroed: Centered {centered:.2}, SlackRerun {slack:.2}");
    assert!(centered > 0.5);
    assert!(slack < 0.3);
}

#[test]
#[ignore = "E-05c probe (prints)"]
fn e05c_probe_finding_a() {
    let fs = 48_000;
    let pcm = t26_signal(fs as usize, fs);
    for mode in [
        HullShift::Centered,
        HullShift::Zero,
        HullShift::SlackRerun,
        HullShift::Headroom,
        HullShift::ErrorAdaptive,
    ] {
        let mut cfg = EncoderConfig::cbr(fs, 2, 128).with_output_rate(crate::RateSelect::Input);
        cfg.overrides.quant_search = QuantSearch::Hull;
        cfg.overrides.hull_shift = mode;
        PROBE.with(|v| v.borrow_mut().clear());
        let mut enc = crate::stream::Encoder::new(cfg).unwrap();
        enc.push(&pcm).unwrap();
        enc.flush().unwrap();
        let hl = core::mem::take(&mut enc.coder_mut().hull_log);
        let rows = PROBE.with(|v| core::mem::take(&mut *v.borrow_mut()));
        let grp = |lo: u8, hi: u8| {
            let r: Vec<_> = rows
                .iter()
                .filter(|x| x.b >= lo && x.b <= hi && x.energy > 0.0)
                .collect();
            let n = r.len() as f64;
            let hole = r.iter().filter(|x| x.zero).count() as f64 / n;
            let d = r
                .iter()
                .map(|x| 10.0 * f64::from(x.d_cur.max(1e-30)).log10())
                .sum::<f64>()
                / n;
            (hole, d)
        };
        let f = hl.len() as f64;
        let rr = hl.iter().filter(|h| h.rerun).count() as f64 / f;
        let wd = hl.iter().filter(|h| h.widened).count() as f64 / f;
        let ne = hl.iter().filter(|h| h.no_edge).count() as f64 / f;
        let fill = hl.iter().map(|h| f64::from(h.used)).sum::<f64>()
            / hl.iter().map(|h| f64::from(h.budget)).sum::<f64>();
        let (h0, d0) = grp(0, 10);
        let (h1, d1) = grp(11, 20);
        println!("{mode:?}: low zero {h0:.2} NMR {d0:6.1} | high zero {h1:.2} NMR {d1:6.1} | rerun {rr:.2} widened {wd:.2} no_edge {ne:.2} fill {fill:.3}");
    }
}

#[derive(Default, Clone, Copy)]
struct Acc {
    frames: u64,
    no_edge: u64,
    rerun: u64,
    widened: u64,
    fallback: u64,
    used: u64,
    budget: u64,
    nmr: (u64, f64),
    nmr_hi: (u64, f64),
}

impl Acc {
    fn add(&mut self, log: &[crate::encoder::GranuleLog], hl: &[crate::hull::HullStats]) {
        for st in hl {
            self.frames += 1;
            self.no_edge += u64::from(st.no_edge);
            self.rerun += u64::from(st.rerun);
            self.widened += u64::from(st.widened);
            self.fallback += u64::from(st.fallback);
        }
        for g in log {
            self.used += u64::from(g.used);
            self.budget += u64::from(g.budget);
            self.nmr.0 += u64::from(g.nmr_mask.0);
            self.nmr.1 += g.nmr_mask.1;
            self.nmr_hi.0 += u64::from(g.nmr_mask_hi.0);
            self.nmr_hi.1 += g.nmr_mask_hi.1;
        }
    }
    fn merge(&mut self, o: &Self) {
        self.frames += o.frames;
        self.no_edge += o.no_edge;
        self.rerun += o.rerun;
        self.widened += o.widened;
        self.fallback += o.fallback;
        self.used += o.used;
        self.budget += o.budget;
        self.nmr.0 += o.nmr.0;
        self.nmr.1 += o.nmr.1;
        self.nmr_hi.0 += o.nmr_hi.0;
        self.nmr_hi.1 += o.nmr_hi.1;
    }
    fn nmr(&self) -> f64 {
        self.nmr.1 / self.nmr.0.max(1) as f64
    }
    fn nmr_hi(&self) -> f64 {
        self.nmr_hi.1 / self.nmr_hi.0.max(1) as f64
    }
    fn pct(&self, n: u64) -> f64 {
        100.0 * n as f64 / self.frames.max(1) as f64
    }
}

fn run_logs(
    c: EncoderConfig,
    pcm: &[f32],
) -> (Vec<crate::encoder::GranuleLog>, Vec<crate::hull::HullStats>) {
    let mut enc = Encoder::new(c).unwrap();
    enc.push(pcm).unwrap();
    enc.flush().unwrap();
    let co = enc.coder_mut();
    (
        core::mem::take(&mut co.log),
        core::mem::take(&mut co.hull_log),
    )
}

/// The task's measurement table: E-05b's five items × 4 s × mono/stereo × CBR 64/128
/// (44.1 kHz), plus the T-26 signal (48 kHz stereo); `Gain` and `Hull` × every shift.
#[test]
#[ignore = "report"]
fn e05c_report() {
    use crate::e05a_tests::{items, mono_or_stereo};
    let fs = 44_100u32;
    let all = items(fs as usize * 4, fs);
    let mut sets: Vec<(&str, u32, u8, Vec<f32>)> = Vec::new();
    for (name, x) in &all {
        for nch in [1u8, 2] {
            sets.push((name, fs, nch, mono_or_stereo(x, nch)));
        }
    }
    sets.push(("t26", 48_000, 2, input(48_000, 2, 40)));
    println!("| item | ch | kbps | Gain NMR | NMR>4k | Δ Centered | Zero | SlackRerun | Headroom | ErrorAdaptive | (Δ all / Δ >4 kHz, dB) |");
    println!("|---|---|---|---|---|---|---|---|---|---|---|");
    let mut tot: Vec<[Acc; 6]> = std::vec![[Acc::default(); 6]; 2];
    for (name, fs, nch, pcm) in &sets {
        for (ki, kbps) in [64u16, 128].into_iter().enumerate() {
            let mut row = [Acc::default(); 6];
            let (lg, _) = run_logs(
                EncoderConfig::cbr(*fs, *nch, kbps).with_output_rate(crate::RateSelect::Input),
                pcm,
            );
            row[0].add(&lg, &[]);
            for (i, m) in ALL.into_iter().enumerate() {
                let (l, h) = run_logs(cfg(*fs, *nch, kbps, m), pcm);
                row[i + 1].add(&l, &h);
            }
            let mut line = std::format!(
                "| {name} | {nch} | {kbps} | {:+.2} | {:+.2} |",
                row[0].nmr(),
                row[0].nmr_hi()
            );
            for a in &row[1..] {
                line += &std::format!(
                    " {:+.1} / {:+.1} |",
                    a.nmr() - row[0].nmr(),
                    a.nmr_hi() - row[0].nmr_hi()
                );
            }
            println!("{line}");
            for (t, a) in tot[ki].iter_mut().zip(&row) {
                t.merge(a);
            }
        }
    }
    println!();
    println!("| kbps | branch | bits used/budget % | band NMR dB (Δ Gain) | >4 kHz (Δ Gain) | no-edge frames % | rerun % | K=12 % | fallback % |");
    println!("|---|---|---|---|---|---|---|---|---|");
    for (ki, kbps) in [64, 128].into_iter().enumerate() {
        let g = tot[ki][0];
        for (i, a) in tot[ki].iter().enumerate() {
            let label = if i == 0 {
                "Gain".into()
            } else {
                std::format!("{:?}", ALL[i - 1])
            };
            println!(
                "| {kbps} | {label} | {:.1} | {:+.2} ({:+.2}) | {:+.2} ({:+.2}) | {:.1} | {:.1} | {:.1} | {:.2} |",
                100.0 * a.used as f64 / a.budget.max(1) as f64,
                a.nmr(),
                a.nmr() - g.nmr(),
                a.nmr_hi(),
                a.nmr_hi() - g.nmr_hi(),
                a.pct(a.no_edge),
                a.pct(a.rerun),
                a.pct(a.widened),
                a.pct(a.fallback),
            );
        }
    }
    // Speed (native; run with --release): 10 s stereo 44.1 kHz at 128 kbps.
    let x = &all[1].1;
    let mut long = Vec::new();
    while long.len() < fs as usize * 10 {
        long.extend_from_slice(x);
    }
    let pcm = mono_or_stereo(&long, 2);
    let speed = |label: &str, c: EncoderConfig| {
        let t = std::time::Instant::now();
        let _ = encode_to_vec(c, &pcm).unwrap();
        let s = t.elapsed().as_secs_f64();
        println!(
            "speed {label}: {:.1}× real time",
            (long.len() as f64 / f64::from(fs)) / s
        );
    };
    speed(
        "Gain",
        EncoderConfig::cbr(fs, 2, 128).with_output_rate(crate::RateSelect::Input),
    );
    for m in ALL {
        speed(&std::format!("{m:?}"), cfg(fs, 2, 128, m));
    }
}

/// T-26 finding B probe: `MsHull` on L = R input (the T-26 signal's left channel copied).
#[test]
#[ignore = "E-05c probe (prints)"]
fn e05c_probe_finding_b() {
    use crate::stereo::MsStereo;
    for fs in [44_100u32, 48_000] {
        let mono = input(fs, 1, 40);
        let pcm: Vec<f32> = mono.iter().flat_map(|&v| [v, v]).collect();
        for kbps in [96u16, 128] {
            for mode in [HullShift::Centered, HullShift::SlackRerun, HullShift::Zero] {
                for ms in [MsStereo::MsHull, MsStereo::MsHullUncapped] {
                    let mut c = cfg(fs, 2, kbps, mode);
                    c.overrides.ms_stereo = ms;
                    J_LOG.with(|v| v.borrow_mut().clear());
                    let mut enc = Encoder::new(c).unwrap();
                    enc.push(&pcm).unwrap();
                    enc.flush().unwrap();
                    let st = enc.stats();
                    let j = J_LOG.with(|v| core::mem::take(&mut *v.borrow_mut()));
                    let mut r: Vec<f64> = j.iter().map(|(a, b, _)| b / a).collect();
                    r.sort_by(f64::total_cmp);
                    if !r.is_empty() {
                        println!(
                            "  J_MS/J_LR p10 {:.3} p50 {:.3} p90 {:.3}",
                            r[r.len() / 10],
                            r[r.len() / 2],
                            r[r.len() * 9 / 10]
                        );
                    }
                    println!(
                        "{fs} {kbps} {mode:?} {ms:?}: M/S {:.0} % switches {:.1}/s",
                        100.0 * st.ms_frames as f64 / st.frames as f64,
                        st.ms_switches as f64 / 4.0
                    );
                }
            }
        }
    }
}
