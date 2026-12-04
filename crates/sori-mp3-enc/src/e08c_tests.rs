//! E-08c crate-internal tests (design 14 §3.2.1, §7.4): `BandHysteresis::Audible` and
//! `Smoothed` — the `Audible` table on synthetic hulls, `H_aud`, the frame back-and-forth
//! clean-up (rule and encodes), the audible-rate bound on random sequences, the `Smoothed`
//! kernel, and the corpus report of the task. Byte identity, the `Gain` path and the round
//! trip are in `tests/e08c_band.rs`.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    clippy::too_many_lines,
    clippy::many_single_char_names
)]

extern crate std;

use alloc::vec::Vec;
use core::cell::RefCell;
use std::println;

use crate::bandwidth::{
    back_and_forth, h_aud, smooth_x, BandHysteresis, BandState, ZeroRule, H_BW, OFF_SCALE,
    ON_SCALE, SMOOTH_N, T_OFF, T_ON, X_CLIP,
};
use crate::e04_tests::Rng;
use crate::huffman;
use crate::hull::{lower_hull, zero_rule_points, Coded, Point, Unit, ZoneCand};
use sori_mp3_core::BlockType;

/// One frame clean-up of [`BandHysteresis::Audible`] (14 §3.2.1 `after_finalize`), logged
/// by the encoder in tests.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Cleanup {
    /// State before the frame.
    pub s: bool,
    /// Final `(o0, o1)` before the clean-up.
    pub before: [bool; 2],
    /// After it.
    pub after: [bool; 2],
    /// The recount lowered (or kept) the bits and the band was zeroed.
    pub ok: bool,
    /// Unit bits before and after.
    pub bits: (u32, u32),
    /// Huffman bits of the final `ix` counted from scratch.
    pub recount: u32,
    /// Part 2 bits after.
    pub part2: u32,
}

std::thread_local! {
    /// Final `Audible` held-on zone bands (tests): `[no coded candidate ∧ off, no coded
    /// candidate ∧ coded, coded candidate ∧ off, coded candidate ∧ coded]`.
    pub(crate) static HELD_ON: RefCell<[u64; 4]> = const { RefCell::new([0; 4]) };
    /// Clean-ups of every frame (tests only).
    pub(crate) static CLEANUPS: RefCell<Vec<Cleanup>> = const { RefCell::new(Vec::new()) };
}

/// Huffman bits of a coded unit's `ix` counted from scratch (as `finalize`).
pub(crate) fn recount(u: &Unit, c: &Coded) -> u32 {
    let lay = &u.an.lay;
    if lay.block == BlockType::Normal {
        huffman::plan_exact(&c.ix, lay.row)
    } else {
        huffman::plan_block(&c.ix, lay.row, lay.block)
    }
    .map_or(0, |p| p.bits)
}

/// `λ` of the synthetic hulls.
const LAMBDA: f32 = 0.01;
/// Bits of the synthetic "on" point.
const R_ON: u32 = 10;

/// One long granule of a synthetic band ruled from `front` (the state before the frame),
/// with `peak = max(D_0,g−1, D_0,g)` and `H_aud = h`: band-zero point `(0, d0)` and one
/// coded point of Lagrangian cost `j_on`; the point of least `D + λR` (the cheaper on a
/// tie). Returns whether the band is coded.
fn choose(front: BandState, mode: BandHysteresis, peak: f32, h: u8, d0: f32, j_on: f32) -> bool {
    let mut pts = [
        Point {
            r: 0,
            d: d0,
            e: i32::MAX,
        },
        Point {
            r: R_ON,
            d: j_on - LAMBDA * R_ON as f32,
            e: 0,
        },
    ];
    let (hl, n) = lower_hull(zero_rule_points(&mut pts, front.rule(0, mode, peak, d0, h)));
    let best = hl[..n]
        .iter()
        .min_by(|a, b| {
            (a.d + LAMBDA * a.r as f32)
                .total_cmp(&(b.d + LAMBDA * b.r as f32))
                .then(a.r.cmp(&b.r))
        })
        .unwrap();
    best.e != i32::MAX
}

/// A single-granule step (LSF-like: the front state is the running one) of zone band 0.
fn step(st: &mut BandState, d0: f32, j_on: f32, h: u8) -> (bool, bool, bool) {
    let peak = st.d0_prev[0].max(d0);
    let on = choose(*st, BandHysteresis::Audible, peak, h, d0, j_on);
    let (changed, audible) = st.update_with(0, on, BandHysteresis::Audible, d0, 0.0);
    (on, changed, audible)
}

/// 14 §7.4 `hysteresis_table` for `Audible`: ① inside `H_aud` an audible granule is forced
/// (on and off), an inaudible one only scaled; ② an inaudible flip does not restart the
/// age; ③ `D_0,g−1` is `d0_prev` (granule 0) or granule 0's `D_0` (granule 1); ④ `H_aud`.
#[test]
fn hysteresis_table_audible() {
    // ④
    for (fs, h) in [
        (44_100u32, 39u8),
        (48_000, 42),
        (32_000, 28),
        (22_050, 20),
        (24_000, 21),
        (16_000, 14),
    ] {
        assert_eq!(h_aud(fs), h, "{fs}");
        assert_eq!(u32::from(h), fs.div_ceil(1152), "{fs}");
    }
    let h = 5u8;
    let up = 1.0 + 1e-4;
    let dn = 1.0 - 1e-4;
    // (D_0, J_on, coded, age after) — one band, granule by granule (front = running).
    let rows: [(f32, f32, bool, u8); 15] = [
        (2.0, 2.0 * OFF_SCALE * dn, true, 255), // start on, ε_off margin keeps it
        (2.0, 2.0 * OFF_SCALE * up, false, 1),  // audible flip off → age 1
        (2.0, 0.2, false, 2),                   // ① held off (audible), cheap "on" refused
        (2.0, 0.2, false, 3),
        (2.0, 0.2, false, 4),
        (2.0, 0.2, false, 5),                 // age 4 < 5: still held
        (2.0, 2.0 * ON_SCALE * up, false, 6), // free: scaled — not below 0.95·D_0
        (2.0, 2.0 * ON_SCALE * dn, true, 1),  // audible flip on
        (2.0, 100.0, true, 2),                // ① held on: band zero removed
        (0.5, 100.0, true, 3),                // peak = max(2.0, 0.5) > 1 (③ d0_prev): still forced
        (0.5, 100.0, false, 4),               // both ≤ 1: scaled only → off, inaudible: age 4 (②)
        (0.5, 0.01, true, 5),                 // inaudible flip back on, age keeps counting
        (2.0, 100.0, false, 1), // peak 2 > 1 but age 5 = H_aud: free → audible flip off
        (2.0, 0.2, false, 2),   // held off
        (0.9, 0.2, true, 3),    // peak = max(2.0, 0.9): held off ... see below
    ];
    let mut st = BandState::START;
    for (k, &(d0, j, want, age)) in rows.iter().enumerate().take(14) {
        let (on, _, _) = step(&mut st, d0, j, h);
        assert_eq!(on, want, "row {k}");
        assert_eq!(st.age[0], age, "row {k}");
        assert_eq!(st.d0_prev[0], d0, "row {k}");
    }
    // Last row: peak max(2.0, 0.9) > 1 → still held off although J_on is far below D_0.
    let (on, ..) = step(&mut st, rows[14].0, rows[14].1, h);
    assert!(!on);
    assert_eq!(st.age[0], 3);
    // Same D_0 ≤ 1 on both sides: free, scaled — on.
    let (on, changed, audible) = step(&mut st, 0.9, 0.2, h);
    assert!(on && changed && !audible);
    assert_eq!(st.age[0], 4, "② inaudible flip keeps the age");

    // ③ granule 1 of a frame reads granule 0's D_0, granule 0 reads d0_prev: front state
    // age 1 (held), d0_prev 0.5; granule 0 D_0 = 3 → granule 1 with D_0 = 0.5 still has
    // peak 3 > 1 → forced, while granule 0 of the next frame (d0_prev = 0.5) with 0.5 is free.
    let mut front = BandState::START;
    front.on[0] = false;
    front.age[0] = 1;
    front.d0_prev[0] = 0.5;
    let peak0 = front.d0_prev[0].max(3.0);
    assert!(!choose(front, BandHysteresis::Audible, peak0, h, 3.0, 0.1));
    let peak1 = 3.0f32.max(0.5);
    assert!(!choose(front, BandHysteresis::Audible, peak1, h, 0.5, 0.01));
    let peak_next = 0.5f32.max(0.5);
    assert!(choose(
        front,
        BandHysteresis::Audible,
        peak_next,
        h,
        0.5,
        0.01
    ));

    // Rules: held → `Held`, free → `Hyst { hold: false }` (the §3.2 constants).
    let mut s = BandState::START;
    s.age[0] = 0;
    assert_eq!(
        s.rule(0, BandHysteresis::Audible, 1.5, 1.5, h),
        ZeroRule::Held { on: true }
    );
    assert_eq!(
        s.rule(0, BandHysteresis::Audible, 1.0, 1.0, h),
        ZeroRule::Hyst {
            on: true,
            hold: false
        }
    );
    s.age[0] = h;
    assert_eq!(
        s.rule(0, BandHysteresis::Audible, 1.5, 1.5, h),
        ZeroRule::Hyst {
            on: true,
            hold: false
        }
    );
    // Held on with no coded point keeps its band-zero point; held off is it alone.
    let mut one = [Point {
        r: 0,
        d: 3.0,
        e: i32::MAX,
    }];
    assert_eq!(
        zero_rule_points(&mut one, ZeroRule::Held { on: true }).len(),
        1
    );
    let mut two = [
        Point {
            r: 0,
            d: 0.5,
            e: i32::MAX,
        },
        Point { r: 4, d: 0.1, e: 2 },
    ];
    // No `D_0 > 1` test: removed although D_0 = 0.5 (audibility came from the other granule).
    let p = zero_rule_points(&mut two, ZeroRule::Held { on: true }).to_vec();
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].e, 2);
    let p = zero_rule_points(&mut two, ZeroRule::Held { on: false }).to_vec();
    assert_eq!((p.len(), p[0].e), (1, i32::MAX));
    // `Default` and `Off` are untouched by the new arguments.
    assert_eq!(s.rule(0, BandHysteresis::Off, 9.0, 9.0, 1), ZeroRule::Keep);
    s.age[0] = 2;
    assert_eq!(
        s.rule(0, BandHysteresis::Default, 0.0, 0.0, 0),
        ZeroRule::Hyst {
            on: true,
            hold: 2 < H_BW
        }
    );
}

/// 14 §7.4 `frame_back_and_forth` (rule): (on → off → on) zeroes granule 1, (off → on →
/// off) granule 0, both end (off, off); every other pattern is left.
#[test]
fn back_and_forth_rule() {
    for s in [false, true] {
        for o0 in [false, true] {
            for o1 in [false, true] {
                let g = back_and_forth(s, o0, o1);
                let want = (o0 != s && o1 == s).then_some(usize::from(s));
                assert_eq!(g, want, "{s} {o0} {o1}");
                if let Some(g) = g {
                    let mut o = [o0, o1];
                    o[g] = false;
                    assert_eq!(o, [false, false], "{s} {o0} {o1}");
                }
            }
        }
    }
}

/// Stereo test signal of E-08b (`tests/e08b_band.rs`): noise through a one-pole low-pass,
/// a triangle wave and a slow level wobble, the right channel mostly the left one.
pub(crate) fn wobble(n: usize, nch: usize, seed: u64) -> Vec<f32> {
    let mut s = seed;
    let mut lp = 0.0f32;
    let mut out = Vec::with_capacity(n * nch);
    for i in 0..n {
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let u = ((s >> 33) % 20_001) as f32 / 10_000.0 - 1.0;
        lp = 0.7 * lp + 0.3 * u;
        let p = (i % 200) as f32 / 100.0 - 1.0;
        let tri = if p < 0.0 { -p } else { p } - 0.5;
        let w = (i % 9000) as f32 / 4500.0 - 1.0;
        let wob = 0.02 + 0.2 * if w < 0.0 { -w } else { w };
        let l = 0.15 * lp + wob * u + 0.3 * tri;
        out.push(l);
        if nch == 2 {
            let q = ((s >> 13) % 2001) as f32 / 1000.0 - 1.0;
            out.push(0.9 * l + 0.02 * q);
        }
    }
    out
}

/// 14 §7.4 `frame_back_and_forth` (encodes): with `Audible` on `Hull` / `MsHull + Hull`,
/// 44.1/48/32 kHz × 64/128 kbps, every clean-up ends (off, off), lowers or keeps the unit's
/// bits with part 2 unchanged and `part2_3_length` = part 2 + the Huffman bits counted from
/// scratch; every frame stays within its budget; no (s → ¬s → s) pattern is left.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn frame_back_and_forth() {
    let mut total = 0usize;
    for fs in [44_100u32, 48_000, 32_000] {
        for kbps in [64u16, 128] {
            for ms in [false, true] {
                CLEANUPS.with(|v| v.borrow_mut().clear());
                let pcm = wobble(fs as usize * 2, 2, u64::from(fs) + u64::from(kbps));
                let mut c =
                    EncoderConfig::cbr(fs, 2, kbps).with_output_rate(crate::RateSelect::Input);
                c.overrides.quant_search = QuantSearch::Hull;
                c.overrides.band_hysteresis = BandHysteresis::Audible;
                if ms {
                    c.overrides.ms_stereo = MsStereo::MsHull;
                }
                let mut enc = Encoder::new(c).unwrap();
                enc.push(&pcm).unwrap();
                enc.flush().unwrap();
                let co = enc.coder_mut();
                for s in &co.hull_log {
                    assert!(s.used <= s.budget, "{fs} {kbps} {ms}: budget");
                }
                let log = CLEANUPS.with(|v| v.borrow().clone());
                for e in &log {
                    assert!(e.ok, "{e:?}");
                    assert_eq!(e.after, [false, false], "{e:?}");
                    assert!(e.before[0] != e.s && e.before[1] == e.s, "{e:?}");
                    assert!(e.bits.1 <= e.bits.0, "{e:?}");
                    assert_eq!(e.bits.1, e.part2 + e.recount, "{e:?}");
                }
                println!("{fs} {kbps} ms={ms}: clean-ups {}", log.len());
                assert_eq!(
                    co.band_audible.iter().map(|a| a.2).sum::<u64>(),
                    log.len() as u64
                );
                total += log.len();
            }
        }
    }
    assert!(total > 0, "the signal should need clean-ups");
}

/// 14 §7.4 `audible_rate_bound`: random `x_g = ln(J_on/D_0)` and `D_0` sequences (the
/// S-25 script's model: a random walk of `x` plus granule noise, `D_0` around 1) through
/// the state machine with two-granule frames (rules from the state before the frame, the
/// frame clean-up, then the update): consecutive audible flips are at least `H_aud`
/// granules apart (no fallback here), for every rate's `H_aud` and noise level.
#[test]
fn audible_rate_bound() {
    let mut flips_total = 0usize;
    for (fs, sigma) in [
        (44_100u32, 0.25f32),
        (44_100, 0.5),
        (44_100, 1.0),
        (48_000, 0.5),
        (32_000, 1.0),
        (24_000, 0.5),
    ] {
        let h = h_aud(fs);
        let mut rng = Rng(u64::from(fs) ^ (sigma * 1000.0) as u64);
        let mut st = BandState::START;
        let mut walk = 0.0f32;
        let mut lvl = 0.0f32;
        let mut last: Option<usize> = None;
        let mut flips = 0usize;
        let mut all = 0usize;
        let mode = BandHysteresis::Audible;
        for f in 0..20_000usize {
            let front = st;
            let mut d0 = [0.0f32; 2];
            let mut on = [false; 2];
            for g in 0..2 {
                walk = 0.98 * walk + 0.1 * rng.gauss();
                lvl = 0.99 * lvl + 0.1 * rng.gauss();
                let x = walk + sigma * rng.gauss();
                d0[g] = 10f32.powf(lvl);
                let prev = if g == 0 { front.d0_prev[0] } else { d0[0] };
                let peak = prev.max(d0[g]);
                on[g] = choose(front, mode, peak, h, d0[g], d0[g] * x.exp());
            }
            if let Some(g) = back_and_forth(front.on[0], on[0], on[1]) {
                on[g] = false;
            }
            for g in 0..2 {
                let (changed, audible) = st.update_with(0, on[g], mode, d0[g], 0.0);
                all += usize::from(changed);
                if changed && audible {
                    let t = 2 * f + g;
                    if let Some(l) = last {
                        assert!(t - l >= usize::from(h), "{fs} σ {sigma}: {l} → {t}");
                    }
                    last = Some(t);
                    flips += 1;
                }
            }
        }
        let secs = 40_000.0 * 576.0 / fs as f64;
        println!(
            "{fs} σ {sigma}: audible {:.2}/s, all {:.2}/s",
            flips as f64 / secs,
            all as f64 / secs
        );
        assert!(flips as f64 / secs <= 2.0);
        flips_total += flips;
    }
    assert!(flips_total > 100, "the sequences should flip");
}

/// 14 §7.4 `Smoothed`: the stored `x` is `ln(J_on/D_0)` with `J_on` the least `D + λR` at
/// the given (final) `λ`, clipped to `[−10, 10]`; the factor is `exp(N·t − Σ x)` with the
/// exponent clipped; the history shifts newest first; holds as `Default`.
#[test]
fn smoothed_kernel() {
    assert_eq!(SMOOTH_N, 4);
    assert!((T_OFF - -(0.98f64.ln()) as f32).abs() <= f32::EPSILON);
    assert!((T_ON - 0.95f64.ln() as f32).abs() <= f32::EPSILON);
    // `J_on` at λ: points (4, 1.0), (10, 0.5), (30, 0.1) — the least D + λR.
    let mut z = ZoneCand::EMPTY;
    z.d0 = 2.0;
    let pts = [
        Point { r: 4, d: 1.0, e: 3 },
        Point {
            r: 10,
            d: 0.5,
            e: 2,
        },
        Point {
            r: 30,
            d: 0.1,
            e: 1,
        },
    ];
    let (h, n) = lower_hull(&pts);
    z.pts = h;
    z.n = n as u8;
    for lambda in [0.0f64, 0.01, 0.05, 0.2, 10.0] {
        let j = pts
            .iter()
            .map(|p| f64::from(p.d) + lambda * f64::from(p.r))
            .fold(f64::INFINITY, f64::min);
        let want = ((j / 2.0).ln() as f32).clamp(-X_CLIP, X_CLIP);
        assert!((z.x(lambda) - want).abs() < 1e-5, "λ {lambda}");
    }
    // λ = 0 picks the finest point, a large λ the cheapest.
    assert!((z.x(0.0) - (0.05f32).ln()).abs() < 1e-5);
    assert!((z.x(10.0) - 20.5f32.ln()).abs() < 1e-4);
    // No coded point → +10; no energy → 0; clipping.
    assert_eq!(
        ZoneCand {
            d0: 1.0,
            ..ZoneCand::EMPTY
        }
        .x(0.1),
        X_CLIP
    );
    assert_eq!(smooth_x(0.0, Some(1.0)), 0.0);
    assert_eq!(smooth_x(1.0, Some(1e-30)), -X_CLIP);
    assert_eq!(smooth_x(1e-30, Some(1.0)), X_CLIP);
    assert_eq!(smooth_x(1.0, Some(0.0)), -X_CLIP);
    // Factor and its clip.
    let mut s = BandState::START;
    assert!((s.smooth_factor(0) - (4.0 * T_OFF).exp()).abs() < 1e-6);
    s.on[0] = false;
    assert!((s.smooth_factor(0) - (4.0 * T_ON).exp()).abs() < 1e-6);
    s.x_hist[0] = [0.3, -0.2, 0.1];
    let want = (4.0 * T_ON - 0.2f32).exp();
    assert!((s.smooth_factor(0) / want - 1.0).abs() < 1e-5);
    s.x_hist[0] = [-10.0; 3];
    assert!(
        (s.smooth_factor(0) / 10f32.exp() - 1.0).abs() < 1e-5,
        "clip +10"
    );
    s.x_hist[0] = [10.0; 3];
    assert!(
        (s.smooth_factor(0) / (-10f32).exp() - 1.0).abs() < 1e-5,
        "clip −10"
    );
    // History: newest first, N − 1 kept; age as `Default`.
    let mut s = BandState::START;
    for (k, x) in [1.0f32, 2.0, 3.0, 4.0].into_iter().enumerate() {
        s.update_with(0, true, BandHysteresis::Smoothed, 0.5, x);
        assert_eq!(s.x_hist[0][0], x, "{k}");
    }
    assert_eq!(s.x_hist[0], [4.0, 3.0, 2.0]);
    assert_eq!(s.age[0], 255);
    s.update_with(0, false, BandHysteresis::Smoothed, 0.5, 0.0);
    assert_eq!(s.age[0], 1);
    assert_eq!(
        s.rule(0, BandHysteresis::Smoothed, 0.0, 0.0, 0),
        ZeroRule::Hyst {
            on: false,
            hold: true
        }
    );
    s.age[0] = H_BW;
    assert!(matches!(
        s.rule(0, BandHysteresis::Smoothed, 0.0, 0.0, 0),
        ZeroRule::Scale(_)
    ));
}

/// `Smoothed` encodes record a non-trivial history (the zone `x` reach the state), and the
/// other modes leave it at 0.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn smoothed_history_is_recorded() {
    let pcm = wobble(44_100, 2, 5);
    for mode in [
        BandHysteresis::Off,
        BandHysteresis::Default,
        BandHysteresis::Audible,
        BandHysteresis::Smoothed,
    ] {
        let mut c = EncoderConfig::cbr(44_100, 2, 96).with_output_rate(crate::RateSelect::Input);
        c.overrides.quant_search = QuantSearch::Hull;
        c.overrides.band_hysteresis = mode;
        let mut enc = Encoder::new(c).unwrap();
        enc.push(&pcm).unwrap();
        enc.flush().unwrap();
        let st = enc.coder_mut().band_state();
        let any = st
            .iter()
            .any(|s| s.x_hist.iter().flatten().any(|&x| x != 0.0));
        assert_eq!(any, mode == BandHysteresis::Smoothed, "{mode:?}");
    }
}

// ---------------------------------------------------------------------------------------
// corpus report (T-04c 24 items under `refs/`, not committed)

use crate::e04b_tests::corpus;
use crate::hull::QuantSearch;
use crate::stream::{Encoder, EncoderConfig};
use crate::MsStereo;

/// One encode's numbers.
#[derive(Default, Clone)]
struct Row {
    secs: f64,
    changes: u64,
    audible: u64,
    broken: u64,
    cleanups: u64,
    held: [u64; 4],
    /// E-08e: exception E1 bands and releases (14 §3.2.2; 0 without `experiments`).
    e1: u64,
    released: u64,
    nmr: Vec<f64>,
    used: u64,
    budget: u64,
    time: f64,
}

fn run(fs: u32, nch: usize, x: &[f32], kbps: u16, mode: BandHysteresis) -> Row {
    let mut c = EncoderConfig::cbr(fs, nch as u8, kbps).with_output_rate(crate::RateSelect::Input);
    c.overrides.quant_search = QuantSearch::Hull;
    c.overrides.band_hysteresis = mode;
    HELD_ON.with(|v| *v.borrow_mut() = [0; 4]);
    #[cfg(feature = "experiments")]
    {
        crate::e08e_tests::E1.with(|v| *v.borrow_mut() = 0);
        crate::e08e_tests::RELEASES.with(|v| v.borrow_mut().clear());
    }
    let t = std::time::Instant::now();
    let mut enc = Encoder::new(c).unwrap();
    enc.push(x).unwrap();
    enc.flush().unwrap();
    let time = t.elapsed().as_secs_f64();
    let co = enc.coder_mut();
    let mut r = Row {
        secs: x.len() as f64 / nch as f64 / f64::from(fs),
        changes: co.band_changes.iter().map(|c| c.0).sum(),
        audible: co.band_audible.iter().map(|c| c.0).sum(),
        broken: co.band_audible.iter().map(|c| c.1).sum(),
        cleanups: co.band_audible.iter().map(|c| c.2).sum(),
        nmr: core::mem::take(&mut co.band_nmr),
        held: HELD_ON.with(|v| *v.borrow()),
        time,
        ..Row::default()
    };
    #[cfg(feature = "experiments")]
    {
        r.e1 = crate::e08e_tests::E1.with(|v| *v.borrow());
        r.released = crate::e08e_tests::RELEASES.with(|v| v.borrow().len() as u64);
    }
    for s in &co.hull_log {
        r.used += u64::from(s.used);
        r.budget += u64::from(s.budget);
    }
    r
}

/// Zone `N_b/M_b` of the bands with energy: totalNMR (dB of the mean — dominated by a few
/// bands far over their mask), the mean of the per-band dB (floored at −100 dB) and the
/// share of bands with `N > M` (as `e08b_report`).
fn nmr_db(v: &[f64]) -> (f64, f64, f64) {
    if v.is_empty() {
        return (f64::NAN, f64::NAN, f64::NAN);
    }
    let n = v.len() as f64;
    let total = 10.0 * (v.iter().sum::<f64>() / n).log10();
    let mean_db = v.iter().map(|&x| 10.0 * x.max(1e-10).log10()).sum::<f64>() / n;
    let over = 100.0 * v.iter().filter(|&&x| x > 1.0).count() as f64 / n;
    (total, mean_db, over)
}

/// Task E-08c `## 결과` measurement: T-04c 24 items × CBR 64/96/128 on `Hull` (current
/// defaults otherwise — blocks on + G 15, `hull_gg1 = Log`) — `Off`/`Default`/`Audible`/
/// `Smoothed`: all flips and audible flips per second per channel·band (pooled, worst
/// item), audible flips inside `H_aud` (the hold broken), frame clean-ups, final held-on
/// bands left off without / with a coded candidate in their window, bit use, zone totalNMR,
/// encode time. With `experiments` also `AudibleRelease{6}`·`{10}` (E-08e, 14 §3.2.2) and
/// the columns E1 (held-on bands with no coded step up to `SFMAX_b`) and releases per second
/// per channel·band (0 for the other values).
/// `cargo test --release -p sori-mp3-enc --lib e08c_report -- --ignored --nocapture`
#[test]
#[ignore = "needs the T-04c corpus under refs/"]
fn e08c_report() {
    let items = corpus();
    assert!(!items.is_empty(), "no corpus under refs/");
    println!("items {}", items.len());
    println!(
        "kbps mode      all/s  aud/s  aud/s(max item)               broken  clean  held(none/off,coded/off,n)  bits%  zone total/mean dB/N>M%  time s     E1  rel/s"
    );
    #[allow(unused_mut)]
    let mut modes = alloc::vec![
        BandHysteresis::Off,
        BandHysteresis::Default,
        BandHysteresis::Audible,
        BandHysteresis::Smoothed,
    ];
    #[cfg(feature = "experiments")]
    modes.extend([
        BandHysteresis::AudibleRelease { release_db: 6 },
        BandHysteresis::AudibleRelease { release_db: 10 },
    ]);
    for kbps in [64u16, 96, 128] {
        for &mode in &modes {
            let mut tot = Row::default();
            let mut worst = (0.0f64, "");
            for (name, fs, nch, x) in &items {
                let r = run(*fs, *nch, x, kbps, mode);
                let per = r.audible as f64 / (*nch as f64 * 3.0) / r.secs;
                if per > worst.0 {
                    worst = (per, name.as_str());
                }
                tot.secs += r.secs * *nch as f64 * 3.0;
                tot.changes += r.changes;
                tot.audible += r.audible;
                tot.broken += r.broken;
                tot.cleanups += r.cleanups;
                tot.e1 += r.e1;
                tot.released += r.released;
                for k in 0..4 {
                    tot.held[k] += r.held[k];
                }
                tot.used += r.used;
                tot.budget += r.budget;
                tot.time += r.time;
                tot.nmr.extend(r.nmr);
            }
            let z = nmr_db(&tot.nmr);
            println!(
                "{kbps:4} {:9} {:6.2} {:6.2} {:6.2} {:24} {:6} {:6} {:6}/{:4}/{:7} {:6.2} {:6.2}/{:6.2}/{:5.1} {:7.1} {:6} {:6.3}",
                std::format!("{mode:?}")
                    .replace("AudibleRelease { release_db: ", "Rel{")
                    .replace(" }", "}"),
                tot.changes as f64 / tot.secs,
                tot.audible as f64 / tot.secs,
                worst.0,
                worst.1,
                tot.broken,
                tot.cleanups,
                tot.held[0],
                tot.held[2],
                tot.held.iter().sum::<u64>(),
                100.0 * tot.used as f64 / tot.budget as f64,
                z.0,
                z.1,
                z.2,
                tot.time,
                tot.e1,
                tot.released as f64 / tot.secs
            );
        }
    }
}
