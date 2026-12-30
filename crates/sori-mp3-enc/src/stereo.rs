//! M/S stereo of the encoder (design 12 §2–§3, §6; task E-06a) — an experiment behind
//! [`MsStereo`] until the X7 measurement (D-0054 rule A, D-0096 ①):
//!
//! - [`ms_forward`] (12 §2.1): `M = (L + R)·(1/√2)`, `S = (L − R)·(1/√2)` on the MDCT
//!   coefficients, the decoder's constant and operation order (sum, then product; no
//!   `mul_add`).
//! - M·S masks (12 §2.3, `ms_threshold = min_lr`): `M_M = M_S = min(M_L, M_R)` of the
//!   absolute L/R band masks (`ratio · E`).
//! - Decision per frame (12 §3): the shared state machine [`StereoState`] (first frame
//!   without margin, "no opinion" on silent frames keeps the mode, minimum hold
//!   [`H_MIN`] frames), level ① the J1 rule ([`GranuleStats`], two granules AND, looser
//!   switch-off thresholds) and level ② the comparison of the four signals' hull floors
//!   at the previous frame's `λ` ([`StereoState::normal`], with margin [`EPS`]).
//!
//! Intensity stereo (12 §4) is task E-06b; the "best" level ③ (two full solves) is E-12.
//!
//! Patent checklist (D-0030, 12 §5.3): the decision reads masks, energies, correlations and
//! the previous frame's `λ` only — no perceptual entropy.

use sori_mp3_core::tables::INV_SQRT2;

use crate::rate::{Layout, MAX_BANDS};

/// Which M/S decision the encoder runs (task E-06a; experiment switch, R-10 §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MsStereo {
    /// Left/right in every frame, header `mode = 00` — the default (today's bytes).
    #[default]
    LrOnly,
    /// M/S in every frame (X7 branch (b)).
    MsAlways,
    /// Level ① "fast": the J1 rule of design 12 §3.2 (X7 branch (d)).
    MsRule,
    /// Level ② "normal": the four signals' hull floors compared at the previous frame's
    /// `λ` (12 §3.3, X7 branch (c)). Needs [`crate::QuantSearch::Hull`] (its hulls and
    /// `λ`); with the gain search, and on the first frame, it runs as [`MsStereo::MsRule`].
    /// As written in 12 §3.3: only the hull points the TNMR cap `Δ = 1` allows.
    MsHull,
    /// [`MsStereo::MsHull`] over every hull point (no `Δ` filter) — E-06a finding: with
    /// the filter, a mode that cannot reach `NMR ≤ 1` in the candidate window is costed at
    /// its finest window point while the other pays for `NMR ≤ 1`, so independent
    /// coloured noise at 48 kHz 128 kbps went 7/13 frames M/S. Both branches stay until
    /// X7 picks one (D-0099 ①).
    MsHullUncapped,
}

/// The M·S masks (design 12 §2.3–§2.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MsThreshold {
    /// `M_M = M_S = min(M_L, M_R)` (the default).
    #[default]
    MinLr,
    /// J1 binaural masking level difference (12 §2.4) — not implemented yet: the
    /// configuration is refused with [`crate::Feature::MsJ1Mld`].
    J1Mld,
}

/// L = R inputs under [`MsThreshold::MinLr`] (design 12 §2.3.1, S-23).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MsMaskMono {
    /// `M_M = M_S = min(M_L, M_R)` in every band (the default, today's bytes).
    #[default]
    Off,
    /// Per band: `E_S ≤ m` → S is coded zero and `M_M = 2m − E_S`; else `E_M ≤ m` → M is
    /// coded zero and `M_S = 2m − E_M`; else `min_lr` (`m = min(M_L, M_R)`). The L/R noise
    /// bound `(N_M + N_S)/2 ≤ m` of `min_lr` still holds.
    Reassign,
    /// `Reassign` only in granules with `10^{τ_dB/10} · Σ_b E_S,b ≤ Σ_b E_M,b` (12 §2.3.1.1,
    /// S-35, D-0166 ①; `gate_passes`); other granules use `min_lr` exactly as `Off`.
    /// `tau_db ∈ {10, 20, …, 60}` (others: `Feature::MsGateRange`). Measurement only
    /// (`experiments` feature).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    ReassignGated {
        /// `τ_dB` of `τ = 10^{−τ_dB/10}`.
        tau_db: u8,
    },
}

impl MsMaskMono {
    /// The gate's `τ⁻¹ = 10^{τ_dB/10}` as an exact `f64` integer (12 §2.3.1.1: no runtime
    /// power, D-0012); `None` for `Off`, `Reassign` and an out-of-range `tau_db`.
    #[cfg(feature = "experiments")]
    pub const fn gate_inv_tau(self) -> Option<f64> {
        match self {
            Self::ReassignGated { tau_db } => match tau_db {
                10 => Some(1e1),
                20 => Some(1e2),
                30 => Some(1e3),
                40 => Some(1e4),
                50 => Some(1e5),
                60 => Some(1e6),
                _ => None,
            },
            _ => None,
        }
    }

    /// `false` only for `ReassignGated` with `tau_db ∉ {10, 20, …, 60}`.
    #[cfg(feature = "experiments")]
    pub const fn is_valid(self) -> bool {
        !matches!(self, Self::ReassignGated { .. }) || self.gate_inv_tau().is_some()
    }
}

/// G1 of design 12 §3.2.1 (S-36, task E-06h): whether the gain search applies
/// [`MsMaskMono`] in its M/S frames. Measurement only (`experiments` feature).
#[cfg(feature = "experiments")]
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GainMsMask {
    /// `ms_mask_mono` is read by the hull path only (the default, today's bytes).
    #[default]
    Ignore,
    /// The gain search's M/S frames also get 12 §2.3.1/§2.3.1.1: the reassigned masks feed
    /// each unit's `init`, and the zeroed bands are coded zero at every gain tried.
    Apply,
}

/// S1 of design 12 §3.2.1 (R-CR-Q4 §3 C5, task E-06h): per M/S granule the M unit takes
/// `Δ = min(⌊b·φ⌋, b − min(s_floor, b))` of the S unit's equal share `b`, `φ = φ_max ·
/// max(0, ½ − r)/½`, `r = Σ E_S / Σ (E_M + E_S)`. Measurement only (`experiments`).
#[cfg(feature = "experiments")]
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MsBitShift {
    /// `φ_max` in percent: 15, 33 or 50 (others: `Feature::MsBitShiftRange`).
    pub phi_max_pct: u8,
    /// Bits the S unit keeps at least (`min(s_floor, b)`).
    pub s_floor: u16,
}

#[cfg(feature = "experiments")]
impl MsBitShift {
    /// `phi_max_pct ∈ {15, 33, 50}` (12 §3.2.1 S1 grid).
    pub const fn is_valid(self) -> bool {
        matches!(self.phi_max_pct, 15 | 33 | 50)
    }

    /// `Δ` for the base share `b` and `r` (12 §3.2.1 S1; `verify_gain_ms.py` 5): `φ` in
    /// percent as one `f64`, `⌊b · φ%⌋` then `÷ 100` in integers. `r = None` (a silent
    /// granule, `0/0`) shifts nothing.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // ≥ 0, ≤ b·50
    pub fn shift(self, b: u32, r: Option<f64>) -> u32 {
        let Some(r) = r else {
            return 0;
        };
        let phi_pct = f64::from(self.phi_max_pct) * (0.5 - r).max(0.0) / 0.5;
        let d = (f64::from(b) * phi_pct) as u64 / 100;
        let keep = b - b.min(u32::from(self.s_floor));
        (d as u32).min(keep)
    }
}

/// S2 of design 12 §3.2.1 (S-36, S-39; task E-06h): how the gain search splits an M/S
/// frame's budget between its units. `AudibleCapped` is the default of the measured range
/// (D-0221, task E-23 — [`crate::RateTable`]); an explicit value still needs the
/// `experiments` feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GainMsSplit {
    /// 09 §4 `⌊remaining/left⌋` (the default, today's bytes).
    #[default]
    Equal,
    /// `B_u = ⌊remaining · w_u / Σ_{v≥u} w_v⌋`, `w_u` = lines of the unit's bands over their
    /// mask, with the `w = 0` special form (`audible_budget`).
    Audible,
    /// S-43 v2 (12 §3.2.1 "v2", E-06i K1): `Audible`, except that a granule whose S unit has
    /// more audible lines than its M unit (`w_S > w_M`) keeps the 09 §4 split for both of its
    /// units — S2 never raises S above the equal share.
    AudibleCapped,
}

impl GainMsSplit {
    /// Whether the split weighs the units by their audible lines (S2, `Audible` and
    /// `AudibleCapped`).
    pub const fn weighted(self) -> bool {
        matches!(self, Self::Audible | Self::AudibleCapped)
    }

    /// Whether a granule with `w_S > w_M` falls back to the 09 §4 split (v2).
    pub const fn capped(self) -> bool {
        matches!(self, Self::AudibleCapped)
    }
}

/// The v2 cap of 12 §3.2.1 (S-43, E-06i K1; task E-19): a granule of an M/S frame keeps the
/// 09 §4 split for both units when its S unit has more audible lines than its M unit,
/// `w_S > w_M` — equality keeps S2. The two weights carry the same SHORT factor (same
/// granule), so this is the comparison of the unweighted line counts. An integer
/// comparison of line counts only (no PE, no SMR weighting — D-0030).
pub const fn gain_ms_capped(w_m: u64, w_s: u64) -> bool {
    w_s > w_m
}

/// S2 diagnostic counters (12 §3.2.1 v2 draft ⑥, E-19): M/S-frame granules the weighted
/// split ran on and how many of them the v2 cap returned to the 09 §4 split. Both 0 with
/// `Equal`; `capped` is 0 with `Audible`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GainMsStats {
    /// Granules of M/S frames coded with a weighted split (`Audible`, `AudibleCapped`).
    pub granules: u64,
    /// Of those, granules capped (`w_S > w_M` under `AudibleCapped`).
    pub capped: u64,
}

/// `S1`'s `r = Σ E_S / Σ (E_M + E_S)` of one granule (12 §3.2.1): `f64` sums in ascending
/// band order over the layout's bands; `None` when both are 0.
#[cfg(feature = "experiments")]
pub fn s_ratio(e_m: &[f32], e_s: &[f32]) -> Option<f64> {
    let s = e_s.iter().fold(0f64, |a, &v| a + f64::from(v));
    let t = e_m
        .iter()
        .zip(e_s)
        .fold(0f64, |a, (&m, &s)| a + f64::from(m) + f64::from(s));
    (t > 0.0).then(|| s / t)
}

/// `S2`'s unit weight (12 §3.2.1): Σ `n_b` over the bands with `E_b > M_b` (`f32`; equal
/// is not audible), bands `0..energy.len()` of `lay`.
pub fn audible_lines(lay: &Layout, energy: &[f32], mask: &[f32]) -> u64 {
    energy
        .iter()
        .zip(mask)
        .enumerate()
        .filter(|&(_, (&e, &m))| e > m)
        .map(|(b, _)| lay.band(b).len() as u64)
        .sum()
}

/// 12 §3.2.3 C49 (S-61, R-37 §4.1): what S2 weighs a unit by (`gain_ms_split` weighted).
#[cfg(feature = "experiments")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MsSplitWeight {
    /// The audible lines (`audible_lines` — today's bytes).
    #[default]
    Lines,
    /// Lines × SMR depth: `Σ n_b · min(D, 1 + log₂(E_b/M_b)/2)` over the audible bands,
    /// `D ∈ {2, 3}` (`depth_weight`, in quarters). A log-SMR sum — the PE form; measurement
    /// only (12 §3.2.3 [특허 점검], D-0151 ②).
    Depth(u8),
    /// The unit's bit demand: the Huffman bits of its closed-form scalefactors and gain at
    /// its own mask (`init` → `rate_at`, the coder's count — no entropy formula).
    Demand,
    /// `Demand` with the S unit's demand taken at its mask `− d` dB, `d ∈ {3, 6}` (the
    /// binaural masking level difference of a side signal — Johnston & Ferreira 1992; the
    /// weight only, the S unit still codes at its mask). ES round 2.
    DemandS(u8),
}

#[cfg(feature = "experiments")]
impl MsSplitWeight {
    /// One of the S-61 ES values.
    pub fn is_valid(self) -> bool {
        matches!(
            self,
            Self::Lines | Self::Depth(2 | 3) | Self::Demand | Self::DemandS(3 | 6)
        )
    }
}

/// C49 `Depth(d)` weight of one unit (12 §3.2.3), in quarters of a line:
/// `Σ_{E_b > M_b} n_b · min(4d, 4 + ⌊2·log₂(E_b/M_b)⌋)`.
#[cfg(feature = "experiments")]
pub fn depth_weight(lay: &Layout, energy: &[f32], mask: &[f32], d: u8) -> u64 {
    let cap = 4 * u64::from(d);
    energy
        .iter()
        .zip(mask)
        .enumerate()
        .filter(|&(_, (&e, &m))| e > m)
        .map(|(b, (&e, &m))| {
            let l2 = sori_mp3_core::fmath::ln_f32(e / m) * core::f32::consts::LOG2_E;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // ≥ 0, small
            let q = (4.0 + 2.0 * l2) as u64;
            lay.band(b).len() as u64 * q.min(cap)
        })
        .sum()
}

/// `S2`'s budget of unit `u` (12 §3.2.1, `verify_gain_ms.py` 4 and 6): with `W = Σ_{v≥u}
/// w_v > 0`, `⌊remaining · w_u / W⌋` (u64); with `W = 0`, 0 for a unit without energy and
/// `⌊remaining / |{v ≥ u: E_v > 0}|⌋` otherwise, and `⌊remaining / left⌋` when no
/// remaining unit has energy (`w` and `live` are the frame's units in coding order).
#[allow(clippy::cast_possible_truncation)] // ≤ remaining
pub fn audible_budget(remaining: u32, w: &[u64], live: &[bool], u: usize) -> u32 {
    let wl: u64 = w[u..].iter().sum();
    if let Some(b) = (u64::from(remaining) * w[u]).checked_div(wl) {
        return b as u32;
    }
    let n = live[u..].iter().filter(|&&e| e).count() as u32;
    if n == 0 {
        remaining / (w.len() - u) as u32
    } else if live[u] {
        remaining / n
    } else {
        0
    }
}

/// S-71 (design 12 §3.2.4, C65): which granule L/R correlation the [`MsCorr`] rule reads —
/// band correlations `ρ_b` averaged with a weight per band.
#[cfg_attr(not(feature = "experiments"), allow(dead_code))] // E-62: the default reads `Joint`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorrMeasure {
    /// `ρ̄_w`: weight `E_b = E_L,b + E_R,b` over every scalefactor band.
    Weighted,
    /// `ρ̄_n`: weight `n_b` (the band's lines) over the audible bands (`E_L,b > M_L,b` or
    /// `E_R,b > M_R,b`).
    Lines,
    /// `ρ̄_h`: weight `E_b` over the bands from long sfb 6 / short sfb 2 (≈ 1 kHz at 44.1 and
    /// 48 kHz) up.
    High,
    /// `ρ_g` of the J1 rule (12 §3.2) — one correlation over the whole granule.
    Whole,
    /// `max(ρ̄_n, ρ̄_h)` — both low: the audible lines and the energy above ≈ 1 kHz.
    Joint,
}

/// S-71 (design 12 §3.2.4, C65, experiments): turn M/S off in frames whose granules all
/// have a low L/R correlation — `measure < t/100` (switch to L/R) and, once L/R, back to M/S
/// only when a granule reaches `(t + h)/100`; from M/S, L/R only once that has held `k`
/// frames in a row (2바퀴 — the entry run); then the shared hysteresis (12 §3.1, minimum
/// hold). It only takes M/S away: a frame the M/S decision put in L/R stays L/R.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MsCorr {
    /// The correlation read.
    pub measure: CorrMeasure,
    /// Switch-off threshold `t` in hundredths (−100..=100).
    pub t: i8,
    /// Hysteresis `h` in hundredths (0..=50): staying L/R needs `measure < (t + h)/100`.
    pub h: u8,
    /// Entry run `k` (1..=16): from M/S, L/R only after `k` frames in a row under `t`
    /// (1 = the frame itself, the first round).
    pub k: u8,
}

impl MsCorr {
    /// `t` in −100..=100, `h` in 0..=50 and `k` in 1..=16.
    #[cfg(feature = "experiments")]
    pub fn is_valid(&self) -> bool {
        (-100..=100).contains(&self.t) && self.h <= 50 && (1..=16).contains(&self.k)
    }

    /// Level ① of the rule over the frame's granules (12 §3.2.4): the M/S candidate, before
    /// the shared hysteresis. `ms_now` is the current mode.
    pub fn ms_candidate(self, corr: &[GranuleCorr], ms_now: bool) -> bool {
        let t = i16::from(self.t) + if ms_now { 0 } else { i16::from(self.h) };
        let thr = f32::from(t) / 100.0;
        !corr.iter().all(|c| c.of(self.measure) < thr)
    }
}

/// S-71 (design 12 §3.2.4): one granule's L/R correlations and energy shares — the inputs of
/// [`MsCorr`] and of the ES trace.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GranuleCorr {
    /// `ρ̄_w` ([`CorrMeasure::Weighted`]; 0 when the granule has no energy).
    pub rho_w: f32,
    /// `ρ̄_n` ([`CorrMeasure::Lines`]; 0 when no band is audible).
    pub rho_n: f32,
    /// `ρ̄_h` ([`CorrMeasure::High`]; 0 when those bands have no energy).
    pub rho_h: f32,
    /// `ρ_g` ([`CorrMeasure::Whole`], signed).
    pub rho_g: f32,
    /// `E_S / (E_M + E_S)` over the granule (0.5 = no compaction; 0 when silent).
    pub s_share: f32,
    /// `Σ (E_L + E_R)` over the scalefactor bands.
    pub e_lr: f32,
}

/// Long sfb / short sfb of [`CorrMeasure::High`]'s first band.
const HIGH_LONG: usize = 6;
const HIGH_SHORT: usize = 2;

impl GranuleCorr {
    /// The value of `m`.
    pub fn of(&self, m: CorrMeasure) -> f32 {
        match m {
            CorrMeasure::Weighted => self.rho_w,
            CorrMeasure::Lines => self.rho_n,
            CorrMeasure::High => self.rho_h,
            CorrMeasure::Whole => self.rho_g,
            CorrMeasure::Joint => self.rho_n.max(self.rho_h),
        }
    }

    /// The correlations of one granule: `xl`, `xr` in the order of `lay` (Huffman order),
    /// `ml`/`mr` the L/R band masks, `g` the J1 statistics of the same granule. Per band
    /// `ρ_b = Σ x_L x_R / √(Σ x_L² Σ x_R²)` (0 when a channel is silent in it); `f64` sums in
    /// ascending band and line order over the scalefactor bands (long sfb 0–20, short
    /// `(sfb 0–11, window)`, band `b` = sfb `b / 3`).
    #[allow(clippy::similar_names, clippy::cast_possible_truncation)]
    pub fn new(
        xl: &[f32; 576],
        xr: &[f32; 576],
        ml: &[f32; MAX_BANDS],
        mr: &[f32; MAX_BANDS],
        lay: &Layout,
        g: &GranuleStats,
    ) -> Self {
        let mut acc = [(0f64, 0f64); 3]; // (Σ w ρ, Σ w) of w, n, h
        let first_high = if lay.is_short() {
            3 * HIGH_SHORT
        } else {
            HIGH_LONG
        };
        for b in 0..lay.sf_bands() {
            let (mut ll, mut rr, mut lr) = (0f64, 0f64, 0f64);
            let lines = lay.band(b);
            #[allow(clippy::cast_precision_loss)] // ≤ 576
            let n = lines.len() as f64;
            for i in lines {
                let (l, r) = (f64::from(xl[i]), f64::from(xr[i]));
                ll += l * l;
                rr += r * r;
                lr += l * r;
            }
            let e = ll + rr;
            let d = ll * rr;
            let rho = if d > 0.0 { lr / sqrt(d) } else { 0.0 };
            acc[0].0 += e * rho;
            acc[0].1 += e;
            if ll > f64::from(ml[b]) || rr > f64::from(mr[b]) {
                acc[1].0 += n * rho;
                acc[1].1 += n;
            }
            if b >= first_high {
                acc[2].0 += e * rho;
                acc[2].1 += e;
            }
        }
        let mean = |(num, den): (f64, f64)| if den > 0.0 { (num / den) as f32 } else { 0.0 };
        let rho_g = if g.rho_sq >= 0.0 {
            sqrt(g.rho_sq)
        } else {
            -sqrt(-g.rho_sq)
        };
        let t = g.e_m + g.e_s;
        Self {
            rho_w: mean(acc[0]),
            rho_n: mean(acc[1]),
            rho_h: mean(acc[2]),
            rho_g: rho_g as f32,
            s_share: if t > 0.0 { (g.e_s / t) as f32 } else { 0.0 },
            e_lr: acc[0].1 as f32,
        }
    }
}

/// `√x` for finite `x ≥ 0` by Newton's method from the power of two in `[√x, 2√x)`, until
/// it stops decreasing (no `std`; fixed operation order, deterministic — D-0012).
fn sqrt(x: f64) -> f64 {
    if x.is_nan() || x <= 0.0 || x == f64::INFINITY {
        return 0.0;
    }
    let mut y = 1.0f64;
    while y * y < x {
        y *= 2.0;
    }
    while 0.25 * y * y >= x {
        y *= 0.5;
    }
    for _ in 0..64 {
        let n = 0.5 * (y + x / y);
        if n >= y {
            break;
        }
        y = n;
    }
    y
}

/// S-73 (design 12 §3.2.4.2, C65): the attack classes of a two-channel frame for the guard
/// of the correlation rule, and the trace bits. Task E-73 (D-0396): both builds — the CBR 128
/// row (`crate::stream::CBR_MS_CORR`) guards `SHORT | TRANS | NEAR`.
#[cfg_attr(not(feature = "experiments"), allow(dead_code))] // trace bits, RISE/FALL
pub mod ms_guard {
    use super::GranuleCorr;
    use sori_mp3_core::BlockType;

    /// A granule of the frame is SHORT (the block switch's attack verdict).
    pub const SHORT: u8 = 1;
    /// A granule is START or STOP (the window switch around an attack).
    pub const TRANS: u8 = 2;
    /// The previous frame's last granule was not NORMAL (the frame after a switch).
    pub const NEAR: u8 = 4;
    /// A granule's `E_lr` rises more than 6 dB over the granule before (energy onset).
    pub const RISE: u8 = 8;
    /// A granule's `E_lr` falls more than 6 dB below the granule before (decay).
    pub const FALL: u8 = 16;
    /// Trace only: the guard forced this frame to M/S.
    pub const GUARDED: u8 = 32;
    /// Trace only: the rule judged the frame (the M/S decision had chosen M/S).
    pub const JUDGED: u8 = 64;
    /// Trace only: the frame codes L/R.
    pub const LR: u8 = 128;

    /// Energy ratio of [`RISE`] / [`FALL`]: 6 dB.
    const STEP: f32 = 3.981_071_7;

    /// The classes of a frame with granule correlations `corr` (their `e_lr`) and block types
    /// `bt`, after the granule `prev = (E_lr, not NORMAL)`; returns the classes and the new
    /// `prev` (its last granule). A silent previous granule (`E_lr = 0`) makes no
    /// [`RISE`].
    pub fn classes(corr: &[GranuleCorr], bt: &[BlockType], prev: (f32, bool)) -> (u8, (f32, bool)) {
        let mut c = if prev.1 { NEAR } else { 0 };
        let mut e0 = prev.0;
        for (g, &b) in corr.iter().zip(bt) {
            c |= match b {
                BlockType::Short => SHORT,
                BlockType::Start | BlockType::Stop => TRANS,
                BlockType::Normal => 0,
            };
            if e0 > 0.0 && g.e_lr > STEP * e0 {
                c |= RISE;
            }
            if g.e_lr * STEP < e0 {
                c |= FALL;
            }
            e0 = g.e_lr;
        }
        let last = bt.last().is_some_and(|&b| b != BlockType::Normal);
        (c, (e0, last))
    }
}

/// S-75 (design 12 §3.2.4.3, C65): per-granule shape features of a two-channel granule for
/// the diffuse guard of the correlation rule (and its trace), and the guard itself. Task E-73
/// (D-0396): both builds — the CBR 128 row's `sfm ≥ 0.139`.
#[cfg_attr(not(feature = "experiments"), allow(dead_code))] // N_FEAT (the setter's check)
pub mod diffuse {
    use super::{sqrt, GranuleCorr, HIGH_LONG, HIGH_SHORT};
    use crate::rate::{Layout, MAX_BANDS};
    use sori_mp3_core::fmath::ln_f32;

    /// Number of features of [`Feat::get`].
    pub const N_FEAT: u8 = 11;

    /// The features of one granule (Huffman order, scalefactor bands as in
    /// [`GranuleCorr::new`]; `f64` sums in ascending band and line order).
    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub struct Feat {
        /// `|10 log₁₀(Σ x_L² / Σ x_R²)|` dB (0 when a channel is silent).
        pub ild_db: f32,
        /// Spectral flatness of the band energy densities `(E_L + E_R)_b / n_b`, line
        /// weighted over the bands with energy: geometric / arithmetic mean (0–1).
        pub sfm: f32,
        /// Share of `E_L + E_R` in the bands of [`super::CorrMeasure::High`] (≈ above 1 kHz).
        pub hf: f32,
        /// Audible-line weighted `ρ_b` of the bands below them (0 when none is audible).
        pub rho_lo: f32,
        /// Share of the lines in audible bands (`E_L > M_L ∨ E_R > M_R`).
        pub aud: f32,
    }

    impl Feat {
        /// The features of one granule (arguments as [`GranuleCorr::new`]).
        #[allow(clippy::similar_names, clippy::cast_possible_truncation)]
        pub fn new(
            xl: &[f32; 576],
            xr: &[f32; 576],
            ml: &[f32; MAX_BANDS],
            mr: &[f32; MAX_BANDS],
            lay: &Layout,
        ) -> Self {
            let first_high = if lay.is_short() {
                3 * HIGH_SHORT
            } else {
                HIGH_LONG
            };
            let (mut el, mut er, mut eh) = (0f64, 0f64, 0f64);
            let (mut lnum, mut lden, mut nall, mut naud) = (0f64, 0f64, 0f64, 0f64);
            let (mut gl, mut ga, mut gn) = (0f64, 0f64, 0f64); // Σ n ln d, Σ n d, Σ n
            for b in 0..lay.sf_bands() {
                let (mut ll, mut rr, mut lr) = (0f64, 0f64, 0f64);
                let lines = lay.band(b);
                #[allow(clippy::cast_precision_loss)] // ≤ 576
                let n = lines.len() as f64;
                for i in lines {
                    let (l, r) = (f64::from(xl[i]), f64::from(xr[i]));
                    ll += l * l;
                    rr += r * r;
                    lr += l * r;
                }
                el += ll;
                er += rr;
                nall += n;
                if b >= first_high {
                    eh += ll + rr;
                }
                let audible = ll > f64::from(ml[b]) || rr > f64::from(mr[b]);
                if audible {
                    naud += n;
                    if b < first_high {
                        let d = ll * rr;
                        lnum += n * if d > 0.0 { lr / sqrt(d) } else { 0.0 };
                        lden += n;
                    }
                }
                let d = (ll + rr) / n;
                if d > 0.0 {
                    gl += n * f64::from(ln_f32(d as f32));
                    ga += n * d;
                    gn += n;
                }
            }
            let ratio = |a: f64, b: f64| if b > 0.0 { (a / b) as f32 } else { 0.0 };
            let ild_db = if el > 0.0 && er > 0.0 {
                (4.342_944_8 * ln_f32((el / er) as f32)).abs()
            } else {
                0.0
            };
            let sfm = if gn > 0.0 && ga > 0.0 {
                let am = ga / gn;
                let lg = gl / gn - f64::from(ln_f32(am as f32));
                (sori_mp3_core::fmath::exp10_f64(lg * core::f64::consts::LOG10_E)) as f32
            } else {
                0.0
            };
            Self {
                ild_db,
                sfm: sfm.min(1.0),
                hf: ratio(eh, el + er),
                rho_lo: ratio(lnum, lden),
                aud: ratio(naud, nall),
            }
        }

        /// Feature `i` with the granule's correlations `c`: 0 `ρ̄_w`, 1 `ρ̄_n`, 2 `ρ̄_h`,
        /// 3 `ρ_g`, 4 S share, 5 ILD dB, 6 flatness, 7 high share, 8 `ρ_lo`, 9 audible
        /// share, 10 `log₁₀(E_lr)`; out of range → 0.
        pub fn get(&self, c: &GranuleCorr, i: u8) -> f32 {
            match i {
                0 => c.rho_w,
                1 => c.rho_n,
                2 => c.rho_h,
                3 => c.rho_g,
                4 => c.s_share,
                5 => self.ild_db,
                6 => self.sfm,
                7 => self.hf,
                8 => self.rho_lo,
                9 => self.aud,
                10 if c.e_lr > 0.0 => core::f32::consts::LOG10_E * ln_f32(c.e_lr),
                _ => 0.0,
            }
        }
    }

    /// One condition: feature `feat` of the frame (the mean over its granules) `≥ thr`
    /// (`ge`) or `< thr`, `thr = milli / 1000`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Term {
        /// Feature index of [`Feat::get`].
        pub feat: u8,
        /// `≥` (true) or `<`.
        pub ge: bool,
        /// Threshold in thousandths.
        pub milli: i32,
    }

    /// The diffuse guard: a frame the rule would judge stays M/S when all its terms hold
    /// (1–2 terms; `n` used).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Guard {
        /// The terms (the first `n`).
        pub terms: [Term; 2],
        /// Terms used (1 or 2).
        pub n: u8,
    }

    impl Guard {
        /// Whether the frame with granule correlations `corr` and features `feat` holds every
        /// term (feature means over the granules).
        #[allow(clippy::cast_precision_loss)] // ≤ 2 granules, |milli| < 2²⁴ in practice
        pub fn holds(&self, corr: &[GranuleCorr], feat: &[Feat]) -> bool {
            let k = corr.len().min(feat.len());
            if k == 0 {
                return false;
            }
            self.terms[..usize::from(self.n)].iter().all(|t| {
                let m = corr[..k]
                    .iter()
                    .zip(&feat[..k])
                    .map(|(c, f)| f.get(c, t.feat))
                    .sum::<f32>()
                    / k as f32;
                let thr = t.milli as f32 / 1000.0;
                if t.ge {
                    m >= thr
                } else {
                    m < thr
                }
            })
        }
    }
}

/// The granule gate of [`MsMaskMono::ReassignGated`] (12 §2.3.1.1): `Σ E_S · τ⁻¹ ≤ Σ E_M`
/// over every band of the granule's layout, both sums in `f64` in ascending band order
/// (the same `f32` band energies `reassign` compares). Equality and silence pass.
#[cfg(feature = "experiments")]
pub fn gate_passes(e_m: &[f32], e_s: &[f32], inv_tau: f64) -> bool {
    let sum = |e: &[f32]| e.iter().fold(0f64, |a, &v| a + f64::from(v));
    sum(e_s) * inv_tau <= sum(e_m)
}

/// One band of [`MsMaskMono::Reassign`] (12 §2.3.1): `(M_M, M_S, M zero, S zero)` from the
/// band energies `E_M`, `E_S` and `m = min(M_L, M_R)` — `f32` like the masks, equality
/// counts as "≤" (deterministic: one comparison and one subtraction).
pub fn reassign_band(e_m: f32, e_s: f32, m: f32) -> (f32, f32, bool, bool) {
    if e_s <= m {
        (2.0 * m - e_s, m, false, true)
    } else if e_m <= m {
        (m, 2.0 * m - e_m, true, false)
    } else {
        (m, m, false, false)
    }
}

/// Switch margin `ε` on the current mode's side (12 §3.1).
pub const EPS: f64 = 0.05;
/// Minimum hold in frames (12 §3.1, ≈ 52 ms at 44.1 kHz).
pub const H_MIN: u32 = 2;
/// "No opinion": the frame's `Σ (E_L + E_R)` below this (12 §3.1).
pub const SILENT: f64 = 1e-12;
/// `10^{0.2}` — masks within 2 dB (12 §3.2).
const SIM_2DB: f32 = 1.584_893_2;
/// `10^{−0.6}` — 6 dB energy difference (switch on).
const DIFF_6DB: f64 = 0.251_188_643_150_958;
/// `10^{−0.5}` — 5 dB energy difference (switch off).
const DIFF_5DB: f64 = 0.316_227_766_016_838;

/// `(M, S)` of `(L, R)` (12 §2.1): 576 times `(l ± r) · INV_SQRT2`, the decoder's constant
/// and order (03 §5). Works in either line order (element-wise).
pub fn ms_forward(l: &[f32; 576], r: &[f32; 576]) -> ([f32; 576], [f32; 576]) {
    let m = core::array::from_fn(|k| (l[k] + r[k]) * INV_SQRT2);
    let s = core::array::from_fn(|k| (l[k] - r[k]) * INV_SQRT2);
    (m, s)
}

/// The decoder's M/S (03 §5): `L = (M + S)·c`, `R = (M − S)·c` (tests: round trip and
/// L/R-domain noise).
#[cfg(test)]
pub fn ms_inverse(m: &[f32; 576], s: &[f32; 576]) -> ([f32; 576], [f32; 576]) {
    let l = core::array::from_fn(|k| (m[k] + s[k]) * INV_SQRT2);
    let r = core::array::from_fn(|k| (m[k] - s[k]) * INV_SQRT2);
    (l, r)
}

/// `min(M_L, M_R)` band by band (12 §2.3; absolute masks, not ratios).
pub fn min_lr(ml: &[f32; MAX_BANDS], mr: &[f32; MAX_BANDS]) -> [f32; MAX_BANDS] {
    core::array::from_fn(|b| ml[b].min(mr[b]))
}

/// Rule inputs of one granule (12 §3.2): `f64` sums, lines and bands ascending.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GranuleStats {
    /// `p_g`: energy share of the bands whose L/R masks are within 2 dB (0 when no band has
    /// both masks).
    pub p: f64,
    /// `sign(ρ_g)·ρ_g²`, `ρ_g = Σ x_L x_R / √(Σ x_L² Σ x_R²)` (0 when a channel is
    /// silent) — squared so the rule needs no square root (`ρ > 0.8 ⇔ ρ|ρ| > 0.64`).
    pub rho_sq: f64,
    /// `Σ x_M²` (whole band).
    pub e_m: f64,
    /// `Σ x_S²` (whole band).
    pub e_s: f64,
    /// `Σ (x_L² + x_R²)` (whole band; the "no opinion" test).
    pub e_lr: f64,
}

impl GranuleStats {
    /// Statistics of one granule: `xl`, `xr`, `xm`, `xs` in the order of `lay` (Huffman
    /// order), `ml`/`mr` the L/R band masks of `lay`. The 2 dB test covers the bands with a
    /// scalefactor (long sfb 0–20, short `(sfb 0–11, window)`); bands where either mask is
    /// 0 count in neither sum.
    #[allow(clippy::similar_names, clippy::many_single_char_names)] // 12 §1.2 names
    pub fn new(
        xl: &[f32; 576],
        xr: &[f32; 576],
        xm: &[f32; 576],
        xs: &[f32; 576],
        ml: &[f32; MAX_BANDS],
        mr: &[f32; MAX_BANDS],
        lay: &Layout,
    ) -> Self {
        let (mut num, mut den) = (0.0f64, 0.0f64);
        for b in 0..lay.sf_bands() {
            let (a, c) = (ml[b], mr[b]);
            if a <= 0.0 || c <= 0.0 {
                continue;
            }
            let mut e = 0.0f64;
            for i in lay.band(b) {
                let (l, r) = (f64::from(xl[i]), f64::from(xr[i]));
                e += l * l + r * r;
            }
            den += e;
            if a < c * SIM_2DB && c < a * SIM_2DB {
                num += e;
            }
        }
        let (mut ll, mut rr, mut lr, mut mm, mut ss) = (0.0f64, 0.0, 0.0, 0.0, 0.0);
        for i in 0..576 {
            let (l, r) = (f64::from(xl[i]), f64::from(xr[i]));
            let (m, s) = (f64::from(xm[i]), f64::from(xs[i]));
            ll += l * l;
            rr += r * r;
            lr += l * r;
            mm += m * m;
            ss += s * s;
        }
        let d = ll * rr;
        Self {
            p: if den > 0.0 { num / den } else { 0.0 },
            rho_sq: if d > 0.0 { lr * lr.abs() / d } else { 0.0 },
            e_m: mm,
            e_s: ss,
            e_lr: ll + rr,
        }
    }

    /// The switch-on rule (12 §3.2): `p ≥ 0.7` ∨ 6 dB between `E_S` and `E_M` (either way —
    /// near mono or near antiphase) ∨ `ρ > 0.8`. (Tests; the coder calls [`Self::rule_on_with`].)
    #[cfg(test)]
    pub fn rule_on(&self) -> bool {
        self.rule_on_with(RhoRule::DEFAULT)
    }

    /// The switch-off rule (12 §3.2, one step looser): `p < 0.6` ∧ not 5 dB apart ∧
    /// `|ρ| ≤ 0.75`. (Tests; the coder calls [`Self::rule_off_with`].)
    #[cfg(test)]
    pub fn rule_off(&self) -> bool {
        self.rule_off_with(RhoRule::DEFAULT)
    }

    /// [`Self::rule_on`] with the `ρ` branch of `r` (12 §3.2.5, S-126): `r.on = None` drops
    /// the branch (the rule is A ∨ B), `Some(t)` is `ρ|ρ| > t` (t = ρ²).
    pub fn rule_on_with(&self, r: RhoRule) -> bool {
        let (lo, hi) = (self.e_s.min(self.e_m), self.e_s.max(self.e_m));
        self.p >= 0.7 || lo < hi * DIFF_6DB || r.on.is_some_and(|t| self.rho_sq > t)
    }

    /// [`Self::rule_off`] with the `ρ` term of `r` (12 §3.2.5, S-126): `r.off = None` drops
    /// the term (the off rule no longer needs `|ρ|` small), `Some(t)` is `|ρ|ρ|| ≤ t`.
    pub fn rule_off_with(&self, r: RhoRule) -> bool {
        let (lo, hi) = (self.e_s.min(self.e_m), self.e_s.max(self.e_m));
        self.p < 0.6 && lo >= hi * DIFF_5DB && r.off.is_none_or(|t| self.rho_sq.abs() <= t)
    }
}

/// The `ρ` thresholds of level ① (12 §3.2; S-126 §3.2.5 varies them): squared values,
/// `None` = no `ρ` condition on that side.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RhoRule {
    /// Switch on when `ρ|ρ| > on` (default `0.8² = 0.64`).
    pub on: Option<f64>,
    /// Switch off only when `|ρ|ρ|| ≤ off` (default `0.75² = 0.5625`).
    pub off: Option<f64>,
}

impl RhoRule {
    /// The 12 §3.2 rule: on `ρ > 0.8`, off `|ρ| ≤ 0.75`.
    pub const DEFAULT: Self = Self {
        on: Some(0.64),
        off: Some(0.5625),
    };
}

impl Default for RhoRule {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Whether a frame has no stereo opinion (12 §3.1): `Σ_gr (E_L + E_R) < 10⁻¹²`.
pub fn silent(stats: &[GranuleStats]) -> bool {
    stats.iter().map(|g| g.e_lr).sum::<f64>() < SILENT
}

/// M/S state across frames (12 §3.1; the intensity half is E-06b).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StereoState {
    /// Current (previous frame's) mode: M/S.
    pub ms: bool,
    /// Frames the current mode has lasted (the switching frame = 1; 0 = no frame yet).
    pub ms_age: u32,
    /// Frames coded M/S.
    pub ms_frames: u64,
    /// Mode changes (the first frame not counted).
    pub switches: u64,
}

impl StereoState {
    /// `apply_hysteresis` (12 §3.1): `cand` is the level's choice, `prefer = None` "no
    /// opinion".
    pub fn hysteresis(&self, cand: bool, prefer: Option<bool>) -> bool {
        if self.ms_age == 0 {
            return cand;
        }
        if prefer.is_none() {
            return self.ms;
        }
        if cand != self.ms && self.ms_age < H_MIN {
            return self.ms;
        }
        cand
    }

    /// Level ① (12 §3.2 `fast_decide`) over the frame's granules.
    pub fn fast(&self, stats: &[GranuleStats]) -> bool {
        self.fast_with(stats, RhoRule::DEFAULT)
    }

    /// [`Self::fast`] with the `ρ` thresholds `r` (12 §3.2.5, S-126). Same two-granule AND,
    /// same hysteresis, no new state.
    pub fn fast_with(&self, stats: &[GranuleStats], r: RhoRule) -> bool {
        if silent(stats) {
            return self.hysteresis(self.ms, None);
        }
        let cand = if self.ms {
            !stats.iter().all(|g| g.rule_off_with(r))
        } else {
            stats.iter().all(|g| g.rule_on_with(r))
        };
        self.hysteresis(cand, Some(cand))
    }

    /// Level ② comparison (12 §3.3 `normal_decide` after the "no opinion" and first-`λ`
    /// checks): margin `ε` on the current mode's side, none on the first frame; equal costs
    /// keep the mode.
    #[allow(clippy::neg_cmp_op_on_partial_ord)] // the inequality of 12 §3.3 as written
    pub fn normal(&self, j_lr: f64, j_ms: f64) -> bool {
        let e = if self.ms_age == 0 { 0.0 } else { EPS };
        let cand = if self.ms {
            !(j_lr < (1.0 - e) * j_ms)
        } else {
            j_ms < (1.0 - e) * j_lr
        };
        self.hysteresis(cand, Some(cand))
    }

    /// Record the frame's mode: `ms_age` 1 after a change, else + 1.
    pub fn commit(&mut self, ms: bool) {
        if ms == self.ms {
            self.ms_age = self.ms_age.saturating_add(1);
        } else {
            if self.ms_age > 0 {
                self.switches += 1;
            }
            self.ms = ms;
            self.ms_age = 1;
        }
        self.ms_frames += u64::from(ms);
    }
}
