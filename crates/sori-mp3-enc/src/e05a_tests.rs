//! E-05a crate-internal tests: the fast preset's `global_gain` search (R-14 §5,
//! [`rate::search_gg_fast`]) — knob paths, termination and result properties, determinism —
//! and the R-14 §7 experiments ①–⑤ (reports, `--ignored`).

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::too_many_lines
)]

extern crate std;

use alloc::string::String;
use alloc::vec::Vec;
use std::format;
use std::println;

use crate::e02_tests::{signals, snr, Rng};
use crate::e04_tests::burst;
use crate::encoder::{Capture, GranuleLog};
use crate::rate::{self, FastGg, GgSearch, SlopeReuse, NMAX};
use crate::stream::{Encoder, EncoderConfig, InfoTagMode, Overrides};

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

fn stereo(x: &[f32]) -> Vec<f32> {
    x.iter()
        .zip(x.iter().skip(37))
        .flat_map(|(&a, &b)| [a, b])
        .collect()
}

pub(crate) fn mono_or_stereo(x: &[f32], nch: u8) -> Vec<f32> {
    if nch == 1 {
        x.to_vec()
    } else {
        stereo(x)
    }
}

/// Synthetic attack item (R-14 §8): silence, then loud bursts with silent gaps and a jump
/// from near silence to full level — the case where `Dmax` costs probes.
fn attack(n: usize, fs: u32) -> Vec<f32> {
    let mut x = alloc::vec![0.0f32; n];
    let mut rng = Rng(5);
    let step = fs as usize / 6;
    let mut k = fs as usize / 3;
    let mut amp = 0.9f32;
    while k < n {
        burst(&mut x, k, amp, fs);
        // a short noisy tail after each burst
        for v in x.iter_mut().skip(k).take(fs as usize / 40) {
            *v += 0.05 * rng.uniform();
        }
        k += step;
        amp = if amp > 0.5 { 0.3 } else { 0.9 };
    }
    x
}

/// Synthetic decaying piano-like chords, a new chord every 0.5 s (harmony with onsets).
fn chords(n: usize, fs: u32) -> Vec<f32> {
    use core::f32::consts::PI;
    let sets = [
        [261.63f32, 329.63, 392.0],
        [220.0, 277.18, 329.63],
        [196.0, 246.94, 293.66],
        [174.61, 220.0, 261.63],
    ];
    (0..n)
        .map(|i| {
            let t = i as f32 / fs as f32;
            let c = (t * 2.0) as usize % sets.len();
            let tc = (t * 2.0).fract() / 2.0;
            let env = (-tc * 6.0).exp();
            let mut v = 0.0;
            for &f in &sets[c] {
                for h in 1..6 {
                    v += 0.08 / h as f32 * env * (2.0 * PI * f * h as f32 * t).sin();
                }
            }
            v
        })
        .collect()
}

/// The five experiment signals (mono): E-02 music-like three + attack + chords.
pub(crate) fn items(n: usize, fs: u32) -> Vec<(&'static str, Vec<f32>)> {
    let mut v = signals(n, fs as f32);
    v.push(("attack", attack(n, fs)));
    v.push(("chords", chords(n, fs)));
    v
}

/// One stream encode with the reservoir: bytes, the per-granule logs and the reservoir
/// bytes lost to the `main_data_begin` limit.
fn run(
    cfg: EncoderConfig,
    pcm: &[f32],
    setup: impl FnOnce(&mut Encoder),
) -> (Vec<u8>, Vec<GranuleLog>, u64) {
    let mut enc = encoder_new(cfg).unwrap();
    setup(&mut enc);
    enc.push(pcm).unwrap();
    enc.flush().unwrap();
    let mut out = Vec::new();
    enc.drain_into(&mut out);
    let log = core::mem::take(&mut enc.coder_mut().log);
    (out, log, enc.discarded)
}

fn fast_cfg(fs: u32, nch: u8, kbps: u16, k: FastGg) -> EncoderConfig {
    let mut cfg = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
    cfg.overrides = Overrides {
        gg_search: GgSearch::Fast(k),
        ..Overrides::default()
    };
    cfg
}

/// Search inputs of real granules (long and short blocks): 44.1 kHz stereo and mono, 1 s
/// of the five items at 64 and 160 kbps.
fn captures(per_item: usize) -> Vec<(Capture, usize)> {
    let fs = 44_100u32;
    let mut all = Vec::new();
    for (nch, kbps) in [(2u8, 64u16), (1, 160)] {
        for (_, x) in items(fs as usize, fs) {
            let pcm = mono_or_stereo(&x, nch);
            // Block switching on (off by default since D-0090): short granules too.
            let mut cfg =
                EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
            cfg.overrides.block_switching = true;
            // E-94b: the properties below price with the fixed region rule (`rate_at`).
            cfg.overrides.no_region_search = true;
            let mut enc = encoder_new(cfg).unwrap();
            enc.coder_mut().capture = Some(Vec::new());
            enc.push(&pcm).unwrap();
            enc.flush().unwrap();
            let row = enc.coder_mut().cfg_row();
            let c = enc.coder_mut().capture.take().unwrap();
            let step = (c.len() / per_item).max(1);
            all.extend(c.into_iter().step_by(step).map(|c| (c, row)));
        }
    }
    all
}

const SLOPES: [SlopeReuse; 3] = [SlopeReuse::Never, SlopeReuse::LastTwo, SlopeReuse::Span4];

fn knob_grid() -> Vec<FastGg> {
    let mut v = Vec::new();
    for tau_permille in [0u16, 30, 1000] {
        for d_max in [Some(0u8), Some(1), Some(12), None] {
            for slope in SLOPES {
                for log_rate in [false, true] {
                    for floor in [false, true] {
                        v.push(FastGg {
                            tau_permille,
                            d_max,
                            slope,
                            log_rate,
                            floor,
                        });
                    }
                }
            }
        }
    }
    v
}

/// Every knob combination on real granules: the result fits (bits ≤ B, `|ix| ≤ 8206`),
/// at most `NMAX` quantisations, and the search stopped for a reason — the result is
/// within `τ`, or `gg − 1` does not fit (smallest), or `NMAX` was spent, or (`floor`) the
/// granule has no energy. A fallback only
/// when `gg = 255` does not fit. Each knob's path is taken at least once (slope reuse
/// saves `R(gg0 + 4)`, the log model moves start points, `Dmax` holds them).
#[test]
fn fast_search_properties_every_knob() {
    let caps = captures(12);
    let shorts = caps.iter().filter(|(c, _)| c.an.lay.is_short()).count();
    assert!(shorts > 0 && shorts < caps.len(), "{shorts}/{}", caps.len());
    // The 8206 floor is exact: over below it, quantisable at it.
    let mut floors = 0;
    for (c, row) in &caps {
        let f = rate::over_floor(&c.an, &c.sfc);
        if (1..=255).contains(&f) {
            assert!(rate::rate_at(&c.an, &c.sfc, f - 1, *row).is_none());
            assert!(rate::rate_at(&c.an, &c.sfc, f, *row).is_some());
            floors += 1;
        } else if f == 0 {
            assert!(rate::rate_at(&c.an, &c.sfc, 0, *row).is_some());
        }
    }
    assert!(floors > 0);
    let (mut reused, mut log_moved, mut held, mut tau_stops, mut nmax_hits, mut early) =
        (0u32, 0u32, 0u32, 0u32, 0u32, 0u32);
    for k in knob_grid() {
        let mut hist = None;
        for (c, row) in &caps {
            let (an, sfc, row) = (&c.an, &c.sfc, *row);
            let (f, next) = rate::search_gg_fast(an, sfc, c.gg0, c.budget, hist, k, row);
            assert!(f.quantizations <= NMAX, "{k:?}: {}", f.quantizations);
            let at = |g: i32| rate::rate_at(an, sfc, g, row);
            let fits = |g: i32| at(g).is_some_and(|r| r <= c.budget);
            if f.fallback {
                assert!(!fits(255), "{k:?}: fallback but 255 fits");
                hist = None;
                continue;
            }
            let bits = f.sfc.part2 + f.plan.bits;
            assert!(bits <= c.budget, "{k:?}: {bits} > {}", c.budget);
            assert!(f.ix.iter().all(|v| v.unsigned_abs() <= 8206));
            let g = i32::from(f.gg);
            assert!(fits(g), "{k:?}: gg {g} does not fit");
            let within = u64::from(c.budget - at(g).unwrap()) * 1000
                <= u64::from(k.tau_permille) * u64::from(c.budget);
            let smallest = g == 0 || !fits(g - 1);
            let silent = k.floor && an.a.iter().all(|&v| v == 0.0);
            assert!(
                within || smallest || silent || f.quantizations == NMAX,
                "{k:?}: gg {g} R {:?} B {} q {}",
                at(g),
                c.budget,
                f.quantizations
            );
            tau_stops += u32::from(within && !smallest);
            nmax_hits += u32::from(f.quantizations == NMAX);
            early += u32::from(f.quantizations <= 2);
            // Knob paths.
            if k.slope == SlopeReuse::Span4 && hist.is_some() {
                let (n, _) = rate::search_gg_fast(
                    an,
                    sfc,
                    c.gg0,
                    c.budget,
                    hist,
                    FastGg {
                        slope: SlopeReuse::Never,
                        ..k
                    },
                    row,
                );
                reused += u32::from(n.quantizations > f.quantizations);
            }
            if k.log_rate {
                let (l, _) = rate::search_gg_fast(
                    an,
                    sfc,
                    c.gg0,
                    c.budget,
                    hist,
                    FastGg {
                        log_rate: false,
                        ..k
                    },
                    row,
                );
                log_moved += u32::from(l.r_at_gg1 != f.r_at_gg1);
            }
            if k.d_max == Some(1) {
                if let (Some(r1), Some(r0)) = (f.r_at_gg1, at(i32::from(c.gg0))) {
                    let g0 = i32::from(c.gg0);
                    let near = [g0 - 1, g0, g0 + 1]
                        .iter()
                        .any(|&h| (0..=255).contains(&h) && at(h) == Some(r1));
                    assert!(near || r1 == r0, "{k:?}: start {r1} beyond Dmax 1");
                    held += 1;
                }
            }
            if let Some(h) = next {
                assert_ne!(h.pts[0].0, h.pts[1].0);
                if k.slope == SlopeReuse::Span4 {
                    assert!((h.pts[1].0 - h.pts[0].0).abs() >= 4);
                    assert_eq!(h.block, an.lay.block);
                }
            }
            if k.slope == SlopeReuse::Never {
                assert!(next.is_none());
            }
            hist = next;
        }
    }
    println!(
        "E-05a knob paths over {} granules × {} combos: slope reuse saved a probe {reused}×, \
         log moved the start {log_moved}×, Dmax 1 held {held}×, τ stops {tau_stops}, \
         NMAX hits {nmax_hits}, ≤ 2 quantisations {early}",
        caps.len(),
        knob_grid().len()
    );
    assert!(reused > 0 && log_moved > 0 && held > 0 && tau_stops > 0 && early > 0);
}

/// With `τ = 0`, no `Dmax` and no `NMAX` cut, the fast search finds the 09 §5.3 smallest
/// fitting gain (the rate curve is monotone on almost every granule; with `floor` an
/// all-zero granule ends at `gg0`, any gain codes it the same).
#[test]
fn fast_search_with_tau_zero_finds_the_smallest_gain() {
    let caps = captures(12);
    let (mut same, mut total) = (0u32, 0u32);
    for (c, row) in &caps {
        for floor in [false, true] {
            let k = FastGg {
                tau_permille: 0,
                d_max: None,
                slope: SlopeReuse::Never,
                log_rate: false,
                floor,
            };
            let (f, _) = rate::search_gg_fast(&c.an, &c.sfc, c.gg0, c.budget, None, k, *row);
            let s = rate::search_gg(&c.an, &c.sfc, c.gg0, c.budget, None, *row);
            if f.fallback || s.fallback || f.quantizations == NMAX {
                assert_eq!(f.fallback, s.fallback);
                continue;
            }
            total += 1;
            same += u32::from(f.gg == s.gg || c.an.a.iter().all(|&v| v == 0.0));
        }
    }
    println!("E-05a τ = 0: same gain as search_gg on {same}/{total}");
    assert!(total > 50 && f64::from(same) >= 0.95 * f64::from(total));
}

/// D-0012: `Fast` output is the same for any push piece size and on a second run; it
/// differs from the default (the tolerance leaves bits to the reservoir) and decodes.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn fast_output_deterministic_any_pieces() {
    let fs = 44_100u32;
    let x = items(fs as usize, fs).swap_remove(4).1;
    for (nch, kbps) in [(2u8, 128u16), (1, 64)] {
        let pcm = mono_or_stereo(&x, nch);
        let cfg = fast_cfg(fs, nch, kbps, FastGg::default());
        let whole = encode_to_vec(cfg, &pcm).unwrap();
        assert_eq!(whole, encode_to_vec(cfg, &pcm).unwrap());
        for piece in [1usize, 577, 8195] {
            let mut c = cfg;
            c.info_tag = InfoTagMode::Placeholder;
            let mut enc = encoder_new(c).unwrap();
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
        let s = snr(&pcm, &whole, usize::from(nch));
        assert!(s > 5.0, "{nch} ch {kbps}: SNR {s:.1} dB");
    }
}

// ---------------------------------------------------------------------------------------
// R-14 §7 experiments (reports): `cargo test --release -p sori-mp3-enc e05a -- --ignored
// --nocapture`

/// Statistics of one variant over the experiment grid.
#[derive(Default, Clone)]
struct Stats {
    granules: u64,
    quant: u64,
    qmax: u32,
    hist: [u64; 13],
    start: u64,
    w5: u64,
    w10: u64,
    unused: f64,
    budget_bits: u64,
    discarded_bits: u64,
    nmr_bands: u64,
    nmr_sum: f64,
    fallback: u64,
    /// Budget-bound granules only: count, quantisations, start within ±5 / ±10 %.
    bb: u64,
    bb_quant: u64,
    bb_w5: u64,
    bb_w10: u64,
    /// Granules bound by the 8206 floor / with no energy.
    floor_bound: u64,
    silent: u64,
}

impl Stats {
    fn add(&mut self, logs: &[GranuleLog], discarded: u64) {
        for g in logs {
            if g.fallback {
                self.fallback += 1;
                continue;
            }
            self.granules += 1;
            self.quant += u64::from(g.quantizations);
            self.qmax = self.qmax.max(g.quantizations);
            self.hist[(g.quantizations as usize).min(12)] += 1;
            let rel = g
                .r_at_gg1
                .map(|r| (f64::from(r) - f64::from(g.budget)).abs() / f64::from(g.budget.max(1)));
            if let Some(rel) = rel {
                self.start += 1;
                self.w5 += u64::from(rel <= 0.05);
                self.w10 += u64::from(rel <= 0.10);
            }
            match g.bound {
                0 => {
                    self.bb += 1;
                    self.bb_quant += u64::from(g.quantizations);
                    let rel = rel.unwrap_or(1.0);
                    self.bb_w5 += u64::from(rel <= 0.05);
                    self.bb_w10 += u64::from(rel <= 0.10);
                }
                1 => self.floor_bound += 1,
                _ => self.silent += 1,
            }
            self.unused += f64::from(g.budget - g.used) / f64::from(g.budget.max(1));
            self.budget_bits += u64::from(g.budget);
            self.nmr_bands += u64::from(g.nmr_mask.0);
            self.nmr_sum += g.nmr_mask.1;
        }
        self.discarded_bits += 8 * discarded;
    }

    fn mean_q(&self) -> f64 {
        self.quant as f64 / self.granules.max(1) as f64
    }

    fn nmr(&self) -> f64 {
        self.nmr_sum / self.nmr_bands.max(1) as f64
    }

    fn line(&self) -> String {
        let d: Vec<String> = self.hist.iter().map(|h| format!("{h}")).collect();
        format!(
            "q {:.2} max {} | ±5% {:.1}% ±10% {:.1}% | budget-bound {:.1}%: q {:.2} ±5% {:.1}% ±10% {:.1}% (floor {:.1}% silent {:.1}%) | unused {:.2}% discarded {:.2}% | NMR {:+.2} dB | fb {} | dist {}",
            self.mean_q(),
            self.qmax,
            100.0 * self.w5 as f64 / self.start.max(1) as f64,
            100.0 * self.w10 as f64 / self.start.max(1) as f64,
            100.0 * self.bb as f64 / self.granules.max(1) as f64,
            self.bb_quant as f64 / self.bb.max(1) as f64,
            100.0 * self.bb_w5 as f64 / self.bb.max(1) as f64,
            100.0 * self.bb_w10 as f64 / self.bb.max(1) as f64,
            100.0 * self.floor_bound as f64 / self.granules.max(1) as f64,
            100.0 * self.silent as f64 / self.granules.max(1) as f64,
            100.0 * self.unused / self.granules.max(1) as f64,
            100.0 * self.discarded_bits as f64 / self.budget_bits.max(1) as f64,
            self.nmr(),
            self.fallback,
            d.join("/")
        )
    }
}

#[derive(Clone, Copy, Debug)]
enum Variant {
    Current,
    CurrentNoPrev,
    Fast(FastGg),
}

const KBPS: [u16; 4] = [64, 96, 128, 192];

/// R-14 §4 initial knobs (`τ` 3 %, `Dmax` 12, span-4, linear, floor on) — the grid's centre.
const R14: FastGg = FastGg {
    tau_permille: 30,
    d_max: Some(12),
    slope: SlopeReuse::Span4,
    log_rate: false,
    floor: true,
};

/// The grid: 44.1 kHz stereo + mono, five items × 3 s, 64/96/128/192 kbps, reservoir on.
/// Per bitrate and over all.
fn measure(pcm: &[(u8, Vec<f32>)], v: Variant) -> ([Stats; 4], Stats) {
    let fs = 44_100u32;
    let mut per: [Stats; 4] = Default::default();
    let mut all = Stats::default();
    for (i, &kbps) in KBPS.iter().enumerate() {
        for (nch, x) in pcm {
            let (cfg, nb) = match v {
                Variant::Current => (
                    EncoderConfig::cbr(fs, *nch, kbps).with_output_rate(crate::RateSelect::Input),
                    false,
                ),
                Variant::CurrentNoPrev => (
                    EncoderConfig::cbr(fs, *nch, kbps).with_output_rate(crate::RateSelect::Input),
                    true,
                ),
                Variant::Fast(k) => (fast_cfg(fs, *nch, kbps, k), false),
            };
            let (_, log, disc) = run(cfg, x, |e| e.coder_mut().no_b_prev = nb);
            per[i].add(&log, disc);
            all.add(&log, disc);
        }
    }
    (per, all)
}

fn grid_pcm() -> Vec<(u8, Vec<f32>)> {
    let fs = 44_100u32;
    let mut v = Vec::new();
    for (_, x) in items(fs as usize * 3, fs) {
        v.push((2u8, stereo(&x)));
        v.push((1u8, x));
    }
    v
}

fn report(name: &str, pcm: &[(u8, Vec<f32>)], v: Variant) -> Stats {
    let (per, all) = measure(pcm, v);
    for (s, kbps) in per.iter().zip(KBPS) {
        println!("  {name} {kbps:>3}: {}", s.line());
    }
    println!("  {name} all: {}", all.line());
    all
}

/// R-14 §7 ① (H3): the 09 §5.3 search with `b_prev` vs always `R(gg0 + 4)`.
#[test]
#[ignore = "report (R-14 §7 ①); run in release with --ignored --nocapture"]
fn experiment_1_slope_reuse() {
    let pcm = grid_pcm();
    println!("E-05a ① current search, b_prev on vs off:");
    report("prev on ", &pcm, Variant::Current);
    report("prev off", &pcm, Variant::CurrentNoPrev);
    println!("E-05a ① fast search (τ 3 %, Dmax 12, linear) by slope source:");
    for s in SLOPES {
        report(
            &format!("{s:?}"),
            &pcm,
            Variant::Fast(FastGg { slope: s, ..R14 }),
        );
    }
}

/// R-14 §7 ② (H2): on the current search's inputs, the start point of the linear vs the
/// log model from the same `(gg0, R0, R4)` — `|R(gg1) − B|/B` distribution (offline).
#[test]
#[ignore = "report (R-14 §7 ②); run in release with --ignored --nocapture"]
fn experiment_2_linear_vs_log_start() {
    let fs = 44_100u32;
    let pcm = grid_pcm();
    for &kbps in &KBPS {
        let (mut n, mut w5, mut w10) = (0u64, [0u64; 2], [0u64; 2]);
        let mut errs: [Vec<f64>; 2] = [Vec::new(), Vec::new()];
        for (nch, x) in &pcm {
            let mut enc = encoder_new(
                EncoderConfig::cbr(fs, *nch, kbps).with_output_rate(crate::RateSelect::Input),
            )
            .unwrap();
            enc.coder_mut().capture = Some(Vec::new());
            enc.push(x).unwrap();
            enc.flush().unwrap();
            let row = enc.coder_mut().cfg_row();
            for c in enc.coder_mut().capture.take().unwrap() {
                let g0 = i32::from(c.gg0);
                let at = |g: i32| rate::rate_at(&c.an, &c.sfc, g.clamp(0, 255), row);
                let (Some(r0), true) = (at(g0), g0 <= 251) else {
                    continue;
                };
                let r4 = at(g0 + 4).unwrap_or(r0);
                n += 1;
                for (m, log) in [false, true].into_iter().enumerate() {
                    let g1 = rate::start_point(g0, r0, r4, c.budget, log);
                    let e = at(g1).map_or(1.0, |r| {
                        (f64::from(r) - f64::from(c.budget)).abs() / f64::from(c.budget)
                    });
                    w5[m] += u64::from(e <= 0.05);
                    w10[m] += u64::from(e <= 0.10);
                    errs[m].push(e);
                }
            }
        }
        let med = |v: &mut Vec<f64>| {
            v.sort_by(f64::total_cmp);
            v[v.len() / 2]
        };
        let (m0, m1) = (med(&mut errs[0]), med(&mut errs[1]));
        println!(
            "E-05a ② {kbps:>3} kbps, {n} granules: linear ±5% {:.1}% ±10% {:.1}% median {:.1}% | \
             log ±5% {:.1}% ±10% {:.1}% median {:.1}%",
            100.0 * w5[0] as f64 / n as f64,
            100.0 * w10[0] as f64 / n as f64,
            100.0 * m0,
            100.0 * w5[1] as f64 / n as f64,
            100.0 * w10[1] as f64 / n as f64,
            100.0 * m1,
        );
    }
}

/// R-14 §7 ③ (`τ`) and ④ (`Dmax`), and ⑤ the chosen combination vs the current search.
#[test]
#[ignore = "report (R-14 §7 ③④⑤); run in release with --ignored --nocapture"]
fn experiment_3_4_5_grid() {
    let pcm = grid_pcm();
    println!("E-05a ⑤ baseline:");
    let base = report("current", &pcm, Variant::Current);
    println!("E-05a floor off vs on (τ 3 %, Dmax 12, Span4, linear):");
    for floor in [false, true] {
        let s = report(
            &format!("floor {floor}"),
            &pcm,
            Variant::Fast(FastGg { floor, ..R14 }),
        );
        println!("    ΔNMR vs current {:+.2} dB", s.nmr() - base.nmr());
    }
    for log_rate in [false, true] {
        println!("E-05a ④ Dmax (τ 3 %, Span4, log {log_rate}):");
        for d_max in [Some(8u8), Some(12), Some(16), None] {
            let s = report(
                &format!("Dmax {d_max:?}"),
                &pcm,
                Variant::Fast(FastGg {
                    d_max,
                    log_rate,
                    ..R14
                }),
            );
            println!("    ΔNMR vs current {:+.2} dB", s.nmr() - base.nmr());
        }
    }
    for log_rate in [false, true] {
        println!("E-05a ③ τ (Dmax 12, Span4, log {log_rate}):");
        for tau_permille in [0u16, 10, 20, 30, 50] {
            let s = report(
                &format!("τ {tau_permille}‰"),
                &pcm,
                Variant::Fast(FastGg {
                    tau_permille,
                    log_rate,
                    ..R14
                }),
            );
            println!("    ΔNMR vs current {:+.2} dB", s.nmr() - base.nmr());
        }
    }
}

/// Diagnostic: how often the 09 §5.3 result is bound by the 8206 limit (`gg − 1` over)
/// rather than by the budget, per bitrate.
#[test]
#[ignore = "report (diagnostic); run in release with --ignored --nocapture"]
fn diagnostic_limit_bound() {
    let fs = 44_100u32;
    let pcm = grid_pcm();
    for &kbps in &KBPS {
        let (mut n, mut over, mut silent, mut budget_bound) = (0u64, 0u64, 0u64, 0u64);
        let mut steps: Vec<f64> = Vec::new();
        for (nch, x) in &pcm {
            let mut enc = encoder_new(
                EncoderConfig::cbr(fs, *nch, kbps).with_output_rate(crate::RateSelect::Input),
            )
            .unwrap();
            enc.coder_mut().capture = Some(Vec::new());
            enc.push(x).unwrap();
            enc.flush().unwrap();
            let row = enc.coder_mut().cfg_row();
            for c in enc.coder_mut().capture.take().unwrap() {
                let s = rate::search_gg(&c.an, &c.sfc, c.gg0, c.budget, None, row);
                if s.fallback {
                    continue;
                }
                n += 1;
                let g = i32::from(s.gg);
                if s.ix.iter().all(|&v| v == 0) {
                    silent += 1;
                } else if g > 0 && rate::rate_at(&c.an, &c.sfc, g - 1, row).is_none() {
                    over += 1;
                } else {
                    budget_bound += 1;
                    if let (Some(a), Some(b)) = (
                        rate::rate_at(&c.an, &c.sfc, g - 1, row),
                        rate::rate_at(&c.an, &c.sfc, g, row),
                    ) {
                        steps.push(f64::from(a.saturating_sub(b)) / f64::from(c.budget));
                    }
                }
            }
        }
        println!(
            "E-05a diag {kbps:>3}: {n} granules — all-zero {:.1}%, 8206-bound {:.1}%, budget-bound {:.1}%",
            100.0 * silent as f64 / n as f64,
            100.0 * over as f64 / n as f64,
            100.0 * budget_bound as f64 / n as f64
        );
        steps.sort_by(f64::total_cmp);
        let q = |p: usize| 100.0 * steps[(steps.len() - 1) * p / 100];
        println!(
            "    one gain step at the result, R(gg−1) − R(gg) as % of B: p10 {:.1} p50 {:.1} p90 {:.1}; share > 10 % (no ±5 % point may exist): {:.1}%",
            q(10),
            q(50),
            q(90),
            100.0 * steps.iter().filter(|&&v| v > 0.10).count() as f64 / steps.len() as f64
        );
    }
}

/// Beyond the R-14 grid (report): `Dmax` unlimited with larger `τ`, and the slope sources
/// once more with it — to see where the X1 targets of D-0088 ① stand.
#[test]
#[ignore = "report (E-05a extra grid); run in release with --ignored --nocapture"]
fn experiment_extra() {
    let pcm = grid_pcm();
    let base = report("current", &pcm, Variant::Current);
    for (tau_permille, slope) in [
        (30u16, SlopeReuse::Span4),
        (50, SlopeReuse::Span4),
        (80, SlopeReuse::Span4),
        (100, SlopeReuse::Span4),
        (50, SlopeReuse::Never),
        (50, SlopeReuse::LastTwo),
    ] {
        let s = report(
            &format!("Dmax ∞ τ {tau_permille}‰ {slope:?}"),
            &pcm,
            Variant::Fast(FastGg {
                tau_permille,
                d_max: None,
                slope,
                ..FastGg::default()
            }),
        );
        println!("    ΔNMR vs current {:+.2} dB", s.nmr() - base.nmr());
    }
}
