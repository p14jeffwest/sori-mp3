//! S-123 (design 09 §6.14, D-0594; experiments only): the global gain first, scalefactors
//! only where a band needs them — on NORMAL·START·STOP units of a CBR stream.
//!
//! * [`enum_fit`] (ⓐ `enum`): the only searched value is `global_gain`. For a candidate `gg`
//!   every band's scalefactor is one closed-form function of `gg` and the band's mask step:
//!   `sf_b(gg) = ⌈max(0, gg − 210 − (e*_b − m_b))/g⌉` clamped to `SFMAX_b` — 0 when the
//!   plain gain step already lies `m_b` steps under the mask step, otherwise the smallest
//!   scalefactor that reaches that line. Bits are counted at `(gg, sf(gg))`; the finest gain
//!   that fits wins. Nothing of one candidate is handed to the next, nothing is changed after
//!   a quantisation, and there is no cost function, λ or PE.
//! * [`once_sf`] (ⓑ `once`): before the usual gain search, once: every band's scalefactor of
//!   the closed-form start comes down to `sf_b(ĝ)` where that is smaller, at a predicted gain
//!   `ĝ = gg0 + (gg − gg0)` of the same channel's previous unit (no first encode). Then the
//!   usual search over `gg` alone.
//!
//! `m_b` is `lo` for bands centred under 4 kHz and `hi` above (steps of 1.5 dB).

use crate::rate::{self, Analysed, Fitted, Init, Layout, Scalefac, MAX_BANDS};

/// The two margins (steps under the mask step).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Margins {
    /// Bands centred under 4 kHz.
    pub lo: u8,
    /// Bands centred at or above 4 kHz.
    pub hi: u8,
    /// Round 2 (`enums`): keep the closed-form start's `scalefac_scale` instead of choosing it
    /// per candidate (scalefactors clamp at `SFMAX`).
    pub keep_scale: bool,
}

/// The margin of band `b` at sample rate `fs`.
fn margin(lay: &Layout, b: usize, m: Margins, fs: u32) -> i32 {
    let r = lay.band(b);
    #[allow(clippy::cast_possible_truncation)] // ≤ 1152
    let c = (r.start + r.end) as u32 * fs / 2304;
    i32::from(if c < 4_000 { m.lo } else { m.hi })
}

/// `sf_b(gg)` for every coded band, with the scale chosen as in 09 §5.2 (`g = 4` when three
/// or more bands would pass `SFMAX` with `g = 2`).
#[must_use]
pub fn sf_at(lay: &Layout, init: &Init, gg: i32, m: Margins, fs: u32) -> (bool, [u8; MAX_BANDS]) {
    sf_with(lay, init, gg, m.keep_scale, |b| margin(lay, b, m, fs))
}

/// [`sf_at`] with any margin per band (R-73's band table): a function of `gg`, the mask step,
/// the band and `margin_of` alone.
pub(crate) fn sf_with(
    lay: &Layout,
    init: &Init,
    gg: i32,
    keep_scale: bool,
    margin_of: impl Fn(usize) -> i32,
) -> (bool, [u8; MAX_BANDS]) {
    let mut sf = [0u8; MAX_BANDS];
    let mut scale = false;
    let scales: &[bool] = if keep_scale {
        if init.scale {
            &[true]
        } else {
            &[false]
        }
    } else {
        &[false, true]
    };
    for &s in scales {
        scale = s;
        let g = if s { 4 } else { 2 };
        let mut over = 0;
        for (b, v) in sf.iter_mut().enumerate().take(lay.sf_bands()) {
            *v = 0;
            if init.zero[b] {
                continue;
            }
            let d = (gg - 210 - lay.sbg_offset(b) - (init.e_star[b] - margin_of(b))).max(0);
            let want = (d + g - 1) / g;
            let max = i32::from(lay.sfmax(b));
            if want > max {
                over += 1;
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // ≤ 15
            {
                *v = want.min(max) as u8;
            }
        }
        if over < 3 || keep_scale {
            break;
        }
    }
    (scale, sf)
}

fn represent(sf: &[u8; MAX_BANDS], scale: bool) -> Scalefac {
    rate::represent(sf, scale)
}

/// ⓐ: the finest `gg` whose `(gg, sf(gg))` fits `budget`.
///
/// Rate is not monotone in `gg` here: one scalefactor step is `g` (2 or 4) gain steps, so a
/// band's own step falls by one per finer gain and jumps back by `g − 1` when its scalefactor
/// drops — a saw-tooth over a rising trend. The choice: gallop and bisect as if monotone (the
/// smallest fitting gain `ĝ` of the trend), then look at the `2g` gains just under `ĝ` and take
/// the finest that also fits. A fixed, deterministic number of extra counts; no gain is
/// revisited with other scalefactors.
#[must_use]
pub fn enum_fit(an: &Analysed, init: &Init, budget: u32, m: Margins, fs: u32) -> Fitted {
    enum_with(an, init, budget, |gg| sf_at(&an.lay, init, gg, m, fs))
}

/// [`enum_fit`] over any closed form `sf_of(gg)`.
pub(crate) fn enum_with(
    an: &Analysed,
    init: &Init,
    budget: u32,
    sf_of: impl Fn(i32) -> (bool, [u8; MAX_BANDS]),
) -> Fitted {
    let row = an.lay.row;
    let at = |gg: i32| {
        let (scale, sf) = sf_of(gg);
        (scale, represent(&sf, scale))
    };
    let fits = |gg: i32| {
        let (_, sfc) = at(gg);
        rate::rate_at(an, &sfc, gg, row).is_some_and(|r| r <= budget)
    };
    let gg0 = i32::from(init.gg0);
    let (mut lo, mut hi);
    if fits(gg0) {
        hi = gg0;
        let mut d = 1;
        while hi - d >= 0 && fits(hi - d) {
            hi -= d;
            d *= 2;
        }
        lo = (hi - d).max(-1);
    } else {
        lo = gg0;
        let mut d = 1;
        while lo + d <= 255 && !fits(lo + d) {
            lo += d;
            d *= 2;
        }
        hi = (lo + d).min(255);
    }
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if fits(mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let g = if at(hi).0 { 4 } else { 2 };
    let best = (1..=2 * g)
        .map(|k| hi - k)
        .filter(|&gg| gg >= 0 && fits(gg))
        .min()
        .unwrap_or(hi);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0..=255
    let gg = best.clamp(0, 255) as u8;
    let (_, sfc) = at(best);
    rate::search_gg_vbr(an, &sfc, gg, budget, row)
}

/// ⓑ: the closed-form start's scalefactors brought down, once, to `sf_b(ĝ)` where smaller.
/// Returns whether they changed.
pub fn once_sf(lay: &Layout, init: &mut Init, ghat: i32, m: Margins, fs: u32) -> bool {
    let (scale, cap) = sf_at(lay, init, ghat, m, fs);
    if scale != init.scale {
        // Another scale would change every band's grid: leave the unit as it is.
        return false;
    }
    let mut changed = false;
    for (s, &c) in init.sf.iter_mut().zip(&cap).take(lay.sf_bands()) {
        if c < *s {
            *s = c;
            changed = true;
        }
    }
    changed
}
