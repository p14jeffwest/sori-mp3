//! C24 `overflow_guard` (design 09 §6.12.2, S-42; task E-17) — experiment only.
//!
//! Before the gain search of a granule/channel, predict each band's noise excess over the
//! mask at the predicted gain `ĝ = clamp(gg0 + Δ_prev, 0, 255)` from the 09 §5.2 noise model
//! (`u_b = ĝ − 210 − 8·sbg_b − g·sf_b − e*_b`, exponent units of 1.129 dB), and raise the
//! scalefactors of the bands with `u_b > τ` **once** — largest `u` first, then the lower
//! band — each to `sf_b + ⌈u_b/g⌉`, held by `SFMAX_b`, by the `|ix| ≤ 8206` limit of the
//! band's largest `|x|^(3/4)` at `ĝ`, and by an extra-bit bound `Σ n_b·(3/16)·g·Δsf ≤ ρ·B`
//! (`ρ = 1/8`). The gain search (09 §5.3) then runs unchanged on the raised scalefactors.
//!
//! [특허 점검] (09 §6.12.4, §7 ③′): no sf ↔ gg alternation and no scalefactor change inside
//! the gain search — [`overflow_guard`] runs before it and reads only per-band summaries of
//! the analysis ([`BandSummary`], [`rate::Init`]) and one integer of the previous granule's
//! search (`Δ_prev`); no quantised value of this granule enters it (its signature has no
//! `ix`). No PE: `ρ·B` is a fixed share of the unit budget already set.

use crate::quant::{quant, step34, MAX_IX};
use crate::rate::{self, Analysed, MAX_BANDS};

/// `ρ = 1/8` of the unit budget bounds the extra bits of the raises (09 §6.12.2; constant).
pub const RHO_NUM: u32 = 1;
/// Denominator of `ρ`.
pub const RHO_DEN: u32 = 8;
/// `Δ_prev` is held within `±24` (09 §6.12.2; constant).
pub const DELTA_CLAMP: i32 = 24;

/// C24 switch (design 09 §6.12.2): `tau_e` ∈ 1..=12 exponent units of 1.129 dB (others:
/// `Feature::OverflowGuardRange`); 3 is the measured value (≈ +3.4 dB).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverflowGuard {
    /// Candidate threshold `τ` on the predicted excess `u_b`.
    pub tau_e: u8,
}

impl OverflowGuard {
    /// `tau_e` within 1..=12.
    pub const fn is_valid(self) -> bool {
        self.tau_e >= 1 && self.tau_e <= 12
    }
}

/// Per-band summaries of one granule/channel the guard reads besides [`rate::Init`] — all
/// from the analysis, none from a quantisation (09 §6.12.2 "입력").
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BandSummary {
    /// Bands carrying a scalefactor (21 long, 36 short); the others are never raised.
    pub n: usize,
    /// `max_{i∈b} |x_i|^(3/4)` (the 09 §5.2 `pow34` values).
    pub a_max: [f32; MAX_BANDS],
    /// Lines of the band `n_b`.
    pub lines: [u16; MAX_BANDS],
    /// `SFMAX_b`.
    pub sfmax: [u8; MAX_BANDS],
    /// Window-gain exponent offset `8·sbg_w` (short; 0 long).
    pub sbg_off: [i32; MAX_BANDS],
}

impl BandSummary {
    /// The summaries of `an` (its layout and `a`).
    pub fn of(an: &Analysed) -> Self {
        let lay = &an.lay;
        let mut s = Self {
            n: lay.sf_bands(),
            a_max: [0.0; MAX_BANDS],
            lines: [0; MAX_BANDS],
            sfmax: [0; MAX_BANDS],
            sbg_off: [0; MAX_BANDS],
        };
        for b in 0..s.n {
            let r = lay.band(b);
            #[allow(clippy::cast_possible_truncation)] // ≤ 576
            {
                s.lines[b] = r.len() as u16;
            }
            s.a_max[b] = an.a[r].iter().fold(0.0f32, |m, &v| m.max(v));
            s.sfmax[b] = lay.sfmax(b);
            s.sbg_off[b] = lay.sbg_offset(b);
        }
        s
    }
}

/// Why a candidate band's raise stopped where it did (09 §6.12.2 ①–④; the last limit that
/// applied, as `verify_overflow_guard.py`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// The target `sf_b + ⌈u_b/g⌉` was reached (predicted excess ≤ 0).
    Ok,
    /// Held by `SFMAX_b` (②).
    Sfmax,
    /// Held by the `|ix| ≤ 8206` limit at `ĝ` (③).
    Ix,
    /// Held by the extra-bit bound `ρ·B` (④).
    Budget,
}

/// One candidate band of a guard run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Raise {
    /// Band index (the layout's own numbering).
    pub band: usize,
    /// Predicted excess `u_b` at `ĝ` before the raise.
    pub u: i32,
    /// Scalefactor before.
    pub old: u8,
    /// Scalefactor after (`== old` when nothing could be raised).
    pub new: u8,
    /// The limit that stopped it.
    pub stop: Stop,
}

/// Result of [`overflow_guard`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuardOut {
    /// Scalefactors after the guard (the `init` ones for every band not raised).
    pub sf: [u8; MAX_BANDS],
    /// `ĝ`.
    pub ghat: u8,
    /// Candidates in processing order (`u` descending, then band ascending).
    pub cand: [Option<Raise>; MAX_BANDS],
    /// Extra-bit bound spent, sixteenths of a bit (`Σ n_b·3·g·Δsf`).
    pub spent: u32,
    /// `ρ·B` in sixteenths of a bit (`B·16·ρ`).
    pub cap: u32,
    /// `quant` calls of the `|ix|` limit (≤ the summed target steps — 09 §6.12.5 ④).
    pub quant_calls: u32,
}

impl GuardOut {
    /// The candidates that were raised (`new > old`).
    pub fn raised(&self) -> impl Iterator<Item = &Raise> {
        self.cand.iter().flatten().filter(|r| r.new > r.old)
    }
}

/// `ĝ = clamp(gg0 + Δ_prev, 0, 255)`.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped to 0..=255
pub fn predicted_gain(gg0: u8, delta_prev: i32) -> u8 {
    (i32::from(gg0) + delta_prev).clamp(0, 255) as u8
}

/// 09 §6.12.2 `overflow_guard`: the raised scalefactors of one granule/channel from the
/// closed-form start `init` (after α), the band summaries, `Δ_prev`, `τ` and the unit
/// budget `budget` (bits). Integers apart from the one `quant` of the `|ix|` limit per
/// step; called once, before the gain search, which then only reads the result.
pub fn overflow_guard(
    init: &rate::Init,
    bands: &BandSummary,
    delta_prev: i32,
    tau: u8,
    budget: u32,
) -> GuardOut {
    let g: i32 = if init.scale { 4 } else { 2 };
    let ghat = predicted_gain(init.gg0, delta_prev);
    let base = i32::from(ghat) - 210;
    let step_of = |b: usize, sf: i32| base - bands.sbg_off[b] - g * sf;
    // Candidates: non-zero scalefactor bands with u_b > τ, sorted by (−u, b).
    let mut list = [(0i32, 0usize); MAX_BANDS];
    let mut nc = 0;
    for b in 0..bands.n {
        if init.zero[b] {
            continue;
        }
        let u = step_of(b, i32::from(init.sf[b])) - init.e_star[b];
        if u > i32::from(tau) {
            list[nc] = (u, b);
            nc += 1;
        }
    }
    list[..nc].sort_unstable_by_key(|&(u, b)| (-u, b));
    let cap = RHO_NUM * budget * 16 / RHO_DEN;
    let mut out = GuardOut {
        sf: init.sf,
        ghat,
        cand: [None; MAX_BANDS],
        spent: 0,
        cap,
        quant_calls: 0,
    };
    for (j, &(u, b)) in list[..nc].iter().enumerate() {
        let old = i32::from(init.sf[b]);
        // ① the smallest raise that brings the predicted excess to ≤ 0 (u > 0, g > 0).
        let want = old + (u + g - 1) / g;
        // ② SFMAX.
        let mut new = want.min(i32::from(bands.sfmax[b]));
        let mut stop = if new == want { Stop::Ok } else { Stop::Sfmax };
        // ③ |ix| ≤ 8206 at ĝ for the band's largest value.
        while new > old {
            out.quant_calls += 1;
            match quant(bands.a_max[b], step34(step_of(b, new))) {
                Some(v) if v <= MAX_IX => break,
                _ => {
                    new -= 1;
                    stop = Stop::Ix;
                }
            }
        }
        // ④ extra-bit bound n_b·(3/16)·g·Δsf in sixteenths.
        let unit = u32::from(bands.lines[b]) * 3 * g.unsigned_abs();
        #[allow(clippy::cast_sign_loss)] // new ≥ old here
        let mut cost = unit * (new - old).max(0) as u32;
        if new > old && out.spent + cost > cap {
            let steps = (cap - out.spent) / unit;
            #[allow(clippy::cast_possible_wrap)] // steps < new − old ≤ 15
            {
                new = old + steps as i32;
            }
            #[allow(clippy::cast_sign_loss)] // new ≥ old
            {
                cost = unit * (new - old) as u32;
            }
            stop = Stop::Budget;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0..=15
        let new8 = new as u8;
        out.sf[b] = new8;
        out.spent += cost;
        out.cand[j] = Some(Raise {
            band: b,
            u,
            old: init.sf[b],
            new: new8,
            stop,
        });
    }
    out
}

/// Per-channel, per-block-class `Δ_prev` state (09 §6.12.2): `[ch][0]` long class
/// (LONG/START/STOP), `[ch][1]` SHORT; 0 at the start, at a class's first granule and after
/// an L/R ↔ M/S change; kept over silent granules; held within ±24.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GuardState {
    /// `gg_final − gg0` of the previous granule of the channel and class.
    pub delta: [[i32; 2]; 2],
    /// Whether the last frame coded through the guard was M/S (`None` before the first).
    pub ms: Option<bool>,
}

impl GuardState {
    /// Start of a frame coded M/S (`ms`) or L/R: an L/R ↔ M/S change resets every `Δ_prev`.
    pub fn frame(&mut self, ms: bool) {
        if self.ms.is_some_and(|m| m != ms) {
            self.delta = [[0; 2]; 2];
        }
        self.ms = Some(ms);
    }

    /// After a granule's search: `Δ_prev ← clamp(gg_final − gg0, ±24)`; a silent granule
    /// (every band `zero`) or one without a result (`None`) keeps the previous value.
    pub fn update(&mut self, ch: usize, class: usize, gg0: u8, gg_final: Option<u8>) {
        if let Some(gg) = gg_final {
            self.delta[ch][class] =
                (i32::from(gg) - i32::from(gg0)).clamp(-DELTA_CLAMP, DELTA_CLAMP);
        }
    }
}

/// Diagnostic counters of the guard (09 §6.12.5 ⑨ — measurement side indicators).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GuardStats {
    /// Granule/channels the guard ran on.
    pub granules: u64,
    /// Granule/channels with at least one raised band.
    pub raised_granules: u64,
    /// Raised bands.
    pub raised_bands: u64,
    /// Candidates whose raise stopped by each limit: `[Ok, Sfmax, Ix, Budget]` (raised or
    /// not — a candidate already at `SFMAX` counts under `Sfmax`).
    pub stops: [u64; 4],
    /// Candidates left unraised.
    pub unraised: u64,
    /// Granules counted in the prediction error below (searched, not silent).
    pub pred_n: u64,
    /// `Σ (ĝ − gg_final)`.
    pub pred_err_sum: i64,
    /// `Σ (ĝ − gg_final)²`.
    pub pred_err_sq: u64,
}

impl GuardStats {
    /// Count one guard run.
    pub fn run(&mut self, out: &GuardOut) {
        self.granules += 1;
        let mut any = false;
        for r in out.cand.iter().flatten() {
            self.stops[match r.stop {
                Stop::Ok => 0,
                Stop::Sfmax => 1,
                Stop::Ix => 2,
                Stop::Budget => 3,
            }] += 1;
            if r.new > r.old {
                any = true;
                self.raised_bands += 1;
            } else {
                self.unraised += 1;
            }
        }
        self.raised_granules += u64::from(any);
    }

    /// Count the prediction error `ĝ − gg_final` of a searched, non-silent granule.
    pub fn prediction(&mut self, ghat: u8, gg_final: u8) {
        let e = i64::from(ghat) - i64::from(gg_final);
        self.pred_n += 1;
        self.pred_err_sum += e;
        self.pred_err_sq += e.unsigned_abs() * e.unsigned_abs();
    }
}
