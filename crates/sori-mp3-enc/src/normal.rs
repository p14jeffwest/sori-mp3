//! Pieces of the normal outer layer (design 13 §4–§5, task E-07b): the pre-echo penalty
//! (`F_t` tables, position `m`, threshold `θ_b`, penalised hulls) and the window planner
//! (block types by cost, window `λ` with the prefix-feasibility recursion, window-end target
//! `q_end`). Pure functions on plain inputs; the encoder wiring is separate.
//!
//! Everything here is an experiment branch (D-0138 ①): only reached when
//! `crate::EXPERIMENTS` is on.
//!
//! No PE (D-0030, 09 §7 ①⑤): the planner reads hull points and slot counts only; the PE
//! reaches `π_b` through the attack score `z` alone (13 §1.3, 11 §2.4).

#![allow(clippy::excessive_precision, clippy::unreadable_literal)]

use alloc::vec::Vec;

use sori_mp3_core::tables::{SFB_LONG, SFB_SHORT, SFB_TABLES};
use sori_mp3_core::BlockType;

use crate::attack::{AttackInfo, J_PM};
use crate::blocks::{AttackStereo, Gates, GreedyDecider, Trace};
use crate::hull::{lower_hull, Point, MAX_PTS, ZERO_E};

// ------------------------------------------------------------------ §4.2 F_t tables

/// `F_NORM[m] = τ − sin(2πτ)/(2π)`, `τ = m/36` (D-0042 ③ closed form; f64 → f32 once).
pub const F_NORM: [f32; 37] = [
    0.0,
    0.00014081194,
    0.0011213591,
    0.003755862,
    0.008808286,
    0.01696913,
    0.028834444,
    0.044887718,
    0.0654852,
    0.090845056,
    0.121040754,
    0.15599883,
    0.1955011,
    0.23919135,
    0.28658608,
    0.33708918,
    0.39001024,
    0.44458526,
    0.5,
    0.55541474,
    0.60998976,
    0.6629108,
    0.71341395,
    0.76080865,
    0.8044989,
    0.8440012,
    0.87895924,
    0.90915495,
    0.9345148,
    0.9551123,
    0.97116554,
    0.98303086,
    0.9911917,
    0.99624413,
    0.99887866,
    0.9998592,
    1.0,
];
/// Discrete `Σ_{i<m} w(i)² / Σ w²` of the START window (08 §3.2; `verify_outer_layer.py` 1).
pub const F_START: [f32; 37] = [
    0.0,
    0.00010570283,
    0.0010522077,
    0.0036547692,
    0.008678324,
    0.016814247,
    0.028659346,
    0.044697728,
    0.065286085,
    0.09064287,
    0.120841645,
    0.15580884,
    0.19532602,
    0.23903647,
    0.2864561,
    0.3369881,
    0.3899411,
    0.44455016,
    0.5,
    0.5555556,
    0.6111111,
    0.6666667,
    0.7222222,
    0.7777778,
    0.8333333,
    0.8879424,
    0.93536204,
    0.9703292,
    0.99091756,
    0.9990535,
    1.0,
    1.0,
    1.0,
    1.0,
    1.0,
    1.0,
    1.0,
];
/// Discrete cumulative energy of the STOP window (as [`F_START`]).
pub const F_STOP: [f32; 37] = [
    0.0,
    0.0,
    0.0,
    0.0,
    0.0,
    0.0,
    0.0,
    0.0009465048,
    0.009082427,
    0.029670788,
    0.06463798,
    0.11205762,
    0.16666667,
    0.22222222,
    0.2777778,
    0.33333334,
    0.3888889,
    0.44444445,
    0.5,
    0.55544984,
    0.6100589,
    0.6630119,
    0.7135439,
    0.76096356,
    0.80467397,
    0.84419113,
    0.8791584,
    0.90935713,
    0.9347139,
    0.9553023,
    0.97134066,
    0.98318577,
    0.9913217,
    0.9963452,
    0.9989478,
    0.9998943,
    1.0,
];
/// `σ₂(z) = 1/(1 + 2^(−z))` at `z = −16 + i/16`, `i = 0..=512` (11 §2.5).
pub const SIGMA2: [f32; 513] = [
    1.5258556e-05,
    1.59341e-05,
    1.6639551e-05,
    1.7376233e-05,
    1.814553e-05,
    1.8948887e-05,
    1.9787809e-05,
    2.0663872e-05,
    2.157872e-05,
    2.253407e-05,
    2.3531717e-05,
    2.4573528e-05,
    2.5661464e-05,
    2.6797563e-05,
    2.7983959e-05,
    2.922288e-05,
    3.0516647e-05,
    3.186769e-05,
    3.3278546e-05,
    3.475186e-05,
    3.6290403e-05,
    3.7897058e-05,
    3.9574836e-05,
    4.132689e-05,
    4.315651e-05,
    4.5067125e-05,
    4.7062324e-05,
    4.914585e-05,
    5.132161e-05,
    5.359369e-05,
    5.5966353e-05,
    5.844405e-05,
    6.103143e-05,
    6.373335e-05,
    6.655488e-05,
    6.9501315e-05,
    7.257817e-05,
    7.579124e-05,
    7.914654e-05,
    8.265037e-05,
    8.6309294e-05,
    9.013019e-05,
    9.4120216e-05,
    9.8286866e-05,
    0.000102637954,
    0.00010718164,
    0.00011192644,
    0.00011688127,
    0.00012205541,
    0.00012745858,
    0.0001331009,
    0.00013899297,
    0.00014514581,
    0.00015157099,
    0.00015828056,
    0.00016528707,
    0.0001726037,
    0.00018024414,
    0.00018822272,
    0.00019655442,
    0.00020525484,
    0.0002143403,
    0.00022382782,
    0.00023373522,
    0.00024408103,
    0.00025488468,
    0.00026616637,
    0.00027794729,
    0.0002902495,
    0.00030309605,
    0.000316511,
    0.0003305195,
    0.00034514783,
    0.00036042332,
    0.0003763746,
    0.00039303157,
    0.00041042545,
    0.00042858874,
    0.00044755547,
    0.00046736118,
    0.00048804295,
    0.00050963945,
    0.0005321911,
    0.00055574015,
    0.00058033055,
    0.0006060084,
    0.0006328217,
    0.00066082063,
    0.00069005747,
    0.0007205869,
    0.000752466,
    0.00078575435,
    0.0008205141,
    0.00085681025,
    0.00089471054,
    0.00093428575,
    0.00097560976,
    0.0010187597,
    0.001063816,
    0.0011108629,
    0.001159988,
    0.0012112828,
    0.001264843,
    0.0013207685,
    0.0013791632,
    0.001440136,
    0.0015038004,
    0.0015702748,
    0.0016396828,
    0.0017121535,
    0.0017878215,
    0.0018668274,
    0.0019493178,
    0.0020354458,
    0.002125371,
    0.0022192604,
    0.002317288,
    0.0024196347,
    0.0025264905,
    0.0026380527,
    0.0027545274,
    0.0028761302,
    0.0030030848,
    0.0031356257,
    0.0032739975,
    0.0034184542,
    0.0035692619,
    0.0037266975,
    0.0038910506,
    0.0040626223,
    0.004241727,
    0.0044286926,
    0.004623861,
    0.0048275883,
    0.0050402465,
    0.005262223,
    0.0054939217,
    0.0057357633,
    0.0059881867,
    0.006251649,
    0.0065266266,
    0.006813616,
    0.007113135,
    0.0074257217,
    0.007751938,
    0.008092368,
    0.008447621,
    0.008818331,
    0.009205159,
    0.009608789,
    0.01002994,
    0.010469355,
    0.010927808,
    0.011406104,
    0.011905083,
    0.012425617,
    0.012968612,
    0.01353501,
    0.014125791,
    0.014741974,
    0.015384615,
    0.016054815,
    0.016753715,
    0.017482497,
    0.018242393,
    0.019034678,
    0.01986068,
    0.020721765,
    0.021619363,
    0.022554943,
    0.02353004,
    0.024546232,
    0.02560516,
    0.02670852,
    0.027858065,
    0.02905561,
    0.030303031,
    0.03160226,
    0.032955304,
    0.03436422,
    0.03583114,
    0.037358254,
    0.038947828,
    0.04060218,
    0.042323712,
    0.04411488,
    0.04597821,
    0.0479163,
    0.04993181,
    0.052027464,
    0.054206055,
    0.05647044,
    0.05882353,
    0.061268307,
    0.0638078,
    0.066445105,
    0.06918336,
    0.07202575,
    0.07497552,
    0.078035936,
    0.0812103,
    0.08450197,
    0.08791428,
    0.091450624,
    0.09511439,
    0.098908946,
    0.10283768,
    0.10690396,
    0.11111111,
    0.11546242,
    0.11996115,
    0.12461046,
    0.12941346,
    0.13437317,
    0.13949251,
    0.14477427,
    0.15022111,
    0.15583552,
    0.16161987,
    0.1675763,
    0.17370676,
    0.180013,
    0.1864965,
    0.1931585,
    0.2,
    0.20702162,
    0.21422377,
    0.22160643,
    0.22916932,
    0.23691177,
    0.24483271,
    0.2529307,
    0.26120389,
    0.26964998,
    0.27826637,
    0.28704983,
    0.29599684,
    0.30510342,
    0.31436503,
    0.32377678,
    0.33333334,
    0.34302887,
    0.35285714,
    0.3628115,
    0.37288487,
    0.38306978,
    0.3933584,
    0.40374252,
    0.41421357,
    0.42476273,
    0.43538088,
    0.44605863,
    0.4567864,
    0.4675544,
    0.4783527,
    0.48917127,
    0.5,
    0.51082873,
    0.52164733,
    0.5324456,
    0.5432136,
    0.55394137,
    0.5646191,
    0.5752373,
    0.58578646,
    0.5962575,
    0.6066416,
    0.6169302,
    0.62711513,
    0.6371885,
    0.6471428,
    0.65697116,
    0.6666667,
    0.6762232,
    0.685635,
    0.6948966,
    0.70400316,
    0.71295017,
    0.7217336,
    0.73035,
    0.7387961,
    0.7470693,
    0.7551673,
    0.7630882,
    0.7708307,
    0.77839357,
    0.78577626,
    0.79297835,
    0.8,
    0.8068415,
    0.8135035,
    0.819987,
    0.82629323,
    0.8324237,
    0.83838016,
    0.8441645,
    0.8497789,
    0.85522574,
    0.8605075,
    0.8656268,
    0.8705865,
    0.8753895,
    0.88003886,
    0.8845376,
    0.8888889,
    0.893096,
    0.8971623,
    0.90109104,
    0.9048856,
    0.90854937,
    0.9120857,
    0.915498,
    0.9187897,
    0.92196405,
    0.92502445,
    0.9279742,
    0.93081665,
    0.9335549,
    0.9361922,
    0.9387317,
    0.9411765,
    0.94352955,
    0.9457939,
    0.94797254,
    0.9500682,
    0.9520837,
    0.9540218,
    0.9558851,
    0.9576763,
    0.9593978,
    0.9610522,
    0.9626417,
    0.96416885,
    0.9656358,
    0.9670447,
    0.96839774,
    0.969697,
    0.9709444,
    0.9721419,
    0.97329146,
    0.97439486,
    0.9754538,
    0.97646993,
    0.97744507,
    0.9783806,
    0.9792782,
    0.9801393,
    0.9809653,
    0.9817576,
    0.9825175,
    0.98324627,
    0.9839452,
    0.9846154,
    0.98525804,
    0.98587424,
    0.986465,
    0.9870314,
    0.9875744,
    0.9880949,
    0.9885939,
    0.9890722,
    0.9895306,
    0.9899701,
    0.9903912,
    0.99079484,
    0.9911817,
    0.99155235,
    0.99190766,
    0.99224806,
    0.9925743,
    0.99288684,
    0.99318635,
    0.99347335,
    0.99374837,
    0.9940118,
    0.99426425,
    0.99450606,
    0.9947378,
    0.9949598,
    0.99517244,
    0.9953761,
    0.9955713,
    0.9957583,
    0.9959374,
    0.99610895,
    0.9962733,
    0.99643075,
    0.99658155,
    0.996726,
    0.9968644,
    0.99699694,
    0.9971239,
    0.9972455,
    0.99736196,
    0.99747354,
    0.99758035,
    0.9976827,
    0.99778074,
    0.9978746,
    0.99796456,
    0.9980507,
    0.9981332,
    0.99821216,
    0.99828786,
    0.99836034,
    0.9984297,
    0.9984962,
    0.9985599,
    0.9986208,
    0.9986792,
    0.99873513,
    0.9987887,
    0.99884003,
    0.99888915,
    0.9989362,
    0.99898124,
    0.9990244,
    0.9990657,
    0.9991053,
    0.9991432,
    0.9991795,
    0.99921423,
    0.99924755,
    0.99927944,
    0.99930996,
    0.99933916,
    0.9993672,
    0.999394,
    0.9994197,
    0.99944425,
    0.9994678,
    0.9994904,
    0.99951196,
    0.99953264,
    0.9995524,
    0.9995714,
    0.99958956,
    0.99960697,
    0.9996236,
    0.9996396,
    0.9996548,
    0.9996695,
    0.9996835,
    0.9996969,
    0.9997097,
    0.99972206,
    0.9997338,
    0.99974513,
    0.9997559,
    0.9997663,
    0.9997762,
    0.99978566,
    0.9997947,
    0.9998034,
    0.99981177,
    0.99981976,
    0.9998274,
    0.9998347,
    0.9998417,
    0.9998484,
    0.99985486,
    0.999861,
    0.9998669,
    0.99987257,
    0.9998779,
    0.9998831,
    0.99988806,
    0.99989283,
    0.99989736,
    0.9999017,
    0.9999059,
    0.9999099,
    0.9999137,
    0.9999173,
    0.99992085,
    0.9999242,
    0.9999274,
    0.9999305,
    0.9999334,
    0.9999363,
    0.99993896,
    0.9999415,
    0.99994403,
    0.9999464,
    0.9999487,
    0.9999508,
    0.9999529,
    0.99995494,
    0.99995685,
    0.9999587,
    0.9999604,
    0.9999621,
    0.9999637,
    0.99996525,
    0.99996674,
    0.9999681,
    0.9999695,
    0.9999708,
    0.99997205,
    0.9999732,
    0.9999743,
    0.99997544,
    0.99997646,
    0.99997747,
    0.9999784,
    0.9999793,
    0.9999802,
    0.99998105,
    0.9999819,
    0.9999826,
    0.9999834,
    0.9999841,
    0.99998474,
];

/// `F_t` of a long-family block type (13 §4.2); SHORT has no penalty (13 §4.3).
pub fn f_table(bt: BlockType) -> Option<&'static [f32; 37]> {
    match bt {
        BlockType::Normal => Some(&F_NORM),
        BlockType::Start => Some(&F_START),
        BlockType::Stop => Some(&F_STOP),
        BlockType::Short => None,
    }
}

// ------------------------------------------------------------------ §2.1 π_b

/// `σ₂(z)` by linear interpolation in [`SIGMA2`], `z` clipped to `[−16, 16]` (11 §2.5).
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)] // 0 ≤ pos ≤ 512
pub fn sigma2(z: f32) -> f32 {
    let pos = (z.clamp(-16.0, 16.0) + 16.0) * 16.0;
    let i = (pos as usize).min(511);
    let t = pos - i as f32;
    SIGMA2[i] + t * (SIGMA2[i + 1] - SIGMA2[i])
}

/// `π_b = max(p_b, [j*_{b−1} ≥ J_PM]·p_{b−1})` (13 §2.1): `p` = this block's `p_short`
/// (the larger of the channels), `prev` = the previous block's `(p, j*)` where an attack
/// without an onset counts as `j* = J_PM` (`None` = no previous block).
pub fn pi_of(p: f32, prev: Option<(f32, u8)>) -> f32 {
    match prev {
        Some((pp, j)) if j >= J_PM => p.max(pp),
        _ => p,
    }
}

/// `π_b` with the default block decision's filters first (13 §2.1 as corrected by S-31,
/// D-0149 ①): per channel, `p = σ₂(z)` only when the gated `att` holds ((b5)·(b2) — a
/// filtered attack has `p = 0`), and the previous-block term uses the previous gated `att`
/// and its `j*` (an attack without an onset counts as `J_PM`, 11 §3 `on_j`). The channels
/// combine by the largest (`AttackStereo::Or`) or the smallest (`Both`, (b4)); (b3) is not
/// used. Each channel's `π` is formed before the combination — the same order as 11 §3,
/// where `need` is per channel and then combined.
#[derive(Debug, Clone, Default)]
pub struct GatedPi {
    /// Per channel: the previous block's gated `(p, j*)`, if it was an attack.
    prev: [Option<(f32, u8)>; 2],
}

impl GatedPi {
    /// `π_b` of one granule from the decider's gated traces
    /// ([`crate::blocks::GreedyDecider::gated`]); `channels` 1 or 2.
    pub fn push(&mut self, tr: &[Trace; 2], channels: usize, both: bool) -> f32 {
        let mut out: Option<f32> = None;
        for (ch, t) in tr.iter().enumerate().take(channels) {
            let p = if t.att { sigma2(t.z) } else { 0.0 };
            let pi = pi_of(p, self.prev[ch]);
            self.prev[ch] = t.att.then(|| (p, t.info.onset.unwrap_or(J_PM)));
            out = Some(match out {
                None => pi,
                Some(o) if both => o.min(pi),
                Some(o) => o.max(pi),
            });
        }
        out.unwrap_or(0.0)
    }
}

/// Pruning thresholds `p_lo`, `p_hi` (13 §2.2).
pub const P_LO: f32 = 0.1;
/// See [`P_LO`].
pub const P_HI: f32 = 0.9;

// ------------------------------------------------------------------ §4.3 position m

/// Penalty positions (13 §4.3) of a block: `m` (slot of the onset inside the 36-slot block
/// window) from the block's own onset `own` (`m = 18 + j*`) and from the previous block's
/// onset `prev` (`m = j*`, only when `j* ≥ J_PM`). Both may apply; see [`penalty_beta`].
pub fn penalty_m(own: Option<u8>, prev: Option<u8>) -> [Option<u8>; 2] {
    [own.map(|j| 18 + j), prev.filter(|&j| j >= J_PM)]
}

/// `w_pre` (13 §4.1, initial value 1 — X9 tunes it).
pub const W_PRE: f32 = 1.0;
/// `c_sl` (13 §4.4): long-line energy over short-line energy for stationary white noise.
pub const C_SL: f32 = 1.0 / 3.0;
/// Floor of `θ_b` relative to `E_b` (13 §4.4 6).
pub const THETA_FLOOR: f32 = 1e-9;

/// `β_b = w_pre·M_b·F_t[m]/(τ·θ_b)`, `τ = m/36` (13 §4.5): the factor `D' = D·(1 + β)`
/// of a long-family block's coded hull points. Several positions (own onset, previous
/// block's onset): the larger `β` (no double counting). 0 without a position or with
/// `θ_b ≤ 0` (a band without energy).
pub fn penalty_beta(f: &[f32; 37], ms: [Option<u8>; 2], mask_b: f32, theta_b: f32) -> f32 {
    if theta_b <= 0.0 {
        return 0.0;
    }
    let mut beta = 0.0f32;
    for m in ms.iter().flatten() {
        let m = usize::from(*m).min(36);
        if m == 0 {
            continue;
        }
        #[allow(clippy::cast_precision_loss)] // m ≤ 36
        let tau = m as f32 / 36.0;
        beta = beta.max(W_PRE * mask_b * f[m] / (tau * theta_b));
    }
    beta
}

// ------------------------------------------------------------------ §4.4 θ_b

/// Short sfb range `[lo, hi]` overlapping each long sfb `b` (13 §4.4 3): long lines
/// `[l0, l1)` against short lines `[l0/3, l1/3)` — short sfb `s` overlaps when
/// `3·s0 < l1 ∧ 3·s1 > l0`. Compile-time from the ISO tables.
pub const OVERLAP: [[(u8, u8); 22]; SFB_TABLES] = overlap_all();

#[allow(clippy::cast_possible_truncation)] // s < 13
const fn overlap_all() -> [[(u8, u8); 22]; SFB_TABLES] {
    let mut out = [[(0u8, 0u8); 22]; SFB_TABLES];
    let mut row = 0;
    while row < SFB_TABLES {
        let mut b = 0;
        while b < 22 {
            let (l0, l1) = (SFB_LONG[row][b] as u32, SFB_LONG[row][b + 1] as u32);
            let (mut lo, mut hi, mut found) = (0u8, 0u8, false);
            let mut s = 0;
            while s < 13 {
                let (s0, s1) = (SFB_SHORT[row][s] as u32, SFB_SHORT[row][s + 1] as u32);
                if 3 * s0 < l1 && 3 * s1 > l0 {
                    if !found {
                        lo = s as u8;
                        found = true;
                    }
                    hi = s as u8;
                }
                s += 1;
            }
            out[row][b] = (lo, hi);
            b += 1;
        }
        row += 1;
    }
    out
}

/// Short band energies `E^s_{k,s}` (window `k`, short sfb `s = 0..=12`) of a SHORT granule
/// in subband order (`xr[18·sb + 6·k + j]`, [`crate::hybrid::Hybrid::granule`]).
pub fn short_energies(xr: &[f32; 576], row: usize) -> [[f32; 13]; 3] {
    let mut e = [[0.0f32; 13]; 3];
    for (k, ek) in e.iter_mut().enumerate() {
        for (s, es) in ek.iter_mut().enumerate() {
            let (a, b) = (
                usize::from(SFB_SHORT[row][s]),
                usize::from(SFB_SHORT[row][s + 1]),
            );
            for i in a..b {
                let v = xr[18 * (i / 6) + 6 * k + i % 6];
                *es += v * v;
            }
        }
    }
    e
}

/// `θ_b` of 13 §4.4 for one channel: the onset granule's short energies `e_s` and short
/// ratios `ratio_s` (06 §3 j·l; index 12 = 11), onset slot `j` (`0..18`), long band
/// energies `e_long` (for the floor), sfb row `row`:
/// `θ_b = W_b·c_sl·min_{k: 6k ≤ j} min_{s ∩ b} M^s_{k,s}/W^s_s`, `M^s = ratio·E^s`,
/// at least `10⁻⁹·E_b`.
#[allow(clippy::cast_precision_loss)] // line counts ≤ 576
pub fn theta(
    e_s: &[[f32; 13]; 3],
    ratio_s: &[[f32; 13]; 3],
    j: u8,
    row: usize,
    e_long: &[f32; 22],
) -> [f32; 22] {
    let mut th = [0.0f32; 22];
    let kmax = (usize::from(j) / 6).min(2);
    for (b, t) in th.iter_mut().enumerate() {
        let (lo, hi) = OVERLAP[row][b];
        let w_b = f32::from(SFB_LONG[row][b + 1] - SFB_LONG[row][b]);
        let mut least = f32::INFINITY;
        for k in 0..=kmax {
            for s in usize::from(lo)..=usize::from(hi) {
                let w_s = f32::from(SFB_SHORT[row][s + 1] - SFB_SHORT[row][s]);
                least = least.min(ratio_s[k][s] * e_s[k][s] / w_s);
            }
        }
        let v = if least.is_finite() {
            w_b * C_SL * least
        } else {
            0.0
        };
        *t = v.max(THETA_FLOOR * e_long[b]);
    }
    th
}

// ------------------------------------------------------------------ §4.5 penalised hull

/// Re-build a band's hull with the penalty `D' = D·(1 + β)` on every coded point (13 §4.5):
/// the band-zero point (`e = ZERO_E`) keeps its `D`; then the 09 §6.2 lower hull.
pub fn penalize(pts: &[Point], beta: f32) -> ([Point; MAX_PTS], usize) {
    let mut p = [Point {
        r: 0,
        d: 0.0,
        e: ZERO_E,
    }; MAX_PTS];
    let n = pts.len().min(MAX_PTS);
    for (o, i) in p.iter_mut().zip(&pts[..n]) {
        *o = if i.e == ZERO_E {
            *i
        } else {
            Point {
                d: i.d * (1.0 + beta),
                ..*i
            }
        };
    }
    lower_hull(&p[..n])
}

// ------------------------------------------------------------------ §5.1 block types

/// A candidate of 13 §5.1's comparison: SHORT, or the long-family type the state machine
/// would give (`Normal` or `Stop`; START is approximated by `Normal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cand {
    /// SHORT.
    Short,
    /// A long-family block of this type (its penalty table).
    Long(BlockType),
}

/// Result of [`decide_types`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Types {
    /// Block type per granule of the window.
    pub types: Vec<BlockType>,
    /// Blocks forced long because the rewrite would touch a block before the window.
    pub forced_long: u32,
}

/// 13 §5.1 `decide_types`: block by block, `need` from `π` (above `p_hi` short, below
/// `p_lo` long, else `cost(i, Short) < cost(i, Long(t_long))` — ties long), then the 11
/// §4.1 transition with the rewrite of the previous block. `before` is the last block
/// before the window (`None` = stream start, which counts as START); it cannot be
/// rewritten, so a block whose `need` would rewrite it goes long (`forced_long`).
pub fn decide_types(
    before: Option<BlockType>,
    pi: &[f32],
    mut cost: impl FnMut(usize, Cand) -> f64,
) -> Types {
    let mut t: Vec<BlockType> = Vec::with_capacity(pi.len());
    let mut forced = 0u32;
    for (i, &p) in pi.iter().enumerate() {
        let prev = if i == 0 { before } else { Some(t[i - 1]) };
        let mut need = if p > P_HI {
            true
        } else if p < P_LO {
            false
        } else {
            let t_long = if prev == Some(BlockType::Short) {
                BlockType::Stop
            } else {
                BlockType::Normal
            };
            cost(i, Cand::Short) < cost(i, Cand::Long(t_long))
        };
        // 11 §4.1: NORM → START and STOP → SHORT rewrite the previous block.
        let rewrite = need && matches!(prev, Some(BlockType::Normal | BlockType::Stop));
        if rewrite && i == 0 {
            need = false;
            forced += 1;
        }
        let cur = match (prev, need) {
            (Some(BlockType::Normal), true) => {
                t[i - 1] = BlockType::Start;
                BlockType::Short
            }
            (Some(BlockType::Stop), true) => {
                t[i - 1] = BlockType::Short;
                BlockType::Short
            }
            (_, true) => BlockType::Short,
            (Some(BlockType::Short | BlockType::Start), false) => BlockType::Stop,
            (_, false) => BlockType::Normal,
        };
        t.push(cur);
    }
    Types {
        types: t,
        forced_long: forced,
    }
}

// ------------------------------------------------------------------ §5.2 plan

/// One frame of a planning window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanFrame {
    /// `S_f`, bytes.
    pub slots: u32,
    /// Bits at the cheapest allowed points (every edge dropped): part 2 estimates and the
    /// TNMR-capped hull floors (13 §2.3).
    pub floor: u32,
}

/// One hull edge of a frame curve: taking it adds `bits` and saves `μ·bits` of distortion.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlanEdge {
    /// `μ` (distortion per bit).
    pub mu: f64,
    /// `ΔR`, bits.
    pub bits: u32,
    /// Frame index inside the window.
    pub frame: u16,
    /// Tie-break key `(g, c, b, j)` packed by the caller (13 §2.3 order).
    pub key: u32,
}

/// Sort `edges` into filling order: most valuable first (`μ` descending), ties by `key`
/// ascending (13 §2.3 / 09 §6.3 deterministic order).
pub fn sort_edges(edges: &mut [PlanEdge]) {
    edges.sort_by(|a, b| b.mu.total_cmp(&a.mu).then(a.key.cmp(&b.key)));
}

/// Where [`plan`] splits a window whose reservoir path leaves `[0, Q_max]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Split {
    /// The frame where the path is furthest outside (13 §5.2, ties: earliest).
    MostViolated,
    /// The first frame outside (R-05 §5.4 as written; X10 side comparison).
    #[cfg(test)]
    First,
}

/// Output of [`plan`].
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// Planned main data bits per frame (`T_f` = `⌈bits/8⌉` bytes).
    pub bits: Vec<u32>,
    /// `λ_w` of each frame's segment: `μ` of the last edge filled there (`None`: none).
    pub lambda: Vec<Option<f64>>,
}

/// Reservoir bounds of [`plan`]: `Q_max`, the byte-rounding margin per frame (13 §3: 7
/// bits) and the split rule.
#[derive(Debug, Clone, Copy)]
pub struct PlanRule {
    /// `Q_max`, bytes.
    pub q_max: u32,
    /// Bits taken off the window target per frame.
    pub margin: u32,
    /// Split rule.
    pub split: Split,
}

/// 13 §5.2 `plan`: common slope over the window (`edges` sorted by [`sort_edges`]), the
/// reservoir path checked frame by frame (the last frame excluded) and, when it leaves
/// `[0, Q_max]`, the window split at the chosen frame and both sides solved with that bound
/// as the meeting level. Byte counts are `⌈bits/8⌉`.
pub fn plan(
    frames: &[PlanFrame],
    edges: &[PlanEdge],
    q_start: u32,
    q_target: u32,
    rule: PlanRule,
) -> Plan {
    let n = frames.len();
    let mut out = Plan {
        bits: alloc::vec![0; n],
        lambda: alloc::vec![None; n],
    };
    if n > 0 {
        plan_range(
            frames,
            edges,
            0,
            n,
            i64::from(q_start),
            i64::from(q_target),
            rule,
            &mut out,
        );
    }
    out
}

#[allow(clippy::too_many_arguments, clippy::needless_range_loop)] // f indexes frames and out
fn plan_range(
    frames: &[PlanFrame],
    edges: &[PlanEdge],
    a: usize,
    b: usize,
    q_start: i64,
    q_target: i64,
    rule: PlanRule,
    out: &mut Plan,
) {
    let len = b - a;
    let slots: i64 = frames[a..b].iter().map(|f| i64::from(f.slots)).sum();
    #[allow(clippy::cast_possible_wrap)] // ≤ 8 frames
    let target = (8 * (slots + q_start - q_target) - i64::from(rule.margin) * len as i64).max(0);
    // 1. Common slope: every frame at its floor, then the most valuable edges while the
    //    total stays ≤ target (stop at the first that does not fit: one slope).
    let mut total: i64 = 0;
    for f in a..b {
        out.bits[f] = frames[f].floor;
        out.lambda[f] = None;
        total += i64::from(frames[f].floor);
    }
    let mut last = None;
    if total <= target {
        for e in edges {
            let f = usize::from(e.frame);
            if f < a || f >= b {
                continue;
            }
            if total + i64::from(e.bits) > target {
                break;
            }
            out.bits[f] += e.bits;
            total += i64::from(e.bits);
            last = Some(e.mu);
        }
    }
    for f in a..b {
        out.lambda[f] = last;
    }
    // 2. Reservoir path (the window's last frame excluded).
    let q_max = i64::from(rule.q_max);
    let mut q = q_start;
    let mut worst = 0i64;
    let mut at = None;
    for f in a..b - 1 {
        q += i64::from(frames[f].slots) - i64::from(out.bits[f].div_ceil(8));
        let v = if q < 0 {
            -q
        } else if q > q_max {
            q - q_max
        } else {
            0
        };
        let take = match rule.split {
            Split::MostViolated => v > worst,
            #[cfg(test)]
            Split::First => v > 0 && at.is_none(),
        };
        if take {
            worst = v;
            at = Some((f, q < 0));
        }
    }
    let Some((f, under)) = at else {
        return;
    };
    let mid = if under { 0 } else { q_max };
    plan_range(frames, edges, a, f + 1, q_start, mid, rule, out);
    plan_range(frames, edges, f + 1, b, mid, q_target, rule, out);
}

// ------------------------------------------------------------------ §5.3 q_end

/// 13 §5.3 window-end target: `Q_max` when some granule of the next window has
/// `π ≥ p_lo`, `⌊Q_max/2⌋` otherwise, 0 at the end of the stream (13 §9.1: the window
/// reaches the last frame).
pub fn q_end(next_pi: &[f32], stream_end: bool, q_max: u32) -> u32 {
    if stream_end {
        0
    } else if next_pi.iter().any(|&p| p >= P_LO) {
        q_max
    } else {
        q_max / 2
    }
}

// ------------------------------------------------------------------ §2.1 π with the gates

/// One granule's gated attack view per channel (13 §2.1 S-31, D-0149 ①): `p` = `σ₂(z)` of
/// an attack the (b5)/(b2) gates keep, else 0 ([`GatedPi`]); `onset` = the onset slot of a
/// gated attack (`Some(J_PM)` for one without an onset), `None` without one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gated {
    /// `p^ch_short`.
    pub p: f32,
    /// `j*` after the gates (`None`: no attack after the gates).
    pub att: Option<u8>,
    /// The detector's own onset slot (the penalty position, 13 §4.3) when `att` is set.
    pub onset: Option<u8>,
}

/// The attack score history and gates of 11 §2.4–§2.6 as the normal layer reads them: the
/// greedy decider's own gated traces ([`GreedyDecider::gated`] — same `z`, same (b5)·(b2)
/// filter, no state machine) turned into `π` by [`GatedPi`].
#[derive(Debug, Clone)]
pub struct PiTrack {
    decider: GreedyDecider,
    pi: GatedPi,
    channels: usize,
    both: bool,
}

impl PiTrack {
    /// Fresh state.
    pub fn new(channels: usize, gates: Gates) -> Self {
        Self {
            decider: GreedyDecider::with(channels, gates),
            pi: GatedPi::default(),
            channels,
            both: gates.stereo == AttackStereo::Both,
        }
    }

    /// The gated views of one granule (in stream order) and its `π_b` (13 §2.1, D-0149 ①).
    pub fn push(&mut self, attack: &[AttackInfo; 2], pe: [f32; 2]) -> ([Gated; 2], f32) {
        let tr = self.decider.gated(attack, pe);
        let pi = self.pi.push(&tr, self.channels, self.both);
        let g = core::array::from_fn(|ch| Gated {
            p: if tr[ch].att { sigma2(tr[ch].z) } else { 0.0 },
            att: tr[ch].att.then(|| tr[ch].info.onset.unwrap_or(J_PM)),
            onset: if tr[ch].att { tr[ch].info.onset } else { None },
        });
        (g, pi)
    }
}

// ------------------------------------------------------------------ §2.3 curves of hulls

/// One granule/channel's planning hull (13 §2.3): per band the lower hull (cheapest point
/// first), the part 2 estimate, and for long blocks the band masks and energies (the
/// penalty's `M_b` and `θ_b` floor).
#[derive(Debug, Clone)]
pub struct ChanHull {
    /// Bands: points and count.
    pub bands: Vec<([Point; MAX_PTS], u8)>,
    /// Part 2 bits estimate.
    pub part2: u32,
    /// `M_b` of the long sfb (0..22; long candidates only).
    pub mask: [f32; 22],
    /// `E_b` of the long sfb.
    pub energy: [f32; 22],
}

impl ChanHull {
    /// The hull with the penalty `β_b` on long sfb `b` (13 §4.5, [`penalize`]); bands from
    /// 22 on (none for long blocks) and `β = 0` keep theirs.
    pub fn penalized(&self, beta: &[f32; 22]) -> Self {
        let mut out = self.clone();
        for (b, band) in out.bands.iter_mut().enumerate().take(22) {
            if beta[b] > 0.0 {
                let (p, n) = penalize(&band.0[..usize::from(band.1)], beta[b]);
                #[allow(clippy::cast_possible_truncation)] // ≤ 14
                {
                    *band = (p, n as u8);
                }
            }
        }
        out
    }

    /// Index of the cheapest point the TNMR cap `D ≤ 1` allows (09 §6.2 at `Δ = 1`; the
    /// finest when none).
    fn floor_of(pts: &[Point]) -> usize {
        pts.iter().position(|p| p.d <= 1.0).unwrap_or(pts.len() - 1)
    }

    /// `Σ_b min_{p ≥ floor} (D_p + λR_p) + λ·part2` (12 §3.3 `hull_cost`, capped).
    pub fn cost(&self, lambda: f64) -> f64 {
        let mut j = lambda * f64::from(self.part2);
        for (pts, n) in &self.bands {
            let pts = &pts[..usize::from(*n)];
            j += pts[Self::floor_of(pts)..]
                .iter()
                .map(|p| f64::from(p.d) + lambda * f64::from(p.r))
                .fold(f64::INFINITY, f64::min);
        }
        j
    }

    /// Floor bits (part 2 + every band at its capped floor) and the edges above the floor
    /// (`μ = ΔD/ΔR`, bits) — frame `frame`, tie key `(unit, band, step)` packed into `key`.
    pub fn curve(&self, frame: u16, unit: u8, edges: &mut Vec<PlanEdge>) -> u32 {
        let mut floor = self.part2;
        for (b, (pts, n)) in self.bands.iter().enumerate() {
            let pts = &pts[..usize::from(*n)];
            let f = Self::floor_of(pts);
            floor += pts[f].r;
            for j in f..pts.len() - 1 {
                let bits = pts[j + 1].r - pts[j].r;
                if bits == 0 {
                    continue;
                }
                let mu = (f64::from(pts[j].d) - f64::from(pts[j + 1].d)) / f64::from(bits);
                #[allow(clippy::cast_possible_truncation)] // b < 40, j < 14
                edges.push(PlanEdge {
                    mu,
                    bits,
                    frame,
                    key: (u32::from(unit) << 16) | ((b as u32) << 8) | j as u32,
                });
            }
        }
        floor
    }
}
