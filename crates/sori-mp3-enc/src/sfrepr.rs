//! Scalefactor representation chosen by bits (design 09 §6.5.1, S-24, U3 of R-16 §6.2;
//! task E-05d).
//!
//! The rate control fixes a step `e^R_b` per band (the `Rule` representation: the
//! `scalefac_scale` rule of 09 §5.2 and the `preflag` rule of 09 §5.4). The same steps — or
//! one scale-0 step finer, never coarser — can be sent with any of the four representations
//! `(scalefac_scale s, preflag p)`:
//!
//! ```text
//! K_b  = ⌈(gg − 210 − 8·sbg_w − e^R_b) / g⌉,   g = 2 + 2s     (scalefactor units, ≥ 0)
//! sf_b = K_b − p·pretab_b                        (refused outside [0, SFMAX_b] — no clipping)
//! e'_b = gg − 210 − 8·sbg_w − g·K_b              (e'_b ∈ {e^R_b, e^R_b − 2})
//! ```
//!
//! [`SfRepr::Bits`] keeps the one with the fewest `part2 + part3` bits (part 3 recounted
//! after requantising only the bands with `e'_b ≠ e^R_b`); ties keep `Rule`, then the order
//! `(0,0), (0,1), (1,0), (1,1)`. `global_gain` is fixed, so sfb 21 and the zero bands keep
//! their steps. Bands that `Rule` codes all zero (`coded_b = false`) stay all zero with
//! `sf_b = 0` — the decoder ignores their step.
//!
//! Short blocks have no `pretab`: `p = 0` only. The reduced set of the fast preset tries the
//! two scales with `Rule`'s `p` only (09 §6.5.1 "빠름 축소판").
//!
//! Patent checklist (09 §7, D-0030): no perceptual entropy; `global_gain` and every step
//! target are fixed before this runs and nothing here loops back into the gain or
//! scalefactor decision (one pass after the rate control, like `represent`); every value is
//! `quant()` of a step.

use sori_mp3_core::tables::PRETAB;
use sori_mp3_core::BlockType;

use crate::huffman::{self, HuffPlan};
use crate::quant::{quant, step34};
use crate::rate::{self, Analysed, Scalefac, MAX_BANDS};

/// How the scalefactor representation is chosen (design 09 §6.5.1, task E-05d).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SfRepr {
    /// The rules of 09 §5.2 (`scalefac_scale`) and §5.4 (`preflag`) — the default.
    #[default]
    Rule,
    /// The representation with the fewest `part2 + part3` bits at the same gain and the
    /// same (or one step finer) band steps. With [`crate::Preset::Fast`] only the two
    /// scales are tried (`preflag` as the rule left it).
    Bits,
}

/// Which representations [`choose`] tries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReprSet {
    /// All four `(s, p)` (short blocks: the two with `p = 0`).
    Full,
    /// The two scales with `Rule`'s `preflag` (the fast preset's reduced set).
    Scales,
}

/// Which `count_bits` mode part 3 is recounted with (the path's own, 09 §3.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Count {
    /// [`huffman::plan_block`] (the gain search path).
    Simple,
    /// [`huffman::plan_exact`] for normal blocks, `plan_block` otherwise (the hull path).
    Exact,
}

/// A representation that beat `Rule`.
#[derive(Debug, Clone, Copy)]
pub struct Chosen {
    /// Quantised values (Huffman order).
    pub ix: [i32; 576],
    /// The representation (granule 1 of the hull path: without `scfsi`, which the frame
    /// coder applies).
    pub sfc: Scalefac,
    /// Huffman plan.
    pub plan: HuffPlan,
}

/// The four `(scalefac_scale, preflag)` in tie order.
pub const ORDER: [(bool, bool); 4] = [(false, false), (false, true), (true, false), (true, true)];

/// One candidate representation (before part 3): scalefactors, the new steps `e'_b`
/// (`None` for bands that are not coded or have no scalefactor), or `None` if a band needs
/// a scalefactor outside `[0, SFMAX_b]` — 09 §6.5.1 `sf_repr_bits`, inner loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Candidate {
    /// Transmitted scalefactors (`pretab` removed when `preflag`).
    pub sf: [u8; MAX_BANDS],
    /// Required scalefactor units `K_b` (0 for uncoded bands).
    pub k: [i32; MAX_BANDS],
    /// Step exponents of the scalefactor bands at the gain (uncoded bands: `e^R_b`).
    pub e: [i32; MAX_BANDS],
}

/// `K_b`, `sf_b` and `e'_b` of representation `(s, p)` for the target steps of `rule` at
/// gain `gg`; `coded[b]` marks the bands with a non-zero value. `None` when the
/// representation is not allowed (a band would need `sf_b < 0` or `> SFMAX_b`, or `p` on a
/// short block).
#[allow(clippy::many_single_char_names)] // 09 §6.5.1 names
pub fn candidate(
    lay: &rate::Layout,
    gg: i32,
    rule: &Scalefac,
    coded: &[bool; MAX_BANDS],
    s: bool,
    p: bool,
) -> Option<Candidate> {
    if p && lay.is_short() {
        return None;
    }
    let g = if s { 4 } else { 2 };
    let mut out = Candidate {
        sf: [0; MAX_BANDS],
        k: [0; MAX_BANDS],
        e: [0; MAX_BANDS],
    };
    for b in 0..lay.sf_bands() {
        let er = rule.exponent(gg, b);
        out.e[b] = er;
        if !coded[b] {
            continue; // all zero: sf 0, the step does not matter
        }
        // Units of the rule's step below `gg − 210 − 8·sbg_w`: a multiple of 2, ≥ 0.
        let n = gg - 210 - lay.sbg_offset(b) - er;
        let k = (n + g - 1) / g;
        let pre = if p { i32::from(PRETAB[b]) } else { 0 };
        let sf = k - pre;
        if sf < 0 || sf > i32::from(lay.sfmax(b)) {
            return None; // never clip: that would make the band coarser than its target
        }
        out.k[b] = k;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0..=15
        {
            out.sf[b] = sf as u8;
        }
        out.e[b] = gg - 210 - lay.sbg_offset(b) - g * k;
    }
    Some(out)
}

/// The [`Scalefac`] of a candidate (`scalefac_compress` by 09 §3.3).
pub fn scalefac_of(lay: &rate::Layout, c: &Candidate, s: bool, p: bool) -> Scalefac {
    if lay.is_short() {
        rate::represent_short(&c.sf, s, lay.sbg)
    } else {
        let mut sfc = rate::represent_plain(&c.sf, s);
        if p {
            sfc.preflag = true;
        }
        sfc
    }
}

/// Part 2 of `sfc` as it would be sent: granule 1 with granule 0's `gr0` applies the
/// `scfsi` rule of 09 §6.5 (equal scale, equal `preflag`, groups equal to granule 0's).
fn part2_of(sfc: &Scalefac, gr0: Option<&Scalefac>) -> u32 {
    gr0.map_or(sfc.part2, |g0| rate::with_scfsi(sfc, g0).part2)
}

/// Huffman plan of `ix` in mode `count`.
pub(crate) fn plan_of(ix: &[i32; 576], lay: &rate::Layout, count: Count) -> Option<HuffPlan> {
    if count == Count::Exact && lay.block == BlockType::Normal {
        huffman::plan_exact(ix, lay.row)
    } else {
        huffman::plan_block(ix, lay.row, lay.block)
    }
}

/// `sf_repr_bits` (09 §6.5.1): starting from `Rule` (`rule`, `ix`, `plan` at gain `gg`),
/// the representation of `set` with the fewest `part2 + part3` bits, or `None` when `Rule`
/// stays (ties keep `Rule`). `gr0` is granule 0's representation when this is granule 1 of
/// a frame that may share scalefactors (`scfsi`); part 2 is then counted with sharing.
#[allow(clippy::too_many_arguments, clippy::needless_range_loop)] // b indexes several arrays
pub fn choose(
    an: &Analysed,
    gg: i32,
    rule: &Scalefac,
    ix: &[i32; 576],
    plan: &HuffPlan,
    set: ReprSet,
    count: Count,
    gr0: Option<&Scalefac>,
) -> Option<Chosen> {
    let lay = &an.lay;
    if rule.part2 == 0 && plan.bits == 0 {
        return None; // nothing coded
    }
    let coded: [bool; MAX_BANDS] =
        core::array::from_fn(|b| b < lay.bands() && lay.band(b).any(|i| ix[i] != 0));
    let rule_cost = part2_of(rule, gr0) + plan.bits;
    let mut best_cost = rule_cost;
    let mut best: Option<Chosen> = None;
    for (s, p) in ORDER {
        let tried = match set {
            ReprSet::Full => true,
            ReprSet::Scales => p == rule.preflag,
        };
        if !tried || (s == rule.scale && p == rule.preflag) {
            continue; // `Rule` itself is the starting cost
        }
        // R-64 arm (b): no scale 1 in a SHORT unit (nothing set: every candidate tried).
        // S-109 C114: no scale 1 in a SHORT unit.
        #[cfg(feature = "experiments")]
        if s && !crate::r64::scale1_allowed(lay) {
            continue;
        }
        // (Task E-96: C114 in both builds.)
        if s && lay.short_scale0 && lay.is_short() {
            continue;
        }
        let Some(c) = candidate(lay, gg, rule, &coded, s, p) else {
            continue;
        };
        let sfc = scalefac_of(lay, &c, s, p);
        let p2 = part2_of(&sfc, gr0);
        if p2 >= best_cost {
            continue; // part 3 is never negative
        }
        let mut nix = *ix;
        let mut ok = true;
        for b in 0..lay.sf_bands() {
            if !coded[b] || c.e[b] == rule.exponent(gg, b) {
                continue;
            }
            let st = step34(c.e[b]);
            for i in lay.band(b) {
                let Some(q) = quant(an.a[i], st) else {
                    ok = false; // one step finer exceeds 8206: not allowed
                    break;
                };
                #[allow(clippy::cast_possible_wrap)] // ≤ 8206
                let q = q as i32;
                nix[i] = if an.x[i] < 0.0 { -q } else { q };
            }
            if !ok {
                break;
            }
        }
        if !ok {
            continue;
        }
        let Some(np) = plan_of(&nix, lay, count) else {
            continue;
        };
        let cost = p2 + np.bits;
        if cost < best_cost {
            best_cost = cost;
            best = Some(Chosen {
                ix: nix,
                sfc,
                plan: np,
            });
        }
    }
    #[cfg(test)]
    LOG.with(|l| {
        if let Some(v) = l.borrow_mut().as_mut() {
            v.push(Choice {
                rule_cost,
                cost: best_cost,
                rule: (rule.scale, rule.preflag),
                chosen: best.map_or((rule.scale, rule.preflag), |c| (c.sfc.scale, c.sfc.preflag)),
                short: lay.is_short(),
            });
        }
    });
    best
}

/// One [`choose`] call as the tests see it.
#[cfg(test)]
#[derive(Debug, Clone, Copy)]
pub struct Choice {
    /// `Rule`'s `part2 + part3` (granule 1: part 2 with `scfsi`).
    pub rule_cost: u32,
    /// The chosen representation's.
    pub cost: u32,
    /// `Rule`'s `(scalefac_scale, preflag)`.
    pub rule: (bool, bool),
    /// The chosen `(scalefac_scale, preflag)`.
    pub chosen: (bool, bool),
    /// Short block.
    pub short: bool,
}

#[cfg(test)]
extern crate std;

#[cfg(test)]
std::thread_local! {
    /// Test log of [`choose`] calls (`None` = off).
    pub static LOG: core::cell::RefCell<Option<alloc::vec::Vec<Choice>>> =
        const { core::cell::RefCell::new(None) };
}
