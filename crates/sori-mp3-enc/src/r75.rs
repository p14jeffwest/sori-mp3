//! R-75 (D-0626): analysis-only bit-split hooks on the c320 candidate — a frame's final budget
//! given from outside, and two fixed rules whose per-granule inputs the tool computes:
//!
//! * `frame_final` — the frame's budget after every device: all but a given reservoir level
//!   (another encode's, so its frame totals are followed without a drift), or
//!   `max(budget, 8·slots + X)` with `X = min(Σ e_g, 60 % of Q_max, the reservoir)` bits, where
//!   `e_g` is the granule's extra (the larger of this and the budget's own draw, not the sum);
//! * `weights` — a frame whose extra was taken splits its budget by `B_0/2 + X·e_g/Σe`,
//!   and granule weights may be given;
//! * `split` — an M/S granule's equal shares `b` become `b(1 + φ_g)` for M and `b(1 − φ_g)`
//!   for S (S keeps 125 bits); `holds_c98` keeps C98 off there.
//!
//! The entries live in process-wide atomics like [`crate::r62`]'s; [`clear`]ed, every hook
//! returns its input. Not for the product. Compiled only with `experiments`.

use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// Largest `part2_3_length` (12 bits): no unit budget may pass it, or the stream breaks.
const MAX_PART23: u32 = 4095;

const NG: usize = crate::r62::MAX_GRANULES;
/// The reservoir frame `f` leaves (`1 + bytes`, 0 = none).
static FINAL: [AtomicU32; NG / 2] = [const { AtomicU32::new(0) }; NG / 2];
/// Granule `g`'s weight in its frame (0 = none).
static WEIGHT: [AtomicU32; NG] = [const { AtomicU32::new(0) }; NG];
/// Granule `g`'s extra bits.
static EXTRA: [AtomicU32; NG] = [const { AtomicU32::new(0) }; NG];
/// Granule `g`'s moved share φ (`1 + 1000φ`, 0 = none).
static PHI: [AtomicU32; NG] = [const { AtomicU32::new(0) }; NG];
/// The final budgets used (read-back).
static T_FINAL: [AtomicU32; NG / 2] = [const { AtomicU32::new(0) }; NG / 2];
/// The current frame, and its extra taken per granule.
static FRAME: AtomicU32 = AtomicU32::new(0);
static TAKEN: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];
/// The S share kept for the granule's second unit (`1 + bits`).
static KEPT: AtomicU32 = AtomicU32::new(0);
/// What the granule leaves to its frame's later granules when its weight is given (bits).
static LATER: AtomicU32 = AtomicU32::new(0);
/// The first unit's asked bits, the frame's bits left before it, and what M units with a given
/// share have asked for and not used so far (added to the next one's budget).
static ASKED: [AtomicU32; 3] = [const { AtomicU32::new(0) }; 3];
/// Frames with an extra, frames whose own draw was larger, bits asked, bits taken.
static COUNT: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];

/// Remove every entry.
pub fn clear() {
    for a in FINAL
        .iter()
        .chain(&EXTRA)
        .chain(&WEIGHT)
        .chain(&PHI)
        .chain(&T_FINAL)
        .chain(&TAKEN)
        .chain(&ASKED)
        .chain(&COUNT)
        .chain([&FRAME, &KEPT, &LATER])
    {
        a.store(0, Relaxed);
    }
}

fn put(t: &[AtomicU32], i: usize, v: u32) {
    if let Some(a) = t.get(i) {
        a.store(v, Relaxed);
    }
}

fn get(t: &[AtomicU32], i: usize) -> u32 {
    t.get(i).map_or(0, |a| a.load(Relaxed))
}

/// Frame `f` may use all but `bytes` of what the reservoir and its own slots hold.
pub fn set_leave(f: usize, bytes: u32) {
    put(&FINAL, f, bytes.saturating_add(1));
}

/// Granule `g` weighs `w` in its frame's budget (both granules of a frame are given).
pub fn set_weight(g: usize, w: u32) {
    put(&WEIGHT, g, w);
}

/// Granule `g` asks for `bits` over its mean.
pub fn set_extra(g: usize, bits: u32) {
    put(&EXTRA, g, bits);
}

/// Granule `g` moves `permille`/1000 of S's equal share to M when it is coded M/S.
pub fn set_phi(g: usize, permille: u32) {
    put(&PHI, g, permille.min(1000) + 1);
}

/// The final budget of frame `f` in the last encode.
pub fn trace_final(f: usize) -> u32 {
    get(&T_FINAL, f)
}

/// Frames with an extra, frames whose own draw was larger, bits asked, bits taken.
pub fn counts() -> [u32; 4] {
    [0, 1, 2, 3].map(|k| get(&COUNT, k))
}

/// Hook ①: the frame's budget after every device (`q`, `slots`, `max_begin` in bytes).
#[allow(clippy::many_single_char_names)]
pub(crate) fn frame_final(budget: u32, q: u32, slots: u32, max_begin: u32) -> u32 {
    let f = FRAME.fetch_add(1, Relaxed) as usize;
    let hi = 8 * (q + slots);
    let lo = (8 * (q + slots).saturating_sub(max_begin)).min(budget);
    let mut v = budget;
    put(&TAKEN, 0, 0);
    put(&TAKEN, 1, 0);
    if let Some(b) = get(&FINAL, f).checked_sub(1) {
        v = (8 * (q + slots).saturating_sub(b)).clamp(lo, hi);
    }
    let e = [get(&EXTRA, 2 * f), get(&EXTRA, 2 * f + 1)];
    let ask = e[0] + e[1];
    if ask > 0 {
        let x = ask.min(8 * max_begin * 3 / 5).min(8 * q);
        let base = 8 * slots;
        COUNT[0].fetch_add(1, Relaxed);
        COUNT[2].fetch_add(ask, Relaxed);
        if base + x > v {
            v = base + x;
            COUNT[3].fetch_add(x, Relaxed);
            put(&TAKEN, 0, x * e[0] / ask);
            put(&TAKEN, 1, x * e[1] / ask);
        } else {
            COUNT[1].fetch_add(1, Relaxed);
        }
    }
    put(&T_FINAL, f, v);
    v
}

/// Hook ②: the granule weights of a frame of `budget` bits — given, or of the extra taken.
pub(crate) fn weights(budget: u32) -> Option<[u64; 2]> {
    let f = (FRAME.load(Relaxed) as usize).saturating_sub(1);
    let w = [get(&WEIGHT, 2 * f), get(&WEIGHT, 2 * f + 1)];
    if w[0] + w[1] > 0 {
        return Some(w.map(|v| u64::from(v) + 1));
    }
    let t = [get(&TAKEN, 0), get(&TAKEN, 1)];
    let x = t[0] + t[1];
    (x > 0).then(|| t.map(|v| u64::from(budget.saturating_sub(x)) + 2 * u64::from(v) + 1))
}

/// Granule `gr` of the current frame has a given share: C98 stays off there.
pub(crate) fn holds_c98(gr: usize) -> bool {
    let f = (FRAME.load(Relaxed) as usize).saturating_sub(1);
    get(&PHI, 2 * f + gr) > 0
}

/// Hook ④: with granule weights given, the second unit of a granule takes all its granule has
/// left, so the granule's total follows the weight whatever the split.
pub(crate) fn rest_of_granule(gr: usize, ch: usize, budget: u32, remaining: u32) -> u32 {
    let g = 2 * (FRAME.load(Relaxed) as usize).saturating_sub(1);
    let w = [get(&WEIGHT, g), get(&WEIGHT, g + 1)];
    if w[0] + w[1] == 0 {
        return budget;
    }
    if ch == 0 {
        let later = if gr == 0 {
            u64::from(remaining) * u64::from(w[1]) / u64::from(w[0] + w[1])
        } else {
            0
        };
        LATER.store(u32::try_from(later).unwrap_or(0), Relaxed);
        if get(&PHI, g + gr) == 0 {
            put(&ASKED, 0, 0);
            return budget;
        }
        let ask = (budget + get(&ASKED, 2)).min(MAX_PART23);
        put(&ASKED, 0, ask);
        put(&ASKED, 1, remaining);
        ask.min(remaining)
    } else {
        let ask = get(&ASKED, 0);
        if ask > 0 {
            let used = get(&ASKED, 1).saturating_sub(remaining);
            put(&ASKED, 2, ask.saturating_sub(used).min(600));
        }
        remaining
            .saturating_sub(LATER.load(Relaxed))
            .min(MAX_PART23)
    }
}

/// Hook ③: the budget of unit `ch` of granule `gr` (of the current frame) of an M/S frame.
pub(crate) fn split(gr: usize, ch: usize, budget: u32, remaining: u32) -> u32 {
    let g = 2 * (FRAME.load(Relaxed) as usize).saturating_sub(1) + gr;
    let Some(phi) = get(&PHI, g).checked_sub(1) else {
        return budget;
    };
    if ch == 0 {
        let b = budget;
        let d = (b * phi / 1000).min(b.saturating_sub(125));
        KEPT.store(b - d + 1, Relaxed);
        (b + d).min(remaining).min(MAX_PART23)
    } else {
        KEPT.swap(0, Relaxed)
            .checked_sub(1)
            .map_or(budget, |s| s.min(remaining).min(MAX_PART23))
    }
}
