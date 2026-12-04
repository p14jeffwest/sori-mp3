//! E-05 quantisation of the "normal" preset (design 09 §6, R-02 §5.1·§5.4, R-03 §5.2–§5.4·§7,
//! R-14 option C; task E-05b) — an experiment behind [`QuantSearch::Hull`] until the X4
//! measurement (D-0088 ②):
//!
//! 1. **Candidates** (§6.1): per granule/channel the closed-form scalefactors of
//!    [`rate::init`] and the linear-model start gain `gg1` (two quantisations); the gain is
//!    raised to `gg_c = gg1 + g·K/2` so the start point sits in the middle of a window of
//!    `K + 1` scalefactors per band. Each candidate is a point `(R, D)`: `R` = the band's
//!    fewest pair bits over all tables (`R_b^min`, 09 §3.1), `D` = its NMR. Plus the "band
//!    zero" point `(0, E_b/M_b)`.
//! 2. **Hull** (§6.2): per band the lower convex hull of those points (integer `R`, `f32` `D`,
//!    `f64` cross products); the TNMR cap `NMR ≤ Δ` (D-0028 ①) keeps only the hull's fine
//!    end — a band with no point under `Δ` keeps its finest one.
//! 3. **Frame λ sweep** (§6.3): every band starts at its most expensive point; the hull
//!    edges of all bands of the frame are taken in increasing bits-for-distortion slope `μ`
//!    (key `(μ, c, b, j)`) until the estimated frame rate fits. If even all bands at their
//!    cheapest allowed point do not fit, `Δ ← Δ·2^{1/4}` (at most 64 times). If `λ*` is
//!    off the previous frame's `λ` by more than ×4, the candidates are built once more with
//!    `K = 12`.
//! 4. **Finalise** (§6.4–§6.5): requantise the chosen steps, `preflag` and
//!    `scalefac_compress` as representation choices, the region split and tables by exact
//!    enumeration ([`huffman::plan_exact`]), `scfsi` where granule 1 repeats granule 0's
//!    scalefactors ([`rate::with_scfsi`]).
//! 5. **Gap correction** (§6.6): while the real frame rate is over the budget (at most three
//!    times), lower the sweep target by the gap and continue along the sorted edges; then
//!    the fallback consumes edges one at a time down to "all bands zero", which always fits.
//!    A granule/channel over `part2_3_length`'s 4095 bits gives up its own edges the same
//!    way.
//!
//! Patent checklist (09 §7, D-0030): ① no perceptual entropy anywhere in this module;
//! ② no gain loop at all — `gg1` is one model step, `gg_c` is then fixed and only
//! scalefactors are chosen; ③ the call graph is `init → candidates → sweep → finalise →
//! (sweep continued) → end`, no alternation; ④ every value is `quant()` of a chosen step or
//! the band-zero 0; ⑤ the reservoir is not touched here.

use alloc::vec::Vec;

use crate::quant::{gain, pow43};
use sori_mp3_core::BlockType;

use crate::bandwidth::{ZeroRule, OFF_SCALE, ON_SCALE};
use crate::huffman::{self, HuffPlan};
use crate::quant::{quant, step34};
use crate::rate::{self, Analysed, Init, Scalefac, Sfb21Cost, MAX_BANDS};
use crate::sfrepr::{self, Count, ReprSet};

/// Which quantisation search the `Iso` quantiser runs (task E-05b).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QuantSearch {
    /// Per granule/channel: closed-form scalefactors, then the `global_gain` search of
    /// [`crate::GgSearch`] (design 09 §5, the default).
    #[default]
    Gain,
    /// Per frame: band hulls and one frame λ (design 09 §6, the normal preset's experiment
    /// — the X4 gate decides adoption).
    Hull,
    /// The ISO/IEC 11172-3 Annex C iteration loops (design 09 §6.9, D-0152) — measurement
    /// only, compiled in with the `experiments` feature alone (no preset, CLI or default).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    IsoLoop(crate::iso_loop::IsoParts),
}

/// Where the candidate window of [`QuantSearch::Hull`] sits (design 09 §6.1.1, task E-05c):
/// the window shift `h` (in scalefactor steps; `gg_c = gg1 + g·h`). Experiment flags until
/// X4; [`QuantSearch::Gain`] ignores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HullShift {
    /// `h = K/2` (E-05b; with the `K = 12` widening `h = 6`).
    Centered,
    /// (A) `h = 0`: the window is symmetric around the start step (the Hull path's
    /// default — D-0109).
    #[default]
    Zero,
    /// (B) `h = K/2`, then the units that took no hull edge while the frame estimate is
    /// under budget are rebuilt with `h = 0` and the sweep starts over — at most once per
    /// frame, and such a frame skips the `K = 12` widening.
    SlackRerun,
    /// (C1) `h = min(K/2, H_c)`, `H_c = min_b (SFMAX_b − sf_init_b)` over the scalefactor
    /// bands with energy: shift only as far as every such band keeps its start step.
    Headroom,
    /// (C2) `h = clamp(K/2 − ε̂, 0, K/2)`, `ε̂` = median of the last 8 chosen-point drifts
    /// (band mean of `s − s0`, finer `+`) of the channel's granules of the same block kind.
    ErrorAdaptive,
}

/// What the `K` widening of [`QuantSearch::Hull`] does in a frame that took no hull edge
/// while its estimate is under budget (`λ* = 0 ∧ R_est < B_f`, design 09 §6.3.1, task
/// E-05e). Experiment flags until X4; [`QuantSearch::Gain`] ignores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HullWiden {
    /// The 09 §6.3 rule as it was: `λ* < λ_prev/4 ∨ λ* > 4·λ_prev` → `K = 12` with the
    /// frame's [`HullShift`] window (the implementation default until X4).
    #[default]
    Legacy,
    /// A slack frame is not widened; other frames as [`HullWiden::Legacy`].
    NoWidenAtZero,
    /// A slack frame is rebuilt once with `K = 12` and every unit's gain moved `d_c` steps
    /// finer (`gg_c = gg1 − g·d_c`, `fine_steps`), then swept again; other frames as
    /// [`HullWiden::Legacy`].
    FineAtZero,
}

/// Start gain `gg1` of a [`QuantSearch::Hull`] unit (design 09 §6.1, task E-05e — D-0122,
/// T-29 finding C). [`QuantSearch::Gain`] ignores it.
///
/// Finding C: the two-point *linear* model `R(gg0)`, `R(gg0 + 4)` extrapolates a narrow-band
/// signal at a high rate far to the fine side (48 kHz 128 kbps: `gg1 − search_gg` median
/// −17), the window then sits where every 1–2 kHz candidate is over budget and the sweep
/// can only reach those bands' zero point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HullGg1 {
    /// The 09 §6.1 two-point linear model (the hull bytes before D-0122).
    Linear,
    /// The same two quantisations, log-domain model (`rate::start_point` with
    /// `log = true`) — the hull path's default from D-0122 ② to D-0147 ③. A unit with
    /// `R(gg0) = 0` (all bands under the mask, the model has no slope) starts at the 09 §5.3
    /// search instead (D-0131 ①, E-05f finding F).
    Log,
    /// The window centre is the 09 §5.3 gain search at the unit budget (more
    /// quantisations; the linear start when that search falls back) — the hull path's
    /// default (D-0147 ③, X4 after E-05g: 96·128 pass where `Log` did not).
    #[default]
    Search,
}

/// `K_N` of [`fine_steps`]: the half window of the `Zero` build whose finest point must stay.
const FINE_KN: i32 = K_NORMAL;

/// `d_c` of [`HullWiden::FineAtZero`] (09 §6.3.1): the finer shift of unit `u` in
/// scalefactor steps — `min(K_W/2, ⌊gg1/g⌋, min_b (sf_init_b + min(K_N/2, SFMAX_b −
/// sf_init_b)))` over the scalefactor bands with energy. The third term keeps the finest
/// point of the `K_N` window at `h = 0` inside the new window (its `s` stays `≥ 0`), the
/// second keeps `gg_c ≥ 0`.
pub(crate) fn fine_steps(u: &Unit) -> i32 {
    let g = if u.init.scale { 4 } else { 2 };
    let lay = &u.an.lay;
    fine_d(
        u.gg1,
        g,
        (0..lay.sf_bands())
            .filter(|&b| u.an.energy[b] > 0.0)
            .map(|b| (i32::from(u.init.sf[b]), i32::from(lay.sfmax(b)))),
    )
}

/// `d_c` of 09 §6.3.1 from `gg1`, `g` and the `(sf_init_b, SFMAX_b)` of the scalefactor
/// bands with energy.
pub(crate) fn fine_d(gg1: i32, g: i32, bands: impl Iterator<Item = (i32, i32)>) -> i32 {
    let keep = bands
        .map(|(sf, max)| sf + (FINE_KN / 2).min(max - sf))
        .min()
        .unwrap_or(i32::MAX);
    (K_WIDE / 2).min(gg1.max(0) / g).min(keep).max(0)
}

/// 09 §6.3.1 `slack_frame`: the sweep took no edge (`λ* = 0`) and its estimate is under
/// the budget.
pub(crate) fn slack_frame(took_edge: bool, r_est: i64, budget: i64) -> bool {
    !took_edge && r_est < budget
}

/// Scalefactor window `[lo, hi]` of a band (09 §6.1): `s0 = sf_init + shift`, `±k/2`, held
/// in `[0, SFMAX]` (empty above `SFMAX` collapses to `hi`).
pub(crate) fn sf_window(sf_init: i32, sfmax: i32, k: i32, shift: i32) -> (i32, i32) {
    let s0 = sf_init + shift;
    let hi = (s0 + k / 2).min(sfmax);
    ((s0 - k / 2).max(0).min(hi), hi)
}

/// Candidate window of the normal preset (09 §6.1).
pub const K_NORMAL: i32 = 6;
/// Widened window when `λ*` is far from the previous frame's (09 §6.3).
pub const K_WIDE: i32 = 12;
/// D-0141 ① (E-05g): largest `gg1 − gg0` the [`HullGg1::Log`] start is trusted for; above
/// it the unit starts at the 09 §5.3 search. Value 24 = `K_W · g` (`g = 2`), the wide
/// window's full width in gain steps (D-0143 ④ corrected D-0141's "half width" wording);
/// the 12/24/48 sweep is in E-05g `## 결과`.
pub const LOG_TRUST_JUMP: i32 = K_WIDE * 2;
/// Most points of a band: `K_WIDE + 1` scalefactors and band zero.
pub(crate) const MAX_PTS: usize = 14;
/// Most granules/channels of a frame (MPEG-1 stereo).
pub const MAX_UNITS: usize = 4;
/// `part2_3_length` is 12 bits.
pub const MAX_PART23: u32 = 4095;
/// Most `Δ` relaxations (09 §6.3, §8).
pub const MAX_RELAX: u32 = 64;
/// Most gap corrections (09 §6.6).
pub const MAX_GAP: u32 = 3;
/// `Δ` step `2^{1/4}` (≈ 1.5 dB).
const RELAX: f32 = 1.189_207_1;
/// `e` of the band-zero point.
pub(crate) const ZERO_E: i32 = i32::MAX;

/// One rate–distortion point of a band: `R` bits, NMR `D`, step exponent `e` ([`ZERO_E`] =
/// band zero).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    /// Band rate `R_b^min` (bits).
    pub r: u32,
    /// `N_b / M_b`.
    pub d: f32,
    /// Step exponent, or band zero.
    pub e: i32,
}

/// The lower convex hull of one band, `R` ascending (index 0 = cheapest), with the sweep
/// state.
#[derive(Debug, Clone, Copy)]
pub struct Band {
    pts: [Point; MAX_PTS],
    len: u8,
    /// Hull steps taken from the expensive end.
    steps: u8,
    /// Cheapest index allowed by the TNMR cap.
    floor: u8,
    /// E-08e measurement (tests): `(hi < SFMAX_b, a widened point was added)` of a
    /// `HeldWiden` band whose window coded nothing.
    #[cfg(all(test, feature = "experiments"))]
    widen: Option<(bool, bool)>,
}

impl Band {
    const EMPTY: Self = Self {
        pts: [Point {
            r: 0,
            d: 0.0,
            e: ZERO_E,
        }; MAX_PTS],
        len: 1,
        steps: 0,
        floor: 0,
        #[cfg(all(test, feature = "experiments"))]
        widen: None,
    };

    /// Index of the current point.
    fn at(&self) -> usize {
        usize::from(self.len - 1 - self.steps)
    }

    fn cur(&self) -> Point {
        self.pts[self.at()]
    }

    /// TNMR cap (09 §6.2): the cheapest point with `D ≤ Δ`; the finest if none.
    fn set_floor(&mut self, delta: f32) {
        let n = usize::from(self.len);
        let f = self.pts[..n]
            .iter()
            .position(|p| p.d <= delta)
            .unwrap_or(n - 1);
        #[allow(clippy::cast_possible_truncation)] // < 14
        {
            self.floor = f as u8;
        }
    }
}

/// Lower convex hull of `pts` (09 §6.2): sort by `(R, D, index)`, keep the smallest `D` of
/// each `R`, drop points that do not lower `D`, then the monotone chain (a middle point
/// with cross product ≤ 0 goes; cross products in `f64`).
pub fn lower_hull(pts: &[Point]) -> ([Point; MAX_PTS], usize) {
    let mut idx: [usize; MAX_PTS] = core::array::from_fn(|i| i);
    let order = &mut idx[..pts.len()];
    order.sort_by(|&i, &j| {
        pts[i]
            .r
            .cmp(&pts[j].r)
            .then(pts[i].d.total_cmp(&pts[j].d))
            .then(i.cmp(&j))
    });
    let mut out = [pts[0]; MAX_PTS];
    let mut n = 0usize;
    for &i in order.iter() {
        let p = pts[i];
        // Same R: the first (smallest D) stays. Dominated: not below the last D.
        if n > 0 && (out[n - 1].r == p.r || p.d >= out[n - 1].d) {
            continue;
        }
        while n >= 2 && cross(out[n - 2], out[n - 1], p) <= 0.0 {
            n -= 1;
        }
        out[n] = p;
        n += 1;
    }
    (out, n)
}

/// Apply a band-zero rule (design 14 §3.2) to a band's candidate points, `pts[0]` = the
/// band-zero point `(0, D_0)`: returns the points the hull is then built from (09 §6.2
/// re-sorts them, so the order of the rest does not matter).
pub(crate) fn zero_rule_points(pts: &mut [Point], rule: ZeroRule) -> &[Point] {
    match rule {
        ZeroRule::Keep => pts,
        // Held on: an audible band (`D_0 > 1`) keeps a coded point — unless it has none.
        ZeroRule::Hyst {
            on: true,
            hold: true,
        } => {
            if pts[0].d > 1.0 && pts.len() > 1 {
                &pts[1..]
            } else {
                pts
            }
        }
        // Held off (14 §3.2), or zero-coded by the M/S reassignment (12 §2.3.1): the
        // band-zero point alone, its `D` kept.
        // `Audible` held off (14 §3.2.1) likewise.
        ZeroRule::Hyst {
            on: false,
            hold: true,
        }
        | ZeroRule::Only
        | ZeroRule::Held { on: false } => &pts[..1],
        ZeroRule::Hyst { on, hold: false } => {
            pts[0].d *= if on { OFF_SCALE } else { ON_SCALE };
            pts
        }
        // 14 §3.2.1 `Audible` held on an audible granule: no `D_0 > 1` test (14 §3.2.2
        // `AudibleRelease` likewise; its window was widened by the builder).
        ZeroRule::Held { on: true } => {
            if pts.len() > 1 {
                &pts[1..]
            } else {
                pts
            }
        }
        #[cfg(feature = "experiments")]
        ZeroRule::HeldWiden => {
            if pts.len() > 1 {
                &pts[1..]
            } else {
                pts
            }
        }
        // 14 §3.2.2 strong entry: the unheld off band of §3.2.
        #[cfg(feature = "experiments")]
        ZeroRule::Release => {
            pts[0].d *= ON_SCALE;
            pts
        }
        ZeroRule::Scale(f) => {
            pts[0].d *= f;
            pts
        }
        ZeroRule::Forced => {
            pts[0].d = 0.0;
            &pts[..1]
        }
    }
}

/// `(a − o) × (b − o)` in `f64` with `x = R`, `y = D`.
fn cross(o: Point, a: Point, b: Point) -> f64 {
    let (ox, oy) = (f64::from(o.r), f64::from(o.d));
    (f64::from(a.r) - ox) * (f64::from(b.d) - oy) - (f64::from(a.d) - oy) * (f64::from(b.r) - ox)
}

/// Slope `μ` of hull step `j` of `band` (from the expensive end): distortion saved per bit.
fn mu(band: &Band, j: usize) -> f64 {
    let hi = band.pts[usize::from(band.len) - 1 - j];
    let lo = band.pts[usize::from(band.len) - 2 - j];
    (f64::from(lo.d) - f64::from(hi.d)) / (f64::from(hi.r) - f64::from(lo.r))
}

/// Inputs of one granule/channel (built by the frame coder, K-independent).
pub struct Unit {
    /// Analysed spectrum (Huffman order) and its band layout.
    pub an: Analysed,
    /// Band mask `M_b` (0 replaced by `E_b·10⁻⁹`).
    pub mask: [f32; MAX_BANDS],
    /// Closed-form initialisation.
    pub init: Init,
    /// Its representation (part-2 estimate of the sweep).
    pub sfc: Scalefac,
    /// Linear-model start gain (09 §6.1).
    pub gg1: i32,
    /// Quantisations spent so far (start point and candidates).
    pub quantizations: u32,
    /// `ε̂` of [`HullShift::ErrorAdaptive`] (set by the frame coder; 0 otherwise).
    pub eps_hat: i32,
    /// Band-zero point rule per band (design 14 §3, E-08b; set by the frame coder, all
    /// [`ZeroRule::Keep`] otherwise).
    pub zero: [ZeroRule; MAX_BANDS],
    /// Cost of the scalefactor-less bands (long sfb 21, short sfb 12; design 16 §6.2,
    /// E-10b; set by the frame coder, weight 1 otherwise).
    pub w21: Sfb21Cost,
    /// Scalefactor representation by bits (09 §6.5.1, E-05d; set by the frame coder,
    /// `None` = the rules).
    pub sf_repr: Option<ReprSet>,
    /// Bands whose coded candidates are kept for [`FrameOut::zone_x`] (14 §3.2.1 (iii)
    /// `Smoothed`; set by the frame coder, [`NO_TRACK`] = none).
    pub track: [u8; 3],
    /// E-05b experiment (tests): keep `gg_c = gg1` (no window shift, 09 §6.1 `h = 0`).
    #[cfg(test)]
    pub no_shift: bool,
}

/// [`Unit::track`] entry for "no band".
pub(crate) const NO_TRACK: u8 = u8::MAX;

impl Unit {
    /// Initialise (09 §5.2 done by the caller) and find `gg1` by `rule` ([`HullGg1`]): with
    /// at most two quantisations `R(gg0)`, `R(gg0 + 4)` and the linear or log model to the
    /// per-unit budget, or by the 09 §5.3 search. Below the 8206 floor the model start moves
    /// up to it (the window would hold no codable step).
    pub fn new(
        an: Analysed,
        mask: &[f32; MAX_BANDS],
        init: Init,
        sfc: Scalefac,
        unit_budget: u32,
        rule: HullGg1,
        resv_full: bool,
    ) -> Self {
        let mask = core::array::from_fn(|b| {
            if mask[b] > 0.0 {
                mask[b]
            } else {
                an.energy[b] * 1e-9
            }
        });
        let silent = an.energy.iter().all(|&e| e <= 0.0);
        let mut q = 0;
        let searched = if !silent && rule == HullGg1::Search {
            let f = rate::search_gg(&an, &sfc, init.gg0, unit_budget, None, an.lay.row);
            q += f.quantizations;
            (!f.fallback).then_some(i32::from(f.gg))
        } else {
            None
        };
        let gg1 = if silent {
            i32::from(init.gg0)
        } else if let Some(g) = searched {
            g
        } else {
            let floor = rate::over_floor(&an, &sfc).min(255);
            let g0 = i32::from(init.gg0).max(floor);
            q += 1;
            match rate::rate_at(&an, &sfc, g0, an.lay.row) {
                None => g0,
                Some(r0) => {
                    let r4 = if g0 <= 251 {
                        q += 1;
                        rate::rate_at(&an, &sfc, g0 + 4, an.lay.row).unwrap_or(r0)
                    } else {
                        r0
                    };
                    let log = rule == HullGg1::Log;
                    let lin_or_log = rate::start_point(g0, r0, r4, unit_budget, log).max(floor);
                    // D-0131 ① (E-05f, T-34 finding F): a unit under its masks (09 §5.2
                    // `init` zeroes every band, `gg0 = 255`) gives `R0 = R4 = 0` — the log
                    // model has no slope there and its minimum slope lands `gg1` ≈ 243,
                    // where every window candidate quantises to zero and the CBR budget is
                    // thrown away. Such a `Log` unit starts at the 09 §5.3 search instead
                    // (the linear start when that search falls back); D-0131 ②: under CBR
                    // the floor is coded, not left at zero. D-0143 ① withdrew D-0141 ② ("only
                    // while the reservoir is full"): the release frame coder always passes
                    // `resv_full = true` (the E-05f rule); other values are E-05g test
                    // prototypes only.
                    //
                    // D-0141 ① (E-05g, T-40 finding G): an `R0 > 0` `Log` start more than
                    // [`LOG_TRUST_JUMP`] above the model point (a far extrapolation of the
                    // concave `ln R(gg)`, e.g. a loud onset after a quiet granule: gg0 162,
                    // R0 3577, B 504 → gg1 245, where every window candidate is zero) also
                    // starts at the 09 §5.3 search.
                    #[cfg(test)]
                    let legacy = crate::e05f_tests::legacy_log();
                    #[cfg(not(test))]
                    let legacy = false;
                    #[cfg(test)]
                    let jump = crate::e05g_tests::jump();
                    #[cfg(not(test))]
                    let jump = LOG_TRUST_JUMP;
                    let floor_search = r0 == 0 && resv_full && !legacy;
                    let far = r0 > 0 && lin_or_log - g0 > jump;
                    let gg1 = if log && (floor_search || far) {
                        let lin = rate::start_point(g0, r0, r4, unit_budget, false).max(floor);
                        let f = rate::search_gg(&an, &sfc, init.gg0, unit_budget, None, an.lay.row);
                        q += f.quantizations;
                        if f.fallback {
                            lin
                        } else {
                            i32::from(f.gg)
                        }
                    } else {
                        lin_or_log
                    };
                    #[cfg(test)]
                    crate::e05g_tests::count(log && far, log && floor_search);
                    #[cfg(test)]
                    crate::e05f_tests::log_start(g0, r0, r4, unit_budget, gg1, rule);
                    #[cfg(test)]
                    crate::e05g_tests::start(i32::from(init.gg0), g0, r0, r4, unit_budget, gg1);
                    gg1
                }
            }
        };
        #[cfg(test)]
        crate::e05g_tests::unit(i32::from(init.gg0), gg1, unit_budget);
        Self {
            an,
            mask,
            init,
            sfc,
            gg1,
            quantizations: q,
            eps_hat: 0,
            zero: [ZeroRule::Keep; MAX_BANDS],
            w21: Sfb21Cost::ONE,
            sf_repr: None,
            track: [NO_TRACK; 3],
            #[cfg(test)]
            no_shift: false,
        }
    }
}

/// `H_c` of [`HullShift::Headroom`]: the smallest `SFMAX_b − sf_init_b` over the
/// scalefactor bands with energy (`K_WIDE/2` when there is none).
fn headroom(u: &Unit) -> i32 {
    let lay = &u.an.lay;
    (0..lay.sf_bands())
        .filter(|&b| u.an.energy[b] > 0.0)
        .map(|b| i32::from(lay.sfmax(b)) - i32::from(u.init.sf[b]))
        .min()
        .unwrap_or(K_WIDE / 2)
}

/// Window shift `h` (scalefactor steps) of the first candidate build for window `k`
/// (09 §6.1.1).
fn first_shift(u: &Unit, k: i32, mode: HullShift) -> i32 {
    let half = k / 2;
    match mode {
        HullShift::Centered | HullShift::SlackRerun => half,
        HullShift::Zero => 0,
        HullShift::Headroom => half.min(headroom(u)).max(0),
        HullShift::ErrorAdaptive => (half - u.eps_hat).clamp(0, half),
    }
}

/// Candidate hulls of one unit for window `k` and shift `h` (09 §6.1–§6.2).
#[derive(Clone, Copy)]
struct Hulls {
    /// `gg_c`.
    gg: i32,
    bands: [Band; MAX_BANDS],
    n: usize,
    /// The [`Unit::track`] bands: their band-zero `D` before the rule and the lower hull of
    /// their coded candidates (`J_on` at any `λ` is its least `D + λR`).
    zone: [ZoneCand; 3],
}

/// Coded candidates of one tracked band (14 §3.2.1 (iii)).
#[derive(Clone, Copy)]
pub(crate) struct ZoneCand {
    /// The band-zero point's `D` before the rule.
    pub(crate) d0: f32,
    /// Lower hull of the coded candidates.
    pub(crate) pts: [Point; MAX_PTS],
    /// Points in [`Self::pts`] (0 = the band has no coded candidate).
    pub(crate) n: u8,
}

impl ZoneCand {
    pub(crate) const EMPTY: Self = Self {
        d0: 0.0,
        pts: [Point {
            r: 0,
            d: 0.0,
            e: ZERO_E,
        }; MAX_PTS],
        n: 0,
    };

    /// From a band's candidates (`pts[0]` = band zero) with the sfb 21 weight `w` (16 §6.2,
    /// as the hull applies it).
    fn of(pts: &[Point], w: f32) -> Self {
        let mut z = Self::EMPTY;
        z.d0 = pts[0].d * w;
        if pts.len() > 1 {
            let mut c = [pts[0]; MAX_PTS];
            for (o, p) in c.iter_mut().zip(&pts[1..]) {
                *o = Point { d: p.d * w, ..*p };
            }
            let (h, len) = lower_hull(&c[..pts.len() - 1]);
            z.pts = h;
            #[allow(clippy::cast_possible_truncation)] // ≤ 13
            {
                z.n = len as u8;
            }
        }
        z
    }

    /// `x = ln(J_on/D_0)` at `lambda` ([`crate::bandwidth::smooth_x`]); `J_on` in `f64`.
    pub(crate) fn x(&self, lambda: f64) -> f32 {
        let j = self.pts[..usize::from(self.n)]
            .iter()
            .map(|p| f64::from(p.d) + lambda * f64::from(p.r))
            .reduce(f64::min);
        #[allow(clippy::cast_possible_truncation)] // a cost ratio, f32 is enough
        crate::bandwidth::smooth_x(self.d0, j.map(|j| j as f32))
    }
}

/// A coded-on rule of 14 §3.2.1–§3.2.2: steps that quantise the whole band to zero are not
/// candidates.
fn held_on(rule: ZeroRule) -> bool {
    match rule {
        ZeroRule::Held { on: true } => true,
        #[cfg(feature = "experiments")]
        ZeroRule::HeldWiden => true,
        _ => false,
    }
}

/// Quantise the `lines` of `u` at exponent `e` into `ix` (09 §2.5): the band noise, or
/// `None` when a line overflows the Huffman range.
#[allow(clippy::many_single_char_names)] // 09 §2.5 names (e, q, x, d)
fn quantise_band(
    u: &Unit,
    lines: core::ops::Range<usize>,
    e: i32,
    ix: &mut [i32; 576],
) -> Option<f32> {
    let st = step34(e);
    let gn = gain(e);
    let mut noise = 0.0f32;
    for i in lines {
        let q = quant(u.an.a[i], st)?;
        #[allow(clippy::cast_possible_wrap)] // ≤ 8206
        {
            ix[i] = q as i32;
        }
        // 09 §2.5, as `rate::band_noise_in`.
        let x = u.an.x[i];
        #[allow(clippy::cast_possible_truncation)] // ≤ 8206
        let d = if q == 0 {
            x
        } else {
            x.abs() - pow43(q as u16) * gn
        };
        noise += d * d;
    }
    Some(noise)
}

/// 14 §3.2.2 (E-08e) widening of a `HeldWiden` band `b` whose window `[lo, hi]` coded
/// nothing: quantise `s = hi + 1 ..= SFMAX_b` at `global_gain` `gg` and return the first
/// (the coarsest) step with a non-zero line and a Huffman code; `None` is exception E1.
/// Also `(hi < SFMAX_b, found)` for the E-08e measurement.
#[cfg(feature = "experiments")]
#[allow(clippy::many_single_char_names)] // 09 §6.1 names (u, b, g, s, e, p)
fn widen_point(
    u: &Unit,
    b: usize,
    gg: i32,
    hi: i32,
    ix: &mut [i32; 576],
    lines_quantised: &mut u32,
) -> (Option<Point>, (bool, bool)) {
    let lay = &u.an.lay;
    let g = if u.init.scale { 4 } else { 2 };
    let lines = lay.band(b);
    let sfmax = i32::from(lay.sfmax(b));
    for s in hi + 1..=sfmax {
        let e = gg - 210 - lay.sbg_offset(b) - g * s;
        let noise = quantise_band(u, lines.clone(), e, ix);
        #[allow(clippy::cast_possible_truncation)] // ≤ 576
        {
            *lines_quantised += lines.len() as u32;
        }
        let Some(noise) = noise else { continue };
        if ix[lines.clone()].iter().all(|&v| v == 0) {
            continue;
        }
        let Some(r) = huffman::band_min_bits(&ix[lines.clone()]) else {
            continue;
        };
        let p = Point {
            r,
            d: noise / u.mask[b],
            e,
        };
        return (Some(p), (true, true));
    }
    (None, (hi < sfmax, false))
}

#[allow(clippy::many_single_char_names)] // 09 §6.1 names (g, k, s, e, m)
fn build(u: &Unit, k: i32, h: i32, lines_quantised: &mut u32) -> Hulls {
    let lay = &u.an.lay;
    let g = if u.init.scale { 4 } else { 2 };
    #[cfg(test)]
    let h = if u.no_shift { 0 } else { h };
    let gg = (u.gg1 + g * h).clamp(0, 255);
    let shift = (gg - u.gg1) / g;
    let mut bands = [Band::EMPTY; MAX_BANDS];
    let mut zone = [ZoneCand::EMPTY; 3];
    for (b, band) in bands.iter_mut().enumerate().take(lay.bands()) {
        let e_b = u.an.energy[b];
        if e_b <= 0.0 || u.zero[b] == ZeroRule::Forced {
            continue; // the band-zero point (0, 0) only (14 §3.4: D = 0 when forced)
        }
        let m = u.mask[b];
        let mut pts = [Point {
            r: 0,
            d: e_b / m,
            e: ZERO_E,
        }; MAX_PTS];
        let mut n = 1;
        let (lo, hi) = if b < lay.sf_bands() {
            sf_window(i32::from(u.init.sf[b]), i32::from(lay.sfmax(b)), k, shift)
        } else {
            (0, 0)
        };
        let lines = lay.band(b);
        let held_on = held_on(u.zero[b]);
        let mut ix = [0i32; 576];
        for s in lo..=hi {
            let e = gg - 210 - lay.sbg_offset(b) - g * s;
            let noise = quantise_band(u, lines.clone(), e, &mut ix);
            #[allow(clippy::cast_possible_truncation)] // ≤ 576
            {
                *lines_quantised += lines.len() as u32;
            }
            // 14 §3.2.1 `Audible` held on: a step that quantises the whole band to zero
            // codes nothing — it is the band-zero point in disguise and goes with it (else
            // the sweep or the gap correction can still land on "off").
            let Some(noise) = noise else { continue };
            if held_on && ix[lines.clone()].iter().all(|&v| v == 0) {
                continue;
            }
            let Some(r) = huffman::band_min_bits(&ix[lines.clone()]) else {
                continue;
            };
            pts[n] = Point { r, d: noise / m, e };
            n += 1;
        }
        // 14 §3.2.2 (E-08e) `AudibleRelease` held on with no coded point in the window:
        // widen towards finer scalefactors `hi + 1 ..= SFMAX_b` and add the first (the
        // coarsest) step that codes a non-zero line; none — exception E1, the band-zero
        // point stays (`zero_rule_points` keeps it when it is alone).
        #[cfg(feature = "experiments")]
        if n == 1 && u.zero[b] == ZeroRule::HeldWiden && b < lay.sf_bands() {
            let (p, widen) = widen_point(u, b, gg, hi, &mut ix, lines_quantised);
            if let Some(p) = p {
                pts[n] = p;
                n += 1;
            }
            #[cfg(test)]
            {
                band.widen = Some(widen);
            }
            #[cfg(not(test))]
            let _ = widen;
        }
        // 16 §6.2 (E-10b): sfb 21 (short sfb 12) — `D·w21` on every point, band zero
        // included (the hull keeps its shape, the slopes scale); `ignore` keeps only the
        // `global_gain`-step point with `D = 0` (the band-zero point if it cannot be coded).
        let sub = b >= lay.sf_bands();
        if let Some(i) = u.track.iter().position(|&t| usize::from(t) == b) {
            let w = match u.w21 {
                Sfb21Cost::Weight(w) if sub && !u.w21.is_one() => w,
                _ => 1.0,
            };
            zone[i] = ZoneCand::of(&pts[..n], w);
        }
        let (h, len) = match u.w21 {
            Sfb21Cost::Ignore if sub => {
                let p = if n > 1 { pts[1] } else { pts[0] };
                lower_hull(&[Point { d: 0.0, ..p }])
            }
            Sfb21Cost::Weight(w) if sub && !u.w21.is_one() => {
                for p in &mut pts[..n] {
                    p.d *= w;
                }
                lower_hull(zero_rule_points(&mut pts[..n], u.zero[b]))
            }
            _ => lower_hull(zero_rule_points(&mut pts[..n], u.zero[b])),
        };
        band.pts = h;
        #[allow(clippy::cast_possible_truncation)] // ≤ 14
        {
            band.len = len as u8;
        }
    }
    Hulls {
        gg,
        bands,
        n: lay.bands(),
        zone,
    }
}

/// Lower hulls of every band of `u` for window `k` (first shift of `mode`), cheapest point
/// first — the outer layer's planning curves (design 13 §2.3, E-07b; `K_NORMAL` or the reduced
/// `K = 3` of 13 §2.2).
#[cfg(feature = "experiments")]
pub(crate) fn plan_points(u: &Unit, k: i32, mode: HullShift) -> Vec<([Point; MAX_PTS], u8)> {
    let mut lines = 0;
    let h = build(u, k, first_shift(u, k, mode), &mut lines);
    h.bands[..h.n].iter().map(|b| (b.pts, b.len)).collect()
}

/// Hull points `(R, D)` (cheapest first) and step slopes `μ` (from the expensive end) of
/// band `b` built with window `K_NORMAL` and no shift (E-10b tests).
#[cfg(test)]
pub(crate) fn band_hull(u: &Unit, b: usize) -> (Vec<(u32, f32)>, Vec<f64>) {
    let mut lines = 0;
    let h = build(u, K_NORMAL, 0, &mut lines);
    let band = &h.bands[b];
    let n = usize::from(band.len);
    let pts = band.pts[..n].iter().map(|p| (p.r, p.d)).collect();
    let mus = (0..n - 1).map(|j| mu(band, j)).collect();
    (pts, mus)
}

/// Points (cheapest first) of band `b` built with window `K_NORMAL` and no shift, the
/// unit's `global_gain` and the top `hi` of the band's 09 §6.1 window (E-08e tests).
#[cfg(all(test, feature = "experiments"))]
pub(crate) fn band_points(u: &Unit, b: usize) -> (Vec<Point>, i32, i32) {
    let mut lines = 0;
    let h = build(u, K_NORMAL, 0, &mut lines);
    let g = if u.init.scale { 4 } else { 2 };
    let shift = (h.gg - u.gg1) / g;
    let lay = &u.an.lay;
    let (_, hi) = sf_window(
        i32::from(u.init.sf[b]),
        i32::from(lay.sfmax(b)),
        K_NORMAL,
        shift,
    );
    let band = &h.bands[b];
    (band.pts[..usize::from(band.len)].to_vec(), h.gg, hi)
}

/// Probe row (E-05c finding A diagnosis, tests only).
#[cfg(test)]
#[derive(Debug, Clone, Copy)]
#[allow(missing_docs, dead_code)]
pub struct ProbeRow {
    pub c: u8,
    pub b: u8,
    pub len: u8,
    pub at: u8,
    pub floor: u8,
    pub zero: bool,
    pub d_zero: f32,
    pub d_cur: f32,
    pub d_fine: f32,
    pub r_fine: u32,
    pub energy: f32,
    pub mask: f32,
    pub lambda: f64,
    pub sf_init: u8,
    pub sfmax: u8,
    pub shift: i8,
}

#[cfg(test)]
extern crate std;
#[cfg(test)]
std::thread_local! {
    /// Probe rows of every frame (tests only).
    pub static PROBE: core::cell::RefCell<Vec<ProbeRow>> = const { core::cell::RefCell::new(Vec::new()) };
}

/// One hull edge: step `j` (from the expensive end) of band `b` of unit `c`.
#[derive(Debug, Clone, Copy)]
struct Edge {
    mu: f64,
    c: u8,
    b: u8,
    j: u8,
}

/// A coded granule/channel.
#[derive(Debug, Clone, Copy)]
pub struct Coded {
    /// Quantised values (Huffman order).
    pub ix: [i32; 576],
    /// `global_gain`.
    pub gg: u8,
    /// Scalefactor representation (with `scfsi` for granule 1 after [`code_frame`]).
    pub sfc: Scalefac,
    /// Huffman plan.
    pub plan: HuffPlan,
}

impl Coded {
    /// Part 2 + part 3 bits.
    pub fn bits(&self) -> u32 {
        self.sfc.part2 + self.plan.bits
    }
}

/// What one frame's E-05 coding did (tests report these; 09 §9 ⑥).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HullStats {
    /// Gap corrections run (0–3).
    pub gap: u32,
    /// `Δ` relaxations (0–64).
    pub relax: u32,
    /// The fallback path ran.
    pub fallback: bool,
    /// A unit was over 4095 bits and gave up edges.
    pub capped: bool,
    /// The candidates were rebuilt with `K = 12`.
    pub widened: bool,
    /// [`HullShift::SlackRerun`] rebuilt slack units with `h = 0` (09 §6.1.1 (B)).
    pub rerun: bool,
    /// [`HullWiden::FineAtZero`] rebuilt the slack frame finer with `K = 12` (09 §6.3.1).
    pub fine: bool,
    /// The first sweep's frame was slack: no edge taken and the estimate under budget
    /// (09 §6.3.1 `slack_frame`).
    pub slack: bool,
    /// The (last) sweep took no edge (`λ* = 0`, before the gap correction).
    pub no_edge: bool,
    /// Frame rate estimated by the sweep at its end, and the real one after finalising.
    pub est: i64,
    /// Real frame bits.
    pub used: u32,
    /// Frame budget.
    pub budget: u32,
    /// Real frame bits after the first finalisation and after each gap correction, and the
    /// sweep's estimate at those points.
    pub trace: [(u32, i64); 4],
    /// Whole-granule quantisations of the start points.
    pub quantizations: u32,
    /// Lines quantised for candidates (÷ 576 = granule-equivalent quantisations;
    /// finalising not counted).
    pub cand_lines: u32,
    /// The sweep's `R` after each consumed edge never rose (09 §9 ⑥ monotone `R(λ)`).
    pub monotone: bool,
}

/// Result of [`code_frame`].
pub struct FrameOut {
    /// Coded units, `c = gr·nch + ch`.
    pub coded: Vec<Coded>,
    /// `λ*` of the sweep (0 when no edge was taken).
    pub lambda: f64,
    /// `μ` of the next edge (R-05's marginal cost, 09 §6 output; read by E-07).
    #[allow(dead_code)]
    pub slope_at_budget: f64,
    /// Statistics (tests).
    #[cfg_attr(not(test), allow(dead_code))]
    pub stats: HullStats,
    /// Chosen-point drift per unit ([`HullShift::ErrorAdaptive`]'s history).
    pub drift: Vec<Option<i8>>,
    /// `x = ln(J_on/D_0)` at the final `λ*` of each unit's [`Unit::track`] bands (14 §3.2.1
    /// (iii); 0 where nothing is tracked).
    pub zone_x: Vec<[f32; 3]>,
}

/// Sweep state over all units.
struct Sweep {
    hulls: Vec<Hulls>,
    edges: Vec<Edge>,
    part2: Vec<u32>,
}

impl Sweep {
    fn new(units: &[Unit], k: i32, mode: HullShift, lines: &mut u32) -> Self {
        let hulls: Vec<Hulls> = units
            .iter()
            .map(|u| build(u, k, first_shift(u, k, mode), lines))
            .collect();
        Self::from_hulls(units, hulls)
    }

    fn from_hulls(units: &[Unit], hulls: Vec<Hulls>) -> Self {
        let mut edges = Vec::new();
        for (c, h) in hulls.iter().enumerate() {
            for (b, band) in h.bands.iter().enumerate().take(h.n) {
                for j in 0..usize::from(band.len) - 1 {
                    #[allow(clippy::cast_possible_truncation)] // c < 4, b < 39, j < 13
                    edges.push(Edge {
                        mu: mu(band, j),
                        c: c as u8,
                        b: b as u8,
                        j: j as u8,
                    });
                }
            }
        }
        // 09 §8: key (μ, c, b, j) — deterministic order for equal slopes too.
        edges.sort_by(|x, y| {
            x.mu.total_cmp(&y.mu)
                .then(x.c.cmp(&y.c))
                .then(x.b.cmp(&y.b))
                .then(x.j.cmp(&y.j))
        });
        let part2 = units.iter().map(|u| u.sfc.part2).collect();
        Self {
            hulls,
            edges,
            part2,
        }
    }

    /// Reset to the expensive ends with TNMR cap `delta`.
    fn reset(&mut self, delta: f32) {
        for h in &mut self.hulls {
            for band in h.bands.iter_mut().take(h.n) {
                band.steps = 0;
                band.set_floor(delta);
            }
        }
    }

    /// Replace the coded `ignore` bands (16 §6.2) by band zero; whether any changed.
    fn zero_ignored(&mut self, units: &[Unit]) -> bool {
        let mut any = false;
        for (u, h) in units.iter().zip(&mut self.hulls) {
            if u.w21 != Sfb21Cost::Ignore {
                continue;
            }
            for band in h.bands.iter_mut().take(h.n).skip(u.an.lay.sf_bands()) {
                if band.cur().e != ZERO_E {
                    *band = Band::EMPTY;
                    any = true;
                }
            }
        }
        any
    }

    fn uncap(&mut self) {
        for h in &mut self.hulls {
            for band in h.bands.iter_mut().take(h.n) {
                band.floor = 0;
            }
        }
    }

    /// Estimated frame rate: band rates of the current points + part-2 estimates.
    fn estimate(&self) -> i64 {
        let mut r = 0i64;
        for (h, &p2) in self.hulls.iter().zip(&self.part2) {
            r += i64::from(p2);
            for band in h.bands.iter().take(h.n) {
                r += i64::from(band.cur().r);
            }
        }
        r
    }

    /// Take edge `e` if it is the band's next step and stays at or above the floor;
    /// returns the bits saved.
    fn take(&mut self, e: Edge) -> Option<u32> {
        let band = &mut self.hulls[usize::from(e.c)].bands[usize::from(e.b)];
        if e.j != band.steps || band.at() == 0 || band.at() - 1 < usize::from(band.floor) {
            return None;
        }
        let hi = band.cur().r;
        band.steps += 1;
        Some(hi - band.cur().r)
    }

    /// Consume edges from `*cursor` until `*r ≤ target`; returns the last `μ` taken.
    fn run(
        &mut self,
        cursor: &mut usize,
        r: &mut i64,
        target: i64,
        changed: &mut [bool; MAX_UNITS],
        monotone: &mut bool,
    ) -> Option<f64> {
        let mut last = None;
        while *r > target && *cursor < self.edges.len() {
            let e = self.edges[*cursor];
            *cursor += 1;
            if let Some(saved) = self.take(e) {
                let before = *r;
                *r -= i64::from(saved);
                *monotone &= *r <= before;
                changed[usize::from(e.c)] = true;
                last = Some(e.mu);
            }
        }
        last
    }

    /// The sweep of 09 §6.3 down to `target` from the current state: take edges from
    /// `*cursor`; if the TNMR cap stops it above the target, `Δ ← Δ·2^{1/4}` and start over
    /// from the expensive ends (at most [`MAX_RELAX`] relaxations per frame in all).
    /// Returns the last `μ` taken.
    fn sweep_to(
        &mut self,
        target: i64,
        cursor: &mut usize,
        r: &mut i64,
        delta: &mut f32,
        stats: &mut HullStats,
    ) -> Option<f64> {
        let mut changed = [false; MAX_UNITS];
        loop {
            let last = self.run(cursor, r, target, &mut changed, &mut stats.monotone);
            if *r <= target || stats.relax == MAX_RELAX {
                return last;
            }
            *delta *= RELAX;
            stats.relax += 1;
            self.reset(*delta);
            *cursor = 0;
            *r = self.estimate();
        }
    }

    /// Hull positions of every band of every unit (to find the units a sweep changed).
    fn state(&self) -> Vec<[u8; MAX_BANDS]> {
        self.hulls
            .iter()
            .map(|h| core::array::from_fn(|b| h.bands[b].steps))
            .collect()
    }

    /// `μ` of the next edge that could be taken from `cursor`.
    fn next_mu(&self, cursor: usize) -> Option<f64> {
        self.edges[cursor..].iter().find_map(|e| {
            let band = &self.hulls[usize::from(e.c)].bands[usize::from(e.b)];
            (e.j == band.steps && band.at() > usize::from(band.floor)).then_some(e.mu)
        })
    }
}

/// The `K_NORMAL` hulls of a set of units (built for the M/S decision, handed to
/// [`code_frame`] so the chosen mode's sweep does not build them again).
pub struct Prebuilt {
    hulls: Vec<Hulls>,
    lines: u32,
}

/// Hull floor of the Lagrangian cost at `λ` (design 12 §3.3 `hull_cost`) over the first
/// candidate build of `mode` (the one [`code_frame`] starts from): per unit
/// `Σ_b min_{p ∈ hull_b} (D_p + λ·R_p) + λ·part2_est`, `f64`, units then bands ascending;
/// the band-zero point is on the hull. `capped` (12 §3.3 as written): only the points the
/// TNMR cap of 09 §6.2 at `Δ = 1` allows — from the cheapest with `D ≤ 1` up, or the finest
/// alone when none. Also returns the hulls.
pub fn floor_cost(units: &[Unit], lambda: f64, capped: bool, mode: HullShift) -> (f64, Prebuilt) {
    let mut lines = 0;
    let mut j = 0.0f64;
    let hulls: Vec<Hulls> = units
        .iter()
        .map(|u| {
            let h = build(u, K_NORMAL, first_shift(u, K_NORMAL, mode), &mut lines);
            for band in h.bands.iter().take(h.n) {
                let mut b = *band;
                b.set_floor(if capped { 1.0 } else { f32::INFINITY });
                let best = b.pts[usize::from(b.floor)..usize::from(b.len)]
                    .iter()
                    .map(|p| f64::from(p.d) + lambda * f64::from(p.r))
                    .fold(f64::INFINITY, f64::min);
                j += best;
            }
            j += lambda * f64::from(u.sfc.part2);
            h
        })
        .collect();
    (j, Prebuilt { hulls, lines })
}

/// Requantise unit `u` at its chosen points (09 §6.4).
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::needless_range_loop // b indexes the hull bands, sf, zero and the layout
)]
fn finalize(u: &Unit, h: &Hulls, gr0: Option<&Scalefac>) -> Coded {
    let lay = &u.an.lay;
    let g = if u.init.scale { 4 } else { 2 };
    let mut sf = [0u8; MAX_BANDS];
    let mut zero = [false; MAX_BANDS];
    for b in 0..h.n {
        let p = h.bands[b].cur();
        if p.e == ZERO_E {
            zero[b] = true;
        } else if b < lay.sf_bands() {
            // e = gg − 210 − sbg − g·s exactly (candidates are on the g grid).
            sf[b] = ((h.gg - 210 - lay.sbg_offset(b) - p.e) / g) as u8;
        }
    }
    let sfc = if lay.is_short() {
        rate::represent_short(&sf, u.init.scale, lay.sbg)
    } else {
        rate::represent(&sf, u.init.scale)
    };
    let mut ix = [0i32; 576];
    for b in 0..h.n {
        if zero[b] {
            continue;
        }
        let st = step34(sfc.exponent(h.gg, b));
        for i in lay.band(b) {
            // Candidates were checked against 8206; the representation keeps every step.
            let q = quant(u.an.a[i], st).unwrap_or(0) as i32;
            ix[i] = if u.an.x[i] < 0.0 { -q } else { q };
        }
    }
    let silent = ix.iter().all(|&v| v == 0);
    let plan = if lay.block == BlockType::Normal {
        huffman::plan_exact(&ix, lay.row)
    } else {
        huffman::plan_block(&ix, lay.row, lay.block)
    }
    .unwrap_or(HuffPlan::ZERO);
    let gg = h.gg.clamp(0, 255) as u8;
    if silent {
        // Nothing coded: send no scalefactors (02 §6.5). The block kind stays on the
        // representation so that `rate::with_scfsi` never shares scalefactors across a
        // SHORT granule (11172-3 2.4.3.4; E-05i — an all-zero `short = false` let granule 1
        // of a SHORT/STOP pair take `scfsi`). The steps are the same either way (all zero).
        return Coded {
            ix,
            gg,
            sfc: Scalefac {
                short: lay.is_short(),
                ..Scalefac::ZERO
            },
            plan,
        };
    }
    // 09 §6.5.1: after the finalisation (§6.4), before the gap correction (§6.6) — the
    // choice never raises the unit's bits. Granule 1 counts part 2 with granule 0's `scfsi`.
    if let Some(set) = u.sf_repr {
        if let Some(c) = sfrepr::choose(
            &u.an,
            i32::from(gg),
            &sfc,
            &ix,
            &plan,
            set,
            Count::Exact,
            gr0,
        ) {
            return Coded {
                ix: c.ix,
                gg,
                sfc: c.sfc,
                plan: c.plan,
            };
        }
    }
    Coded { ix, gg, sfc, plan }
}

/// Zero band `b` of a coded unit and count its Huffman bits again (14 §3.2.1
/// `after_finalize`): the representation (part 2) stays. Returns `false` and leaves `c`
/// as it was if the recount would not lower the bits (it cannot: band zero only shortens
/// codes — kept as a guard for the budget).
pub(crate) fn zero_band(u: &Unit, c: &mut Coded, b: usize) -> bool {
    let lay = &u.an.lay;
    let mut ix = c.ix;
    for i in lay.band(b) {
        ix[i] = 0;
    }
    let plan = if lay.block == BlockType::Normal {
        huffman::plan_exact(&ix, lay.row)
    } else {
        huffman::plan_block(&ix, lay.row, lay.block)
    }
    .unwrap_or(HuffPlan::ZERO);
    if plan.bits > c.plan.bits {
        return false;
    }
    c.ix = ix;
    c.plan = plan;
    true
}

/// Granule 0's representation for unit `c` when it is granule 1 of a two-granule frame
/// (`scfsi` candidates, 09 §6.5.1 order), `None` otherwise.
fn gr0_of(base: &[Scalefac], c: usize, nch: usize) -> Option<&Scalefac> {
    (base.len() == 2 * nch && c >= nch).then(|| &base[c - nch])
}

/// [`finalize`] unit `c` again and store its representation in `base`; with
/// [`Unit::sf_repr`] a granule 0 unit also re-finalises its granule 1 partner (whose choice
/// counts part 2 against granule 0's representation).
fn refinalize(
    units: &[Unit],
    hulls: &[Hulls],
    coded: &mut [Coded],
    base: &mut [Scalefac],
    c: usize,
    nch: usize,
) {
    coded[c] = finalize(&units[c], &hulls[c], gr0_of(base, c, nch));
    base[c] = coded[c].sfc;
    if units[c].sf_repr.is_some() && base.len() == 2 * nch && c < nch {
        let d = c + nch;
        coded[d] = finalize(&units[d], &hulls[d], Some(&base[c]));
        base[d] = coded[d].sfc;
    }
}

/// Real frame bits with granule 1's `scfsi` applied (MPEG-1, two granules, both long —
/// 11172-3 2.4.3.4: no `scfsi` for a channel with a SHORT granule).
fn total(units: &[Unit], coded: &mut [Coded], base: &[Scalefac], nch: usize) -> u32 {
    if coded.len() == 2 * nch {
        for ch in 0..nch {
            coded[nch + ch].sfc =
                if units[ch].an.lay.is_short() || units[nch + ch].an.lay.is_short() {
                    base[nch + ch]
                } else {
                    rate::with_scfsi(&base[nch + ch], &coded[ch].sfc)
                };
        }
    }
    coded.iter().map(Coded::bits).sum()
}

/// Code one MPEG-1 frame (`units` in order `gr·nch + ch`) into at most `budget` bits
/// (design 09 §6). `lambda_prev` is the previous frame's `λ*` (only the `K` widening reads
/// it, and [`HullWiden`] decides what a slack frame does instead).
#[allow(clippy::too_many_lines)] // the six steps of 09 §6
pub fn code_frame(
    units: &[Unit],
    nch: usize,
    budget: u32,
    lambda_prev: Option<f64>,
    mut pre: Option<Prebuilt>,
    mode: HullShift,
    widen: HullWiden,
) -> FrameOut {
    let mut stats = HullStats {
        monotone: true,
        ..HullStats::default()
    };
    stats.quantizations = units.iter().map(|u| u.quantizations).sum();
    let target0 = i64::from(budget);
    let mut k = K_NORMAL;
    let (mut sw, mut cursor, mut r, mut lambda, mut delta);
    let mut rebuilt: Option<Vec<Hulls>> = None;
    loop {
        sw = if let Some(h) = rebuilt.take() {
            Sweep::from_hulls(units, h)
        } else {
            match pre.take() {
                // The `K_NORMAL` hulls of the M/S decision (12 §3.3 hull reuse) — the same
                // `build`, so the same sweep.
                Some(p) if k == K_NORMAL && p.hulls.len() == units.len() => {
                    stats.cand_lines += p.lines;
                    Sweep::from_hulls(units, p.hulls)
                }
                _ => Sweep::new(units, k, mode, &mut stats.cand_lines),
            }
        };
        delta = 1.0f32;
        stats.relax = 0;
        sw.reset(delta);
        cursor = 0;
        r = sw.estimate();
        let took = sw.sweep_to(target0, &mut cursor, &mut r, &mut delta, &mut stats);
        lambda = took.unwrap_or(0.0);
        if stats.rerun || stats.fine {
            break; // 09 §6.1.1 (B), §6.3.1: one rerun per frame, no widening after it
        }
        // 09 §6.3.1: slack_frame = (λ* = 0) ∧ (R_est,f < B_f), judged on the first sweep.
        let slack = slack_frame(took.is_some(), r, target0);
        if k == K_NORMAL {
            stats.slack = slack;
        }
        if slack && k == K_NORMAL {
            match widen {
                HullWiden::Legacy => {}
                HullWiden::NoWidenAtZero => break,
                // Before `SlackRerun` (its condition holds too: every unit took no edge).
                HullWiden::FineAtZero => {
                    let hulls = units
                        .iter()
                        .map(|u| build(u, K_WIDE, -fine_steps(u), &mut stats.cand_lines))
                        .collect();
                    rebuilt = Some(hulls);
                    k = K_WIDE;
                    stats.fine = true;
                    stats.widened = true;
                    continue;
                }
            }
        }
        // 09 §6.1.1 (B): slack(c) = c took no edge ∧ R_est,f < B_f → rebuild those units
        // with h = 0 and sweep again from the expensive ends.
        if mode == HullShift::SlackRerun && k == K_NORMAL && r < target0 {
            let slack: Vec<usize> = (0..units.len())
                .filter(|&c| {
                    let h = &sw.hulls[c];
                    h.bands.iter().take(h.n).all(|b| b.steps == 0)
                })
                .collect();
            if !slack.is_empty() {
                let mut hulls = sw.hulls.clone();
                for &c in &slack {
                    hulls[c] = build(&units[c], K_NORMAL, 0, &mut stats.cand_lines);
                }
                rebuilt = Some(hulls);
                stats.rerun = true;
                continue;
            }
        }
        let far =
            lambda_prev.is_some_and(|lp| lp > 0.0 && (lambda < lp / 4.0 || lambda > lp * 4.0));
        if k == K_NORMAL && far {
            k = K_WIDE;
            stats.widened = true;
            continue;
        }
        break;
    }
    stats.no_edge = lambda == 0.0;
    let slope_at_budget = sw.next_mu(cursor).unwrap_or(lambda);
    stats.est = r;
    let mut coded: Vec<Coded> = Vec::with_capacity(units.len());
    let mut base: Vec<Scalefac> = Vec::with_capacity(units.len());
    for (c, (u, h)) in units.iter().zip(&sw.hulls).enumerate() {
        let gr0 = (units.len() == 2 * nch && c >= nch).then(|| base[c - nch]);
        let x = finalize(u, h, gr0.as_ref());
        base.push(x.sfc);
        coded.push(x);
    }
    let mut real = total(units, &mut coded, &base, nch);
    stats.trace[0] = (real, r);
    // 09 §6.6: gap correction — the sweep again with the target lowered by the gap (it
    // continues along the sorted edges; with Δ relaxation when the cap stops it) — then
    // the fallback.
    let mut target = target0;
    while real > budget && stats.gap < MAX_GAP {
        stats.gap += 1;
        // 09 §6.6 says `B_f − gap` (cumulative). The sweep usually stops a little under its
        // target, so that alone can leave the estimate where it is (measured: most of the
        // fallbacks); the estimate itself is lowered by the gap as well.
        let gap = i64::from(real - budget);
        target = (target - gap).min(r - gap);
        let before = sw.state();
        if let Some(l) = sw.sweep_to(target, &mut cursor, &mut r, &mut delta, &mut stats) {
            lambda = l;
        }
        let after = sw.state();
        for c in (0..units.len()).filter(|&c| before[c] != after[c]) {
            refinalize(units, &sw.hulls, &mut coded, &mut base, c, nch);
        }
        real = total(units, &mut coded, &base, nch);
        stats.trace[stats.gap as usize] = (real, r);
    }
    // Fallback (always ends: with every edge taken all bands are zero, 0 bits): take the
    // edges one at a time in μ order — over the frame budget any unit's, over 4095 bits
    // only that unit's. Taking edges of granule 0 can cost granule 1 its `scfsi`, hence
    // the outer loop.
    loop {
        let over = (0..units.len()).find(|&c| coded[c].bits() > MAX_PART23);
        if real <= budget && over.is_none() {
            break;
        }
        if real > budget {
            stats.fallback = true;
        } else {
            stats.capped = true;
        }
        sw.uncap();
        let mut took = false;
        for at in 0..sw.edges.len() {
            let e = sw.edges[at];
            let c = usize::from(e.c);
            let want = if real > budget {
                true
            } else {
                coded[c].bits() > MAX_PART23
            };
            if want && sw.take(e).is_some() {
                took = true;
                refinalize(units, &sw.hulls, &mut coded, &mut base, c, nch);
                real = total(units, &mut coded, &base, nch);
                if real <= budget && coded.iter().all(|x| x.bits() <= MAX_PART23) {
                    break;
                }
            }
        }
        if !took {
            // 16 §6.2 `ignore` keeps sfb 21 coded with no edge to take: as the very last
            // resort zero it too (then every band is zero).
            if sw.zero_ignored(units) {
                for c in 0..units.len() {
                    coded[c] = finalize(&units[c], &sw.hulls[c], gr0_of(&base, c, nch));
                    base[c] = coded[c].sfc;
                }
                real = total(units, &mut coded, &base, nch);
                continue;
            }
            break; // every band is zero already
        }
    }
    // E-08c measurement: final `Audible` held-on bands by (has a coded candidate, coded).
    #[cfg(test)]
    for (c, (u, h)) in units.iter().zip(&sw.hulls).enumerate() {
        for b in 0..h.n {
            if !held_on(u.zero[b]) {
                continue;
            }
            let band = &h.bands[b];
            let coded_pt = band.pts[..usize::from(band.len)]
                .iter()
                .any(|p| p.e != ZERO_E);
            let on = coded[c].ix[u.an.lay.band(b)].iter().any(|&v| v != 0);
            crate::e08c_tests::HELD_ON.with(|v| {
                let mut v = v.borrow_mut();
                v[usize::from(coded_pt) * 2 + usize::from(on)] += 1;
            });
            // E-08e: exception E1 (14 §3.2.2) — widened to `SFMAX_b` with no coded step —
            // split by whether the window already reached `SFMAX_b`; widened bands.
            #[cfg(feature = "experiments")]
            if u.zero[b] == ZeroRule::HeldWiden {
                crate::e08e_tests::WIDEN.with(|v| {
                    let mut v = v.borrow_mut();
                    match band.widen {
                        Some((_, true)) => v[0] += 1,
                        Some((false, false)) => v[1] += 1,
                        Some((true, false)) => v[2] += 1,
                        None => {}
                    }
                });
                if !coded_pt {
                    crate::e08e_tests::E1.with(|v| *v.borrow_mut() += 1);
                }
            }
        }
    }
    stats.used = real;
    stats.budget = budget;
    let drift = units
        .iter()
        .zip(&sw.hulls)
        .map(|(u, h)| drift(u, h))
        .collect();
    #[cfg(test)]
    #[allow(clippy::cast_possible_truncation)] // c < 4, b < 39, at < 14, |shift| ≤ 6
    PROBE.with(|v| {
        let mut v = v.borrow_mut();
        for (c, (u, h)) in units.iter().zip(&sw.hulls).enumerate() {
            for b in 0..h.n {
                let band = &h.bands[b];
                v.push(ProbeRow {
                    c: c as u8,
                    b: b as u8,
                    len: band.len,
                    at: band.at() as u8,
                    floor: band.floor,
                    zero: band.cur().e == ZERO_E,
                    d_zero: band.pts[0].d,
                    d_cur: band.cur().d,
                    d_fine: band.pts[usize::from(band.len) - 1].d,
                    r_fine: band.pts[usize::from(band.len) - 1].r,
                    energy: u.an.energy[b],
                    mask: u.mask[b],
                    lambda,
                    sf_init: if b < u.an.lay.sf_bands() {
                        u.init.sf[b]
                    } else {
                        0
                    },
                    sfmax: if b < u.an.lay.sf_bands() {
                        u.an.lay.sfmax(b)
                    } else {
                        0
                    },
                    shift: ((h.gg - u.gg1) / if u.init.scale { 4 } else { 2 }) as i8,
                });
            }
        }
    });
    let zone_x = sw
        .hulls
        .iter()
        .map(|h| core::array::from_fn(|i| h.zone[i].x(lambda)))
        .collect();
    FrameOut {
        coded,
        lambda,
        slope_at_budget,
        stats,
        drift,
        zone_x,
    }
}

/// Chosen-point drift of a unit for [`HullShift::ErrorAdaptive`] (09 §6.1.1 (C2)): the mean
/// over the scalefactor bands with energy and a coded point of `s − s0` (`s0 = sf_init + h`,
/// the window centre; finer `+`), rounded half away from zero; `None` without such a band.
#[allow(clippy::cast_possible_truncation, clippy::many_single_char_names)] // 09 §6.1 names
fn drift(u: &Unit, h: &Hulls) -> Option<i8> {
    let lay = &u.an.lay;
    let g = if u.init.scale { 4 } else { 2 };
    let shift = (h.gg - u.gg1) / g;
    let (mut sum, mut n) = (0i32, 0i32);
    for b in 0..lay.sf_bands().min(h.n) {
        let p = h.bands[b].cur();
        if u.an.energy[b] <= 0.0 || p.e == ZERO_E {
            continue;
        }
        let s = (h.gg - 210 - lay.sbg_offset(b) - p.e) / g;
        sum += s - (i32::from(u.init.sf[b]) + shift);
        n += 1;
    }
    (n > 0).then(|| {
        let q = (2 * sum.abs() + n) / (2 * n);
        (if sum < 0 { -q } else { q }).clamp(-127, 127) as i8
    })
}
