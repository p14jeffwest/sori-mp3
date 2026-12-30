//! R-72 (D-0592): analysis-only hooks for the step of every band at CBR 320.
//!
//! * [`set_steps`] — a unit coded with **given** side info (`global_gain`, `scalefac_scale`,
//!   `preflag`, `subblock_gain`, scalefactors): another stream's quantiser steps, no search.
//!   A unit whose bits do not fit its budget takes the smallest larger gain that does.
//! * [`set_gain`] — a unit coded at a **given** `global_gain`; our own band steps move
//!   together by one offset `t` (scalefactors `⌈(gg − 210 − 8·sbg − e_b − t)/g⌉` clamped)
//!   to the finest that fits the budget. For the analysis only, not a product rule.
//! * [`set_cap`] — once, before the gain search: in the bands of a frequency range the
//!   scalefactors come down as long as the band stays `X` finer than its mask step, judged at
//!   the gain of an earlier plain encode ([`set_ref_gain`]). `low` takes the same
//!   line-weighted amount from the bands under 4 kHz instead (the control).
//! * R-73 [`set_high`] — with [`set_steps`]: only the gain and the bands centred at or above
//!   a frequency keep the given steps; the bands under it are ours, moved together to the
//!   budget. [`set_table`] — nothing given: long units take the closed form of S-123 with one
//!   margin per scalefactor band, `gg` the only searched value.
//! * Trace: per unit the mask steps `e*_b` and the steps coded.
//!
//! Unit numbers are R-62's ([`crate::r62::begin`]). Process-wide atomics, one encode at a time.
//! With nothing set every hook passes its input through: the bytes are main's. Not for the
//! default path. Compiled only with `experiments`.

#![allow(clippy::many_single_char_names)] // the design's e, g, x, b

use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::Relaxed};

use crate::rate::{self, Analysed, Fitted, Init, Layout, Scalefac, MAX_BANDS};

/// Largest granule index addressed.
pub const MAX_GRANULES: usize = 4096;
const NU: usize = 2 * MAX_GRANULES;
const NSF: usize = 36;
const NTAB: usize = 21;

/// `1 + gg | scale << 9 | preflag << 10 | sbg0 << 11 | sbg1 << 14 | sbg2 << 17` (0 = none).
static STEPS: [AtomicU32; NU] = [const { AtomicU32::new(0) }; NU];
static SF: [AtomicU32; NU * NSF] = [const { AtomicU32::new(0) }; NU * NSF];
/// `1 + gg` (0 = none).
static GAIN: [AtomicU32; NU] = [const { AtomicU32::new(0) }; NU];
static REF: [AtomicU32; NU] = [const { AtomicU32::new(0) }; NU];
/// Bits another stream spent on the unit: what the frame keeps for it (0 = nothing).
static WANT: [AtomicU32; NU] = [const { AtomicU32::new(0) }; NU];
/// Given steps only from this band centre up, Hz (0 = every band).
static HIGH: AtomicU32 = AtomicU32::new(0);
/// `1000 + margin` per long scalefactor band; the first 0 = no table.
static TABLE: [AtomicI32; NTAB] = [const { AtomicI32::new(0) }; NTAB];
/// `1000 + margin` of sfb 21 (0 = the table's level is fixed): see [`set_table_level`].
static LEVEL: AtomicI32 = AtomicI32::new(0);
static CAP_ON: AtomicBool = AtomicBool::new(false);
static CAP_LOW: AtomicBool = AtomicBool::new(false);
static CAP_X: AtomicI32 = AtomicI32::new(0);
static FS: AtomicU32 = AtomicU32::new(44_100);
static TRACE: AtomicBool = AtomicBool::new(false);
/// `1000 + e` per unit × band (0 = not coded): mask step, coded step.
static T_MASK: [AtomicI32; NU * MAX_BANDS] = [const { AtomicI32::new(0) }; NU * MAX_BANDS];
static T_STEP: [AtomicI32; NU * MAX_BANDS] = [const { AtomicI32::new(0) }; NU * MAX_BANDS];
/// R-74: round to the nearest reconstruction level ([`nearest`]).
static NEAREST: AtomicBool = AtomicBool::new(false);
/// The granule's own rise, tenths of a dB (R-74).
static T_RISE: [AtomicI32; MAX_GRANULES] = [const { AtomicI32::new(0) }; MAX_GRANULES];
/// Units given (steps or gain), units whose gain had to rise, the total rise, units capped,
/// line·steps asked for by the cap, line·steps taken.
static COUNT: [AtomicU32; 6] = [const { AtomicU32::new(0) }; 6];

/// Forget everything.
pub fn clear() {
    for a in STEPS
        .iter()
        .chain(&SF)
        .chain(&GAIN)
        .chain(&REF)
        .chain(&WANT)
        .chain(&COUNT)
    {
        a.store(0, Relaxed);
    }
    for a in T_MASK.iter().chain(&T_STEP) {
        a.store(0, Relaxed);
    }
    for a in &TABLE {
        a.store(0, Relaxed);
    }
    HIGH.store(0, Relaxed);
    LEVEL.store(0, Relaxed);
    for a in [&CAP_ON, &CAP_LOW, &TRACE, &NEAREST] {
        a.store(false, Relaxed);
    }
}

fn unit(g: usize, ch: usize) -> usize {
    2 * g + (ch & 1)
}

/// Unit (`g`, `ch`) coded with these fields; `sf` as transmitted (long: sfb order, short:
/// `3·sfb + window`).
pub fn set_steps(g: usize, ch: usize, gg: u8, scale: bool, pre: bool, sbg: [u8; 3], sf: &[u8]) {
    let u = unit(g, ch);
    let Some(a) = STEPS.get(u) else { return };
    let [s0, s1, s2] = sbg.map(|v| u32::from(v & 7));
    a.store(
        (1 + u32::from(gg))
            | u32::from(scale) << 9
            | u32::from(pre) << 10
            | s0 << 11
            | s1 << 14
            | s2 << 17,
        Relaxed,
    );
    for (b, &v) in sf.iter().enumerate().take(NSF) {
        SF[u * NSF + b].store(u32::from(v), Relaxed);
    }
}

/// Unit (`g`, `ch`) coded at `global_gain` `gg`, our band steps offset to the budget.
pub fn set_gain(g: usize, ch: usize, gg: u8) {
    if let Some(a) = GAIN.get(unit(g, ch)) {
        a.store(1 + u32::from(gg), Relaxed);
    }
}

/// The gain an earlier plain encode gave unit (`g`, `ch`): where [`set_cap`] judges.
pub fn set_ref_gain(g: usize, ch: usize, gg: u8) {
    if let Some(a) = REF.get(unit(g, ch)) {
        a.store(1 + u32::from(gg), Relaxed);
    }
}

/// The units before (`g`, `ch`) in its frame leave it `bits`.
pub fn set_want(g: usize, ch: usize, bits: u32) {
    if let Some(a) = WANT.get(unit(g, ch)) {
        a.store(bits, Relaxed);
    }
}

/// Hook ⓪: the budget of unit `u` with the later units of its frame kept whole — or, when the
/// frame's `remaining` bits do not cover them all, shared by what each wants.
pub(crate) fn keep_for_later(u: usize, bits: u32, remaining: u32) -> u32 {
    let want = |k: usize| WANT.get(k).map_or(0, |a| a.load(Relaxed));
    let later: u32 = (u + 1..(u / 4 + 1) * 4).map(want).sum();
    if later == 0 {
        return bits;
    }
    let share = u64::from(remaining) * u64::from(want(u)) / u64::from(want(u) + later);
    let share = u32::try_from(share).unwrap_or(remaining);
    bits.min(remaining.saturating_sub(later).max(share))
}

/// The given steps hold from `hz` (band centre) up only; `fs` = stream rate.
pub fn set_high(hz: u32, fs: u32) {
    HIGH.store(hz, Relaxed);
    FS.store(fs, Relaxed);
}

/// Margins (steps under the mask step) of the long scalefactor bands 0–20.
pub fn set_table(m: &[i32]) {
    for (a, &v) in TABLE.iter().zip(m) {
        a.store(1000 + v, Relaxed);
    }
}

/// The table's level follows the candidate gain once sfb 21 is `m21` steps or less under its
/// mask step: every margin falls by the steps `gg` lies above that line. Still a function of
/// `gg`, the mask, the band and the table alone. sfb 21 not coded: no effect.
pub fn set_table_level(m21: i32) {
    LEVEL.store(1000 + m21, Relaxed);
}

/// Cap of the 8–16 kHz bands at `x` step units (1.13 dB of modelled noise each) under the
/// mask step; `low`: the same line·steps from the bands under 4 kHz. `fs` = stream rate.
pub fn set_cap(x: i32, low: bool, fs: u32) {
    CAP_X.store(x, Relaxed);
    CAP_LOW.store(low, Relaxed);
    FS.store(fs, Relaxed);
    CAP_ON.store(true, Relaxed);
}

/// R-74: quantised values go to the nearest reconstruction level instead of 09 §2's +0.4054.
pub fn set_nearest(on: bool) {
    NEAREST.store(on, Relaxed);
}

/// `q = trunc(y + 0.4054)` moved to the nearer of `q^(4/3)` and `(q+1)^(4/3)`. The middle of
/// the two lies at `y = q + 1/2 + 1/(24(q + 1/2))` (second order, within 0.001 for `q ≥ 1`);
/// `q = 0` keeps 09 §2's 0.5946, which is that middle exactly.
pub(crate) fn nearest(y: f32, q: u32) -> u32 {
    if q == 0 || !NEAREST.load(Relaxed) {
        return q;
    }
    #[allow(clippy::cast_precision_loss)] // q ≤ 8206
    let h = q as f32 + 0.5;
    q + u32::from(q < 8206 && y >= h + 1.0 / (24.0 * h))
}

/// Record [`trace`] during the next encode.
pub fn set_trace(on: bool) {
    TRACE.store(on, Relaxed);
}

/// Unit (`g`, `ch`), band `b`: the mask step and the coded step (`None`: not coded).
pub fn trace(g: usize, ch: usize, b: usize) -> Option<(i32, i32)> {
    let i = unit(g, ch) * MAX_BANDS + b;
    let (m, s) = (T_MASK.get(i)?.load(Relaxed), T_STEP.get(i)?.load(Relaxed));
    (m != 0 && s != 0).then_some((m - 1000, s - 1000))
}

/// The rise (dB) S-125's rest reads at granule `g`, as traced (0 with the trace off).
pub fn trace_rise(g: usize) -> f64 {
    T_RISE
        .get(g)
        .map_or(0.0, |a| f64::from(a.load(Relaxed)) / 10.0)
}

/// Record the rise of the armed unit's granule.
pub(crate) fn record_rise(rise: f32) {
    if !TRACE.load(Relaxed) {
        return;
    }
    if let Some(a) = crate::r62::current_unit().and_then(|u| T_RISE.get(u / 2)) {
        #[allow(clippy::cast_possible_truncation)] // dB × 10, clamped
        a.store((rise.clamp(-999.0, 999.0) * 10.0) as i32, Relaxed);
    }
}

/// The hook counters (see the module's list).
pub fn counts() -> [u32; 6] {
    COUNT.each_ref().map(|c| c.load(Relaxed))
}

fn add(k: usize, v: i32) {
    COUNT[k].fetch_add(v.unsigned_abs(), Relaxed);
}

fn current(of: &[AtomicU32]) -> Option<(usize, u32)> {
    let u = crate::r62::current_unit()?;
    let v = of.get(u)?.load(Relaxed);
    (v != 0).then_some((u, v))
}

/// Whether the armed unit's steps are given: nothing after the quantisation may change them.
pub(crate) fn given() -> bool {
    current(&STEPS).is_some() || current(&GAIN).is_some()
}

/// Hook ①: the armed unit coded at its given steps or gain (`None`: the encoder's own search).
pub(crate) fn fit(
    an: &Analysed,
    sfc: &Scalefac,
    gg0: u8,
    scale: bool,
    budget: u32,
) -> Option<Fitted> {
    let row = an.lay.row;
    let (f, gg) = if let Some((u, v)) = current(&STEPS) {
        let sf: [u8; NSF] = core::array::from_fn(|b| low8(SF[u * NSF + b].load(Relaxed)));
        let scale = v >> 9 & 1 == 1;
        let given = if an.lay.is_short() {
            let sbg = [v >> 11, v >> 14, v >> 17].map(|x| low8(x & 7));
            rate::represent_short(&sf, scale, sbg)
        } else {
            let mut s = rate::represent_plain(&sf, scale);
            s.preflag = v >> 10 & 1 == 1;
            s
        };
        let gg = low8((v & 511) - 1);
        match HIGH.load(Relaxed) {
            0 => (rate::search_gg_vbr(an, &given, gg, budget, row), gg),
            hz => (high(an, sfc, gg0, &given, gg, hz, budget), gg),
        }
    } else {
        let (_, v) = current(&GAIN)?;
        let gg = low8(v - 1);
        (at_gain(an, sfc, gg0, gg, scale, budget), gg)
    };
    add(0, 1);
    if f.fallback || f.gg > gg {
        add(1, 1);
        add(2, i32::from(f.gg) - i32::from(gg));
    }
    Some(f)
}

/// R-73: the long unit by the closed form over the band table (`None`: no table, or SHORT).
pub(crate) fn table_fit(an: &Analysed, init: &Init, budget: u32) -> Option<Fitted> {
    let lay = &an.lay;
    if TABLE[0].load(Relaxed) == 0 || lay.is_short() || crate::r62::current_unit().is_none() {
        return None;
    }
    let m = |b: usize| TABLE.get(b).map_or(0, |a| a.load(Relaxed) - 1000);
    let level = LEVEL.load(Relaxed);
    let line = (level != 0 && !init.zero[21]).then(|| 210 + init.e_star[21] - (level - 1000));
    let slack = |gg: i32| line.map_or(0, |l| (gg - l).max(0));
    let f = crate::s123::enum_with(an, init, budget, |gg| {
        crate::s123::sf_with(lay, init, gg, init.scale, |b| m(b) - slack(gg))
    });
    add(0, 1);
    if slack(i32::from(f.gg)) > 0 {
        add(1, 1);
        add(2, slack(i32::from(f.gg)));
    }
    Some(f)
}

/// Centre of band `b` in Hz.
fn centre(lay: &Layout, b: usize) -> u32 {
    #[allow(clippy::cast_possible_truncation)] // ≤ 1152
    let c = (lay.band(b).start + lay.band(b).end) as u32;
    c * FS.load(Relaxed) / 2304
}

/// `given` at `gg` in the bands centred at `hz` or above; under it our steps (`sfc` at `gg0`)
/// moved by the finest offset that fits. Nothing fits: the gain rises over the coarsest.
fn high(
    an: &Analysed,
    sfc: &Scalefac,
    gg0: u8,
    given: &Scalefac,
    gg: u8,
    hz: u32,
    budget: u32,
) -> Fitted {
    let (lay, row) = (&an.lay, an.lay.row);
    let (g0, g1) = (i32::from(gg0), i32::from(gg));
    let step = if given.scale { 4 } else { 2 };
    let low: usize = (0..lay.sf_bands()).filter(|&b| centre(lay, b) < hz).count();
    // `k`: bands (spread order) already at the next finer offset, as in `at_gain`.
    let shape = |t: i32, k: usize| {
        let mut s = *given;
        for i in 0..low {
            // SHORT bands are `3·sfb + window`: the bands under `hz` come first there too.
            let b = i * 7919 % low;
            let t = if i < k { t - 1 } else { t };
            // Lowest and highest exponent this representation can give the band.
            s.sf[b] = 0;
            let top = s.exponent(g1, b);
            let want = (top - sfc.exponent(g0, b) - t).max(0);
            let n = ((want + step - 1) / step).min(i32::from(lay.sfmax(b)));
            s.sf[b] = low8(n.unsigned_abs());
        }
        // The part-2 cost of the new scalefactors (every step stays as set above).
        if s.short {
            return rate::represent_short(&s.sf, s.scale, s.sbg);
        }
        let mut r = rate::represent_plain(&s.sf, s.scale);
        r.preflag = s.preflag;
        r
    };
    let fits =
        |t: i32, k: usize| rate::rate_at(an, &shape(t, k), g1, row).is_some_and(|r| r <= budget);
    let (mut lo, mut hi) = (-80, 80);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if fits(mid, 0) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let k = (1..=low).take_while(|&k| fits(hi, k)).last().unwrap_or(0);
    rate::search_gg_vbr(an, &shape(hi, k), gg, budget, row)
}

#[allow(clippy::cast_possible_truncation)] // masked fields
fn low8(v: u32) -> u8 {
    (v & 255) as u8
}

/// Our steps `e_b` (`sfc` at `gg0`, the uncoded-at-the-mask bands with them) moved by one
/// offset under the fixed gain `gg`: the finest offset that fits, then the bands one by one
/// (spread order) to the next finer offset while the unit still fits.
fn at_gain(an: &Analysed, sfc: &Scalefac, gg0: u8, gg: u8, scale: bool, budget: u32) -> Fitted {
    let (lay, row) = (&an.lay, an.lay.row);
    let n = lay.sf_bands();
    // The first `k` bands of the spread order at offset `t − 1`, the others at `t`.
    let shape = |t: i32, k: usize| {
        let at = |t: i32| offset(lay, sfc, i32::from(gg0), i32::from(gg), scale, t);
        let (mut sf, fine) = (at(t), at(t - 1));
        for i in 0..k {
            let b = i * 8 % n + if n == 36 { i / 9 } else { 0 };
            sf[b] = fine[b];
        }
        represent(lay, &sf, scale)
    };
    let fits = |t: i32, k: usize| {
        rate::rate_at(an, &shape(t, k), i32::from(gg), row).is_some_and(|r| r <= budget)
    };
    // Coarser with `t`: the smallest that fits, by bisection.
    let (mut lo, mut hi) = (-80, 80);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if fits(mid, 0) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let k = (1..=n).take_while(|&k| fits(hi, k)).last().unwrap_or(0);
    rate::search_gg_vbr(an, &shape(hi, k), gg, budget, row)
}

fn represent(lay: &Layout, sf: &[u8; MAX_BANDS], scale: bool) -> Scalefac {
    if lay.is_short() {
        rate::represent_short(sf, scale, lay.sbg)
    } else {
        rate::represent(sf, scale)
    }
}

fn offset(lay: &Layout, sfc: &Scalefac, gg0: i32, gg: i32, scale: bool, t: i32) -> [u8; MAX_BANDS] {
    let g = if scale { 4 } else { 2 };
    let mut sf = [0u8; MAX_BANDS];
    for (b, v) in sf.iter_mut().enumerate().take(lay.sf_bands()) {
        let n = (gg - 210 - lay.sbg_offset(b) - sfc.exponent(gg0, b) - t).max(0);
        let k = ((n + g - 1) / g).min(i32::from(lay.sfmax(b)));
        *v = low8(k.unsigned_abs());
    }
    sf
}

/// Hook ②: the cap on the closed-form start (once, before the gain search). Returns whether
/// the scalefactors changed.
pub(crate) fn cap(lay: &Layout, init: &mut Init) -> bool {
    if !CAP_ON.load(Relaxed) {
        return false;
    }
    let Some((_, v)) = current(&REF) else {
        return false;
    };
    let gg = i32::from(low8(v - 1));
    let x = CAP_X.load(Relaxed);
    let mid = lowered(lay, init, gg, x, (8_000, 16_000));
    let want = weight(lay, init, &mid);
    if want == 0 {
        return false;
    }
    let new = if CAP_LOW.load(Relaxed) {
        // The largest margin (0 at least: never over the mask) that frees as much.
        (0..=120)
            .rev()
            .map(|x| lowered(lay, init, gg, x, (0, 4_000)))
            .find(|s| weight(lay, init, s) >= want)
            .unwrap_or_else(|| lowered(lay, init, gg, 0, (0, 4_000)))
    } else {
        mid
    };
    add(3, 1);
    add(4, want);
    add(5, weight(lay, init, &new));
    let changed = new != init.sf;
    init.sf = new;
    changed
}

/// Scalefactors with every band of `hz` (by its centre) brought down while its step at gain
/// `gg` stays `x` or more under its mask step.
fn lowered(lay: &Layout, init: &Init, gg: i32, x: i32, hz: (u32, u32)) -> [u8; MAX_BANDS] {
    let g = if init.scale { 4 } else { 2 };
    let fs = FS.load(Relaxed);
    let mut sf = init.sf;
    for b in (0..lay.sf_bands()).filter(|&b| !init.zero[b]) {
        #[allow(clippy::cast_possible_truncation)] // ≤ 1152
        let c = (lay.band(b).start + lay.band(b).end) as u32 * fs / 2304;
        if c < hz.0 || c >= hz.1 {
            continue;
        }
        let e = gg - 210 - lay.sbg_offset(b) - g * i32::from(sf[b]);
        let n = (init.e_star[b] - e - x).max(0) / g;
        sf[b] -= low8(n.min(i32::from(sf[b])).unsigned_abs());
    }
    sf
}

/// Σ lines · steps between two shapes.
fn weight(lay: &Layout, init: &Init, sf: &[u8; MAX_BANDS]) -> i32 {
    let g = if init.scale { 4 } else { 2 };
    (0..lay.sf_bands())
        .map(|b| {
            let n = i32::try_from(lay.band(b).len()).unwrap_or(0);
            n * g * (i32::from(init.sf[b]) - i32::from(sf[b]))
        })
        .sum()
}

/// Hook ③: the coded unit's mask steps and steps.
pub(crate) fn record(lay: &Layout, init: &Init, sfc: &Scalefac, gg: u8, ix: &[i32; 576]) {
    if !TRACE.load(Relaxed) {
        return;
    }
    let Some(u) = crate::r62::current_unit().filter(|&u| u < NU) else {
        return;
    };
    for b in 0..lay.bands() {
        let coded = lay.band(b).any(|i| ix[i] != 0);
        let on = coded && !init.zero[b];
        let i = u * MAX_BANDS + b;
        T_MASK[i].store(if on { 1000 + init.e_star[b] } else { 0 }, Relaxed);
        let e = sfc.exponent(i32::from(gg), b);
        T_STEP[i].store(if on { 1000 + e } else { 0 }, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sori_mp3_core::BlockType;

    fn init(sf: u8, e_star: i32) -> Init {
        Init {
            gg0: 170,
            scale: false,
            sf: core::array::from_fn(|b| if b < 21 { sf } else { 0 }),
            zero: [false; MAX_BANDS],
            e_star: [e_star; MAX_BANDS],
        }
    }

    // The hooks' pure parts only (the crate's tests encode in parallel).
    #[test]
    fn lowered_keeps_the_margin() {
        let lay = Layout::new(0, BlockType::Normal, [0; 3]);
        // Gain 170, sf 6: e = 170 − 210 − 12 = −52; mask −40: 12 under. Margin 7 → two steps.
        let i = init(6, -40);
        let s = lowered(&lay, &i, 170, 7, (8_000, 16_000));
        assert_eq!(&s[..17], &[6; 17]);
        assert_eq!(&s[17..21], &[4; 4]);
        // Margin 12 or more: nothing to take; margin 0: all six, no more.
        assert_eq!(lowered(&lay, &i, 170, 12, (8_000, 16_000)), i.sf);
        assert_eq!(lowered(&lay, &i, 170, 0, (8_000, 16_000))[17], 0);
        assert_eq!(weight(&lay, &i, &s), 4 * (418 - 196));
    }

    #[test]
    fn table_is_the_closed_form() {
        // Margin 4 under a mask step of −40 at gain 170: from e = −40 down to −44 → sf 2; a
        // band whose margin is −4 needs nothing.
        let lay = Layout::new(0, BlockType::Normal, [0; 3]);
        let i = init(6, -40);
        let (scale, sf) =
            crate::s123::sf_with(&lay, &i, 170, false, |b| if b < 11 { 4 } else { -4 });
        assert!(!scale);
        assert_eq!(&sf[..11], &[2; 11]);
        assert_eq!(&sf[11..21], &[0; 10]);
    }

    #[test]
    fn offset_zero_is_the_same_shape() {
        let lay = Layout::new(0, BlockType::Normal, [0; 3]);
        let i = init(6, -40);
        let sfc = crate::rate::represent(&i.sf, false);
        let at = |gg| represent(&lay, &offset(&lay, &sfc, 170, gg, false, 0), false);
        let (same, finer) = (at(170), at(166));
        for b in 0..21 {
            assert_eq!(same.exponent(170, b), sfc.exponent(170, b));
            assert_eq!(finer.exponent(166, b), sfc.exponent(170, b));
        }
        assert_eq!(finer.exponent(166, 21), 166 - 210);
    }
}
