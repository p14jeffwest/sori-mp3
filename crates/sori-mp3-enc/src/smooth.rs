//! U3b — granule-1 scalefactor smoothing for `scfsi` and the scalefactor-cap shift
//! (design 09 §6.5.2–§6.5.3, S-30; task E-05h).
//!
//! **`sf_smooth`** (09 §6.5.2). MPEG-1 granule 1 may share a group of long scalefactor
//! bands (sfb 0–5, 6–10, 11–15, 16–20) with granule 0 (`scfsi[g] = 1`: the decoder copies
//! granule 0's transmitted values, 11172-3 §2.4.2.5). Granule 0's final representation is
//! the reference and is never changed. On granule 1, after everything else has run:
//!
//! ```text
//! (scale, preflag) differ:  Equal → unchanged;  Scfsi → re-express every coded band in
//!     granule 0's (s0, p0) with K_b = ⌈(gg − 210 − e_b)/g0⌉, sf_b = K_b − p0·pretab_b
//!     (never coarser, refused outside [0, SFMAX_b]); requantise the bands whose step moved
//! for G in 0..4:   copy sf0 into G; requantise coded bands whose step changed; take G iff
//!     (i) |ix| ≤ 8206  (ii) the band stays coded
//!     (iii) coarser than before: Equal refuses; Scfsi needs N'_b ≤ max(N_b, M_b)·10^(m/10)
//!           finer: Equal refuses; Scfsi has no noise check
//!     (iv) part2 + part3 does not rise
//! no group taken, or the bits rose above the start → the input unchanged
//! ```
//!
//! Bands that granule 1 codes all zero take granule 0's value and are not requantised
//! (their step does not matter). Nothing here touches the gain: the saving goes to the next
//! unit or the reservoir.
//!
//! **`sf_cap`** (09 §6.5.3). In `init` (09 §5.2, after the scale choice) of a long granule,
//! `D = max(0, max_b(need_b − SFMAX_b))`, `L = min(D, L_max, ⌊gg0/g⌋)`, `gg0 ← gg0 − g·L`,
//! `sf_b = clamp(need_b − L, 0, SFMAX_b)` — the clamp moves from the finest bands to the
//! coarsest ones (which get finer); no band gets coarser than with `Clamp`.
//!
//! Patent checklist (09 §7, D-0030): no perceptual entropy; the gain is fixed before
//! smoothing and never searched again; scalefactors are not revised inside a gain loop
//! (smoothing runs once after the rate control, `sf_cap` once inside the closed-form start);
//! no alternating iteration; no per-coefficient soft decisions.

use sori_mp3_core::tables::PRETAB;

use crate::huffman::HuffPlan;
use crate::quant::{quant, step34};
use crate::rate::{self, Analysed, Scalefac, MAX_BANDS};
use crate::sfrepr::{self, Count};

/// Granule-1 scalefactor smoothing toward granule 0 (design 09 §6.5.2, U3b; task E-05h).
/// Experiment until the 09 §6.5.4 measurement (needs the `experiments` feature).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SfSmooth {
    /// No smoothing (the default): the gain search sends no `scfsi`, the hull search only
    /// the groups whose scalefactors are already equal (09 §6.5).
    #[default]
    Off,
    /// Share the groups whose bands *coded* in granule 1 already equal granule 0's (zero
    /// bands follow granule 0) — no step and no quantised value changes.
    Equal,
    /// Make groups equal: copy granule 0's scalefactors when every band made coarser stays
    /// within `max(N_b, M_b)·10^(m/10)` and the bits do not rise; `m = margin_tenths / 10`
    /// dB, `margin_tenths` ∈ {5, 30}.
    Scfsi {
        /// Noise margin in tenths of a dB: 5 (0.5 dB) or 30 (3 dB).
        margin_tenths: u8,
    },
}

/// `10^(m/10)` for `m` = 0.5 and 3 dB (the two constants of 09 §6.5.2).
const MARGIN: [f32; 2] = [1.122_018_5, 1.995_262_3];

impl SfSmooth {
    /// The coarsening factor `κ = 10^(m/10)` of `Scfsi` (`None` for `Off`, `Equal` and
    /// margins other than 5 or 30 tenths).
    pub fn kappa(self) -> Option<f32> {
        match self {
            Self::Scfsi { margin_tenths: 5 } => Some(MARGIN[0]),
            Self::Scfsi { margin_tenths: 30 } => Some(MARGIN[1]),
            Self::Off | Self::Equal | Self::Scfsi { .. } => None,
        }
    }

    /// The value is `Off`, `Equal` or `Scfsi` with a margin of 5 or 30 tenths.
    pub fn is_valid(self) -> bool {
        matches!(self, Self::Off | Self::Equal) || self.kappa().is_some()
    }
}

/// Scalefactor-cap handling of the closed-form start (design 09 §6.5.3, U3b ②; task E-05h).
/// Experiment until the 09 §6.5.4 measurement (needs the `experiments` feature).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SfCap {
    /// Clamp each band to `SFMAX_b` (09 §5.2, the default).
    #[default]
    Clamp,
    /// Start the gain up to `max_units` scalefactor units finer so fewer bands clamp;
    /// `max_units` ∈ {2, 15}.
    Lower {
        /// `L_max`: 2 (partial) or 15 (all).
        max_units: u8,
    },
}

impl SfCap {
    /// `L_max` of `Lower` (`None` for `Clamp` and values other than 2 or 15).
    pub fn l_max(self) -> Option<i32> {
        match self {
            Self::Lower { max_units: 2 } => Some(2),
            Self::Lower { max_units: 15 } => Some(15),
            Self::Clamp | Self::Lower { .. } => None,
        }
    }

    /// The value is `Clamp` or `Lower` with 2 or 15 units.
    pub fn is_valid(self) -> bool {
        self == Self::Clamp || self.l_max().is_some()
    }
}

/// One coded long granule/channel as the smoothing sees it.
#[derive(Debug, Clone, Copy)]
pub struct Coded {
    /// Quantised values (Huffman order = subband order for long blocks).
    pub ix: [i32; 576],
    /// `global_gain`.
    pub gg: i32,
    /// Representation (granule 1: possibly with `scfsi` already).
    pub sfc: Scalefac,
    /// Huffman plan.
    pub plan: HuffPlan,
}

impl Coded {
    /// `part2 + part3`.
    pub fn bits(&self) -> u32 {
        self.sfc.part2 + self.plan.bits
    }
}

/// What one [`smooth`] call did (tests and the E-05h report).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Groups taken, by kind: `[equal (no step changed), with a coarser band, finer only]`.
    pub groups: [u32; 3],
    /// The call ended with no group or more bits (the input stays).
    pub reverted: bool,
    /// `(scale, preflag)` differed from granule 0 (the alignment step ran or `Equal` left).
    pub aligned: bool,
    /// Part-3 recounts (`count_bits`) spent: alignment 1 + changed groups ≤ 4.
    pub counts: u32,
    /// Bits before and after (`part2 + part3`).
    pub bits: (u32, u32),
    /// Part-2 bits before and after.
    pub part2: (u32, u32),
}

/// A long [`Scalefac`] with `sf`, scale, `preflag` and shared groups (part 2 recounted).
fn scalefac(sf: [u8; MAX_BANDS], scale: bool, preflag: bool, shared: [bool; 4]) -> Scalefac {
    let (compress, part2) = rate::compress_shared(&sf, shared);
    Scalefac {
        sf,
        short: false,
        sbg: [0; 3],
        scale,
        preflag,
        compress: u16::from(compress),
        part2,
        scfsi: shared,
    }
}

/// Requantise long band `b` of `an` at step exponent `e` into `ix`; `false` if a line
/// exceeds 8206.
fn requant(an: &Analysed, b: usize, e: i32, ix: &mut [i32; 576]) -> bool {
    let st = step34(e);
    for i in an.lay.band(b) {
        let Some(q) = quant(an.a[i], st) else {
            return false;
        };
        #[allow(clippy::cast_possible_wrap)] // ≤ 8206
        let q = q as i32;
        ix[i] = if an.x[i] < 0.0 { -q } else { q };
    }
    true
}

/// `smooth` of 09 §6.5.2: granule 1 `c1` (analysis `an`, band mask `mask` of its path and
/// channel) against granule 0's final representation `gr0`, at `level`, recounting part 3
/// in `count` mode. Both granules are long (the caller checks). `None` when nothing
/// changes (`Off`, nothing coded, `Equal` with a different representation, no group, a
/// revert); the [`Outcome`] says why.
pub fn smooth(
    an: &Analysed,
    mask: &[f32; MAX_BANDS],
    c1: &Coded,
    gr0: &Scalefac,
    level: SfSmooth,
    count: Count,
) -> (Option<Coded>, Outcome) {
    let lay = an.lay;
    let r = smooth_with(an, mask, c1, gr0, level, &mut |ix| {
        sfrepr::plan_of(ix, &lay, count)
    });
    #[cfg(test)]
    if let Some(c) = &r.0 {
        KEPT.with(|k| {
            if let Some(v) = k.borrow_mut().as_mut() {
                v.push((*gr0, *c));
            }
        });
    }
    r
}

/// [`smooth`] with the part-3 count `plan` (`count_bits`; tests plug in the toy count of
/// `verify_sf_smooth.py`).
#[allow(clippy::too_many_lines, clippy::needless_range_loop)] // one pass of 09 §6.5.2
pub fn smooth_with(
    an: &Analysed,
    mask: &[f32; MAX_BANDS],
    c1: &Coded,
    gr0: &Scalefac,
    level: SfSmooth,
    plan: &mut dyn FnMut(&[i32; 576]) -> Option<HuffPlan>,
) -> (Option<Coded>, Outcome) {
    let mut out = Outcome {
        bits: (c1.bits(), c1.bits()),
        part2: (c1.sfc.part2, c1.sfc.part2),
        ..Outcome::default()
    };
    let lay = &an.lay;
    if level == SfSmooth::Off || c1.bits() == 0 || c1.sfc.short || gr0.short || lay.is_short() {
        return (None, out);
    }
    let equal = level == SfSmooth::Equal;
    let kappa = level.kappa().unwrap_or(1.0);
    let gg = c1.gg;
    let coded: [bool; MAX_BANDS] =
        core::array::from_fn(|b| b < 21 && lay.band(b).any(|i| c1.ix[i] != 0));
    // Steps and noise before smoothing (the fixed reference of (iii)).
    let e1: [i32; MAX_BANDS] = core::array::from_fn(|b| c1.sfc.exponent(gg, b));
    let n1: [f32; MAX_BANDS] = core::array::from_fn(|b| {
        if coded[b] {
            rate::band_noise_in(&an.x, &c1.ix, e1[b], lay, b)
        } else {
            0.0
        }
    });
    let r_before = c1.bits();
    // The starting point: granule 1 without sharing.
    let mut cur = Coded {
        sfc: scalefac(c1.sfc.sf, c1.sfc.scale, c1.sfc.preflag, [false; 4]),
        ..*c1
    };
    if (c1.sfc.scale, c1.sfc.preflag) != (gr0.scale, gr0.preflag) {
        out.aligned = true;
        if equal {
            return (None, out);
        }
        // Alignment: 09 §6.5.1 representation of the same steps in (s0, p0), finer only.
        let g0 = if gr0.scale { 4 } else { 2 };
        let mut sf = [0u8; MAX_BANDS];
        for b in 0..21 {
            if !coded[b] {
                continue;
            }
            let k = (gg - 210 - e1[b] + g0 - 1) / g0;
            let s = k - if gr0.preflag { i32::from(PRETAB[b]) } else { 0 };
            if s < 0 || s > i32::from(lay.sfmax(b)) {
                return (None, out);
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0..=15
            {
                sf[b] = s as u8;
            }
        }
        let sfc = scalefac(sf, gr0.scale, gr0.preflag, [false; 4]);
        let mut ix = c1.ix;
        for b in 0..21 {
            let e = sfc.exponent(gg, b);
            if coded[b] && e != e1[b] {
                debug_assert!(e < e1[b]);
                if !requant(an, b, e, &mut ix) {
                    return (None, out);
                }
            }
        }
        out.counts += 1;
        let Some(p) = plan(&ix) else {
            return (None, out);
        };
        cur = Coded {
            ix,
            gg,
            sfc,
            plan: p,
        };
    }
    let mut taken = false;
    for (g, range) in [0..6, 6..11, 11..16, 16..21].into_iter().enumerate() {
        let mut sf = cur.sfc.sf;
        for b in range.clone() {
            sf[b] = gr0.sf[b];
        }
        let mut shared = cur.sfc.scfsi;
        shared[g] = true;
        let sfc = scalefac(sf, cur.sfc.scale, cur.sfc.preflag, shared);
        let mut ix = cur.ix;
        let (mut changed, mut coarser, mut ok) = (false, false, true);
        for b in range {
            if !coded[b] {
                continue; // zero band: the value is free, ix stays 0
            }
            let e = sfc.exponent(gg, b);
            if e == cur.sfc.exponent(gg, b) {
                continue;
            }
            if equal || !requant(an, b, e, &mut ix) || lay.band(b).all(|i| ix[i] == 0) {
                ok = false; // Equal; (i); (ii)
                break;
            }
            changed = true;
            if e > e1[b] {
                coarser = true;
                let n = rate::band_noise_in(&an.x, &ix, e, lay, b);
                if n > n1[b].max(mask[b]) * kappa {
                    ok = false; // (iii)
                    break;
                }
            }
        }
        if !ok {
            continue;
        }
        let p3 = if changed {
            out.counts += 1;
            match plan(&ix) {
                Some(p) => p,
                None => continue,
            }
        } else {
            cur.plan
        };
        let trial = Coded {
            ix,
            gg,
            sfc,
            plan: p3,
        };
        if trial.bits() <= cur.bits() {
            // (iv)
            out.groups[if !changed {
                0
            } else if coarser {
                1
            } else {
                2
            }] += 1;
            cur = trial;
            taken = true;
        }
    }
    if !taken || cur.bits() > r_before {
        out.reverted = true;
        out.groups = [0; 3];
        return (None, out);
    }
    out.bits.1 = cur.bits();
    out.part2.1 = cur.sfc.part2;
    (Some(cur), out)
}

#[cfg(test)]
extern crate std;

#[cfg(test)]
std::thread_local! {
    /// Test log of [`smooth`] calls in the frame coder (`None` = off).
    pub static LOG: core::cell::RefCell<Option<alloc::vec::Vec<Outcome>>> =
        const { core::cell::RefCell::new(None) };
    /// Smoothed granule-1 units with granule 0's representation (tests: the stream step
    /// round trip; `None` = off).
    pub static KEPT: core::cell::RefCell<Option<alloc::vec::Vec<(Scalefac, Coded)>>> =
        const { core::cell::RefCell::new(None) };
    /// `init` of long granules (tests): `[granules, clamped bands, Σ L, granules with a
    /// clamp, clamped bands of shifted granules with L = D]` (the last must stay 0).
    pub static CAP: core::cell::RefCell<[u64; 5]> = const { core::cell::RefCell::new([0; 5]) };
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
