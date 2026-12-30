//! R-62 (D-0527): an analysis-only "allocation plan" — per frame / granule / unit overrides of
//! the CBR coder's decisions, set from outside (a search tool that looks at the metrics) and
//! read by four hooks:
//!
//! * `frame_budget` — the frame's budget `B_f` plus a delta (reservoir draw / save), kept
//!   within `[8·(q + S − Q_max), 8·(q + S)]` (no discarded reservoir bytes, nothing above what
//!   the frame may hold) unless main itself is outside that range (then main's value bounds it);
//! * `unit_budget` — a unit's (granule · channel) budget plus a delta, kept within
//!   `[0, min(remaining, MAX_PART23)]` — the bits of the frame's later units follow through
//!   `remaining` as in main;
//! * `mask_adj` — the unit's mask scaled per band group (0–2, 2–8, 8–16, 16+ kHz) and, in a
//!   SHORT unit, per window, by `10^(0.05·o)` for an offset `o` in half-dB steps (negative =
//!   finer = more bits there);
//! * `block` — a granule marked "long" is coded NORMAL whatever the detector chose (the plan
//!   marks whole SHORT runs, START…STOP, so the window sequence stays consistent).
//!
//! R-70 (D-0579) adds counterfactuals that copy another encode's decisions: a granule's block
//! type ([`set_type`], a whole valid sequence), a frame's M/S choice ([`set_ms`] → `ms`), and
//! absolute frame / unit budgets ([`set_frame_abs`], [`set_unit_abs`], same clamps), plus a
//! read-back of the budgets the coder used ([`trace_frame`], [`trace_unit`]).
//!
//! The plan lives in process-wide atomics (the crate forbids `unsafe`; one encode at a time per
//! process). With no plan installed ([`clear`]) every hook returns its input: the bytes are
//! main's. Not for the encoder's default path — the search looks at the metrics (D-0491).
//! Compiled only with `experiments`.

use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering::Relaxed};

use crate::rate::{Layout, MAX_BANDS};
use sori_mp3_core::BlockType;

/// Largest granule index a plan can address (≈ 53 s at 44.1 kHz).
pub const MAX_GRANULES: usize = 4096;
/// Band groups of `mask_adj`: upper edges in Hz (the last group is open).
pub const GROUP_EDGES: [u32; 3] = [2_000, 8_000, 16_000];
/// Offsets per unit: the 4 band groups, then (SHORT units only) the 3 windows.
const NG: usize = 7;
const MAX_PART23: i64 = 4095;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static FS: AtomicU32 = AtomicU32::new(44_100);
static FRAME: AtomicUsize = AtomicUsize::new(0);
/// The unit the next [`mask_adj`] belongs to: `granule·2 + ch + 1` (0 = none).
static UNIT: AtomicUsize = AtomicUsize::new(0);
static F_DELTA: [AtomicI32; MAX_GRANULES / 2] = [const { AtomicI32::new(0) }; MAX_GRANULES / 2];
static U_DELTA: [AtomicI32; 2 * MAX_GRANULES] = [const { AtomicI32::new(0) }; 2 * MAX_GRANULES];
static G_OFF: [AtomicI32; 2 * NG * MAX_GRANULES] =
    [const { AtomicI32::new(0) }; 2 * NG * MAX_GRANULES];
static LONG: [AtomicBool; MAX_GRANULES] = [const { AtomicBool::new(false) }; MAX_GRANULES];
/// R-70: forced block type (`1 + type`, 0 = none), forced M/S (`1 + ms`, 0 = none), absolute
/// budgets (`1 + bits`, 0 = none).
static TYPE: [AtomicU32; MAX_GRANULES] = [const { AtomicU32::new(0) }; MAX_GRANULES];
static MS: [AtomicU32; MAX_GRANULES / 2] = [const { AtomicU32::new(0) }; MAX_GRANULES / 2];
static F_ABS: [AtomicU32; MAX_GRANULES / 2] = [const { AtomicU32::new(0) }; MAX_GRANULES / 2];
static U_ABS: [AtomicU32; 2 * MAX_GRANULES] = [const { AtomicU32::new(0) }; 2 * MAX_GRANULES];
/// R-70 read-back: the frame's reservoir fill (bytes) and budget, the unit's budget (bits).
static T_FRAME: [AtomicU32; MAX_GRANULES] = [const { AtomicU32::new(0) }; MAX_GRANULES];
static T_UNIT: [AtomicU32; 2 * MAX_GRANULES] = [const { AtomicU32::new(0) }; 2 * MAX_GRANULES];
/// Hook counters: frames, units, masks adjusted, blocks flipped.
static COUNT: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];

/// Remove the plan (every hook passes its input through) and zero every entry.
pub fn clear() {
    ACTIVE.store(false, Relaxed);
    for a in &F_DELTA {
        a.store(0, Relaxed);
    }
    for a in U_DELTA.iter().chain(G_OFF.iter()) {
        a.store(0, Relaxed);
    }
    for a in &LONG {
        a.store(false, Relaxed);
    }
    for a in TYPE
        .iter()
        .chain(MS.iter())
        .chain(F_ABS.iter())
        .chain(U_ABS.iter())
        .chain(T_FRAME.iter())
        .chain(T_UNIT.iter())
    {
        a.store(0, Relaxed);
    }
    reset();
}

fn reset() {
    FRAME.store(0, Relaxed);
    UNIT.store(0, Relaxed);
    for c in &COUNT {
        c.store(0, Relaxed);
    }
}

/// Install the entries set so far for the next encode (stream sample rate `fs`); the frame
/// count starts at 0.
pub fn begin(fs: u32) {
    FS.store(fs, Relaxed);
    reset();
    ACTIVE.store(true, Relaxed);
}

/// Frame `f`'s budget delta in bits.
pub fn set_frame(f: usize, bits: i32) {
    if let Some(a) = F_DELTA.get(f) {
        a.store(bits, Relaxed);
    }
}

/// Unit (granule `g`, channel `ch`) budget delta in bits.
pub fn set_unit(g: usize, ch: usize, bits: i32) {
    if let Some(a) = U_DELTA.get(2 * g + (ch & 1)) {
        a.store(bits, Relaxed);
    }
}

/// Unit (`g`, `ch`) mask offset of band group `k` (0–3) in half-dB steps; `k` = 4, 5, 6 is
/// SHORT window 0, 1, 2 (added to the group's offset; no effect on a long unit).
pub fn set_group(g: usize, ch: usize, k: usize, half_db: i32) {
    if k < NG {
        if let Some(a) = G_OFF.get((2 * g + (ch & 1)) * NG + k) {
            a.store(half_db, Relaxed);
        }
    }
}

/// Granule `g` coded NORMAL.
pub fn set_long(g: usize, on: bool) {
    if let Some(a) = LONG.get(g) {
        a.store(on, Relaxed);
    }
}

/// R-70: granule `g` coded with block type `bt` (0 NORMAL, 1 START, 2 SHORT, 3 STOP); the
/// caller gives every granule of a valid sequence.
pub fn set_type(g: usize, bt: u32) {
    if let (Some(a), true) = (TYPE.get(g), bt < 4) {
        a.store(1 + bt, Relaxed);
    }
}

/// R-70: frame `f` coded M/S (`true`) or L/R, whatever the rule chose.
pub fn set_ms(f: usize, on: bool) {
    if let Some(a) = MS.get(f) {
        a.store(1 + u32::from(on), Relaxed);
    }
}

/// R-70: frame `f`'s budget is `bits` (clamped as a delta is).
pub fn set_frame_abs(f: usize, bits: u32) {
    if let Some(a) = F_ABS.get(f) {
        a.store(bits.min(1 << 20) + 1, Relaxed);
    }
}

/// R-70: unit (`g`, `ch`)'s budget is `bits` (clamped as a delta is).
pub fn set_unit_abs(g: usize, ch: usize, bits: u32) {
    if let Some(a) = U_ABS.get(2 * g + (ch & 1)) {
        a.store(bits.min(1 << 20) + 1, Relaxed);
    }
}

/// R-70: frame `f` of the last encode under a plan: reservoir bytes and budget bits.
pub fn trace_frame(f: usize) -> [u32; 2] {
    [2 * f, 2 * f + 1].map(|i| T_FRAME.get(i).map_or(0, |a| a.load(Relaxed)))
}

/// R-70: unit (`g`, `ch`)'s budget bits in the last encode under a plan.
pub fn trace_unit(g: usize, ch: usize) -> u32 {
    T_UNIT.get(2 * g + (ch & 1)).map_or(0, |a| a.load(Relaxed))
}

/// Hook ⑤ (R-70): the current frame's M/S choice (the plan's when it has one).
pub(crate) fn ms(rule: bool) -> bool {
    if !ACTIVE.load(Relaxed) {
        return rule;
    }
    let f = FRAME.load(Relaxed).saturating_sub(1);
    match MS.get(f).map_or(0, |a| a.load(Relaxed)) {
        0 => rule,
        v => v == 2,
    }
}

/// The delta that turns `budget` into the absolute entry `abs` (`1 + bits`, 0 = none).
fn abs_delta(abs: Option<&AtomicU32>, budget: u32) -> Option<i32> {
    let v = abs?.load(Relaxed).checked_sub(1)?;
    i32::try_from(i64::from(v) - i64::from(budget)).ok()
}

/// Hook counters of the last encode: frames, units, masks adjusted, blocks flipped.
pub fn counts() -> [u32; 4] {
    COUNT.each_ref().map(|c| c.load(Relaxed))
}

/// The unit (`granule·2 + ch`) the last [`unit_budget`] armed (R-64's capture), if any.
pub(crate) fn current_unit() -> Option<usize> {
    if !ACTIVE.load(Relaxed) {
        return None;
    }
    UNIT.load(Relaxed).checked_sub(1)
}

/// Hook ①: the CBR frame's budget (`budget`, bits) with the plan's delta; `q`, `slots`,
/// `max_begin` in bytes. Advances the frame count.
pub(crate) fn frame_budget(budget: u32, q: u32, slots: u32, max_begin: u32) -> u32 {
    if !ACTIVE.load(Relaxed) {
        return budget;
    }
    let f = FRAME.fetch_add(1, Relaxed);
    UNIT.store(0, Relaxed);
    COUNT[0].fetch_add(1, Relaxed);
    let d = abs_delta(F_ABS.get(f), budget)
        .unwrap_or_else(|| F_DELTA.get(f).map_or(0, |a| a.load(Relaxed)));
    let v = clamp_frame(budget, d, q, slots, max_begin);
    if let (Some(a), Some(b)) = (T_FRAME.get(2 * f), T_FRAME.get(2 * f + 1)) {
        a.store(q, Relaxed);
        b.store(v, Relaxed);
    }
    v
}

/// `budget + d` within `[8·(q + S − Q_max), 8·(q + S)]` (widened to hold `budget` itself).
fn clamp_frame(budget: u32, d: i32, q: u32, slots: u32, max_begin: u32) -> u32 {
    if d == 0 {
        return budget;
    }
    let hi = 8 * i64::from(q + slots);
    let lo = (8 * (i64::from(q + slots) - i64::from(max_begin))).max(0);
    let b = i64::from(budget);
    let v = (b + i64::from(d)).clamp(lo.min(b), hi.max(b));
    u32::try_from(v).unwrap_or(budget)
}

/// Hook ②: unit (`gr` of the current frame, `ch`)'s budget with the plan's delta, within
/// `[0, min(remaining, MAX_PART23)]`; arms [`mask_adj`] for this unit.
pub(crate) fn unit_budget(gr: usize, ch: usize, budget: u32, remaining: u32) -> u32 {
    if !ACTIVE.load(Relaxed) {
        return budget;
    }
    let f = FRAME.load(Relaxed).saturating_sub(1);
    let g = 2 * f + gr;
    UNIT.store(2 * g + (ch & 1) + 1, Relaxed);
    COUNT[1].fetch_add(1, Relaxed);
    let unit = 2 * g + (ch & 1);
    let delta = abs_delta(U_ABS.get(unit), budget)
        .unwrap_or_else(|| U_DELTA.get(unit).map_or(0, |a| a.load(Relaxed)));
    let hi = i64::from(remaining).min(MAX_PART23).max(i64::from(budget));
    let bits = (i64::from(budget) + i64::from(delta)).clamp(0, hi);
    let bits = u32::try_from(bits).unwrap_or(budget);
    // R-72: what the later units of the frame want stays for them (nothing set: unchanged).
    let bits = crate::r72::keep_for_later(unit, bits, remaining);
    if let Some(slot) = T_UNIT.get(unit) {
        slot.store(bits, Relaxed);
    }
    bits
}

/// Hook ③: the armed unit's mask, band groups scaled by the plan's offsets.
pub(crate) fn mask_adj(lay: &Layout, mask: [f32; MAX_BANDS]) -> [f32; MAX_BANDS] {
    let u = UNIT.load(Relaxed);
    if !ACTIVE.load(Relaxed) || u == 0 {
        return mask;
    }
    let base = (u - 1) * NG;
    let Some(o) = G_OFF.get(base..base + NG) else {
        return mask;
    };
    let o: [i32; NG] = core::array::from_fn(|k| o[k].load(Relaxed));
    if o == [0; NG] {
        return mask;
    }
    COUNT[2].fetch_add(1, Relaxed);
    let fs = u64::from(FS.load(Relaxed));
    let mut out = mask;
    for (b, v) in out.iter_mut().enumerate().take(lay.bands()) {
        // Long and reordered short lines both map to `line·fs/1152` Hz (short: ±1 window width).
        let hz = lay.band(b).start as u64 * fs / 1152;
        let k = GROUP_EDGES.iter().filter(|&&e| hz >= u64::from(e)).count();
        // SHORT: band `b` is window `b % 3` of sfb `b / 3` (reordered layout).
        let w = if lay.is_short() { o[4 + b % 3] } else { 0 };
        if o[k] + w != 0 {
            *v *= db_scale(o[k] + w);
        }
    }
    out
}

/// `10^(0.05·h)` for `h` half-dB steps (no `std` float functions: repeated products).
fn db_scale(h: i32) -> f32 {
    // 10^(0.05) = 1.122_018_5
    const UP: f32 = 1.122_018_5;
    let mut s = 1.0f32;
    for _ in 0..h.unsigned_abs().min(80) {
        s *= UP;
    }
    if h < 0 {
        1.0 / s
    } else {
        s
    }
}

/// Hook ④: granule `g`'s block type — the plan's own type (R-70), or NORMAL when the plan
/// marks it long.
pub(crate) fn block(g: u64, bt: BlockType) -> BlockType {
    if ACTIVE.load(Relaxed) {
        let own = usize::try_from(g)
            .ok()
            .and_then(|g| TYPE.get(g))
            .map_or(0, |a| a.load(Relaxed));
        let forced = match own {
            1 => Some(BlockType::Normal),
            2 => Some(BlockType::Start),
            3 => Some(BlockType::Short),
            4 => Some(BlockType::Stop),
            _ => None,
        };
        if let Some(f) = forced {
            COUNT[3].fetch_add(u32::from(f != bt), Relaxed);
            return f;
        }
    }
    if !ACTIVE.load(Relaxed) || bt == BlockType::Normal {
        return bt;
    }
    let on = usize::try_from(g)
        .ok()
        .and_then(|g| LONG.get(g))
        .is_some_and(|a| a.load(Relaxed));
    if on {
        COUNT[3].fetch_add(1, Relaxed);
        BlockType::Normal
    } else {
        bt
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn db_scale_steps() {
        assert!((db_scale(0) - 1.0).abs() < 1e-6);
        assert!((db_scale(20) - 10.0).abs() < 1e-3);
        assert!((db_scale(-20) - 0.1).abs() < 1e-5);
    }

    #[test]
    fn frame_budget_bounds() {
        // No global state here (the crate's tests encode in parallel): the pure clamp only.
        assert_eq!(clamp_frame(1000, 0, 100, 900, 511), 1000);
        // Up to 8·(q + S); down to 8·(q + S − Q_max).
        assert_eq!(clamp_frame(1000, 100_000, 100, 900, 511), 8000);
        assert_eq!(clamp_frame(9000, -100_000, 600, 900, 511), 8 * 989);
        // main already below the floor: its own value bounds the range.
        assert_eq!(clamp_frame(7000, -100_000, 600, 900, 511), 7000);
        assert_eq!(clamp_frame(1000, 50, 100, 900, 511), 1050);
    }
}
