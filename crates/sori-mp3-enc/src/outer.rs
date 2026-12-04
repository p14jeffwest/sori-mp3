//! Outer layer (design 13, task E-07a): frame budget `B_f` and block types behind one
//! [`OuterLayer`] interface (13 §1.3).
//!
//! E-07a puts the interface in place with two implementations:
//! - [`DrawOuter`] — the default: the ISO-style draw of design 10 §4.4
//!   (`B_f = 8·(S + max(0, q − ⌊0.8·Q_max⌋))`, D-0056 ③) and the greedy block decider of
//!   design 11 §4 (or none when block switching is off) — byte-identical to the encoder
//!   before E-07a.
//! - [`FastOuter`] — 13 §7, the fast preset's V1-style rule with demand `R0` (09 §5.2 initial
//!   step bits), behind [`Outer::FastV1`]. E-07a2: S-26's lower clamp (overflow only), so a
//!   negative demand budgets below `8·S` and saves.
//!
//! R-15 §3 experiment ③ flags (a1) [`ShortBudgetWeight`] (the inner layer's split inside a
//! frame) and (a2) [`ShortReservoirDraw`] (a floor on the reservoir draw of frames with a
//! SHORT granule) are here too; (a3) `short_mask` is [`crate::ShortMask`] (13 §7.1, E-07a2),
//! applied where SHORT granules are staged.
//!
//! **No PE in the budget** (D-0030, 09 §7 ①⑤): [`GranuleInfo::pe`] goes only to the block
//! decider (the third term of design 11 §2.4's `z`); [`OuterLayer::decide`] reads
//! [`FrameInput`] alone, which has no PE.

use sori_mp3_core::BlockType;

use crate::attack::AttackInfo;
use crate::blocks::{BlockDecider, Gates, GreedyDecider};

/// Budget rule of the outer layer ([`crate::Overrides::outer`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Outer {
    /// Design 10 §4.4 draw (the default — the encoder before E-07a).
    #[default]
    Draw,
    /// Design 13 §7 V1-style rule with demand `R0` (fast preset, experiment until X10 (a)).
    FastV1,
    /// Design 13 §4–§5 normal preset (E-07b, experiment until X10 (b)): block types by
    /// penalised hull cost inside a two-frame window, the window `λ` with the
    /// prefix-feasibility recursion and the window-end target `q_end`. Only with
    /// [`crate::QuantSearch::Hull`] at MPEG-1 rates (D-0149 ②); needs the `experiments`
    /// feature (D-0138 ①).
    Normal,
}

/// R-15 §3 ③ (a1): weight of a SHORT granule in the frame's split among granule/channel
/// units of the gain-search inner layer — share `w·B/(n_long + w·n_short)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShortBudgetWeight {
    /// `w = 1` (the default: equal split, design 09 §4).
    #[default]
    W1_0,
    /// `w = 1.5`.
    W1_5,
    /// `w = 2`.
    W2_0,
}

impl ShortBudgetWeight {
    /// `2·w` as an integer (long units weigh 2): the split stays in integers.
    pub fn halves(self) -> u64 {
        match self {
            Self::W1_0 => 2,
            Self::W1_5 => 3,
            Self::W2_0 => 4,
        }
    }
}

/// R-15 §3 ③ (a2): reservoir draw of frames with a SHORT granule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShortReservoirDraw {
    /// The outer layer's own rule (the default).
    #[default]
    Current,
    /// Up to half the reservoir: the frame budget is at least `8·(S + ⌊q/2⌋)` (and never
    /// below the overflow floor of D-0056 ③, never above `8·(q + S)`).
    Half,
    /// Design 10 §4.8 (S-45, C27 ②): draw by block type with a fixed ratio and a cap, the
    /// drawn bytes repaid by later long frames (recovery guard). An explicit rule needs the
    /// `experiments` feature (refused without it); the 128 segment's default fills in S-45 r3
    /// (E-22, [`crate::RateTable`]).
    Rule(ShortDrawRule),
}

/// Design 10 §4.8 parameters (S-45). No PE or other perceptual measure enters the draw
/// (D-0030, D-0151 ③): only the frame's block types, `q`, `S` and `Q_max`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ShortDrawRule {
    /// `ρ`: eighths of the drawable reservoir `q − q_keep` a SHORT-class frame may take.
    pub rho: u8,
    /// `κ`: cap per SHORT granule in eighths of `S` (frame cap `⌊S·κ·c/64⌋`, `c` the class).
    pub cap: u8,
    /// Weight of a STOP granule in eighths of a SHORT granule (0 = STOP draws nothing).
    pub stop: u8,
    /// `σ`: repayment of an all-long frame in sixteenths of `S` while a debt is left.
    pub repay: u8,
    /// `q_keep = ⌊Q_max·keep/8⌋`: reservoir bytes never drawn by the rule.
    pub keep: u8,
    /// Route the drawn bits to the SHORT-class granules of the frame (else: the plain split).
    pub target: bool,
}

/// One granule's block-switching inputs (13 §1.3 `GranuleInfo` without `r0_bits`, which
/// [`FrameInput`] carries per frame). `pe` feeds the block decider only (D-0030).
#[derive(Debug, Clone, Copy)]
pub struct GranuleInfo {
    /// Detector result per channel (mono: `[a, AttackInfo::NONE]`).
    pub attack: [AttackInfo; 2],
    /// Long PE per channel (0 without a model) — design 11 §2.4's `z` only.
    pub pe: [f32; 2],
}

/// What the outer layer knows of the frame about to be coded (13 §1.2 symbols).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameInput {
    /// `S_f`: main data slots of the frame, bytes.
    pub slots: u32,
    /// `q_f`: reservoir at the frame start = its `main_data_begin`, bytes (0 when the
    /// reservoir must not be drawn).
    pub q: u32,
    /// `Q_max`: 511 (MPEG-1) or 255 (LSF).
    pub max_begin: u32,
    /// `r0_f = Σ_{gr,ch} R0` (13 §7) when [`OuterLayer::needs_r0`], else 0.
    pub r0_bits: u32,
    /// Some granule of the frame is SHORT.
    pub has_short: bool,
    /// Last frame of the stream (13 §9.1 flush).
    pub last: bool,
    /// Frames left including this one, once the stream length is known (13 §9.1: the
    /// normal window shrinks to them); `None` before.
    pub frames_left: Option<u64>,
}

/// The outer layer's decision for one frame (13 §1.3; CBR — no bitrate index yet).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameDecision {
    /// `B_f`: main data bits the inner layer may use, `≤ 8·(q + S)`.
    pub budget_bits: u32,
}

/// Design 13 §1.3 outer layer. Block types leave as soon as they are final
/// ([`OuterLayer::pop_block`], two granules after their own — 11 §5), the budget when the
/// frame is coded ([`OuterLayer::decide`]); 13's look-ahead calls (`need_candidates`,
/// `attach_hulls`) come with the normal/best presets (E-07b/c).
pub trait OuterLayer {
    /// One granule's detector output (block switching on).
    fn push_granule(&mut self, info: &GranuleInfo);
    /// The next final block type, oldest first.
    fn pop_block(&mut self) -> Option<BlockType>;
    /// Whether [`FrameInput::r0_bits`] is read (the caller measures it only then).
    fn needs_r0(&self) -> bool {
        false
    }
    /// The budget of the next frame.
    fn decide(&mut self, f: &FrameInput) -> FrameDecision;
    /// The inner layer's result: bytes used and its `λ*` (0 for the gain search).
    fn commit(&mut self, used_bytes: u32, lambda_star: f32);
    /// End of input.
    fn finish(&mut self);
    /// The greedy block decider inside, if any (tests: traces).
    #[cfg(test)]
    fn decider_mut(&mut self) -> Option<&mut (dyn BlockDecider + Send + 'static)>;
}

/// `max(0, q − ⌊0.8·Q_max⌋)` — D-0056 ③'s overflow floor of the draw (10 §4.4).
fn overflow_draw(q: u32, max_begin: u32) -> u32 {
    q.saturating_sub(max_begin * 4 / 5)
}

/// (a2) floor of the draw: `⌊q/2⌋` for frames with a SHORT granule under
/// [`ShortReservoirDraw::Half`], else 0.
fn short_draw(f: &FrameInput, mode: ShortReservoirDraw) -> u32 {
    if crate::EXPERIMENTS && mode == ShortReservoirDraw::Half && f.has_short {
        f.q / 2
    } else {
        0
    }
}

/// Block decisions shared by both outer layers: the greedy decider of 11 §4 with block
/// switching on, none otherwise (the frame coder sets long or forced types itself).
#[derive(Debug, Clone)]
struct Blocks(Option<GreedyDecider>);

impl Blocks {
    fn push(&mut self, info: &GranuleInfo) {
        if let Some(d) = &mut self.0 {
            d.push(&info.attack, info.pe);
        }
    }

    fn pop(&mut self) -> Option<BlockType> {
        self.0.as_mut().and_then(BlockDecider::pop)
    }

    #[cfg(test)]
    fn decider(&mut self) -> Option<&mut (dyn BlockDecider + Send + 'static)> {
        self.0
            .as_mut()
            .map(|d| d as &mut (dyn BlockDecider + Send + 'static))
    }
}

/// The default outer layer: 10 §4.4 draw + 11 greedy (the encoder before E-07a).
#[derive(Debug, Clone)]
pub struct DrawOuter {
    blocks: Blocks,
    short_draw: ShortReservoirDraw,
}

impl DrawOuter {
    /// `greedy`: the block decider's gates with block switching on, `None` otherwise.
    pub fn new(channels: usize, greedy: Option<Gates>, short_draw: ShortReservoirDraw) -> Self {
        Self {
            blocks: Blocks(greedy.map(|g| GreedyDecider::with(channels, g))),
            short_draw,
        }
    }
}

impl OuterLayer for DrawOuter {
    fn push_granule(&mut self, info: &GranuleInfo) {
        self.blocks.push(info);
    }

    fn pop_block(&mut self) -> Option<BlockType> {
        self.blocks.pop()
    }

    fn decide(&mut self, f: &FrameInput) -> FrameDecision {
        // draw(R) = max(0, R − ⌊0.8·R_max⌋) (design 10 §4.4; no PE); (a2) raises it.
        let draw = overflow_draw(f.q, f.max_begin).max(short_draw(f, self.short_draw));
        FrameDecision {
            budget_bits: 8 * (f.slots + draw),
        }
    }

    fn commit(&mut self, _used_bytes: u32, _lambda_star: f32) {}

    fn finish(&mut self) {}

    #[cfg(test)]
    fn decider_mut(&mut self) -> Option<&mut (dyn BlockDecider + Send + 'static)> {
        self.blocks.decider()
    }
}

/// History length of [`FastOuter`] (13 §7: the last 8 frames' `r0`).
pub const FAST_HIST: usize = 8;

/// The steps of the 13 §7 curve for one frame (tests check them by hand).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FastV1Steps {
    /// `mean` of the history inside `[0.5·m, 2·m]` (`m` when none is inside), 0 when empty.
    pub mean: f32,
    /// `D = (r0 − mean)/mean` (0 when `mean = 0`).
    pub d: f32,
    /// `R_demand`: dead zone `[−0.2, 0.45]`, saturation 1.5, floor −0.2.
    pub demand: f32,
    /// `R_budget`: `1 + 0.5·max(0, Fq − 0.8)/0.2` when the demand is positive, else 1.
    pub bonus: f32,
    /// `B = ⌊8·S·(1 + R_demand·R_budget)⌋` before the clamp, bits, rounded down to whole bytes.
    pub raw: u32,
    /// `B_f` after the clamp `[8·max(0, S + q − ⌊0.8·Q_max⌋), 8·(q + S)]` (S-26).
    pub budget: u32,
}

/// The lower clamp of 13 §7 (S-26) in bytes: `max(0, S + q − ⌊0.8·Q_max⌋)`.
pub fn fast_floor(q: u32, slots: u32, max_begin: u32) -> u32 {
    (slots + q).saturating_sub(max_begin * 4 / 5)
}

/// Design 13 §7 for one frame: `r0` against the history `hist` (oldest first, ≤ 8 frames,
/// not including this one), reservoir `q`, `slots` (`S_f`), `Q_max`. Pure; `f32` in a fixed order.
#[allow(clippy::cast_precision_loss)] // bit counts < 2^24
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // B ≥ 0, < 2^24
pub fn fast_v1(r0: u32, hist: &[u32], q: u32, slots: u32, max_begin: u32) -> FastV1Steps {
    // V1: mean of the history without the values outside [0.5·m, 2·m], m = the plain mean.
    let mean = if hist.is_empty() {
        0.0
    } else {
        let all: u64 = hist.iter().map(|&v| u64::from(v)).sum();
        let plain = all as f32 / hist.len() as f32;
        let (lo, hi) = (0.5 * plain, 2.0 * plain);
        let (mut sum, mut n) = (0u64, 0u32);
        for &v in hist {
            let x = v as f32;
            if x >= lo && x <= hi {
                sum += u64::from(v);
                n += 1;
            }
        }
        if n == 0 {
            plain
        } else {
            sum as f32 / n as f32
        }
    };
    let d = if mean > 0.0 {
        (r0 as f32 - mean) / mean
    } else {
        0.0
    };
    let demand = if d > 0.45 {
        (d - 0.45).min(1.5)
    } else if d < -0.2 {
        (d + 0.2).max(-0.2)
    } else {
        0.0
    };
    let fq = q as f32 / max_begin as f32;
    let bonus = if demand > 0.0 {
        1.0 + 0.5 * (fq - 0.8).max(0.0) / 0.2
    } else {
        1.0
    };
    // Whole bytes (E-07a2): the frame coder rounds the bits used up to bytes, so a budget
    // that is not a multiple of 8 could be passed by up to 7 bits (`8·used > B_f`). Both
    // clamp ends are multiples of 8 already.
    let raw = (8.0 * slots as f32 * (1.0 + demand * bonus)).max(0.0) as u32 / 8 * 8;
    // S-26 (E-07a finding A): the lower clamp only prevents overflow — spending the whole
    // budget leaves at most ⌊0.8·Q_max⌋ in the reservoir (D-0056 ③) — so a negative
    // demand budgets below 8·S and saves.
    let lo = 8 * fast_floor(q, slots, max_begin);
    let hi = 8 * (q + slots);
    FastV1Steps {
        mean,
        d,
        demand,
        bonus,
        raw,
        budget: raw.clamp(lo, hi),
    }
}

/// Design 13 §7 fast preset outer layer: 11 greedy blocks, budget from the `R0` demand.
#[derive(Debug, Clone)]
pub struct FastOuter {
    blocks: Blocks,
    short_draw: ShortReservoirDraw,
    /// Ring of the last [`FAST_HIST`] frames' `r0`.
    hist: [u32; FAST_HIST],
    len: usize,
    next: usize,
    /// The last decision's steps (tests, measurements).
    pub last: Option<FastV1Steps>,
}

impl FastOuter {
    /// `greedy`: the block decider's gates with block switching on, `None` otherwise.
    pub fn new(channels: usize, greedy: Option<Gates>, short_draw: ShortReservoirDraw) -> Self {
        Self {
            blocks: Blocks(greedy.map(|g| GreedyDecider::with(channels, g))),
            short_draw,
            hist: [0; FAST_HIST],
            len: 0,
            next: 0,
            last: None,
        }
    }

    /// The history oldest first.
    fn history(&self) -> ([u32; FAST_HIST], usize) {
        let mut h = [0; FAST_HIST];
        let start = (self.next + FAST_HIST - self.len) % FAST_HIST;
        for (i, v) in h.iter_mut().take(self.len).enumerate() {
            *v = self.hist[(start + i) % FAST_HIST];
        }
        (h, self.len)
    }
}

impl OuterLayer for FastOuter {
    fn push_granule(&mut self, info: &GranuleInfo) {
        self.blocks.push(info);
    }

    fn pop_block(&mut self) -> Option<BlockType> {
        self.blocks.pop()
    }

    fn needs_r0(&self) -> bool {
        true
    }

    fn decide(&mut self, f: &FrameInput) -> FrameDecision {
        let (h, n) = self.history();
        let st = fast_v1(f.r0_bits, &h[..n], f.q, f.slots, f.max_begin);
        self.hist[self.next] = f.r0_bits;
        self.next = (self.next + 1) % FAST_HIST;
        self.len = (self.len + 1).min(FAST_HIST);
        self.last = Some(st);
        let hi = 8 * (f.q + f.slots);
        // 13 §9.1: the last frame may use the whole reservoir.
        // (a2) floors only SHORT frames under `Half` (`8·(S + ⌊q/2⌋)`); other frames keep
        // the curve's budget, which may be below `8·S` (S-26 saving).
        let budget = if f.last {
            hi
        } else if self.short_draw == ShortReservoirDraw::Half && f.has_short {
            st.budget
                .max(8 * (f.slots + short_draw(f, self.short_draw)))
                .min(hi)
        } else {
            st.budget
        };
        FrameDecision {
            budget_bits: budget,
        }
    }

    fn commit(&mut self, _used_bytes: u32, _lambda_star: f32) {}

    fn finish(&mut self) {}

    #[cfg(test)]
    fn decider_mut(&mut self) -> Option<&mut (dyn BlockDecider + Send + 'static)> {
        self.blocks.decider()
    }
}

/// The outer layer of a configuration.
pub fn for_config(
    outer: Outer,
    channels: usize,
    greedy: Option<Gates>,
    short_draw: ShortReservoirDraw,
) -> alloc::boxed::Box<dyn OuterLayer + Send> {
    match outer {
        Outer::Draw => alloc::boxed::Box::new(DrawOuter::new(channels, greedy, short_draw)),
        Outer::FastV1 => alloc::boxed::Box::new(FastOuter::new(channels, greedy, short_draw)),
        // 13 §5: the frame coder plans the normal preset itself (it needs the hulls); the
        // draw stands in as a no-op holder (no greedy decider, `decide` unused).
        Outer::Normal => alloc::boxed::Box::new(DrawOuter::new(channels, None, short_draw)),
    }
}

/// Heap bytes [`for_config`] allocates.
pub fn heap_bytes(outer: Outer) -> usize {
    match outer {
        Outer::Draw | Outer::Normal => core::mem::size_of::<DrawOuter>(),
        Outer::FastV1 => core::mem::size_of::<FastOuter>(),
    }
}
