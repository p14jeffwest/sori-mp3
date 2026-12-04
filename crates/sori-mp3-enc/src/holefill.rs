//! U2 `hf_hole_fill` — pass-band hole filling (design 14 §3.6, S-29; task E-08d).
//!
//! A long-granule band `b_hf ≤ b < b_max − 2` (4 kHz up to below the boundary zone of 14 §3)
//! that the rate control left all zero although the model puts its energy above the folded
//! absolute threshold by `T` dB is a *hole*: MP3 has no noise filling, so such a band
//! switching on and off over time is only avoided by coding ±1 values. Each hole gets the
//! step at which its largest coefficient quantises to exactly 1:
//!
//! ```text
//! a_max   = max_{i∈b} pow34(|x_i|)
//! e1      = max{ e ∈ [−338, 45] : quant(a_max, e) ≥ 1 }      (integer bisection, 09 §2 kernel)
//! sf_need = ⌈(gg − 210 − e1) / g⌉ − preflag·pretab_b            (gg, scale, preflag fixed)
//! sf_b    ← max(sf_b, sf_need)   if sf_need ≤ SFMAX_b, else the band stays zero (unfillable)
//! ```
//!
//! and the bits come from *donor* bands: while the units are over their budget (at most
//! [`DONOR_STEPS`] steps), the coded, unfilled band with `sf_b > 0` and the lowest NMR
//! (ties: lower unit, lower band) gets `sf_b −= 1` if its NMR stays ≤ 1 (else it is put
//! back and never tried again). Still over budget → everything back as before the filling
//! (that result fitted). The gain is never searched again.
//!
//! Patent checklist (09 §7, D-0030): no perceptual entropy; one pass after the rate
//! control's own decision (the gain is fixed and nothing loops back into it); no
//! alternating loops; every value is `quant()` of a step.
//!
//! Determinism (14 §3.6): integer bisection and ceilings, `f32` NMR comparisons in a fixed
//! order, three constant thresholds.

use alloc::vec::Vec;

use sori_mp3_core::tables::{PRETAB, SFB_LONG};

use crate::quant::{quant, step34};
use crate::rate::{self, Analysed, Scalefac, MAX_BANDS};

/// Pass-band hole filling (design 14 §3.6, U2 of R-16 §6.2; task E-08d). Experiment until
/// the 14 §7.5 measurement (needs the `experiments` feature).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HfHoleFill {
    /// No filling (the default).
    #[default]
    Off,
    /// Fill holes whose model energy is more than `t_db` dB above the folded absolute
    /// threshold; `t_db` ∈ {0, 6, 12}.
    On {
        /// `T` in dB: 0, 6 or 12.
        t_db: u8,
    },
}

/// `10^(−T/10)` for `T` = 0, 6, 12 dB (the only constants of the judgement).
const ATH_FACTOR: [f32; 3] = [1.0, 0.251_188_64, 0.063_095_73];

/// Donor steps per [`fill_and_fit`] call (14 §3.6; a reverted step counts too).
pub const DONOR_STEPS: u32 = 8;

impl HfHoleFill {
    /// The judgement factor `10^(−T/10)` (`None` when off or `t_db` is not 0, 6 or 12).
    pub fn factor(self) -> Option<f32> {
        match self {
            Self::On { t_db: 0 } => Some(ATH_FACTOR[0]),
            Self::On { t_db: 6 } => Some(ATH_FACTOR[1]),
            Self::On { t_db: 12 } => Some(ATH_FACTOR[2]),
            Self::Off | Self::On { .. } => None,
        }
    }

    /// `t_db` is one of the three values (or off).
    pub fn is_valid(self) -> bool {
        self == Self::Off || self.factor().is_some()
    }
}

/// `b_hf`: the first long sfb starting at or above 4 kHz (`SFB_LONG[row][b]·fs/1152 ≥ 4000`;
/// a granule has 576 lines over `fs/2` at every rate).
pub fn b_hf(row: usize, fs: u32) -> usize {
    let edge = &SFB_LONG[row];
    (0..22)
        .find(|&b| u64::from(edge[b]) * u64::from(fs) >= 4000 * 1152)
        .unwrap_or(22)
}

/// `e1 = max{ e ∈ [−338, 45] : quant(a, e) ≥ 1 }` by integer bisection on the 09 §2 kernel
/// (a value over 8206 counts as ≥ 1); `None` when even `e = −338` gives 0.
pub fn e1_of(a: f32) -> Option<i32> {
    let ge1 = |e: i32| quant(a, step34(e)).is_none_or(|q| q >= 1);
    if !ge1(rate::E_MIN) {
        return None;
    }
    let (mut lo, mut hi) = (rate::E_MIN, rate::E_MAX + 1);
    while hi - lo > 1 {
        let mid = (lo + hi).div_euclid(2);
        if ge1(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some(lo)
}

/// One long granule/channel as [`fill_and_fit`] sees it.
#[derive(Clone)]
pub struct Slot<'a> {
    /// Spectrum and layout.
    pub an: &'a Analysed,
    /// Band mask `M_b` the donor NMR is measured against.
    pub mask: &'a [f32; MAX_BANDS],
    /// `global_gain` (fixed).
    pub gg: i32,
    /// Representation without `scfsi` (the frame count applies it).
    pub sfc: Scalefac,
    /// Quantised values.
    pub ix: [i32; 576],
    /// Bands judged holes, to fill (bit `b`; the caller's judgement and range).
    pub holes: u32,
    /// The slot may give bits (long granules; SHORT ones stay as they are).
    pub donor: bool,
}

/// What one [`fill_and_fit`] call did.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Outcome {
    /// Holes filled (kept, unless `reverted`).
    pub filled: u32,
    /// Holes whose `sf_need` exceeds `SFMAX_b` (or no step reaches 1).
    pub unfillable: u32,
    /// Donor steps kept.
    pub donors: u32,
    /// Donor steps put back (the NMR went over 1).
    pub refused: u32,
    /// Over budget after the donor steps: back to the result before filling.
    pub reverted: bool,
    /// `count` calls.
    pub counts: u32,
    /// Bit `b` per slot of the kept fills (empty when reverted).
    pub fill_bands: [u32; 4],
    /// Bit `b` per slot of the kept donor steps (empty when reverted).
    pub donor_bands: [u32; 4],
    /// Donor steps in order: `(slot, band, kept)` (tests).
    #[cfg(test)]
    pub trail: [(u8, u8, bool); DONOR_STEPS as usize],
    /// Kept donor steps: `(band, NMR before, NMR after)` (tests).
    #[cfg(test)]
    pub dnmr: [(u8, f32, f32); DONOR_STEPS as usize],
    /// Fills whose band's largest |ix| is over 1: `sf_need` at or under the band's scalefactor
    /// (a hull band-0 point whose own step codes the band) (tests).
    #[cfg(test)]
    pub big: u32,
}

/// Requantise band `b` of `s` at its current step. `false` if a line exceeds 8206.
#[allow(clippy::cast_possible_wrap)] // ≤ 8206
fn requant(s: &mut Slot, b: usize) -> bool {
    let st = step34(s.sfc.exponent(s.gg, b));
    for i in s.an.lay.band(b) {
        let Some(q) = quant(s.an.a[i], st) else {
            return false;
        };
        let q = q as i32;
        s.ix[i] = if s.an.x[i] < 0.0 { -q } else { q };
    }
    true
}

/// The same representation with new transmitted scalefactors: `scalefac_compress` again
/// (09 §3.3), scale and `preflag` kept, no `scfsi`.
fn rerepresent(sfc: &Scalefac) -> Scalefac {
    let mut r = rate::represent_plain(&sfc.sf, sfc.scale);
    r.preflag = sfc.preflag;
    r
}

/// Band `b` of `s` has a non-zero value.
fn coded(s: &Slot, b: usize) -> bool {
    s.an.lay.band(b).any(|i| s.ix[i] != 0)
}

/// NMR of band `b` of `s` at its current step (`∞` with a zero mask).
fn nmr(s: &Slot, b: usize) -> f32 {
    let m = s.mask[b];
    let n = rate::band_noise_in(&s.an.x, &s.ix, s.sfc.exponent(s.gg, b), &s.an.lay, b);
    if m > 0.0 {
        n / m
    } else {
        f32::INFINITY
    }
}

/// `fill_and_fit` of 14 §3.6 over `slots` (Gain: one granule/channel, or the two of an M/S
/// granule; Hull: every unit of the frame) with budget `budget`. `count` returns the bits
/// of the slots (part 2 + part 3 in the path's own mode; `u32::MAX` when a unit cannot be
/// coded or is over 4095). On return each slot holds its final `sfc`/`ix` (the input when
/// nothing was filled or the call reverted).
#[allow(
    clippy::cast_possible_truncation, // sf ≤ 15, slot < 4, band < 21
    clippy::cast_sign_loss,
    clippy::too_many_lines, // one loop of 14 §3.6 with test-only records
    clippy::needless_range_loop // b indexes the holes mask, PRETAB and the layout
)]
pub fn fill_and_fit(
    slots: &mut [Slot],
    budget: u32,
    count: &mut dyn FnMut(&[Slot]) -> u32,
) -> Outcome {
    let mut out = Outcome::default();
    let before: Vec<(Scalefac, [i32; 576])> = slots.iter().map(|s| (s.sfc, s.ix)).collect();
    let mut filled = [0u32; 4];
    for (c, s) in slots.iter_mut().enumerate() {
        let g = if s.sfc.scale { 4 } else { 2 };
        let mut changed = false;
        for b in 0..21 {
            if s.holes & (1 << b) == 0 {
                continue;
            }
            let a_max = s.an.lay.band(b).map(|i| s.an.a[i]).fold(0.0f32, f32::max);
            if a_max <= 0.0 {
                continue; // not a hole: no line to code
            }
            let Some(e1) = e1_of(a_max) else {
                out.unfillable += 1;
                continue;
            };
            let pre = if s.sfc.preflag {
                i32::from(PRETAB[b])
            } else {
                0
            };
            let need = (s.gg - 210 - e1 + g - 1).div_euclid(g) - pre;
            if need > i32::from(s.an.lay.sfmax(b)) {
                out.unfillable += 1;
                continue;
            }
            let old = s.sfc.sf[b];
            s.sfc.sf[b] = old.max(need.max(0) as u8);
            if !requant(s, b) {
                s.sfc.sf[b] = old;
                let _ = requant(s, b);
                out.unfillable += 1;
                continue;
            }
            #[cfg(test)]
            {
                out.big += u32::from(s.an.lay.band(b).any(|i| s.ix[i].abs() > 1));
            }
            filled[c] |= 1 << b;
            out.filled += 1;
            changed = true;
        }
        if changed {
            s.sfc = rerepresent(&s.sfc);
        }
    }
    if out.filled == 0 {
        return out;
    }
    let mut r = count(slots);
    out.counts = 1;
    let mut inelig = [0u32; 4];
    let mut steps = 0;
    while r > budget && steps < DONOR_STEPS {
        // The cleanest coded, unfilled band (lowest NMR; ties to the lower slot and band).
        let mut best: Option<(f32, usize, usize)> = None;
        for (c, s) in slots.iter().enumerate() {
            if !s.donor {
                continue;
            }
            for b in 0..21 {
                if (filled[c] | inelig[c]) & (1 << b) != 0 || s.sfc.sf[b] == 0 || !coded(s, b) {
                    continue;
                }
                let v = nmr(s, b);
                if best.is_none_or(|(n, _, _)| v < n) {
                    best = Some((v, c, b));
                }
            }
        }
        let Some((before_nmr, c, b)) = best else {
            break;
        };
        let _ = before_nmr;
        let s = &mut slots[c];
        let keep = s.ix;
        s.sfc.sf[b] -= 1;
        steps += 1;
        let after = if requant(s, b) {
            nmr(s, b)
        } else {
            f32::INFINITY
        };
        let refuse = after > 1.0;
        #[cfg(test)]
        {
            out.trail[steps as usize - 1] = (c as u8, b as u8, !refuse);
        }
        if refuse {
            s.sfc.sf[b] += 1;
            s.ix = keep;
            inelig[c] |= 1 << b;
            out.refused += 1;
            continue;
        }
        s.sfc = rerepresent(&s.sfc);
        #[cfg(test)]
        {
            out.dnmr[out.donors as usize] = (b as u8, before_nmr, after);
        }
        out.donors += 1;
        out.donor_bands[c] |= 1 << b;
        r = count(slots);
        out.counts += 1;
    }
    if r > budget {
        for (s, (sfc, ix)) in slots.iter_mut().zip(before) {
            s.sfc = sfc;
            s.ix = ix;
        }
        out.reverted = true;
        out.donor_bands = [0; 4];
    } else {
        out.fill_bands = filled;
    }
    out
}

/// Holes of one long granule/channel by 14 §3.6: bands `lo ≤ b < hi` (`hi ≤ 21`) all zero
/// in `ix`, with a line of `x` and `ath[b] < factor`. `ath = qthr/en` per long sfb (∞ where
/// the energy is 0).
#[allow(clippy::needless_range_loop)] // b indexes the layout, `ath` and the mask bits
pub fn holes(
    an: &Analysed,
    ix: &[i32; 576],
    ath: &[f32; 22],
    factor: f32,
    lo: usize,
    hi: usize,
) -> u32 {
    let mut m = 0;
    for b in lo..hi.min(21) {
        let band = an.lay.band(b);
        if band.clone().any(|i| ix[i] != 0) || !band.clone().any(|i| an.a[i] > 0.0) {
            continue;
        }
        if ath[b] < factor {
            m |= 1 << b;
        }
    }
    m
}

/// The holes of one long granule's channel slots (`slots[ch]`, one or two) by 14 §3.6 into
/// [`Slot::holes`]: L/R (`ms` false) each slot by its own `ath[ch]` in `[lo, hi[ch])`;
/// M/S (`ms` true, slots M, S; `ath` the L and R judgements) a band is a hole when either
/// L or R is over the threshold and both M and S are all zero there, and it is filled in
/// the side with the larger band energy (M on a tie) if the band is in that side's range.
pub fn judge(
    slots: &mut [Slot],
    ath: &[[f32; 22]; 2],
    ms: bool,
    lo: usize,
    hi: [usize; 2],
    factor: f32,
) {
    #[cfg(test)]
    count_above(slots, ath, ms, lo, hi, factor);
    if !ms || slots.len() < 2 {
        for (c, s) in slots.iter_mut().enumerate() {
            s.holes = holes(s.an, &s.ix, &ath[c], factor, lo, hi[c]);
        }
        #[cfg(test)]
        count_holes(slots);
        return;
    }
    let either: [f32; 22] = core::array::from_fn(|b| ath[0][b].min(ath[1][b]));
    let top = hi[0].max(hi[1]);
    let all = [
        holes(slots[0].an, &slots[0].ix, &either, factor, lo, top),
        holes(slots[1].an, &slots[1].ix, &either, factor, lo, top),
    ];
    let mut out = [0u32; 2];
    for b in lo..top.min(21) {
        let zero = |s: &Slot| s.an.lay.band(b).all(|i| s.ix[i] == 0);
        if !zero(&slots[0]) || !zero(&slots[1]) {
            continue;
        }
        let c = usize::from(slots[1].an.energy[b] > slots[0].an.energy[b]);
        if b < hi[c] && all[c] & (1 << b) != 0 {
            out[c] |= 1 << b;
        }
    }
    slots[0].holes = out[0];
    slots[1].holes = out[1];
    #[cfg(test)]
    count_holes(slots);
}

/// Bands above the threshold in the candidate range (with a line; M/S: L or R judged, a
/// line in M or S) — the denominator of the encoder-side hole ratio (tests).
#[cfg(test)]
#[allow(clippy::needless_range_loop)] // b indexes `ath` and the layout
fn count_above(slots: &[Slot], ath: &[[f32; 22]; 2], ms: bool, lo: usize, hi: [usize; 2], f: f32) {
    let line = |s: &Slot, b: usize| s.an.lay.band(b).any(|i| s.an.a[i] > 0.0);
    let mut n = 0u64;
    if ms && slots.len() == 2 {
        for b in lo..hi[0].max(hi[1]).min(21) {
            n += u64::from(
                ath[0][b].min(ath[1][b]) < f && (line(&slots[0], b) || line(&slots[1], b)),
            );
        }
    } else {
        for (c, s) in slots.iter().enumerate() {
            for b in lo..hi[c].min(21) {
                n += u64::from(ath[c][b] < f && line(s, b));
            }
        }
    }
    JUDGED.with(|j| j.borrow_mut()[0] += n);
}

#[cfg(test)]
fn count_holes(slots: &[Slot]) {
    let n: u32 = slots.iter().map(|s| s.holes.count_ones()).sum();
    JUDGED.with(|j| j.borrow_mut()[1] += u64::from(n));
}

/// E-08d measurement (tests): per call, the outcome and the judged holes.
#[cfg(test)]
extern crate std;

#[cfg(test)]
std::thread_local! {
    /// Test log of [`fill_and_fit`] calls in the frame coder (`None` = off).
    pub static LOG: core::cell::RefCell<Option<Vec<Outcome>>> =
        const { core::cell::RefCell::new(None) };
    /// Judged bands of long granules: `[above the threshold, holes]` (tests).
    pub static JUDGED: core::cell::RefCell<[u64; 2]> = const { core::cell::RefCell::new([0; 2]) };
}

/// Record an outcome in [`LOG`] (tests).
#[cfg(test)]
pub fn log(o: &Outcome) {
    LOG.with(|l| {
        if let Some(v) = l.borrow_mut().as_mut() {
            v.push(*o);
        }
    });
}
