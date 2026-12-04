//! Task E-63 (design 12 §3.2.4.1 (c), C65 loop 3/3): the ABR rate-flow counterfactual —
//! a per-frame trace of the stream coder and an ABR step tape. `experiments` only; the trace
//! records and does not change the bytes, the tape replaces the controller's steps.
//!
//! The ABR "frame budget" here is the controller's step (design 17 §10.7): a λ₀ CBR frame at
//! a fixed bitrate index, or a VBR frame at the noise target `L_f` (with `L_min`). The bits
//! a VBR frame spends follow from `L_f`; the controller reacts to them through its integral.
//! Freezing the steps to another run's sequence therefore switches that reaction off.

use alloc::vec::Vec;

use crate::abr::AbrStep;

/// One coded audio frame of the E-63 trace ([`crate::Encoder::set_e63_trace`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct E63Frame {
    /// The frame codes M/S (`mode_extension` bit 1).
    pub ms: bool,
    /// A CBR-coded frame at this bitrate index (CBR stream, ABR λ₀ frame).
    pub cbr: Option<u8>,
    /// An ABR VBR frame's `(L_f, L_min)`.
    pub l: Option<(i32, i32)>,
    /// The coder's bit budget `B_f` of the frame.
    pub budget: u32,
    /// Main data bits the frame wrote.
    pub used_bits: u32,
    /// Reservoir bytes the frame could draw (`main_data_begin`).
    pub resv: u16,
    /// Frame bytes.
    pub len: u16,
    /// Bitrate index of the frame.
    pub index: u8,
    /// Sum of the frame's `global_gain` over granules × channels.
    pub gg_sum: u16,
    /// Granules × channels in [`Self::gg_sum`].
    pub gg_n: u8,
    /// The step came from the tape ([`crate::Encoder::set_abr_tape`]).
    pub taped: bool,
}

impl E63Frame {
    /// The ABR step this frame was coded with (`None` for a VBR/CBR stream's frame that had
    /// none).
    pub(crate) fn step(&self) -> Option<AbrStep> {
        match (self.cbr, self.l) {
            (_, Some((l, l_min))) => Some(AbrStep::Vbr { l, l_min }),
            (Some(i), None) => Some(AbrStep::Cbr(i)),
            (None, None) => None,
        }
    }
}

/// ABR step tape (E-63 ⓐ/ⓑ): another run's per-frame steps, used for every frame (ⓐ) or
/// only for the marked frames (ⓑ). Frames past the tape take the controller's own step.
#[derive(Debug, Clone)]
pub(crate) struct AbrTape {
    steps: Vec<Option<AbrStep>>,
    marked: Option<Vec<bool>>,
}

impl AbrTape {
    pub(crate) fn new(frames: &[E63Frame], marked: Option<Vec<bool>>) -> Self {
        Self {
            steps: frames.iter().map(E63Frame::step).collect(),
            marked,
        }
    }

    /// The step of audio frame `frame` (0-based) over the controller's own `own`, and
    /// whether it came from the tape.
    pub(crate) fn step(&self, frame: u64, own: Option<AbrStep>) -> (Option<AbrStep>, bool) {
        let Ok(i) = usize::try_from(frame) else {
            return (own, false);
        };
        let use_it = self
            .marked
            .as_ref()
            .is_none_or(|m| m.get(i).copied().unwrap_or(false));
        match self.steps.get(i).copied().flatten() {
            Some(s) if use_it && own.is_some() => (Some(s), true),
            _ => (own, false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vbr(l: i32) -> E63Frame {
        E63Frame {
            l: Some((l, l - 6144)),
            ..E63Frame::default()
        }
    }

    #[test]
    fn tape_all_and_marked() {
        let rec = [
            E63Frame {
                cbr: Some(9),
                ..E63Frame::default()
            },
            vbr(-100),
            vbr(-200),
        ];
        let own = Some(AbrStep::Vbr { l: 7, l_min: 1 });
        let all = AbrTape::new(&rec, None);
        assert_eq!(all.step(0, own), (Some(AbrStep::Cbr(9)), true));
        assert_eq!(
            all.step(2, own),
            (
                Some(AbrStep::Vbr {
                    l: -200,
                    l_min: -6344
                }),
                true
            )
        );
        // Past the tape, and a stream without ABR: the own step.
        assert_eq!(all.step(3, own), (own, false));
        assert_eq!(all.step(1, None), (None, false));
        let marked = AbrTape::new(&rec, Some(alloc::vec![false, true]));
        assert_eq!(marked.step(0, own), (own, false));
        assert!(marked.step(1, own).1);
        assert_eq!(marked.step(2, own), (own, false));
    }
}
