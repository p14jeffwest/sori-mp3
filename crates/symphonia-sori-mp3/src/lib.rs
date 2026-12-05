//! MP3 (MPEG-1/2/2.5 Layer III) decoder for [Symphonia](https://docs.rs/symphonia), backed
//! by [`sori-mp3-dec`](https://docs.rs/sori-mp3-dec).
//!
//! Symphonia keeps reading the file — container, ID3 tags, Xing/LAME header, seeking,
//! gapless trim information — and hands each MPEG frame to [`SoriMp3Decoder`], which
//! decodes it with `sori-mp3-dec`. Register it after Symphonia's own codecs and it takes
//! over the MP3 codec type:
//!
//! ```
//! use symphonia_core::codecs::CodecRegistry;
//!
//! let mut codecs = CodecRegistry::new();
//! // symphonia::default::register_enabled_codecs(&mut codecs);   // everything else
//! symphonia_sori_mp3::register(&mut codecs);                     // MP3 → sori
//! // … then `codecs.make(&track.codec_params, &Default::default())` as usual.
//! ```
//!
//! What changes for MP3: the output is that of `sori-mp3-dec` — it passes the ISO/IEC
//! 11172-4 and 13818-4 Layer III conformance streams at full accuracy, and the same input
//! gives the same `f32` bits wherever it runs. Layers I and II are not handled; leave
//! Symphonia's decoder registered for those.
//!
//! Gapless playback works as with Symphonia's decoder: enable `FormatOptions::enable_gapless`
//! and the reader's per-packet trim (encoder delay and padding from the Xing/LAME header)
//! is applied here.

#![forbid(unsafe_code)]

use sori_mp3_dec::decode::FrameDecoder;
use sori_mp3_dec::FrameHeader;
use symphonia_core::audio::{
    AsAudioBufferRef, AudioBuffer, AudioBufferRef, Channels, Signal, SignalSpec,
};
use symphonia_core::codecs::{
    CodecDescriptor, CodecParameters, CodecRegistry, Decoder, DecoderOptions, FinalizeResult,
    CODEC_TYPE_MP3,
};
use symphonia_core::errors::{decode_error, unsupported_error, Result};
use symphonia_core::formats::Packet;
use symphonia_core::support_codec;

/// Samples per channel of the largest Layer III frame (MPEG-1).
const MAX_FRAME_SAMPLES: u64 = 1152;

/// Register [`SoriMp3Decoder`] in `registry`. It replaces whatever decoder was registered
/// for MP3 before, so call this after registering Symphonia's own codecs.
pub fn register(registry: &mut CodecRegistry) {
    registry.register_all::<SoriMp3Decoder>();
}

/// A new registry that holds only [`SoriMp3Decoder`].
#[must_use]
pub fn registry() -> CodecRegistry {
    let mut registry = CodecRegistry::new();
    register(&mut registry);
    registry
}

/// Symphonia [`Decoder`] for MPEG Layer III that decodes with `sori-mp3-dec`.
///
/// One packet is one MPEG frame, as Symphonia's MPEG audio reader delivers them. A frame
/// that cannot be decoded (damaged side info, main data that reaches before the start of
/// the stream — the first frames after a seek, for instance) comes out as silence of the
/// frame's length, so the timeline stays aligned; only a packet without a valid Layer III
/// header is an error.
pub struct SoriMp3Decoder {
    params: CodecParameters,
    inner: FrameDecoder,
    buf: AudioBuffer<f32>,
}

impl SoriMp3Decoder {
    /// Decode `packet` into `self.buf`, untrimmed.
    fn decode_frame(&mut self, packet: &Packet) -> Result<()> {
        let bytes = packet.buf();
        let Ok(header) = FrameHeader::parse_bytes(bytes) else {
            return decode_error("mp3: packet does not start with a Layer III frame header");
        };
        let channels = header.channels().clamp(1, 2);
        let spec = signal_spec(header.sample_rate_hz(), channels);
        if *self.buf.spec() != spec {
            // The stream changed its sampling rate or channel count (or the container did
            // not say): the buffer follows the frames.
            self.buf = AudioBuffer::new(MAX_FRAME_SAMPLES, spec);
        }
        self.buf
            .render_reserved(Some(usize::from(header.samples_per_frame())));
        // The filterbank writes straight into Symphonia's planes.
        if channels == 2 {
            let (left, right) = self.buf.chan_pair_mut(0, 1);
            self.inner.decode_frame_planar(&header, bytes, left, right);
        } else {
            self.inner
                .decode_frame_planar(&header, bytes, self.buf.chan_mut(0), &mut []);
        }
        Ok(())
    }
}

/// Mono is front-left, as in Symphonia's own MPEG audio decoder; stereo is left, right.
fn signal_spec(rate: u32, channels: u8) -> SignalSpec {
    let layout = if channels >= 2 {
        Channels::FRONT_LEFT | Channels::FRONT_RIGHT
    } else {
        Channels::FRONT_LEFT
    };
    SignalSpec::new(rate, layout)
}

impl Decoder for SoriMp3Decoder {
    fn try_new(params: &CodecParameters, _options: &DecoderOptions) -> Result<Self> {
        if params.codec != CODEC_TYPE_MP3 {
            return unsupported_error("mp3: only MPEG Layer III is supported");
        }
        // The first frame fixes the real format; until then use what the container says.
        let channels = params.channels.map_or(2, Channels::count);
        let spec = signal_spec(
            params.sample_rate.unwrap_or(44_100),
            u8::try_from(channels).unwrap_or(2),
        );
        Ok(Self {
            params: params.clone(),
            inner: FrameDecoder::new(),
            buf: AudioBuffer::new(MAX_FRAME_SAMPLES, spec),
        })
    }

    fn supported_codecs() -> &'static [CodecDescriptor] {
        &[support_codec!(
            CODEC_TYPE_MP3,
            "mp3",
            "MPEG Audio Layer 3 (sori-mp3-dec)"
        )]
    }

    fn reset(&mut self) {
        // After a seek the bit reservoir, the overlap and the synthesis memory are stale.
        self.inner = FrameDecoder::new();
    }

    fn codec_params(&self) -> &CodecParameters {
        &self.params
    }

    fn decode(&mut self, packet: &Packet) -> Result<AudioBufferRef<'_>> {
        self.buf.clear();
        self.decode_frame(packet)?;
        // Gapless: the reader works out how much of this packet is encoder delay or
        // padding; nothing is trimmed unless it was asked to.
        self.buf.trim(
            usize::try_from(packet.trim_start()).unwrap_or(usize::MAX),
            usize::try_from(packet.trim_end()).unwrap_or(usize::MAX),
        );
        Ok(self.buf.as_audio_buffer_ref())
    }

    fn finalize(&mut self) -> FinalizeResult {
        FinalizeResult::default()
    }

    fn last_decoded(&self) -> AudioBufferRef<'_> {
        self.buf.as_audio_buffer_ref()
    }
}
