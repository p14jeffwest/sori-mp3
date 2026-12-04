//! The user façade (task E-71, API.md §2 / §5.1 E-a, D-0390): [`Settings`] + [`Quality`] in,
//! MP3 bytes out. A thin mapping onto [`EncoderConfig`] — every façade call gives the bytes of
//! the [`EncoderConfig`] of the same meaning (API.md §2.1; tests `e71_*`), so nothing below
//! changes what the encoder writes.

use alloc::vec::Vec;

use crate::{
    encode_to_vec, EncodeError, Encoder, EncoderConfig, InfoTagMode, RateMode, RateSelect,
};

/// What the user wants: a quality / size choice (D-0390 Q1 B). The three presets are the
/// Gopang screen's choices; the rest are the advanced settings.
///
/// | Choice | Setting | ≈ size of 3 min 30 s |
/// |---|---|---|
/// | [`Quality::HighQuality`] | VBR V1, two passes in [`encode`] | 5.0 MB |
/// | [`Quality::Standard`] | ABR 160 kbit/s | 4.2 MB |
/// | [`Quality::Small`] | ABR 128 kbit/s | 3.4 MB |
/// | [`Quality::COMPATIBLE`] | CBR 192 kbit/s (every player, fixed size) | 5.0 MB |
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Quality {
    /// High quality: VBR V1 (≈ 192 kbit/s on average). [`encode`] codes it in two passes
    /// (the first a light count over half the item); the streaming [`Encoder`] in one pass.
    HighQuality,
    /// Standard: ABR 160 kbit/s (since 0.2.0, D-0417; VBR V2 before) — at the same size as
    /// LAME's V2 it scores level with it, where our V2 did not (T-174).
    Standard,
    /// Small: ABR 128 kbit/s.
    Small,
    /// Constant bitrate, kbit/s — a value of the MPEG bitrate table of the stream rate.
    Cbr(u16),
    /// Average bitrate, kbit/s.
    Abr(u16),
    /// Variable bitrate quality 0 (best, largest) ..= 9 (smallest).
    ///
    /// Since 0.3.0, `Vbr(4)` steers each item's size by its own running rate and keeps the
    /// high bands of sparse items (T-177: at the size of LAME `-V 4` it scores level with it,
    /// and the spread of sizes between items is smaller). That keep is decided on the whole
    /// input by [`encode`] and [`encode_source`], on its first 10 s by the streaming
    /// [`Encoder`] (which holds those 10 s back before its first frame).
    Vbr(u8),
}

impl Quality {
    /// "Compatible" (D-0390 Q1): CBR 192 kbit/s — for players that do not handle VBR. The
    /// same size as [`Quality::HighQuality`] at lower quality; an advanced option.
    pub const COMPATIBLE: Self = Self::Cbr(192);

    /// The rate control of this choice.
    const fn mode(self) -> RateMode {
        match self {
            Self::HighQuality => RateMode::Vbr { quality: 1 },
            Self::Standard => RateMode::Abr { kbps: 160 },
            Self::Small => RateMode::Abr { kbps: 128 },
            Self::Cbr(kbps) => RateMode::Cbr { kbps },
            Self::Abr(kbps) => RateMode::Abr { kbps },
            Self::Vbr(quality) => RateMode::Vbr { quality },
        }
    }
}

/// The MP3 stream's sample rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum OutputRate {
    /// The encoder's choice (default). Input at 32 / 44.1 / 48 kHz: that rate, except where
    /// a lower rate measured better (e.g. low stereo bitrates at half the rate).
    ///
    /// **Input at any other rate is resampled to the nearest MPEG-1 rate family** (task E-72,
    /// D-0394 ④): rates of the 11.025 kHz family (11.025, 22.05, 88.2, 176.4 kHz, …) are
    /// coded as their 44.1 kHz version would be, every other rate (8, 16, 24, 64, 96, 192 kHz,
    /// …) as its 48 kHz version — the stream rate `Auto` picks for 44.1 / 48 kHz input of the
    /// same channels and quality, reached with [`OutputRate::Fixed`]. So a 96 kHz file codes
    /// like the same music at 48 kHz, and a 22.05 kHz file gets the MPEG-1 VBR and 192 kbit/s
    /// settings instead of an MPEG-2 stream ([`OutputRate::Keep`] keeps 16 / 22.05 / 24 kHz).
    /// Rates the resampler cannot take (below 4 kHz, above 384 kHz, or more than 12 × the
    /// stream rate) are refused with [`EncodeError::InvalidSampleRate`]
    /// ([`ErrorKind::InvalidInput`]).
    ///
    /// Without the `resample` feature, 16 / 22.05 / 24 kHz input is coded at its own rate
    /// (MPEG-2) and every other rate outside 32 / 44.1 / 48 kHz is refused with
    /// [`EncodeError::InvalidSampleRate`] ([`ErrorKind::InvalidInput`]).
    #[default]
    Auto,
    /// Keep the input rate (it must be an MP3 rate: 32 / 44.1 / 48 kHz, or 16 / 22.05 /
    /// 24 kHz).
    Keep,
    /// Resample to this MP3 rate (32 000, 44 100, 48 000, 16 000, 22 050 or 24 000 Hz) from
    /// any input rate of 4–384 kHz with a ratio up to 12 (feature `resample`, on by default).
    Fixed(u32),
}

/// Encoder settings: the input format and what the user wants. Build with [`Settings::new`].
///
/// ```
/// use sori_mp3_enc::{encode, Quality, Settings};
///
/// // One second of a 440 Hz tone, stereo, 44.1 kHz, interleaved f32 in [-1, 1].
/// let pcm: Vec<f32> = (0..44_100)
///     .flat_map(|i| {
///         let x = 0.5 * (core::f32::consts::TAU * 440.0 * i as f32 / 44_100.0).sin();
///         [x, x]
///     })
///     .collect();
/// let mp3 = encode(&Settings::new(44_100, 2, Quality::Standard), &pcm)?;
/// assert_eq!(&mp3[..2], &[0xFF, 0xFB]); // an MPEG-1 Layer III frame (the gapless tag)
/// # Ok::<(), sori_mp3_enc::EncodeError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Settings {
    /// Input PCM sample rate, Hz.
    pub sample_rate: u32,
    /// Input channels: 1 or 2.
    pub channels: u8,
    /// Quality / size.
    pub quality: Quality,
    /// Stream sample rate (default [`OutputRate::Auto`]).
    pub output_rate: OutputRate,
    /// Info/LAME tag with the gapless delay and padding (default `true`). [`encode`] writes
    /// the complete tag; the streaming [`Encoder::from_settings`] writes none (D-0390 Q4),
    /// [`Encoder::from_settings_with_tag`] a placeholder to overwrite (task E-77).
    pub gapless_tag: bool,
}

impl Settings {
    /// Settings for `channels` of PCM at `sample_rate` Hz coded at `quality`, with
    /// [`OutputRate::Auto`] and the gapless tag.
    #[must_use]
    pub const fn new(sample_rate: u32, channels: u8, quality: Quality) -> Self {
        Self {
            sample_rate,
            channels,
            quality,
            output_rate: OutputRate::Auto,
            gapless_tag: true,
        }
    }

    /// These settings with [`Settings::output_rate`] = `rate`.
    #[must_use]
    pub const fn with_output_rate(mut self, rate: OutputRate) -> Self {
        self.output_rate = rate;
        self
    }

    /// These settings with [`Settings::gapless_tag`] = `on`.
    #[must_use]
    pub const fn with_gapless_tag(mut self, on: bool) -> Self {
        self.gapless_tag = on;
        self
    }

    /// The MP3 stream's sample rate these settings code at (the [`OutputRate`] outcome).
    ///
    /// # Errors
    /// What [`encode`] would refuse these settings with.
    pub fn stream_sample_rate(&self) -> Result<u32, EncodeError> {
        // `limits` validates the whole configuration (a 2 kHz input is refused here, as by
        // `encode`), then reports the stream rate.
        Encoder::limits(&self.config()?).map(|l| l.stream_sample_rate)
    }

    /// The [`EncoderConfig`] of the same meaning (API.md §2.1, §9): `EncoderConfig::cbr` with
    /// the mode, stream rate and tag replaced — everything else at its default.
    ///
    /// # Errors
    /// [`EncodeError::InvalidSampleRate`] for an [`OutputRate::Auto`] input rate the build
    /// cannot take (see there); every other check is the encoder's own.
    pub(crate) fn config(&self) -> Result<EncoderConfig, EncodeError> {
        let mut cfg = EncoderConfig::cbr(self.sample_rate, self.channels, 128);
        cfg.mode = self.quality.mode();
        if !self.gapless_tag {
            cfg.info_tag = InfoTagMode::None;
        }
        cfg.output_rate = match self.output_rate {
            OutputRate::Auto => auto_rate(&cfg)?,
            OutputRate::Keep => RateSelect::Input,
            OutputRate::Fixed(hz) => RateSelect::Fixed(hz),
        };
        Ok(cfg)
    }
}

/// [`OutputRate::Auto`] (task E-72, D-0394 ④): `RateSelect::Auto` for 32 / 44.1 / 48 kHz
/// input — the bytes of E-71 —, otherwise the Gopang example policy of task E-69
/// (`examples/gopang_encode.rs` `stream_rate_for`): the stream rate `RateSelect::Auto` picks
/// for the same configuration at the family's MPEG-1 rate (44.1 kHz for multiples of
/// 11 025 Hz, else 48 kHz), as `RateSelect::Fixed`. `cfg.output_rate` is the default `Auto`.
fn auto_rate(cfg: &EncoderConfig) -> Result<RateSelect, EncodeError> {
    let input = cfg.sample_rate;
    if matches!(input, 32_000 | 44_100 | 48_000) {
        return Ok(RateSelect::Auto);
    }
    if !cfg!(feature = "resample") {
        // No resampler: the MPEG-2 rates code at their own rate as before E-72; the rest is
        // the input's fault (not `Unsupported(Resample)`, which reads as a build problem).
        return if matches!(input, 16_000 | 22_050 | 24_000) {
            Ok(RateSelect::Auto)
        } else {
            Err(EncodeError::InvalidSampleRate(input))
        };
    }
    let family = if input % 11_025 == 0 { 44_100 } else { 48_000 };
    let at_family = EncoderConfig {
        sample_rate: family,
        ..*cfg
    };
    // The resampler's range (4–384 kHz, ratio ≤ 12) is checked by the encoder against this
    // stream rate: an input it cannot take is `InvalidSampleRate(input)`.
    let hz = at_family.stream_sample_rate().unwrap_or(family);
    Ok(RateSelect::Fixed(hz))
}

/// Who can fix an [`EncodeError`] (task E-71; the Gopang `conv_core` split).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// The input: its sample rate or channel count.
    InvalidInput,
    /// The chosen settings: bitrate, VBR quality, a combination the encoder does not take.
    InvalidOption,
    /// Not the user's: a call-order mistake of the caller or a build without a needed
    /// feature.
    Internal,
}

impl EncodeError {
    /// Who can fix this error: [`ErrorKind::InvalidInput`] (sample rate, channels),
    /// [`ErrorKind::InvalidOption`] (bitrate, quality, an unsupported combination) or
    /// [`ErrorKind::Internal`] (push after flush, a broken sample-count promise, a build
    /// without `resample`). Encoding itself never fails — NaN and ±∞ are coded as 0.
    #[must_use]
    pub const fn kind(&self) -> ErrorKind {
        match self {
            Self::InvalidSampleRate(_) | Self::InvalidChannels(_) => ErrorKind::InvalidInput,
            Self::PushAfterFlush
            | Self::SampleCountMismatch { .. }
            | Self::Unsupported(crate::Feature::Resample) => ErrorKind::Internal,
            Self::InvalidBitrate { .. } | Self::InvalidQuality(_) | Self::Unsupported(_) => {
                ErrorKind::InvalidOption
            }
        }
    }
}

/// Encode interleaved `f32` PCM (`[-1, 1]`; values outside are not clipped, NaN and ±∞ are
/// coded as 0) to a complete MP3: the gapless tag first (unless
/// [`Settings::gapless_tag`] is off), then the audio frames. [`Quality::HighQuality`] is
/// coded in two passes. Deterministic: the same input gives the same bytes.
///
/// # Errors
/// [`EncodeError`] for settings the encoder does not take ([`EncodeError::kind`] says whose).
pub fn encode(settings: &Settings, pcm: &[f32]) -> Result<Vec<u8>, EncodeError> {
    encode_to_vec(settings.config()?, pcm)
}

/// [`encode`] of 16-bit PCM: exactly [`encode`] of `x / 32768`.
///
/// # Errors
/// As [`encode`].
pub fn encode_i16(settings: &Settings, pcm: &[i16]) -> Result<Vec<u8>, EncodeError> {
    let pcm: Vec<f32> = pcm.iter().map(|&v| f32::from(v) / 32768.0).collect();
    encode(settings, &pcm)
}

/// [`encode`] that reports its progress to `progress` as a fraction in `0..=1`: `0` first,
/// then after each piece of input (a few thousand samples), `1` last; never decreasing. For
/// [`Quality::HighQuality`] the fraction spans both passes. The output is the bytes of
/// [`encode`] — the callback only watches.
///
/// # Errors
/// As [`encode`] (before the first call of `progress` but `0`).
pub fn encode_with_progress(
    settings: &Settings,
    pcm: &[f32],
    progress: &mut dyn FnMut(f32),
) -> Result<Vec<u8>, EncodeError> {
    crate::stream::encode_to_vec_m(
        settings.config()?,
        pcm,
        &mut crate::stream::Meter::new(progress),
    )
}

impl Encoder {
    /// The streaming encoder for `settings`: [`Encoder::push`] (or [`Encoder::push_i16`])
    /// PCM in pieces of any length, take the frames with [`Encoder::drain_into`], end with
    /// [`Encoder::finish`].
    ///
    /// Streaming codes **one pass** and keeps no input, so [`Quality::HighQuality`] here is
    /// the one-pass V1 — not the bytes of [`encode`] (the other choices are byte-identical
    /// to it apart from the tag, except `Quality::Vbr(4)` on input over 10 s: it decides
    /// its high-band keep on the first 10 s, holding them back — at most
    /// `10 × rate × channels` `f32` — and may then differ from [`encode`]). It writes **no gapless tag** (D-0390 Q4): use [`encode`]
    /// when the whole input is at hand, [`encode_source`] when it can be read twice, or
    /// [`Encoder::from_settings_with_tag`] for the tag on a stream.
    ///
    /// # Errors
    /// As [`encode`].
    pub fn from_settings(settings: &Settings) -> Result<Self, EncodeError> {
        Self::new(settings.config()?)
    }

    /// End the stream: [`Encoder::flush`], then [`Encoder::drain_into`] `out`. Returns the
    /// bytes appended.
    ///
    /// # Errors
    /// As [`Encoder::flush`].
    pub fn finish(&mut self, out: &mut Vec<u8>) -> Result<usize, EncodeError> {
        self.flush()?;
        Ok(self.drain_into(out))
    }
}

/// What the end of a stream hands back (task E-77, D-0408): the bytes written and the
/// complete gapless tag frame.
///
/// When `tag` is `Some`, **overwrite the first `tag.len()` bytes of the output with it** —
/// the stream started with a same-length placeholder frame. The caller needs to know
/// nothing else about the tag (no encoder delay or padding). `None`: no tag was asked for
/// (or the stream is too large for the tag's 32-bit byte field — the placeholder then stays;
/// our decoder skips it).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Finished {
    /// Bytes written by the call that returned this (see there).
    pub written: u64,
    /// The tag frame to write at byte 0 of the output, if any.
    pub tag: Option<Vec<u8>>,
}

impl Encoder {
    /// [`Encoder::from_settings`] that also writes the gapless tag when
    /// [`Settings::gapless_tag`] is on (task E-77, D-0408 ①): the first output is a
    /// placeholder tag frame and [`Encoder::finish_with_tag`] returns the complete frame to
    /// overwrite it with. With the tag written back, the output is the bytes of [`encode`]
    /// for every one-pass setting — all but [`Quality::HighQuality`], which streams its
    /// one-pass V1 (for its two passes with a complete tag on input too large to hold, see
    /// [`encode_source`]), and `Quality::Vbr(4)` over 10 s (see [`Encoder::from_settings`]). With `gapless_tag` off this is [`Encoder::from_settings`].
    ///
    /// # Errors
    /// As [`encode`].
    pub fn from_settings_with_tag(settings: &Settings) -> Result<Self, EncodeError> {
        let mut cfg = settings.config()?;
        if settings.gapless_tag {
            cfg.info_tag = InfoTagMode::Placeholder;
        }
        Self::new(cfg)
    }

    /// [`Encoder::finish`] that also returns the complete tag frame (task E-77):
    /// [`Finished::written`] = the bytes appended to `out` by this call,
    /// [`Finished::tag`] = the frame to overwrite the stream's first bytes with (`Some` for
    /// an encoder from [`Encoder::from_settings_with_tag`] with the tag on).
    ///
    /// # Errors
    /// As [`Encoder::flush`].
    pub fn finish_with_tag(&mut self, out: &mut Vec<u8>) -> Result<Finished, EncodeError> {
        let n = self.finish(out)?;
        Ok(Finished {
            written: n as u64,
            tag: self.info_frame().map(<[u8]>::to_vec),
        })
    }
}

mod sealed {
    pub trait Sealed {}
    impl Sealed for f32 {}
    impl Sealed for i16 {}
}

/// A PCM sample type a [`PcmReader`] can deliver: `f32` (`[-1, 1]`, as [`encode`]) or `i16`
/// (as [`encode_i16`]: `x / 32768`). Sealed.
pub trait PcmSample: sealed::Sealed + Copy + Default {
    /// The value the encoder codes.
    fn to_f32(self) -> f32;
}

impl PcmSample for f32 {
    fn to_f32(self) -> f32 {
        self
    }
}

impl PcmSample for i16 {
    fn to_f32(self) -> f32 {
        f32::from(self) / 32768.0
    }
}

/// Interleaved PCM the encoder may read more than once, at any position (task E-77,
/// D-0408 ②) — a file read by ranges (`File.slice` in a browser, `seek` + `read`
/// natively), a decoder that can restart, or a slice ([`PcmSlice`]). [`encode_source`]
/// reads it front to back for the output, and [`Quality::HighQuality`] reads parts of it
/// (or, for an item under 12 s, all of it) once more before that; `Quality::Vbr(4)` reads
/// all of it once more before that for its statistics (since 0.3.0).
pub trait PcmReader {
    /// `f32` or `i16`.
    type Sample: PcmSample;
    /// The reader's own failure, handed back in [`SourceError::Read`].
    type Error;

    /// Length in frames (samples per channel).
    fn frames(&self) -> u64;

    /// Fill `out` with the interleaved samples of the frames starting at frame `at`:
    /// `out.len()` is a whole number of frames and `at + out.len() / channels` never passes
    /// [`PcmReader::frames`]. The whole of `out` must be filled (a short read is an error
    /// of the reader's own).
    ///
    /// # Errors
    /// Whatever the reader cannot read; encoding stops and returns it.
    fn read(&mut self, at: u64, out: &mut [Self::Sample]) -> Result<(), Self::Error>;
}

/// A [`PcmReader`] over interleaved PCM in memory (`f32` or `i16`): for tests and for
/// callers that hold the input but want [`encode_source_to`]'s output in pieces.
#[derive(Debug, Clone, Copy)]
pub struct PcmSlice<'a, S> {
    pcm: &'a [S],
    channels: usize,
}

impl<'a, S: PcmSample> PcmSlice<'a, S> {
    /// `pcm` of `channels` interleaved channels (a trailing partial frame is not read).
    #[must_use]
    pub fn new(pcm: &'a [S], channels: u8) -> Self {
        Self {
            pcm,
            channels: usize::from(channels.max(1)),
        }
    }
}

impl<S: PcmSample> PcmReader for PcmSlice<'_, S> {
    type Sample = S;
    type Error = core::convert::Infallible;

    fn frames(&self) -> u64 {
        (self.pcm.len() / self.channels) as u64
    }

    fn read(&mut self, at: u64, out: &mut [S]) -> Result<(), Self::Error> {
        #[allow(clippy::cast_possible_truncation)]
        let i = at as usize * self.channels;
        out.copy_from_slice(&self.pcm[i..i + out.len()]);
        Ok(())
    }
}

/// Why [`encode_source`] / [`encode_source_to`] stopped (task E-77).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SourceError<E> {
    /// The settings (as [`encode`]).
    Encode(EncodeError),
    /// The reader failed: its own error.
    Read(E),
    /// More input values (frames × channels) than this target's address space holds.
    TooLong,
}

impl<E> SourceError<E> {
    /// Who can fix it: an [`SourceError::Encode`] as [`EncodeError::kind`];
    /// [`SourceError::Read`] is [`ErrorKind::Internal`] (the encoder cannot tell a broken
    /// file from a failing reader — the caller who holds the error can);
    /// [`SourceError::TooLong`] is [`ErrorKind::InvalidInput`].
    #[must_use]
    pub const fn kind(&self) -> ErrorKind {
        match self {
            Self::Encode(e) => e.kind(),
            Self::Read(_) => ErrorKind::Internal,
            Self::TooLong => ErrorKind::InvalidInput,
        }
    }
}

impl<E: core::fmt::Display> core::fmt::Display for SourceError<E> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Encode(e) => e.fmt(f),
            Self::Read(e) => write!(f, "reading the input failed: {e}"),
            Self::TooLong => f.write_str("input too long for this target"),
        }
    }
}

#[cfg(feature = "std")]
impl<E: core::fmt::Debug + core::fmt::Display> std::error::Error for SourceError<E> {}

/// [`encode_with_progress`] of an input read through `reader` instead of held in memory
/// (task E-77, D-0408 ②): the same bytes as [`encode_with_progress`] of the same samples,
/// including [`Quality::HighQuality`]'s two passes and the complete gapless tag. Holds the
/// encoder, a few thousand input samples and the output (see [`encode_source_to`] for the
/// output in pieces). An `i16` reader is converted piece by piece — no `f32` copy of the
/// input.
///
/// # Errors
/// [`SourceError::Encode`] as [`encode`] (before any read), [`SourceError::Read`] when the
/// reader fails, [`SourceError::TooLong`].
pub fn encode_source<R: PcmReader>(
    settings: &Settings,
    reader: &mut R,
    progress: &mut dyn FnMut(f32),
) -> Result<Vec<u8>, SourceError<R::Error>> {
    let mut out = Vec::new();
    let fin = encode_source_to(settings, reader, progress, &mut |b| {
        out.extend_from_slice(b);
    })?;
    if let Some(tag) = fin.tag {
        if let Some(head) = out.get_mut(..tag.len()) {
            head.copy_from_slice(&tag);
        }
    }
    Ok(out)
}

/// [`encode_source`] with the output handed to `sink` in pieces as it is made, so neither
/// input nor output is held (task E-77). The pieces concatenated, with the returned
/// [`Finished::tag`] written over their first bytes, are the bytes of [`encode_source`];
/// [`Finished::written`] = their total length.
///
/// # Errors
/// As [`encode_source`]; `sink` may already have received pieces.
pub fn encode_source_to<R: PcmReader>(
    settings: &Settings,
    reader: &mut R,
    progress: &mut dyn FnMut(f32),
    sink: &mut dyn FnMut(&[u8]),
) -> Result<Finished, SourceError<R::Error>> {
    use crate::stream::SrcFail;
    let cfg = settings.config().map_err(SourceError::Encode)?;
    let frames = reader.frames();
    let mut raw: Vec<R::Sample> = Vec::new();
    let mut err = None;
    let mut fill = |at: u64, out: &mut [f32]| -> bool {
        raw.clear();
        raw.resize(out.len(), R::Sample::default());
        match reader.read(at, &mut raw) {
            Ok(()) => {
                for (o, &r) in out.iter_mut().zip(raw.iter()) {
                    *o = r.to_f32();
                }
                true
            }
            Err(e) => {
                err = Some(e);
                false
            }
        }
    };
    let r = crate::stream::encode_source_m(
        cfg,
        frames,
        &mut fill,
        &mut crate::stream::Meter::new(progress),
        sink,
    );
    match r {
        Ok((written, tag)) => Ok(Finished { written, tag }),
        Err(SrcFail::Encode(e)) => Err(SourceError::Encode(e)),
        Err(SrcFail::TooLong) => Err(SourceError::TooLong),
        // `fill` returns `false` only after storing the reader's error.
        Err(SrcFail::Read) => err.map_or(Err(SourceError::TooLong), |e| Err(SourceError::Read(e))),
    }
}
