//! Minimal whole-stream decode path D-01 → D-06 (task D-06): frames → side info →
//! reservoir → scalefactors/Huffman → requantise/stereo → hybrid → synthesis → PCM `f32`,
//! channels interleaved.
//!
//! This is **not** the public streaming API — that is [`crate::stream`] (D-09), and
//! [`decode_stream`] is now a thin wrapper over it. [`FrameDecoder`] stays for the ISO
//! conformance path (D-08: frames in their own channel count). Its policies, provisional
//! before S-07:
//! - A leading Xing/Info/VBRI tag frame produces no audio (its LAME extension is returned).
//! - A frame whose side info is rejected, whose main data is not available (reservoir
//!   `Skipped` / `Err`), or that is otherwise undecodable still produces its samples:
//!   its granules run as all-zero spectra through the hybrid and synthesis stages, so
//!   the overlap and `V` tails fade out and the timeline stays aligned.
//! - The output channel count is that of the first audio frame. A later frame with
//!   another count (a stream violation, design 01 §7) is mapped onto it: mono → both
//!   channels get channel 0; stereo → mono keeps channel 0. Each channel keeps its own
//!   state (design 05 §6).
//! - Corrupt granules (D-0039 ①) decode as `spectrum` gives them; nothing extra here.

use alloc::vec::Vec;

use sori_mp3_core::tables::ISO_BIG_VALUE_TABLES;
use sori_mp3_core::{FrameHeader, LameTag, SideInfo};

use crate::granule::decode_main_data;
use crate::hybrid::{HybridBlock, HybridState, SubbandSamples};
use crate::reservoir::{Assembled, BitReservoir};
use crate::spectrum::decode_granule;
use crate::stream::{decode_all, DecoderOptions, Trim};
use crate::synth::SynthState;

/// Decoder state for the minimal path: reservoir, hybrid overlap and synthesis `V`.
#[derive(Debug, Clone)]
pub struct FrameDecoder {
    reservoir: BitReservoir,
    hybrid: HybridState,
    synth: SynthState,
    channels: Option<u8>,
}

impl Default for FrameDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameDecoder {
    /// Fresh decoder.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            reservoir: BitReservoir::new(),
            hybrid: HybridState::new(),
            synth: SynthState::new(),
            channels: None,
        }
    }

    /// Output channel count (fixed by the first audio frame; `None` before it).
    #[must_use]
    pub const fn channels(&self) -> Option<u8> {
        self.channels
    }

    /// Decode one audio frame (not a tag frame) and append its
    /// `samples_per_frame × channels` interleaved samples to `out`. Returns the number of
    /// samples per channel appended. Never panics.
    pub fn decode_frame(
        &mut self,
        header: &FrameHeader,
        bytes: &[u8],
        out: &mut Vec<f32>,
    ) -> usize {
        self.decode_frame_inner(header, bytes, out).0
    }

    /// [`decode_frame`](Self::decode_frame), also telling whether the frame's main data
    /// was decoded (`false`: side info rejected or main data not available, e.g. a
    /// `main_data_begin` reaching before the first frame — silence was output).
    fn decode_frame_inner(
        &mut self,
        header: &FrameHeader,
        bytes: &[u8],
        out: &mut Vec<f32>,
    ) -> (usize, bool) {
        let fch = header.channels().clamp(1, 2);
        let och = *self.channels.get_or_insert(fch);
        let ngr = usize::from(header.granules().clamp(1, 2));
        let mut decoded = false;
        if let Ok(si) = SideInfo::parse_frame(header, bytes) {
            if let Ok(Assembled::Ready(main)) = self.reservoir.push(header, bytes, &si) {
                let md = decode_main_data(header, &si, &main, &ISO_BIG_VALUE_TABLES);
                decoded = true;
                for gr in 0..ngr {
                    let mut spec = decode_granule(header, &si, &md, gr);
                    let sb = self.hybrid.granule_spectrum(&si, gr, &mut spec);
                    let nch = usize::from(spec.channels.clamp(1, 2));
                    self.synth_granule(&sb[..nch], och, out);
                }
            }
        } else {
            let _ = self.reservoir.push_slots_only(header, bytes);
        }
        if !decoded {
            for _ in 0..ngr {
                let mut sb = [[[0.0f32; 18]; 32]; 2];
                for (ch, s) in sb.iter_mut().enumerate().take(usize::from(fch)) {
                    let mut xr = [0.0f32; 576];
                    *s = self.hybrid.granule(ch, &mut xr, HybridBlock::Long(0));
                }
                self.synth_granule(&sb[..usize::from(fch)], och, out);
            }
        }
        (576 * ngr, decoded)
    }

    /// Like [`decode_frame`](Self::decode_frame) but appends the frame in **its own**
    /// channel count instead of mapping it onto the first frame's (task D-08: the ISO
    /// 11172-4 reference outputs, e.g. `he_mode`, switch between mono and stereo with the
    /// stream). Each channel keeps its own state as in `decode_frame`. Returns
    /// `(samples per channel, channels appended, main data decoded)`; the last is `false`
    /// when the frame was output as silence (side info rejected or main data not
    /// available).
    pub fn decode_frame_native(
        &mut self,
        header: &FrameHeader,
        bytes: &[u8],
        out: &mut Vec<f32>,
    ) -> (usize, u8, bool) {
        let fch = header.channels().clamp(1, 2);
        let kept = self.channels.replace(fch);
        let (n, decoded) = self.decode_frame_inner(header, bytes, out);
        self.channels = kept.or(Some(fch));
        (n, fch, decoded)
    }

    /// Synthesise one granule of `sb.len()` channels and append it interleaved with `och`
    /// output channels.
    fn synth_granule(&mut self, sb: &[SubbandSamples], och: u8, out: &mut Vec<f32>) {
        let mut pcm = [[0.0f32; 576]; 2];
        for (ch, (p, s)) in pcm.iter_mut().zip(sb.iter()).enumerate() {
            *p = self.synth.granule(ch, s);
        }
        if sb.len() == 1 {
            pcm[1] = pcm[0];
        }
        if och == 1 {
            out.extend_from_slice(&pcm[0]);
        } else {
            out.reserve(2 * 576);
            for (&l, &r) in pcm[0].iter().zip(pcm[1].iter()) {
                out.push(l);
                out.push(r);
            }
        }
    }
}

/// Result of [`decode_stream`].
#[derive(Debug, Clone, Default)]
pub struct DecodedStream {
    /// Interleaved PCM of every audio frame, nothing trimmed.
    pub pcm: Vec<f32>,
    /// Output channels (0 if there was no audio frame).
    pub channels: u8,
    /// Sample rate of the first audio frame (0 if none).
    pub sample_rate: u32,
    /// Audio frames decoded (tag frames not counted).
    pub frames: usize,
    /// LAME extension of a leading Xing/Info tag frame, if any (gapless values).
    pub lame: Option<LameTag>,
}

/// Decode a whole in-memory stream, untrimmed. Since D-09 a thin wrapper over the public
/// stream API ([`crate::stream::decode_all`] with [`Trim::Raw`]), whose policies (design 07,
/// D-0050) replace the provisional ones above for this function. Never panics.
#[must_use]
pub fn decode_stream(data: &[u8]) -> DecodedStream {
    let d = decode_all(
        data,
        DecoderOptions {
            trim: Trim::Raw,
            output_channels: None,
        },
    );
    DecodedStream {
        pcm: d.pcm,
        channels: d.format.map_or(0, |f| f.channels),
        sample_rate: d.format.map_or(0, |f| f.sample_rate),
        frames: usize::try_from(d.audio_frames).unwrap_or(usize::MAX),
        lame: d.tag.and_then(|t| t.lame),
    }
}

#[cfg(test)]
mod tests;
