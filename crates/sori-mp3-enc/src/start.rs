//! File-start reservoir policy `start_reservoir` (design 10 §4.7, S-31; task E-05k) —
//! an experiment branch behind the `experiments` feature (D-0138 ①, D-0143 ③).
//!
//! The default outer rule `Draw` (10 §4.4) returns only the reservoir above
//! `Q* = ⌊0.8·Q_max⌋`, so at the stream start every unused bit fills `[0, Q*]` and does not
//! come back. Two remedies, on top of `Draw`:
//!
//! - (A) [`StartReservoir::FloorDefer`]: a lead-in latch, open from the stream start until
//!   the first frame whose L/R units (09 §5.2 `init`) have content. While open the frame
//!   draws nothing (`T = Q_max`) and, while `q < Q_max`, is coded as a zero frame (every
//!   unit `part2_3_length = 0`) so its slots reach the reservoir; at `q = Q_max` the floor
//!   is coded with `B_f = 8·S_f` (D-0131 ②).
//! - (B) [`StartReservoir::DrawRamp`]: the draw threshold rises over `N` frames,
//!   `T_f = ⌊Q*·min(f, N)/N⌋`, `B_f = 8·(S_f + max(0, q − T_f))`, `N = ⌈k·f_s/spf⌉`,
//!   `k` = 0.5 s or 1 s.
//! - (A+B) [`StartReservoir::Both`]: (A), then (B) counted from the frame the latch closed.
//!
//! Integers only, one `bool` latch and frame counters — deterministic (D-0012).

/// File-start reservoir policy (design 10 §4.7). CBR only; experiment until the 10 §4.7
/// measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StartReservoir {
    /// Today's `Draw` rule from the first frame (the default).
    #[default]
    Off,
    /// (A) lead-in floor deferral.
    FloorDefer,
    /// (B) draw-threshold ramp over `half_secs`/2 seconds (`half_secs` ∈ {1, 2}).
    DrawRamp {
        /// Ramp length in half seconds: 1 (0.5 s) or 2 (1 s).
        half_secs: u8,
    },
    /// (A+B): the deferral, then the ramp counted from the first content frame.
    Both {
        /// Ramp length in half seconds: 1 (0.5 s) or 2 (1 s).
        half_secs: u8,
    },
}

impl StartReservoir {
    /// `half_secs` ∈ {1, 2} where present (10 §4.7 플래그).
    pub const fn is_valid(self) -> bool {
        match self {
            Self::Off | Self::FloorDefer => true,
            Self::DrawRamp { half_secs } | Self::Both { half_secs } => {
                half_secs == 1 || half_secs == 2
            }
        }
    }

    /// The lead-in latch (A) is part of the policy.
    pub const fn defers(self) -> bool {
        matches!(self, Self::FloorDefer | Self::Both { .. })
    }

    /// The ramp length in half seconds, (B) and (A+B).
    pub const fn ramp(self) -> Option<u8> {
        match self {
            Self::DrawRamp { half_secs } | Self::Both { half_secs } => Some(half_secs),
            _ => None,
        }
    }
}

/// `N = ⌈half_secs·f_s / (2·spf)⌉` ramp frames (10 §4.7 (B); 44.1 kHz MPEG-1: 20 / 39).
pub const fn ramp_frames(half_secs: u8, sample_rate: u32, spf: u32) -> u32 {
    (half_secs as u32 * sample_rate).div_ceil(2 * spf)
}

/// One frame's start-policy result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartStep {
    /// Audio frame number `f` (0 = first).
    pub frame: u32,
    /// The lead-in latch was open for this frame (a lead frame, (A)).
    pub lead: bool,
    /// The frame is coded as a zero frame (lead ∧ `q < Q_max`).
    pub defer: bool,
    /// Draw threshold `T_f` in bytes (`Q_max` in the lead-in, `Q*` without a ramp).
    pub threshold: u32,
    /// `B_f`, bits.
    pub budget: u32,
}

/// The policy's state across frames.
#[derive(Debug, Clone)]
pub struct StartState {
    mode: StartReservoir,
    /// `N` (ramp frames), 0 without a ramp.
    n_ramp: u32,
    /// Next audio frame number.
    frame: u32,
    /// Lead-in latch (A): open at the start, closes at the first content frame for good.
    open: bool,
    /// Frame where the latch closed (`f_c`; 0 without the latch).
    f_close: u32,
}

impl StartState {
    /// Fresh state at the stream start (`spf` samples per frame).
    pub fn new(mode: StartReservoir, sample_rate: u32, spf: u32) -> Self {
        Self {
            mode,
            n_ramp: mode
                .ramp()
                .map_or(0, |h| ramp_frames(h, sample_rate, spf).max(1)),
            frame: 0,
            open: mode.defers(),
            f_close: 0,
        }
    }

    /// Anything other than [`StartReservoir::Off`].
    pub fn is_on(&self) -> bool {
        self.mode != StartReservoir::Off
    }

    /// The next frame needs the lead-in judgement (latch still open).
    pub fn needs_judgement(&self) -> bool {
        self.open
    }

    /// Decide frame `f`'s budget. `content`: whether some L/R unit of the frame has content
    /// (read only while the latch is open). `q`, `slots`, `max_begin` in bytes;
    /// `outer_bits` is the outer layer's `B_f` for the frame (`Draw`: `8·(S + max(q − Q*,
    /// short draw))`).
    pub fn step(
        &mut self,
        content: bool,
        q: u32,
        slots: u32,
        max_begin: u32,
        outer_bits: u32,
    ) -> StartStep {
        let f = self.frame;
        self.frame += 1;
        if self.open && content {
            self.open = false;
            self.f_close = f;
        }
        if self.open {
            // (A) lead frame: no draw (T = Q_max); zero frame while the reservoir has room.
            let defer = q < max_begin;
            return StartStep {
                frame: f,
                lead: true,
                defer,
                threshold: max_begin,
                budget: if defer { 0 } else { 8 * slots },
            };
        }
        let q_star = max_begin * 4 / 5;
        match self.mode.ramp() {
            Some(_) => {
                // (B): T_f = ⌊Q*·min(f − f_c, N)/N⌋; B_f = 8·(S + max(0, q − T_f)). The
                // outer budget's SHORT floor (a2) stays (`max` — T_f ≤ Q*).
                let k = (f - self.f_close).min(self.n_ramp);
                let t = q_star * k / self.n_ramp;
                StartStep {
                    frame: f,
                    lead: false,
                    defer: false,
                    threshold: t,
                    budget: outer_bits.max(8 * (slots + q.saturating_sub(t))),
                }
            }
            None => StartStep {
                frame: f,
                lead: false,
                defer: false,
                threshold: q_star,
                budget: outer_bits,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ramp_lengths() {
        assert_eq!(ramp_frames(1, 44_100, 1152), 20);
        assert_eq!(ramp_frames(2, 44_100, 1152), 39);
        assert_eq!(ramp_frames(2, 48_000, 1152), 42);
        assert_eq!(ramp_frames(2, 24_000, 576), 42);
    }

    #[test]
    fn validity() {
        assert!(StartReservoir::Off.is_valid());
        assert!(StartReservoir::FloorDefer.is_valid());
        for h in 0..=4u8 {
            let ok = h == 1 || h == 2;
            assert_eq!(StartReservoir::DrawRamp { half_secs: h }.is_valid(), ok);
            assert_eq!(StartReservoir::Both { half_secs: h }.is_valid(), ok);
        }
    }
}
