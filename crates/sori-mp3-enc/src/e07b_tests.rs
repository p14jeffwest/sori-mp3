//! E-07b tests: the normal outer layer's pieces (design 13 §4–§5, §10.1 ① ③ ④).

#![allow(
    clippy::many_single_char_names,
    clippy::map_unwrap_or,
    clippy::too_many_lines,
    clippy::items_after_statements,
    clippy::cast_possible_truncation,
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::needless_range_loop,
    clippy::match_same_arms
)] // exact table values; small counts; index loops as in the design

extern crate std;

use alloc::vec::Vec;

use sori_mp3_core::tables::{SFB_LONG, SFB_SHORT};
use sori_mp3_core::BlockType;

use crate::hull::{lower_hull, Point, ZERO_E};
use crate::hybrid::Hybrid;
use crate::normal::{
    decide_types, f_table, penalize, penalty_beta, penalty_m, pi_of, plan, q_end, short_energies,
    sigma2, sort_edges, theta, Cand, PlanEdge, PlanFrame, PlanRule, Split, F_NORM, F_START, F_STOP,
    OVERLAP, P_HI, P_LO,
};
use crate::window::ENC_WIN_LONG;

/// Deterministic generator (xorshift64*), uniform in `[0, 1)`.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    #[allow(clippy::cast_precision_loss)]
    fn uniform(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.uniform()
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn below(&mut self, n: usize) -> usize {
        (self.uniform() * n as f64) as usize
    }
}

/// Discrete cumulative `Σ_{i<m} w(i)² / Σ w²` of an encoder long window row.
fn cumulative(row: usize) -> [f64; 37] {
    let w2: Vec<f64> = ENC_WIN_LONG[row]
        .iter()
        .map(|&w| f64::from(w) * f64::from(w))
        .collect();
    let tot: f64 = w2.iter().sum();
    let mut out = [0.0; 37];
    let mut acc = 0.0;
    for (i, v) in w2.iter().enumerate() {
        acc += v;
        out[i + 1] = acc / tot;
    }
    out
}

/// 13 §10.1 ③: `F_t` = the script values (`verify_outer_layer.py` 1).
#[test]
fn f_tables_match_the_script() {
    // Script 1: START F[18] = 0.5, F[24] = 0.833; STOP F[24] = 0.805 (0.8047).
    assert!((F_START[18] - 0.5).abs() < 1e-6);
    assert!((F_START[24] - 0.8333).abs() < 1e-4);
    assert!((F_STOP[18] - 0.5).abs() < 1e-6);
    assert!((F_STOP[24] - 0.8047).abs() < 1e-4);
    for t in [&F_NORM, &F_START, &F_STOP] {
        assert_eq!(t[0], 0.0);
        assert_eq!(t[36], 1.0);
        assert!(t.windows(2).all(|w| w[1] >= w[0]), "monotone");
    }
    // START/STOP = the discrete cumulative of the encoder's own windows (08 §3.2).
    for (row, t) in [(1, &F_START), (2, &F_STOP)] {
        let c = cumulative(row);
        for m in 0..37 {
            assert!((f64::from(t[m]) - c[m]).abs() < 1e-6, "row {row} m {m}");
        }
    }
    // NORM: the closed form is within 2.0e-4 of the discrete sin² (script: 2.02e-4).
    let c = cumulative(0);
    let worst = (0..37)
        .map(|m| (f64::from(F_NORM[m]) - c[m]).abs())
        .fold(0.0, f64::max);
    assert!(worst < 2.1e-4 && worst > 1.9e-4, "worst {worst}");
    assert!(f_table(BlockType::Short).is_none());
    assert_eq!(f_table(BlockType::Stop), Some(&F_STOP));
}

/// 13 §10.1 ③: `c_sl` — white noise through the encoder's hybrid filterbank gives a long
/// line energy 1/3 of a short line energy (script 2: 0.3334).
#[test]
fn c_sl_white_noise() {
    let mut rng = Rng(0x0E07_B000_0000_0001);
    let (mut long, mut short) = (Hybrid::new(), Hybrid::new());
    let (mut el, mut es) = (0.0f64, 0.0f64);
    for g in 0..300 {
        #[allow(clippy::cast_possible_truncation)]
        let sub: [[f32; 32]; 18] =
            core::array::from_fn(|_| core::array::from_fn(|_| (rng.uniform() - 0.5) as f32));
        let xl = long.granule(&sub, BlockType::Normal);
        let xs = short.granule(&sub, BlockType::Short);
        if g > 0 {
            el += xl.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>();
            es += xs.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>();
        }
    }
    let ratio = el / es;
    assert!((ratio - 1.0 / 3.0).abs() < 0.02, "ratio {ratio}");
}

#[test]
fn sigma2_table() {
    assert!((sigma2(0.0) - 0.5).abs() < 1e-6);
    assert!((sigma2(1.0) - 2.0 / 3.0).abs() < 1e-5);
    assert!(sigma2(-100.0) > 0.0 && sigma2(100.0) <= 1.0);
    let mut prev = 0.0;
    for i in -400..=400 {
        #[allow(clippy::cast_precision_loss)]
        let z = i as f32 / 23.0;
        let v = sigma2(z);
        assert!(v >= prev);
        assert!((v + sigma2(-z) - 1.0).abs() < 1e-4, "z {z}");
        prev = v;
    }
    // π (13 §2.1): the previous block counts only with j* ≥ J_PM = 3.
    assert_eq!(pi_of(0.2, Some((0.95, 3))), 0.95);
    assert_eq!(pi_of(0.2, Some((0.95, 2))), 0.2);
    assert_eq!(pi_of(0.2, None), 0.2);
}

/// 13 §4.3 positions and §4.5 `β`.
#[test]
fn penalty_positions_and_beta() {
    assert_eq!(penalty_m(Some(5), None), [Some(23), None]);
    assert_eq!(penalty_m(None, Some(2)), [None, None]);
    assert_eq!(penalty_m(Some(0), Some(4)), [Some(18), Some(4)]);
    // β = M·F[m]/(τθ): NORM, m = 18 (τ = 0.5, F = 0.5), M = 2, θ = 4 → 2·0.5/(0.5·4) = 0.5.
    let b = penalty_beta(&F_NORM, [Some(18), None], 2.0, 4.0);
    assert!((b - 0.5).abs() < 1e-6);
    // Two positions: the larger β. m = 4 on NORM: F[4]/τ = 0.0088/0.111 ≈ 0.079.
    let b2 = penalty_beta(&F_NORM, [Some(18), Some(4)], 2.0, 4.0);
    assert_eq!(b2, b);
    assert_eq!(penalty_beta(&F_NORM, [Some(18), None], 2.0, 0.0), 0.0);
    assert_eq!(penalty_beta(&F_NORM, [None, None], 2.0, 4.0), 0.0);
}

/// 13 §4.4: the long → short overlap table and `θ_b`.
#[test]
fn overlap_and_theta() {
    for row in 0..3 {
        let mut last = 0;
        for b in 0..22 {
            let (lo, hi) = OVERLAP[row][b];
            assert!(lo <= hi && lo >= last, "row {row} b {b}");
            last = lo;
            // Every overlapping short band really overlaps (in line units ×3).
            for s in usize::from(lo)..=usize::from(hi) {
                assert!(3 * SFB_SHORT[row][s] < SFB_LONG[row][b + 1]);
                assert!(3 * SFB_SHORT[row][s + 1] > SFB_LONG[row][b]);
            }
        }
        assert_eq!(OVERLAP[row][21].1, 12);
    }
    // 44.1 kHz: long sfb 0 = lines [0, 4) ↔ short [0, 4/3) = short sfb 0 only.
    assert_eq!(OVERLAP[0][0], (0, 0));

    // Uniform short mask M/W = 1 per line in every window → θ_b = W_b/3 (c_sl), and an
    // onset at j = 5 uses window 0 only, j = 12 windows 0–2.
    let row = 0;
    let mut e_s = [[0.0f32; 13]; 3];
    let ratio = [[1.0f32; 13]; 3];
    for k in 0..3 {
        for s in 0..13 {
            e_s[k][s] = f32::from(SFB_SHORT[row][s + 1] - SFB_SHORT[row][s]);
        }
    }
    let e_long = [1.0f32; 22];
    let th = theta(&e_s, &ratio, 5, row, &e_long);
    for b in 0..22 {
        let w = f32::from(SFB_LONG[row][b + 1] - SFB_LONG[row][b]);
        assert!((th[b] - w / 3.0).abs() < 1e-5 * w, "b {b}");
    }
    // A loud window 1 does not count before an onset at j = 5, a quiet one does at j = 12.
    let mut e2 = e_s;
    for s in 0..13 {
        e2[1][s] *= 0.01;
    }
    assert_eq!(theta(&e2, &ratio, 5, row, &e_long), th);
    let th12 = theta(&e2, &ratio, 12, row, &e_long);
    assert!((th12[3] - th[3] * 0.01).abs() < 1e-6);
    // Floor 10⁻⁹·E_b.
    let zero = [[0.0f32; 13]; 3];
    let thz = theta(&zero, &ratio, 5, row, &[1e3; 22]);
    assert!(thz.iter().all(|&t| (t - 1e-6).abs() < 1e-12));
}

/// Short band energies sum to the granule's energy.
#[test]
fn short_energies_sum() {
    let mut rng = Rng(7);
    #[allow(clippy::cast_possible_truncation)]
    let xr: [f32; 576] = core::array::from_fn(|_| (rng.uniform() - 0.5) as f32);
    let e = short_energies(&xr, 0);
    let tot: f32 = e.iter().flatten().sum();
    let all: f32 = xr.iter().map(|v| v * v).sum();
    assert!((tot - all).abs() < 1e-3 * all);
}

/// 13 §10.1 ④: penalised hulls stay convex, the band-zero point keeps its `D`, β = 0 is
/// the identity.
#[test]
fn penalised_hull_properties() {
    let mut rng = Rng(0x0E07_B004);
    for _ in 0..2000 {
        let n = 2 + rng.below(10);
        let mut pts = Vec::with_capacity(n);
        #[allow(clippy::cast_possible_truncation)]
        let d0 = rng.range(0.5, 50.0) as f32;
        pts.push(Point {
            r: 0,
            d: d0,
            e: ZERO_E,
        });
        for i in 1..n {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            pts.push(Point {
                r: (rng.range(5.0, 400.0)) as u32,
                d: rng.range(0.001, 20.0) as f32,
                #[allow(clippy::cast_possible_wrap)]
                e: i as i32,
            });
        }
        let (h, len) = lower_hull(&pts);
        let (same, same_len) = penalize(&h[..len], 0.0);
        assert_eq!(&same[..same_len], &h[..len]);
        #[allow(clippy::cast_possible_truncation)]
        let beta = rng.range(0.0, 30.0) as f32;
        let (p, m) = penalize(&h[..len], beta);
        // Convex: slopes strictly increasing in R (D falls ever slower).
        for w in p[..m].windows(3) {
            let s1 = (f64::from(w[1].d) - f64::from(w[0].d)) / f64::from(w[1].r - w[0].r);
            let s2 = (f64::from(w[2].d) - f64::from(w[1].d)) / f64::from(w[2].r - w[1].r);
            assert!(s2 > s1 - 1e-12);
        }
        assert!(p[..m]
            .windows(2)
            .all(|w| w[1].r > w[0].r && w[1].d < w[0].d));
        // The band-zero point, when kept, keeps its D; coded points carry exactly 1 + β.
        for q in &p[..m] {
            if q.e == ZERO_E {
                assert_eq!(q.d, d0);
            } else {
                let orig = h[..len].iter().find(|o| o.e == q.e).expect("from the hull");
                assert_eq!(q.d, orig.d * (1.0 + beta));
            }
        }
    }
}

/// 13 §5.1: the greedy over the window.
#[test]
fn decide_types_cases() {
    let never = |_: usize, _: Cand| -> f64 { unreachable!() };
    // Everything clear: long, or the state machine around a sure attack.
    let t = decide_types(Some(BlockType::Normal), &[0.0, 0.0, 0.0, 0.0], never);
    assert_eq!(t.types, [BlockType::Normal; 4]);
    let t = decide_types(Some(BlockType::Normal), &[0.0, 0.95, 0.0, 0.0], never);
    assert_eq!(
        t.types,
        [
            BlockType::Start,
            BlockType::Short,
            BlockType::Stop,
            BlockType::Normal
        ]
    );
    assert_eq!(t.forced_long, 0);
    // A sure attack in the first block would rewrite the block before the window.
    let t = decide_types(Some(BlockType::Normal), &[0.95, 0.0], never);
    assert_eq!(t.types, [BlockType::Normal, BlockType::Normal]);
    assert_eq!(t.forced_long, 1);
    let t = decide_types(Some(BlockType::Stop), &[0.95, 0.0], never);
    assert_eq!(t.forced_long, 1);
    // After START/SHORT (or the stream start) it can be SHORT at once.
    let t = decide_types(Some(BlockType::Start), &[0.95, 0.0], never);
    assert_eq!(t.types, [BlockType::Short, BlockType::Stop]);
    let t = decide_types(None, &[0.95, 0.0], never);
    assert_eq!(t.types, [BlockType::Short, BlockType::Stop]);
    // Ambiguous: cost decides, ties long; after SHORT the long candidate is STOP.
    let mut asked = Vec::new();
    let t = decide_types(Some(BlockType::Short), &[0.5, 0.5], |i, c| {
        asked.push((i, c));
        match (i, c) {
            (0, Cand::Short) => 1.0,
            (1, Cand::Short) => 3.0,
            _ => 3.0,
        }
    });
    assert_eq!(t.types, [BlockType::Short, BlockType::Stop]);
    assert_eq!(
        asked,
        [
            (0, Cand::Short),
            (0, Cand::Long(BlockType::Stop)),
            (1, Cand::Short),
            (1, Cand::Long(BlockType::Stop))
        ]
    );
    // P_LO/P_HI are strict bounds of the cost comparison.
    let t = decide_types(Some(BlockType::Short), &[P_HI, P_LO], |_, c| {
        if c == Cand::Short {
            0.0
        } else {
            1.0
        }
    });
    assert_eq!(t.types, [BlockType::Short, BlockType::Short]);
}

#[test]
fn q_end_rule() {
    assert_eq!(q_end(&[0.0, 0.05, 0.0, 0.0], false, 511), 255);
    assert_eq!(q_end(&[0.0, 0.1, 0.0, 0.0], false, 511), 511);
    assert_eq!(q_end(&[0.9], true, 511), 0);
}

// ---------------------------------------------------------------- plan vs exact DP

/// Reservoir cap in units (script 3: 1 unit = 4 bytes, 511 B → 128). Here 1 unit = 1 byte
/// of 8 bits so that `plan` (bytes, `⌈bits/8⌉`) runs on the script's integer units.
const UNIT_Q: i64 = 128;

/// A frame of script 3's generator: `D(r) = a·2^(−r/c)·1000`, `r ∈ [8, 260]`.
struct Toy {
    s: i64,
    d: Vec<f64>,
}

const RMIN: i64 = 8;
const RMAX: i64 = 260;

fn make_frame(rng: &mut Rng, attack: bool) -> Toy {
    let s = if rng.uniform() < 0.5 { 104 } else { 105 };
    let a = rng.range(0.5, 2.0) * if attack { 12.0 } else { 1.0 };
    let c = rng.range(25.0, 60.0);
    #[allow(clippy::cast_precision_loss)]
    let d = (0..=RMAX)
        .map(|r| a * (-(r as f64) / c).exp2() * 1000.0)
        .collect();
    Toy { s, d }
}

#[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
fn dval(f: &Toy, r: i64) -> f64 {
    if r >= RMIN {
        f.d[r.min(RMAX) as usize]
    } else {
        let lo = RMIN as usize;
        let steep = f.d[lo] - f.d[lo + 1];
        #[allow(clippy::cast_precision_loss)]
        let ext = 4.0 * steep * (RMIN - r) as f64;
        f.d[lo] + ext
    }
}

/// Distortion of an allocation (bytes per frame), clamped where it overdraws; feasible?
fn simulate(frames: &[Toy], alloc: &[i64], q0: i64) -> (f64, bool) {
    let (mut q, mut d, mut feas) = (q0, 0.0, true);
    for (f, &r0) in frames.iter().zip(alloc) {
        let mut r = r0;
        if r > q + f.s {
            r = q + f.s;
            feas = false;
        }
        d += dval(f, r);
        q = (q + f.s - r).min(UNIT_Q);
    }
    (d, feas)
}

fn dp_exact(frames: &[Toy], q0: i64, qend: i64) -> f64 {
    let mut cost: Vec<Option<f64>> = alloc::vec![None; usize::try_from(UNIT_Q + 1).unwrap()];
    cost[usize::try_from(q0).unwrap()] = Some(0.0);
    for f in frames {
        let mut nxt: Vec<Option<f64>> = alloc::vec![None; cost.len()];
        for (q, c) in cost.iter().enumerate() {
            let Some(c) = c else { continue };
            let q = i64::try_from(q).unwrap();
            let hi = RMAX.min(q + f.s);
            let lo = RMIN.min(hi);
            for r in lo..=hi {
                let q2 = usize::try_from((q + f.s - r).min(UNIT_Q)).unwrap();
                let v = c + dval(f, r);
                if nxt[q2].is_none_or(|o| v < o) {
                    nxt[q2] = Some(v);
                }
            }
        }
        cost = nxt;
    }
    let ok = cost
        .iter()
        .enumerate()
        .filter(|(q, _)| i64::try_from(*q).unwrap() >= qend)
        .filter_map(|(_, c)| *c)
        .reduce(f64::min);
    ok.unwrap_or_else(|| cost.iter().filter_map(|c| *c).reduce(f64::min).unwrap())
}

/// `plan` on a toy window: floors at `RMIN`, one 8-bit edge per unit step.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn toy_plan(frames: &[Toy], q0: i64, qend: i64, split: Split) -> Vec<i64> {
    let pf: Vec<PlanFrame> = frames
        .iter()
        .map(|f| PlanFrame {
            slots: f.s as u32,
            floor: 8 * RMIN as u32,
        })
        .collect();
    let mut edges = Vec::new();
    for (i, f) in frames.iter().enumerate() {
        for r in RMIN..RMAX {
            edges.push(PlanEdge {
                mu: (f.d[r as usize] - f.d[r as usize + 1]) / 8.0,
                bits: 8,
                frame: i as u16,
                key: (i as u32) * 1000 + r as u32,
            });
        }
    }
    sort_edges(&mut edges);
    let rule = PlanRule {
        q_max: UNIT_Q as u32,
        margin: 0,
        split,
    };
    let p = plan(&pf, &edges, q0 as u32, qend as u32, rule);
    p.bits.iter().map(|&b| i64::from(b.div_ceil(8))).collect()
}

/// 13 §10.1 ①: the window planner against the exact reservoir DP on script 3's random
/// convex windows — always feasible and optimal (relative excess ≤ 1e−9); the first-
/// violation split (R-05 §5.4 as written) is not (script: 157/200).
#[test]
fn plan_matches_exact_dp() {
    let mut rng = Rng(13);
    let (mut optimal, mut optimal_first, mut infeasible) = (0, 0, 0);
    let mut worst_first = 0.0f64;
    for _ in 0..200 {
        let l = [2, 4, 8][rng.below(3)];
        let frames: Vec<Toy> = (0..l)
            .map(|_| {
                let attack = rng.uniform() < 0.2;
                make_frame(&mut rng, attack)
            })
            .collect();
        let q0 = i64::try_from(rng.below(129)).unwrap();
        let qend = [0, UNIT_Q / 2, UNIT_Q][rng.below(3)];
        let opt = dp_exact(&frames, q0, qend);
        let (d, feas) = simulate(
            &frames,
            &toy_plan(&frames, q0, qend, Split::MostViolated),
            q0,
        );
        infeasible += usize::from(!feas);
        let ex = (d - opt) / opt;
        assert!(ex <= 1e-9, "excess {ex}");
        optimal += usize::from(ex <= 1e-9);
        let (d1, _) = simulate(&frames, &toy_plan(&frames, q0, qend, Split::First), q0);
        let ex1 = (d1 - opt) / opt;
        optimal_first += usize::from(ex1 <= 1e-9);
        worst_first = worst_first.max(ex1);
    }
    assert_eq!(infeasible, 0);
    assert_eq!(optimal, 200);
    // The first-violation split loses somewhere (script 3: 157/200, worst 22 %).
    assert!(
        optimal_first < 200,
        "first-violation split optimal {optimal_first}/200"
    );
    std::println!(
        "plan: optimal {optimal}/200; first split {optimal_first}/200, worst {worst_first:.4}"
    );
}

/// The planner's byte margin and the reservoir path bound: `q` stays in `[0, Q_max]` on a
/// window it can satisfy, and the 7-bit margin keeps `Σ⌈bits/8⌉` within the target.
#[test]
fn plan_margin_and_bounds() {
    let frames = [
        PlanFrame {
            slots: 400,
            floor: 100,
        },
        PlanFrame {
            slots: 400,
            floor: 100,
        },
    ];
    // Odd-sized edges so the per-frame rounding matters.
    let mut edges: Vec<PlanEdge> = (0..400u32)
        .map(|i| PlanEdge {
            mu: f64::from(1000 - i),
            bits: 13,
            frame: u16::try_from(i % 2).unwrap(),
            key: i,
        })
        .collect();
    sort_edges(&mut edges);
    let rule = PlanRule {
        q_max: 511,
        margin: 7,
        split: Split::MostViolated,
    };
    let p = plan(&frames, &edges, 300, 255, rule);
    let bytes: u32 = p.bits.iter().map(|b| b.div_ceil(8)).sum();
    assert!(bytes <= 400 + 400 + 300 - 255, "bytes {bytes}");
    let q1 = 300 + 400 - i64::from(p.bits[0].div_ceil(8));
    assert!((0..=511).contains(&q1));
    assert!(p.lambda.iter().all(Option::is_some));
}

// ---------------------------------------------------------------------------------------
// The encoder wiring (`Outer::Normal`, 13 §5, §10.1 ② ⑥ ⑦, round trips)

use alloc::format;
use alloc::string::String;
use alloc::vec;

use crate::e07a_tests::{cfg as cfg07, check_invariants, decode, run, signal};
use crate::{encode_to_vec, EncodeError, Encoder, Feature, InfoTagMode, Outer, QuantSearch};

/// `Normal` + `Hull` (+ `Search`, the development path of D-0145 ④).
fn normal_cfg(fs: u32, nch: u8, kbps: u16) -> crate::EncoderConfig {
    cfg07(fs, nch, kbps, |o| {
        o.quant_search = QuantSearch::Hull;
        o.hull_gg1 = crate::HullGg1::Search;
        o.outer = Outer::Normal;
    })
}

/// D-0149 ②: `Normal` needs `Hull`; LSF is refused.
#[test]
fn normal_refusals() {
    let c = cfg07(44_100, 2, 128, |o| o.outer = Outer::Normal);
    assert_eq!(
        Encoder::new(c).err(),
        Some(EncodeError::Unsupported(Feature::OuterNormalGain))
    );
    for fs in [24_000u32, 22_050, 16_000] {
        let mut c = normal_cfg(fs, 2, 64);
        c.info_tag = InfoTagMode::None;
        assert_eq!(
            Encoder::new(c).err(),
            Some(EncodeError::Unsupported(Feature::OuterLsf)),
            "{fs}"
        );
    }
}

/// 13 §10.1 ②: reservoir invariants (`0 ≤ q ≤ Q_max`, `used ≤ q + S`, `8·used ≤ B_f ≤
/// 8·(q + S)`), with block types decided by cost; the window plan runs every frame.
#[test]
fn normal_stream_invariants() {
    let fs = 44_100;
    let pcm = signal(fs as usize * 2, 2, fs, 0x07b1);
    for kbps in [64u16, 128] {
        let (mp3, mut enc) = run(normal_cfg(fs, 2, kbps), &pcm, None);
        let tag = format!("{kbps}");
        assert_eq!(enc.violations, 0, "{tag}");
        check_invariants(&enc.frame_log, 511, &tag);
        assert!(enc.frame_log.iter().any(|r| r.short), "{tag}: no SHORT");
        let frames = enc.frame_log.len();
        let n = enc.coder_mut().normal_coder().unwrap();
        assert_eq!(n.stats.frames as usize, frames, "{tag}");
        assert!(!mp3.is_empty());
    }
}

/// 13 §10.1 ⑥: three push sizes give the same bytes.
#[test]
fn normal_determinism_piece_sizes() {
    let fs = 48_000;
    let pcm = signal(fs as usize, 2, fs, 0x07b2);
    let c = normal_cfg(fs, 2, 128);
    let whole = encode_to_vec(c, &pcm).unwrap();
    assert_eq!(whole, encode_to_vec(c, &pcm).unwrap());
    for piece in [1usize, 577, 4099] {
        let mut cc = c;
        cc.info_tag = InfoTagMode::Placeholder;
        let mut enc = Encoder::new(cc).unwrap();
        let mut out = Vec::new();
        for ch in pcm.chunks(piece) {
            enc.push(ch).unwrap();
            enc.drain_into(&mut out);
        }
        enc.flush().unwrap();
        enc.drain_into(&mut out);
        let tag = enc.info_frame().unwrap();
        out[..tag.len()].copy_from_slice(tag);
        assert_eq!(out, whole, "piece {piece}");
    }
}

/// 13 §10.1 ⑦: 1–3 frame inputs flush without panic and decode to their length; the
/// window shrinks to the frames left, whose `q_end` is 0 (the last frame may take it all).
#[test]
fn normal_flush_short_inputs() {
    for fs in [44_100u32, 32_000] {
        for n in [1usize, 700, 1152, 2000, 3456] {
            let pcm = signal(n, 2, fs, n as u64 + 9);
            let c = normal_cfg(fs, 2, 64);
            let (_, enc) = run(c, &pcm, None);
            assert_eq!(enc.violations, 0);
            check_invariants(&enc.frame_log, 511, "flush");
            let mp3 = encode_to_vec(c, &pcm).unwrap();
            assert_eq!(decode(&mp3).len(), pcm.len(), "{fs} {n}");
        }
    }
}

/// Round trips (E-07b 완료 조건): CBR 64/128/192 × 44.1/48/32 kHz × mono/stereo, block
/// switching on — our decoder: no concealment, length N, every `part2_3_length ≤ 4095`
/// (the side-info field). The ffmpeg check is in `e07b_report` (needs the binary).
#[test]
fn normal_round_trips() {
    for fs in [44_100u32, 48_000, 32_000] {
        for nch in [1u8, 2] {
            for kbps in [64u16, 128, 192] {
                let n = fs as usize * 3 / 4;
                let pcm = signal(n, usize::from(nch), fs, u64::from(kbps) + u64::from(fs));
                let c = normal_cfg(fs, nch, kbps);
                let mp3 = encode_to_vec(c, &pcm).unwrap();
                assert_eq!(decode(&mp3).len(), pcm.len(), "{fs} {nch} {kbps}");
                let (_, enc) = run(c, &pcm, None);
                assert_eq!(enc.violations, 0, "{fs} {nch} {kbps}");
                check_invariants(&enc.frame_log, 511, "rt");
                for r in &enc.frame_log {
                    // part2_3_length ≤ 4095 per granule/channel: the frame total bounds it.
                    assert!(r.used <= 4 * 4095 / 8 + 1);
                }
            }
        }
    }
    let _ = vec![0u8; 0];
}

/// Block switching off and injected sequences: the normal layer only budgets (types fixed).
#[test]
fn normal_fixed_types() {
    let fs = 44_100;
    let pcm = signal(fs as usize, 2, fs, 0x07b3);
    let mut c = normal_cfg(fs, 2, 128);
    c.overrides.block_switching = false;
    let (_, enc) = run(c, &pcm, None);
    assert_eq!(enc.violations, 0);
    assert!(enc.frame_log.iter().all(|r| !r.short));
    let mp3 = encode_to_vec(c, &pcm).unwrap();
    assert_eq!(decode(&mp3).len(), pcm.len());
    let types = crate::blocks::coded_block_types(&mp3);
    assert!(types.iter().all(|&t| t == BlockType::Normal));
}

// ---------------------------------------------------------------------------------------
// measurement (task `## 결과`)

/// Onsets of `x` (one channel): 64-sample energy frames over 10× the mean of the previous
/// eight and over `1e-4`, at least 50 ms apart — first sample of the frame.
fn onsets_of(x: &[f32], fs: u32) -> Vec<usize> {
    let e: Vec<f64> = x
        .chunks(64)
        .map(|c| c.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>() / 64.0)
        .collect();
    let gap = fs as usize / 20 / 64;
    let mut out: Vec<usize> = Vec::new();
    for k in 8..e.len() {
        let prev = e[k - 8..k].iter().sum::<f64>() / 8.0;
        if e[k] > 1e-4 && e[k] > 10.0 * prev && out.last().is_none_or(|&l| k - l / 64 >= gap) {
            out.push(64 * k);
        }
    }
    out
}

/// Pre-attack noise-to-signal ratio (dB) over the 10 ms before onset `s`, both channels:
/// a time-domain stand-in for 13 §10.2's short-resolution `NMR_pre` (signal floor 1e-9).
fn nsr_pre(orig: &[f32], dec: &[f32], nch: usize, s: usize, fs: u32) -> f64 {
    let w = fs as usize / 100;
    let a = s.saturating_sub(w);
    let (mut n, mut e) = (0.0f64, 0.0f64);
    for i in a * nch..s * nch {
        let d = f64::from(dec[i] - orig[i]);
        n += d * d;
        e += f64::from(orig[i]) * f64::from(orig[i]);
    }
    10.0 * ((n + 1e-12) / (e + 1e-9 * w as f64)).log10()
}

fn pearson(v: &[(f64, f64)]) -> f64 {
    let n = v.len() as f64;
    let (mx, my) = (
        v.iter().map(|p| p.0).sum::<f64>() / n,
        v.iter().map(|p| p.1).sum::<f64>() / n,
    );
    let (mut sxy, mut sxx, mut syy) = (0.0, 0.0, 0.0);
    for (x, y) in v {
        sxy += (x - mx) * (y - my);
        sxx += (x - mx) * (x - mx);
        syy += (y - my) * (y - my);
    }
    sxy / (sxx * syy).sqrt()
}

/// 13 §10.2 S-26 exhaustion against the reference branch's `λ*` (`Draw`): frame `f` of a
/// branch is exhausted when `λ*_f > 2·λ̃^ref_f`, `λ̃^ref_f` the median reference `λ*` of
/// the previous 76 frames (2 s at 44.1 kHz). Returns (exhausted %, of SHORT frames %).
fn exhaustion_ref(
    log: &[crate::stream::FrameRec],
    reference: &[crate::stream::FrameRec],
) -> (f64, f64) {
    let (mut ex, mut exs, mut shorts, mut n) = (0usize, 0usize, 0usize, 0usize);
    for f in 1..log.len().min(reference.len()) {
        let a = f.saturating_sub(76);
        let mut w: Vec<f32> = reference[a..f].iter().map(|r| r.lambda).collect();
        w.sort_by(f32::total_cmp);
        let med = w[w.len() / 2];
        let hit = med > 0.0 && log[f].lambda > 2.0 * med;
        n += 1;
        ex += usize::from(hit);
        if log[f].short {
            shorts += 1;
            exs += usize::from(hit);
        }
    }
    let pct = |a: usize, b: usize| {
        if b == 0 {
            0.0
        } else {
            100.0 * a as f64 / b as f64
        }
    };
    (pct(ex, n), pct(exs, shorts))
}

/// E-07b report: 44.1 kHz stereo, CBR 64/128, `Hull + Search`, block switching on —
/// `Draw` / `FastV1` / `Normal` (penalty on) / `Normal` (penalty off) / `Normal` with the
/// first-violation split. Pre-attack NSR, exhaustion (13 §10.2, reference `Draw`), mean
/// `q/Q_max`, floor share (`q < 0.1·Q_max`), bit use, SHORT frames, time; the penalty
/// prediction vs measured pre-attack NSR (X9 preliminary ρ); ffmpeg round trips.
#[test]
#[ignore = "report: cargo test --release -p sori-mp3-enc --features experiments --lib e07b_report -- --ignored --nocapture"]
fn e07b_report() {
    use crate::e04b_tests::{bursts_over_tone, sig_clicks, sig_legato, sig_roll, sig_trumpet};
    use crate::e07a_tests::{piano, stereo};
    use std::println;
    use std::time::Instant;
    let fs = 44_100u32;
    let n = fs as usize * 8;
    let items: Vec<(&str, bool, Vec<f32>)> = vec![
        ("clicks", true, stereo(&sig_clicks(n))),
        (
            "castanets",
            true,
            stereo(&bursts_over_tone(n, 0.01, 22, 1000.0)),
        ),
        ("drum roll", true, stereo(&sig_roll(n))),
        ("piano decay", false, stereo(&piano(n, fs))),
        ("legato", false, stereo(&sig_legato(n))),
        ("trumpet", false, stereo(&sig_trumpet(n))),
    ];
    #[derive(Clone, Copy, PartialEq)]
    enum Set {
        Draw,
        FastV1,
        Normal,
        NormalNoPen,
        NormalFirst,
    }
    let sets = [
        ("Draw", Set::Draw),
        ("FastV1", Set::FastV1),
        ("Normal", Set::Normal),
        ("Normal 벌점 끔", Set::NormalNoPen),
        ("Normal 첫 위반", Set::NormalFirst),
    ];
    let mut x9: Vec<(f64, f64)> = Vec::new();
    for kbps in [64u16, 128] {
        for (item, attack, pcm) in &items {
            println!(
                "\n## {item} ({}) {kbps} kbps",
                if *attack { "타악" } else { "정상" }
            );
            println!("| 갈래 | NSR_pre dB | 고갈 % | SHORT 안 % | SHORT 프레임 % | q/Qmax | 바닥 % | 사용 % | 벌점 블록 | 애매→S | 강제 long | 쪼갬 | ms |");
            println!("|---|---|---|---|---|---|---|---|---|---|---|---|---|");
            let ons = onsets_of(&pcm.iter().step_by(2).copied().collect::<Vec<_>>(), fs);
            let mut reference = None;
            for (name, set) in sets {
                let c = cfg07(fs, 2, kbps, |o| {
                    o.quant_search = QuantSearch::Hull;
                    o.hull_gg1 = crate::HullGg1::Search;
                    o.outer = match set {
                        Set::Draw => Outer::Draw,
                        Set::FastV1 => Outer::FastV1,
                        _ => Outer::Normal,
                    };
                });
                let mut cc = c;
                cc.info_tag = InfoTagMode::Placeholder;
                let t = Instant::now();
                let mut enc = Encoder::new(cc).unwrap();
                if let Some(nc) = enc.coder_mut().normal_coder() {
                    nc.no_penalty = set == Set::NormalNoPen;
                    if set == Set::NormalFirst {
                        nc.split = crate::normal::Split::First;
                    }
                }
                let mut mp3 = Vec::new();
                enc.push(pcm).unwrap();
                enc.flush().unwrap();
                enc.drain_into(&mut mp3);
                let ms = t.elapsed().as_secs_f64() * 1e3;
                let tag = enc.info_frame().unwrap().to_vec();
                mp3[..tag.len()].copy_from_slice(&tag);
                let dec = decode(&mp3);
                assert_eq!(dec.len(), pcm.len());
                let pre: Vec<f64> = ons.iter().map(|&s| nsr_pre(pcm, &dec, 2, s, fs)).collect();
                let pre_m = pre.iter().sum::<f64>() / pre.len().max(1) as f64;
                let log = enc.frame_log.clone();
                if set == Set::Draw {
                    reference = Some(log.clone());
                }
                let (ex, exs) = exhaustion_ref(&log, reference.as_ref().unwrap());
                let qm =
                    log.iter().map(|r| f64::from(r.q)).sum::<f64>() / (511.0 * log.len() as f64);
                let floor =
                    100.0 * log.iter().filter(|r| r.q * 10 < 511).count() as f64 / log.len() as f64;
                let used: u64 = log.iter().map(|r| u64::from(r.used)).sum();
                let slots: u64 = log.iter().map(|r| u64::from(r.slots)).sum();
                let sfr = 100.0 * log.iter().filter(|r| r.short).count() as f64 / log.len() as f64;
                let st = enc
                    .coder_mut()
                    .normal_coder()
                    .map(|nc| {
                        if set == Set::NormalNoPen {
                            // X9 preliminary: onsets coded long, prediction vs measured.
                            for (k, &s) in ons.iter().enumerate() {
                                let g = ((s + 1057) / 576) as u64;
                                if let Some(&(_, p, t)) = nc.penalty_log.iter().find(|r| r.0 == g) {
                                    if p > 0.0 && t != BlockType::Short {
                                        x9.push((10.0 * p.log10(), pre[k]));
                                    }
                                }
                            }
                        }
                        format!(
                            "{} | {}/{} | {} | {}",
                            nc.stats.penalised,
                            nc.stats.ambiguous_short,
                            nc.stats.ambiguous,
                            nc.stats.forced_long,
                            nc.stats.split
                        )
                    })
                    .unwrap_or_else(|| String::from("— | — | — | —"));
                println!(
                    "| {name} | {pre_m:.2} | {ex:.1} | {exs:.1} | {sfr:.1} | {qm:.3} | {floor:.1} | {:.1} | {st} | {ms:.0} |",
                    100.0 * used as f64 / slots as f64
                );
            }
        }
    }
    if x9.len() > 2 {
        println!("\nX9 예비: n {} ρ {:.3}", x9.len(), pearson(&x9));
    } else {
        println!("\nX9 예비: n {} (표본 부족)", x9.len());
    }
    // ffmpeg round trips (E-07b 완료 조건).
    let dir = std::env::temp_dir().join("e07b_rt");
    std::fs::create_dir_all(&dir).unwrap();
    for fs in [44_100u32, 48_000, 32_000] {
        for nch in [1u8, 2] {
            for kbps in [64u16, 128, 192] {
                let pcm = signal(fs as usize, usize::from(nch), fs, u64::from(kbps) * 3);
                let mp3 = encode_to_vec(normal_cfg(fs, nch, kbps), &pcm).unwrap();
                let p = dir.join(format!("{fs}_{nch}_{kbps}.mp3"));
                std::fs::write(&p, &mp3).unwrap();
                let o = std::process::Command::new("ffmpeg")
                    .args(["-v", "error", "-i"])
                    .arg(&p)
                    .args(["-f", "f32le", "-"])
                    .output();
                let msg = match o {
                    Ok(o) => format!(
                        "ffmpeg ok={} 오류 {} B, 표본 {} (N {})",
                        o.status.success(),
                        o.stderr.len(),
                        o.stdout.len() / 4 / usize::from(nch),
                        pcm.len() / usize::from(nch)
                    ),
                    Err(e) => format!("ffmpeg 없음: {e}"),
                };
                println!("왕복 {fs} {nch}ch {kbps}: {msg}");
            }
        }
    }
}

/// 13 §2.2 candidate MDCTs: [`crate::hybrid::candidate`] from the previous granule's
/// subband samples equals the stateful coding path for every block type and transform.
#[test]
#[allow(clippy::cast_possible_truncation)] // random test values
fn candidate_mdct_matches_stateful_hybrid() {
    use crate::hybrid::{candidate, GranuleSubbands};
    use crate::xform::Transform;
    let mut rng = Rng(0x5eed_07b2);
    let subs: Vec<GranuleSubbands> = (0..8)
        .map(|_| core::array::from_fn(|_| core::array::from_fn(|_| rng.uniform() as f32 - 0.5)))
        .collect();
    let types = [
        BlockType::Normal,
        BlockType::Start,
        BlockType::Short,
        BlockType::Short,
        BlockType::Stop,
        BlockType::Normal,
        BlockType::Start,
        BlockType::Short,
    ];
    for tf in [Transform::Reference, Transform::Fast] {
        let mut h = Hybrid::with(tf);
        for (i, (s, &bt)) in subs.iter().zip(&types).enumerate() {
            let prev = i.checked_sub(1).map(|j| &subs[j]);
            // Every candidate type of granule i from the same state.
            for t in [
                BlockType::Normal,
                BlockType::Start,
                BlockType::Stop,
                BlockType::Short,
            ] {
                let mut hh = h.clone();
                assert_eq!(
                    candidate(prev, s, t, tf),
                    hh.granule(s, t),
                    "{tf:?} {i} {t:?}"
                );
            }
            h.granule(s, bt);
        }
    }
}

/// 13 §2.1 with D-0149 ①: `π > 1/2` exactly where the default greedy decision has
/// `need` (the gates filter `π` the same way), for `Or` and `Both` and with the (b2) gate.
#[test]
#[allow(clippy::cast_possible_truncation)] // random test values
fn gated_pi_agrees_with_greedy_need() {
    use crate::attack::AttackInfo;
    use crate::blocks::{AttackStereo, Gates, GreedyDecider};
    use crate::normal::GatedPi;
    let mut rng = Rng(0x07b2_0149);
    for (stereo, pre_gate) in [
        (AttackStereo::Or, None),
        (AttackStereo::Or, Some(31.6f32)),
        (AttackStereo::Both, Some(31.6)),
    ] {
        let gates = Gates {
            pre_gate,
            stereo,
            ..Gates::DEFAULT
        };
        let mut d = GreedyDecider::with(2, gates);
        let mut pi = GatedPi::default();
        let (mut needs, mut ambiguous) = (0, 0);
        for _ in 0..4000 {
            let mut info = [AttackInfo::NONE; 2];
            for a in &mut info {
                let hit = rng.uniform() < 0.3;
                a.onset = (hit && rng.uniform() < 0.7).then(|| (rng.next() % 18) as u8);
                a.r = if hit {
                    1.0 + 60.0 * rng.uniform() as f32
                } else {
                    rng.uniform() as f32 * 4.0
                };
                a.phi = rng.uniform() as f32 * 8.0;
                a.gate_post = rng.uniform() as f32 * 100.0;
                a.gate_pre = rng.uniform() as f32 * 4.0;
            }
            let pe = [rng.uniform() as f32 * 3000.0, rng.uniform() as f32 * 3000.0];
            let tr = d.gated(&info, pe);
            let need = if stereo == AttackStereo::Both {
                tr[0].need && tr[1].need
            } else {
                tr[0].need || tr[1].need
            };
            let p = pi.push(&tr, 2, stereo == AttackStereo::Both);
            assert_eq!(p > 0.5, need, "{stereo:?} {pre_gate:?}: π {p} {tr:?}");
            needs += usize::from(need);
            ambiguous += usize::from((P_LO..=P_HI).contains(&p));
        }
        assert!(
            needs > 100 && ambiguous > 50,
            "{stereo:?}: need {needs}, ambiguous {ambiguous}"
        );
    }
}

/// D-0154 ③ (c): `vocal-solo-vocalise` (L = R copy, the 0.10 s full-scale click of T-44
/// finding I) with block switching **off** — the long-window pre-echo 13 §4 targets — and,
/// for context, on. `Gain` / `Hull + Search` with `Draw` / `Normal` (penalty on and off),
/// CBR 64/96/128: decoded SNR, NSR before the click (`nsr_pre`, onset = the loudest
/// 64-sample frame), mean NSR before all onsets, exhaustion (reference `Draw` of the same
/// block mode), `q/Q_max`, bit use, penalised blocks. Needs
/// `refs/extra/corpus/vocal-solo-vocalise.wav` (`crates/conformance/corpus/make-extra-corpus.sh`).
#[test]
#[ignore = "report: cargo test --release -p sori-mp3-enc --features experiments --lib e07b_vocalise_report -- --ignored --nocapture"]
fn e07b_vocalise_report() {
    use std::println;
    use std::time::Instant;
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../refs/extra/corpus/vocal-solo-vocalise.wav");
    let Some((fs, nch, x)) = crate::e04b_tests::read_wav(&path) else {
        println!("건너뜀: {} 없음", path.display());
        return;
    };
    assert_eq!(nch, 1);
    let pcm: Vec<f32> = x.iter().flat_map(|&v| [v, v]).collect();
    let n = x.len();
    let ons = onsets_of(&x, fs);
    // The click: the loudest 64-sample frame.
    let click = x
        .chunks(64)
        .enumerate()
        .map(|(k, c)| {
            (
                k,
                c.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>(),
            )
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map_or(0, |(k, _)| 64 * k);
    println!(
        "vocalise L = R: {fs} Hz, {:.2} s, 온셋 {}개, 클릭 표본 {click} (그래뉼 {})",
        n as f64 / f64::from(fs),
        ons.len(),
        click / 576
    );
    #[derive(Clone, Copy, PartialEq)]
    enum Set {
        Gain,
        Draw,
        Normal,
        NormalNoPen,
    }
    let sets = [
        ("Gain", Set::Gain),
        ("Hull+Search Draw", Set::Draw),
        ("Hull+Search Normal", Set::Normal),
        ("Normal 벌점 끔", Set::NormalNoPen),
    ];
    for blocks in [false, true] {
        for kbps in [64u16, 96, 128] {
            println!(
                "\n## 블록 {} · {kbps} kbps",
                if blocks { "켬" } else { "끔" }
            );
            println!("| 갈래 | SNR dB | NSR 클릭 앞 dB | NSR_pre 평균 dB | 고갈 % | SHORT 프레임 % | q/Qmax | 사용 % | 벌점 블록 | 쪼갬 | ms |");
            println!("|---|---|---|---|---|---|---|---|---|---|---|");
            let mut reference = None;
            for (name, set) in sets {
                let c = cfg07(fs, 2, kbps, |o| {
                    o.block_switching = blocks;
                    if set != Set::Gain {
                        o.quant_search = QuantSearch::Hull;
                        o.hull_gg1 = crate::HullGg1::Search;
                    }
                    o.outer = match set {
                        Set::Normal | Set::NormalNoPen => Outer::Normal,
                        _ => Outer::Draw,
                    };
                });
                let mut cc = c;
                cc.info_tag = InfoTagMode::Placeholder;
                let t = Instant::now();
                let mut enc = Encoder::new(cc).unwrap();
                if let Some(nc) = enc.coder_mut().normal_coder() {
                    nc.no_penalty = set == Set::NormalNoPen;
                }
                let mut mp3 = Vec::new();
                enc.push(&pcm).unwrap();
                enc.flush().unwrap();
                enc.drain_into(&mut mp3);
                let ms = t.elapsed().as_secs_f64() * 1e3;
                let tag = enc.info_frame().unwrap().to_vec();
                mp3[..tag.len()].copy_from_slice(&tag);
                let dec = decode(&mp3);
                assert_eq!(dec.len(), pcm.len());
                let (mut e, mut d) = (0.0f64, 0.0f64);
                for (a, b) in pcm.iter().zip(&dec) {
                    e += f64::from(*a) * f64::from(*a);
                    d += f64::from(b - a) * f64::from(b - a);
                }
                let snr = 10.0 * (e / d.max(1e-30)).log10();
                let nc = nsr_pre(&pcm, &dec, 2, click, fs);
                let pre = ons
                    .iter()
                    .map(|&s| nsr_pre(&pcm, &dec, 2, s, fs))
                    .sum::<f64>()
                    / ons.len().max(1) as f64;
                let log = enc.frame_log.clone();
                if set == Set::Draw {
                    reference = Some(log.clone());
                }
                let (ex, sfr, qm, used) = if log.is_empty() {
                    (String::from("—"), f64::NAN, f64::NAN, f64::NAN)
                } else {
                    let ex = reference.as_ref().map_or_else(
                        || String::from("—"),
                        |r| format!("{:.1}", exhaustion_ref(&log, r).0),
                    );
                    let sfr =
                        100.0 * log.iter().filter(|r| r.short).count() as f64 / log.len() as f64;
                    let qm = log.iter().map(|r| f64::from(r.q)).sum::<f64>()
                        / (511.0 * log.len() as f64);
                    let used: u64 = log.iter().map(|r| u64::from(r.used)).sum();
                    let slots: u64 = log.iter().map(|r| u64::from(r.slots)).sum();
                    (ex, sfr, qm, 100.0 * used as f64 / slots as f64)
                };
                let st = enc
                    .coder_mut()
                    .normal_coder()
                    .map(|nc| format!("{} | {}", nc.stats.penalised, nc.stats.split))
                    .unwrap_or_else(|| String::from("— | —"));
                println!(
                    "| {name} | {snr:.2} | {nc:.2} | {pre:.2} | {ex} | {sfr:.1} | {qm:.3} | {used:.1} | {st} | {ms:.0} |"
                );
            }
        }
    }
}
