//! Design 10 §4.8 SHORT reservoir draw by block type + long recovery guard (S-45, C27 ②;
//! [`crate::ShortReservoirDraw::Rule`]). The 128 segment's default since E-22 (D-0216 ④,
//! S-45 r3); an explicit rule is still an experiment value (D-0138 ①).
//!
//! The rule changes the outer layer's `B_f` after the fact (like 10 §4.7 `start_reservoir`):
//! a frame with SHORT (and, weighted, STOP) granules gets a fixed share of the drawable
//! reservoir up to a cap per SHORT granule; the bytes drawn become a debt that the following
//! all-long frames repay at a fixed rate, never below the overflow floor (S-26), never more
//! than the gap below `⌊0.8·Q_max⌋`. Inputs are the block types, `q`, `S`, `Q_max` only — no
//! PE or other perceptual measure (D-0030, D-0151 ③).

use sori_mp3_core::BlockType;

use crate::outer::{fast_floor, ShortDrawRule};

/// The rule's memory between frames: the bytes drawn and not yet repaid.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DrawState {
    /// Debt in bytes (≤ the gap `⌊0.8·Q_max⌋ − q` at every frame start).
    pub debt: u32,
}

/// Side metrics of the rule (10 §4.8.3, E-22) — [`crate::EncoderStats::short_draw`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DrawStats {
    /// SHORT granules coded (counted with the rule off too).
    pub short_granules: u64,
    /// STOP granules coded (counted with the rule off too).
    pub stop_granules: u64,
    /// Bytes the rule drew from the reservoir (SHORT-class frames).
    pub drawn_bytes: u64,
    /// Bytes the rule saved back (repaying all-long frames).
    pub saved_bytes: u64,
    /// Largest debt after a frame, bytes.
    pub debt_max: u32,
}

impl DrawStats {
    /// Count the frame's granules by block type.
    pub(crate) fn count_granules(&mut self, bt: &[BlockType]) {
        for &b in bt {
            match b {
                BlockType::Short => self.short_granules += 1,
                BlockType::Stop => self.stop_granules += 1,
                _ => {}
            }
        }
    }

    /// Add one frame's step.
    pub(crate) fn add_step(&mut self, s: &DrawStep) {
        self.drawn_bytes += u64::from(s.drawn);
        self.saved_bytes += u64::from(s.saved);
        self.debt_max = self.debt_max.max(s.debt);
    }
}

/// One frame's step of the rule (tests and the ES side metrics).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DrawStep {
    /// Class `c` in eighths of a SHORT granule (SHORT 8, STOP `stop`, others 0).
    pub class: u32,
    /// Bytes added to the outer layer's budget (SHORT-class frames).
    pub drawn: u32,
    /// Bytes taken from the outer layer's budget (repaying all-long frames).
    pub saved: u32,
    /// The frame budget after the rule, bits (a multiple of 8 when the outer one is).
    pub budget: u32,
    /// Extra bits of each granule for the targeted split (`target`), 0 otherwise.
    pub extra: [u32; 2],
    /// Debt after the frame, bytes.
    pub debt: u32,
}

/// Class weight of one granule in eighths of a SHORT granule; `start` = the START weight
/// of 10 §4.8.8 C34 (a) (S-52, 0 = the rule as adopted).
fn weight(rule: ShortDrawRule, start: u8, bt: BlockType) -> u32 {
    match bt {
        BlockType::Short => 8,
        BlockType::Stop => u32::from(rule.stop),
        BlockType::Start => u32::from(start),
        BlockType::Normal => 0,
    }
}

/// Design 10 §4.8 for one frame. `bt`: the frame's block types (`ngr` of them), `q`, `slots`
/// (`S`), `max_begin` (`Q_max`) in bytes, `outer_bits` = the outer layer's `B_f`, `last` =
/// the stream's last frame (unchanged — 13 §9.1 is the outer layer's).
#[allow(clippy::too_many_arguments)] // the 13 §1.2 frame symbols, kept apart for the tests
#[cfg_attr(not(test), allow(dead_code))] // the adopted rule; the coder calls `step_start`
pub fn step(
    rule: ShortDrawRule,
    state: &mut DrawState,
    bt: &[BlockType],
    q: u32,
    slots: u32,
    max_begin: u32,
    outer_bits: u32,
    last: bool,
) -> DrawStep {
    step_start(rule, 0, state, bt, q, slots, max_begin, outer_bits, last)
}

/// [`step`] with a START weight `start` in eighths (10 §4.8.8 C34 (a), S-52): a START
/// granule counts `start/8` of a SHORT one in the class, the cap and the targeted split;
/// `start = 0` is [`step`]. The repay side is unchanged (a frame with a START granule is
/// not all-long, so it never repays).
#[allow(clippy::too_many_arguments)]
pub fn step_start(
    rule: ShortDrawRule,
    start: u8,
    state: &mut DrawState,
    bt: &[BlockType],
    q: u32,
    slots: u32,
    max_begin: u32,
    outer_bits: u32,
    last: bool,
) -> DrawStep {
    step_draw_q(
        rule, start, state, bt, q, q, slots, max_begin, outer_bits, last,
    )
}

/// [`step_start`] whose drawable reservoir reads `q_draw` instead of `q` (task E-40 ②: the
/// reservoir as if C40's bytes had been saved); the debt guard and the frame's cap
/// `8·(q + S)` keep the real `q`. `q_draw = q` is [`step_start`].
#[allow(clippy::too_many_arguments)]
pub fn step_draw_q(
    rule: ShortDrawRule,
    start: u8,
    state: &mut DrawState,
    bt: &[BlockType],
    q: u32,
    q_draw: u32,
    slots: u32,
    max_begin: u32,
    outer_bits: u32,
    last: bool,
) -> DrawStep {
    let w: [u32; 2] = core::array::from_fn(|g| bt.get(g).map_or(0, |&b| weight(rule, start, b)));
    step_weighted(
        rule,
        &w[..bt.len()],
        state,
        bt,
        q,
        q_draw,
        slots,
        max_begin,
        outer_bits,
        last,
    )
}

/// [`step_draw_q`] with the class weight of each granule given (`w`, eighths of a SHORT
/// granule, one per granule of `bt`) — S-96 C92 (14 §2.4.13) re-weights a run's head and
/// tail SHORT granules; [`step_draw_q`] passes the 10 §4.8 weights.
#[allow(clippy::too_many_arguments)]
pub fn step_weighted(
    rule: ShortDrawRule,
    w: &[u32],
    state: &mut DrawState,
    bt: &[BlockType],
    q: u32,
    q_draw: u32,
    slots: u32,
    max_begin: u32,
    outer_bits: u32,
    last: bool,
) -> DrawStep {
    let q_t = max_begin * 4 / 5;
    // Recovery guard ②: the debt never exceeds the gap below the long-run level ⌊0.8·Q_max⌋.
    state.debt = state.debt.min(q_t.saturating_sub(q));
    let class: u32 = w.iter().sum();
    let hi = 8 * (q + slots);
    let mut out = DrawStep {
        class,
        budget: outer_bits,
        ..DrawStep::default()
    };
    if last {
        out.debt = state.debt;
        return out;
    }
    if class > 0 {
        // ρ of the drawable reservoir, capped at κ·S per SHORT granule.
        let avail = q_draw.saturating_sub(max_begin * u32::from(rule.keep) / 8);
        let want = (avail * u32::from(rule.rho) / 8).min(slots * u32::from(rule.cap) * class / 64);
        let budget = outer_bits.max((8 * (slots + want)).min(hi));
        let extra = budget - outer_bits;
        out.budget = budget;
        out.drawn = extra / 8;
        state.debt += extra / 8;
        if rule.target && extra > 0 {
            // Split the drawn bits over the SHORT-class granules by weight.
            let mut left = extra;
            let n = bt.len();
            for g in 0..n {
                let wg = w[g];
                if wg == 0 {
                    continue;
                }
                let last_w = w[g + 1..n].iter().all(|&w2| w2 == 0);
                let e = if last_w { left } else { extra * wg / class };
                out.extra[g] = e;
                left -= e;
            }
        }
    } else if state.debt > 0 && bt.iter().all(|&b| b == BlockType::Normal) {
        // Recovery guard ①: repay σ·S per all-long frame (no START: the frame before an
        // attack keeps its bits), never below the overflow floor of S-26.
        let save = (slots * u32::from(rule.repay) / 16).min(state.debt);
        let lo = 8 * fast_floor(q, slots, max_begin);
        let budget = outer_bits.saturating_sub(8 * save).max(lo).min(outer_bits);
        out.budget = budget;
        out.saved = (outer_bits - budget) / 8;
        state.debt -= out.saved;
    }
    out.debt = state.debt;
    out
}
