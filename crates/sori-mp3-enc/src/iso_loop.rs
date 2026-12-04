//! `quant_search = IsoLoop` (design 09 §6.9, S-32, D-0152): the iteration loops of
//! ISO/IEC 11172-3:1993 Annex C §C.1.5.4 (printed pp. 98–108, Figures C.9.a–c) on sori's
//! data — **measurement only**. The module exists only with the `experiments` feature
//! (`lib.rs`); no preset, CLI option or default reaches it (D-0152 ②, 09 §7 ③ 예외).
//!
//! Sources: the standard's text and 09 §6.9 only (D-0152 ①) — nothing from any other
//! encoder. Where the standard leaves a choice to the implementation, 09 §6.9 "표준 밖
//! 선택" ⓐ–ⓞ fixes it; the letters are quoted next to the code.
//!
//! Correspondence (09 §6.9): amplifying band `b` by one scalefactor step (`xr·ifqstep`,
//! `xmin·ifqstep²`, C.1.5.4.3.5) equals `sf_b + 1` on the unamplified lines, and the
//! distortion test `(xmin − xfsf) < 0` equals `N_b > M_b` in the original domain — so the
//! loop keeps `x` and the mask fixed and only changes the scalefactors. `N_b` is the
//! decoder's reconstruction error (09 §2.5), the inner loop runs `quantize` and the bit
//! count only (09 §7 ②④), and no PE enters the budget (ⓔ, §7 ⑤).

use alloc::vec::Vec;

use sori_mp3_core::tables::PRETAB;

use crate::huffman::HuffPlan;
use crate::rate::{self, Analysed, Layout, Scalefac, MAX_BANDS};

/// Which parts of the Annex C loops run (09 §6.9 갈래 값).
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsoParts {
    /// Everything of 09 §6.9: outer/inner loops, `scfsi` (C.1.5.4.2.3) and the
    /// pre-emphasis example (C.1.5.4.3.4).
    Full,
    /// The outer/inner iteration only: no `scfsi` (nothing shared) and no pre-emphasis —
    /// the measurement's control column.
    Core,
}

/// Inner calls per granule/channel at most: the "lack of computing time" stop (p.103;
/// 09 §6.9 ⓙ).
pub const N_OUT: u32 = 64;

/// The suggested `scfsi` constants of C.1.5.4.2.3 (p.101): `en_tot_krit`, `en_dif_krit`,
/// `en_krit`, `xm_krit`.
const EN_TOT_KRIT: i32 = 10;
const EN_DIF_KRIT: i32 = 100;
const EN_KRIT: i32 = 10;
const XM_KRIT: i32 = 10;

/// `int{log2(0)}` (09 §6.9 ⓘ).
const LOG2_ZERO: i32 = -200;

/// Why a unit's outer loop ended (C.1.5.4.3.6, p.103; 09 §6.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// No band over its allowed distortion.
    C,
    /// (a) every amplifiable band amplified.
    A,
    /// (b) a scalefactor above its limit (15 / 7).
    B,
    /// The `N_OUT` cap.
    Time,
    /// An inner call found no gain up to 255 (the last saved state is the output, or the
    /// 09 §5.3 fallback when there is none).
    NoFit,
    /// An all-zero granule (no loop; 09 §6.9 ⓞ).
    Zero,
}

/// Granule 0's representation taken over by a granule 1 with `scfsi` (C.1.5.4.3.4–.3.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gr0 {
    /// Granule 0's transmitted scalefactors.
    pub sf: [u8; MAX_BANDS],
    /// `scalefac_scale`.
    pub scale: bool,
    /// `preflag`.
    pub preflag: bool,
}

/// A quantised unit.
#[derive(Debug, Clone, Copy)]
pub struct Coded {
    /// Quantised values (Huffman order).
    pub ix: [i32; 576],
    /// `global_gain`.
    pub gg: u8,
    /// Scalefactors as sent (`scfsi` = the shared groups).
    pub sfc: Scalefac,
    /// Part-3 plan (`Simple` count, ⓕ).
    pub plan: HuffPlan,
}

impl Coded {
    /// Part 2 + part 3.
    pub fn bits(&self) -> u32 {
        self.sfc.part2 + self.plan.bits
    }
}

/// One inner call of the outer loop (tests: the trace of 09 §6.9 예 A–C).
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Copy)]
pub struct Call {
    /// Gain the inner loop settled on.
    pub gg: i32,
    /// Scalefactors, `scalefac_scale` and `preflag` it quantised with.
    pub sf: [u8; MAX_BANDS],
    pub scale: bool,
    pub preflag: bool,
    /// Bands over their mask after the call.
    pub over: [bool; MAX_BANDS],
    /// Part 2 + part 3 of the call.
    pub bits: u32,
}

/// What [`unit`] returns.
#[derive(Debug, Clone, Copy)]
pub struct Out {
    /// The last inner call's state (`None`: zero granule or no fit at all — the caller
    /// takes the 09 §5.3 fallback).
    pub coded: Option<Coded>,
    /// Why the loop ended.
    pub stop: Stop,
    /// Inner calls.
    pub calls: u32,
    /// Bit counts inside the inner loop (`count_bits`, `Simple`).
    pub counts: u32,
    /// Quantisations, the start bisection included.
    pub quantizations: u32,
    /// Inner call after which the state stopped changing (no band amplifiable among those
    /// over — granule 1 whose bands over are all shared — and no other condition met): every
    /// later call repeats it until the `N_OUT` cap (measurement).
    pub stalled: Option<u32>,
}

/// Counters of one unit.
#[derive(Default)]
struct Cnt {
    counts: u32,
    quantizations: u32,
}

/// The scalefactor representation of the loop state: long with the `shared` groups left
/// out of part 2 (`choose_compress` over the bands sent, 09 §3.3), short with its 36 values.
fn sfc_of(
    lay: &Layout,
    sf: &[u8; MAX_BANDS],
    scale: bool,
    pre: bool,
    shared: [bool; 4],
) -> Scalefac {
    if lay.is_short() {
        return rate::represent_short(sf, scale, lay.sbg);
    }
    let (compress, part2) = rate::compress_shared(sf, shared);
    let mut s = [0u8; MAX_BANDS];
    s[..21].copy_from_slice(&sf[..21]);
    Scalefac {
        sf: s,
        short: false,
        sbg: [0; 3],
        scale,
        preflag: pre,
        compress: u16::from(compress),
        part2,
        scfsi: shared,
    }
}

/// Figure C.9.c (p.108): from `gg` upward by one, skip gains with a line over 8206
/// (C.1.5.4.4.2, before any bit count), stop at the first whose part 3 is **less than** the
/// available bits (budget − part 2, ⓓ). `None` if no gain up to 255 does.
fn inner(
    an: &Analysed,
    sfc: &Scalefac,
    budget: u32,
    from: i32,
    plan: &mut dyn FnMut(&[i32; 576]) -> Option<HuffPlan>,
    cnt: &mut Cnt,
) -> Option<(i32, [i32; 576], HuffPlan)> {
    let avail = budget.checked_sub(sfc.part2)?;
    let mut ix = [0i32; 576];
    for gg in from.max(0)..=255 {
        cnt.quantizations += 1;
        if !rate::quantize(an, gg, sfc, an.lay.row, &mut ix) {
            continue;
        }
        cnt.counts += 1;
        let Some(p) = plan(&ix) else {
            continue;
        };
        if p.bits < avail {
            return Some((gg, ix, p));
        }
    }
    None
}

/// `quantanf` (ⓑ): one step below the smallest gain that fits (bisection with the
/// scalefactors fixed), so the first inner iteration is over the budget as p.99–100 asks.
fn start(
    an: &Analysed,
    sfc: &Scalefac,
    budget: u32,
    plan: &mut dyn FnMut(&[i32; 576]) -> Option<HuffPlan>,
    cnt: &mut Cnt,
) -> i32 {
    let Some(avail) = budget.checked_sub(sfc.part2) else {
        return 255;
    };
    let mut ix = [0i32; 576];
    let mut fits = |gg: i32, cnt: &mut Cnt| {
        cnt.quantizations += 1;
        rate::quantize(an, gg, sfc, an.lay.row, &mut ix)
            && plan(&ix).is_some_and(|p| p.bits < avail)
    };
    if !fits(255, cnt) {
        return 255;
    }
    let (mut lo, mut hi) = (0i32, 255i32);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if fits(mid, cnt) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    (lo - 1).max(0)
}

/// The Annex C loops of one granule/channel (09 §6.9 `iso_unit`, Figure C.9.a–b) with the
/// `Simple` bit count of block type `an.lay.block`.
pub fn unit(
    an: &Analysed,
    mask: &[f32; MAX_BANDS],
    budget: u32,
    gr0: Option<(&Gr0, [bool; 4])>,
    parts: IsoParts,
) -> Out {
    let (row, block) = (an.lay.row, an.lay.block);
    unit_with(
        an,
        mask,
        budget,
        gr0,
        parts,
        &mut |ix| crate::huffman::plan_block(ix, row, block),
        None,
    )
}

/// [`unit`] with the part-3 count `plan` (tests plug in the toy count of
/// `verify_iso_loop.py`) and an optional trace of the inner calls. `gr0`: granule 0's
/// representation and the groups granule 1 shares (only when some group is shared — a
/// granule 1 without `scfsi` runs as granule 0 does, ⓖ).
#[allow(clippy::too_many_lines, clippy::needless_range_loop)] // one Figure C.9.b
pub fn unit_with(
    an: &Analysed,
    mask: &[f32; MAX_BANDS],
    budget: u32,
    gr0: Option<(&Gr0, [bool; 4])>,
    parts: IsoParts,
    plan: &mut dyn FnMut(&[i32; 576]) -> Option<HuffPlan>,
    mut trace: Option<&mut Vec<Call>>,
) -> Out {
    let mut cnt = Cnt::default();
    let lay = an.lay;
    let short = lay.is_short();
    let nsf = lay.sf_bands();
    let mut out = Out {
        coded: None,
        stop: Stop::Zero,
        calls: 0,
        counts: 0,
        quantizations: 0,
        stalled: None,
    };
    if an.a.iter().all(|&v| v == 0.0) {
        return out; // ⓞ
    }
    // C.1.5.4.2.1 (p.99): everything 0; granule 1 with scfsi takes granule 0's
    // scalefac_scale, preflag and the shared values before the first call (ⓚ).
    let mut sf = [0u8; MAX_BANDS];
    let (mut scale, mut pre) = (false, false);
    let mut shared = [false; 4];
    let mut locked = false;
    if let Some((g0, sc)) =
        gr0.filter(|(_, sc)| parts == IsoParts::Full && !short && sc.contains(&true))
    {
        shared = sc;
        scale = g0.scale;
        pre = g0.preflag;
        for b in 0..21 {
            if shared[rate::scfsi_group(b)] {
                sf[b] = g0.sf[b];
            }
        }
        locked = true;
    }
    let group_shared = |b: usize| !short && shared[rate::scfsi_group(b)];
    let mut sfc = sfc_of(&lay, &sf, scale, pre, shared);
    let mut gg = start(an, &sfc, budget, plan, &mut cnt);
    let mut saved: Option<Coded> = None;
    let stop = loop {
        // C.1.5.4.3.2: the inner loop, continued from the previous call's gain.
        let Some((found, ix, huff)) = inner(an, &sfc, budget, gg, plan, &mut cnt) else {
            break Stop::NoFit;
        };
        gg = found;
        out.calls += 1;
        // C.1.5.4.3.3: distortion per band against the allowed one (sfb 21 / short sfb 12
        // carry no scalefactor and are not judged, ⓝ).
        let mut over = [false; MAX_BANDS];
        for b in 0..nsf {
            let n = rate::band_noise_in(&an.x, &ix, sfc.exponent(gg, b), &lay, b);
            over[b] = n > mask[b];
        }
        // C.1.5.4.3.1: save.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0 ≤ gg ≤ 255
        let coded = Coded {
            ix,
            gg: gg as u8,
            sfc,
            plan: huff,
        };
        if let Some(t) = trace.as_deref_mut() {
            t.push(Call {
                gg,
                sf,
                scale,
                preflag: pre,
                over,
                bits: coded.bits(),
            });
        }
        saved = Some(coded);
        let c_pre = pre;
        // C.1.5.4.3.4 (p.102), the standard's example (ⓖ): after the first call, all of the
        // upper four long bands over → preflag.
        if out.calls == 1
            && parts == IsoParts::Full
            && !locked
            && !pre
            && !short
            && over[17..21].iter().all(|&o| o)
        {
            pre = true;
        }
        // C.1.5.4.3.5: amplify every band over (granule 1's shared groups stay fixed).
        let mut amplified = false;
        for b in 0..nsf {
            if over[b] && !group_shared(b) {
                sf[b] += 1;
                amplified = true;
            }
        }

        // p.102: a value past its field → scalefac_scale 1, re-expressed never coarser (ⓒ);
        // a locked granule 1 keeps granule 0's representation (ⓛ).
        if !scale && !locked && (0..nsf).any(|b| sf[b] > lay.sfmax(b)) {
            scale = true;
            for b in 0..nsf {
                let pp = if pre && !short { PRETAB[b] } else { 0 };
                let t = u16::from(sf[b]) + u16::from(pp);
                #[allow(clippy::cast_possible_truncation)] // ≤ 10
                let h = t.div_ceil(2) as u8;
                sf[b] = h.saturating_sub(pp);
            }
        }
        // C.1.5.4.3.6 (p.103), in the order of 09 §6.9.
        if (0..nsf).filter(|&b| !group_shared(b)).all(|b| sf[b] > 0) {
            break Stop::A; // ⓗ
        }
        if (0..nsf).any(|b| sf[b] > lay.sfmax(b)) {
            break Stop::B;
        }
        if !over[..nsf].contains(&true) {
            break Stop::C;
        }
        if out.calls >= N_OUT {
            break Stop::Time; // ⓙ
        }
        // The loop goes on with nothing changed: every later call repeats this one.
        if !amplified && pre == c_pre && out.stalled.is_none() {
            out.stalled = Some(out.calls);
        }
        sfc = sfc_of(&lay, &sf, scale, pre, shared);
    };
    out.stop = stop;
    out.coded = saved; // restore = the last inner call's state
    out.counts = cnt.counts;
    out.quantizations = cnt.quantizations;
    out
}

/// `int{log2(v)}` (ⓘ): toward zero, exact from the bits (no libm); `v ≤ 0` → −200.
#[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)] // 11-bit exponent
fn int_log2(v: f64) -> i32 {
    if v.is_nan() || v <= 0.0 {
        return LOG2_ZERO;
    }
    if v.is_infinite() {
        return 1024;
    }
    let bits = v.to_bits();
    let exp = ((bits >> 52) & 0x7ff) as i32;
    let man = bits & ((1u64 << 52) - 1);
    let (k, frac) = if exp == 0 {
        // Subnormal: v = man · 2^−1074.
        let p = 63 - man.leading_zeros() as i32;
        (p - 1074, man & ((1u64 << p) - 1) != 0)
    } else {
        (exp - 1023, man != 0)
    };
    if k < 0 && frac {
        k + 1
    } else {
        k
    }
}

/// `scfsi` decision of C.1.5.4.2.3 (pp.100–101) for two **long** granules of one channel:
/// `x` in Huffman (= subband) order, `m` the band masks (`xmin_b = M_b/bw_b`, ⓐ). The general
/// criteria (both nonzero, `|en_tot₀ − en_tot₁| < 10`, `Σ|en₀ − en₁| < 100`), then per group
/// `Σ_G|en₀ − en₁| < 10 ∧ Σ_G|xm₀ − xm₁| < 10`. The caller checks both granules are long.
#[allow(clippy::cast_precision_loss)] // band widths ≤ 576
pub fn scfsi_decision(
    lay: &Layout,
    x0: &[f32; 576],
    x1: &[f32; 576],
    m0: &[f32; MAX_BANDS],
    m1: &[f32; MAX_BANDS],
) -> [bool; 4] {
    let zero = |x: &[f32; 576]| x.iter().all(|&v| v == 0.0);
    if zero(x0) || zero(x1) {
        return [false; 4];
    }
    let energy = |x: &[f32], r: core::ops::Range<usize>| -> f64 {
        x[r].iter().map(|&v| f64::from(v) * f64::from(v)).sum()
    };
    let en_tot = [int_log2(energy(x0, 0..576)), int_log2(energy(x1, 0..576))];
    let en = |x: &[f32; 576]| -> [i32; 21] {
        core::array::from_fn(|b| int_log2(energy(x, lay.band(b))))
    };
    let xm = |m: &[f32; MAX_BANDS]| -> [i32; 21] {
        core::array::from_fn(|b| int_log2(f64::from(m[b]) / lay.band(b).len() as f64))
    };
    let (en0, en1, xm0, xm1) = (en(x0), en(x1), xm(m0), xm(m1));
    if (en_tot[0] - en_tot[1]).abs() >= EN_TOT_KRIT {
        return [false; 4];
    }
    if (0..21).map(|b| (en0[b] - en1[b]).abs()).sum::<i32>() >= EN_DIF_KRIT {
        return [false; 4];
    }
    let mut out = [false; 4];
    for (g, o) in out.iter_mut().enumerate() {
        let bands = || (0..21).filter(move |&b| rate::scfsi_group(b) == g);
        let de: i32 = bands().map(|b| (en0[b] - en1[b]).abs()).sum();
        let dm: i32 = bands().map(|b| (xm0[b] - xm1[b]).abs()).sum();
        *o = de < EN_KRIT && dm < XM_KRIT;
    }
    out
}

/// Granule 0 of a channel kept for granule 1 (the frame coder's state, `Full` only).
#[derive(Clone)]
pub struct Memo {
    /// Granule 0's lines (Huffman order) and band mask.
    pub x: [f32; 576],
    pub mask: [f32; MAX_BANDS],
    /// Long granule.
    pub long: bool,
    /// Its transmitted representation.
    pub gr0: Gr0,
}

#[cfg(test)]
extern crate std;

/// One coded unit of the frame coder (tests and the enc measurement).
#[cfg(test)]
#[derive(Debug, Clone, Copy)]
pub struct Logged {
    /// The loop's outcome (`coded` = `None` → the fallback was coded).
    pub out: Out,
    /// Granule (0/1) and block.
    pub gr: usize,
    pub short: bool,
    /// What was coded (after any fallback) and its encoder steps (09 §1.2, the noise the
    /// loop judged).
    pub gg: u8,
    pub sfc: Scalefac,
    pub ix: [i32; 576],
    pub steps: [i32; MAX_BANDS],
    /// `scfsi` the decision gave (granule 1, `Full`).
    pub decided: [bool; 4],
    /// Granule 0's representation for the shared groups.
    pub gr0: Option<Gr0>,
    pub budget: u32,
    pub bits: u32,
}

#[cfg(test)]
std::thread_local! {
    /// Test log of the frame coder's `IsoLoop` units (`None` = off).
    pub static LOG: core::cell::RefCell<Option<Vec<Logged>>> =
        const { core::cell::RefCell::new(None) };
}

/// Record a unit in [`LOG`] (tests).
#[cfg(test)]
pub fn log(l: &Logged) {
    LOG.with(|v| {
        if let Some(v) = v.borrow_mut().as_mut() {
            v.push(*l);
        }
    });
}
