//! `sori-mp3-enc` — pure-Rust MP3 (MPEG-1/2 Layer III) encoder. GPL-3.0-only, or a commercial
//! license from the copyright holder (D-0438; `COMMERCIAL.md`). Start with [`encode`] and
//! [`Settings`]; the rest of this note is the history of the internals.
//!
//! Stage E-03a (`tasks/E-03a`, design 10): streaming API ([`Encoder`], [`PullEncoder`],
//! [`encode_to_vec`]), bit reservoir (ISO-style draw without PE) and the Info/LAME tag frame
//! with gapless delay 528 / padding, on top of the E-01 front end (analysis filterbank
//! `C = D/32`, frequency inversion, long-block MDCT, alias butterflies, Huffman coding) and the
//! E-02 rate control (design 09 §5). Stage E-03b: the band mask comes from the
//! psychoacoustic reference model ([`psy`], ISO model 2 as fixed by design 06; long blocks
//! only until E-04); the temporary flat mask stays behind [`Overrides::flat_mask`].
//! Stage E-04 (design 11): block switching — attack detector (`attack`), greedy window
//! state machine behind [`blocks::BlockDecider`], short/start/stop MDCT and short-block
//! quantisation, two granules of look-ahead; **on by default** again since D-0126 (task E-04g,
//! with the (b2) gate at 15 dB — off from D-0090/E-04f until then), off with
//! [`Overrides::block_switching`] `= false`; an injected sequence with
//! [`Overrides::block_sequence`].
//! Stage E-08a (design 14 §2, §4, §6): lowpass upper-limit table cut after the butterflies
//! ([`bandwidth`]), `EncoderConfig::lowpass_hz`, [`Encoder::recommended_sample_rate`]; off
//! with [`Overrides::no_lowpass`].
//! Stage E-06a (design 12 §2–§3, §6): M/S stereo behind [`Overrides::ms_stereo`] — M·S
//! masks `min(M_L, M_R)`, the J1 rule and the hull-floor comparison; default L/R.
//!
//! Stage E-10a (design 16 §2, §4, §5): model flags `temporal_post`, `ath_offset_db`,
//! `ath_shape` and `ns_offset` in [`Overrides`] — all off by default (experiments for X14).
//!
//! Stage E-09c (design 08 §2.3·§3.4): fast analysis filterbank and MDCT ([`xform`]) are the
//! default; the O(N²) reference forms stay behind [`Overrides::transform`].
//!
//! Output is deterministic (D-0012): no randomness, clocks or threads, all arithmetic in a
//! fixed order, and independent of how the input is split into pushes (design 10 §3.2).

#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]
// D-0138 ①: unit tests of experiment branches (and their helpers) need `experiments`.
#![cfg_attr(
    all(test, not(feature = "experiments")),
    allow(dead_code, unused_imports)
)]

extern crate alloc;

use core::fmt;

/// Whether the experiment branches (values of [`Overrides`] no measurement has adopted) are
/// compiled in: feature `experiments`, off by default (D-0138 ①, task E-13a). Without it,
/// [`EncoderConfig`] validation refuses those values with
/// [`EncodeError::Unsupported`]`(`[`Feature::Experiments`]`)`, and every dispatch point
/// reads this constant first, so the optimiser drops the branch bodies from the build.
/// Both builds still type-check every branch (no `cfg` rot).
pub(crate) const EXPERIMENTS: bool = cfg!(feature = "experiments");

mod abr;
mod analysis;
mod attack;
mod encoder;
mod facade;
// E-63: the ABR rate-flow counterfactual's trace and step tape — experiment only.
#[cfg(feature = "experiments")]
mod e63;
mod holefill;
mod huffman;
mod hull;
mod hybrid;
pub mod lab;
// E-07b: the normal outer layer's pieces (design 13 §4–§5); the frame coder's wiring is
// `encoder_normal.rs`.
#[cfg(feature = "experiments")]
mod normal;
// S-76: C67·C68 item size elasticity (design 17 §10.20); task E-83: both builds (VBR V4's
// default C68), C67 still an experiment.
mod elastic;
// E-05j: the ISO Annex C loops (design 09 §6.9) — measurement only, absent without the
// feature (D-0152 ②).
#[cfg(feature = "experiments")]
mod iso_loop;
// E-16: the LSF scalefactor path and lowpass (design 19 §3); E-20: `LsfQuant` (the
// `GainLowRate` 정식 판) in both builds, the lowpass (L3) and `Gain` still experiments.
mod lsf;
// E-17: C24 `overflow_guard` (design 09 §6.12.2) — experiment only.
#[cfg(feature = "experiments")]
mod guard;
// E-05k: the file-start reservoir policy (design 10 §4.7) — experiment only.
mod outer;
mod quant;
// R-62 (D-0527): the analysis-only allocation plan hooks — experiment only.
#[cfg(feature = "experiments")]
pub mod r62;
// R-64 (D-0536): the analysis-only SHORT quantisation arms, mask capture and filterbank.
#[cfg(feature = "experiments")]
pub mod r64;
// R-72 (D-0592): the analysis-only band-step hooks (given steps, given gain, the mid cap).
#[cfg(feature = "experiments")]
pub mod r72;
// R-75 (D-0626): the analysis-only bit-split hooks (final budget, granule extra, M/S share).
#[cfg(feature = "experiments")]
pub mod r75;
mod rate;
// S-123 (D-0594): gain-driven scalefactors — task E-97: ⓑ `once` in both builds (CBR 320's
// default); the module is public only with `experiments` (ⓐ `enum` and R-73 read it).
#[cfg(feature = "experiments")]
pub mod s123;
#[cfg(not(feature = "experiments"))]
#[allow(dead_code)] // ⓐ `enum_fit` and the R-73 helpers are experiment paths
mod s123;
// S-132 (D-0628): the M/S split by the side-energy share — task E-97: both builds.
mod s132;
mod sfrepr;
mod shortmask;
// S-45: design 10 §4.8 SHORT draw by block type + recovery guard (the 128 segment's
// default since E-22; an explicit rule is still an experiment value).
mod shortdraw;
mod smooth;
mod sort;
#[cfg(feature = "experiments")]
mod start;
mod stereo;
mod stream;
mod vbr;
mod window;

#[cfg(test)]
mod e02_tests;
#[cfg(test)]
mod e03_tests;
#[cfg(test)]
mod e03b_tests;
#[cfg(test)]
mod e04_tests;
#[cfg(test)]
mod e04b_tests;
#[cfg(test)]
mod e04c_tests;
#[cfg(test)]
mod e04f_tests;
#[cfg(test)]
mod e04g_tests;
#[cfg(test)]
mod e05a_tests;
#[cfg(test)]
mod e05b_tests;
#[cfg(test)]
mod e05c_tests;
#[cfg(test)]
mod e05d_tests;
#[cfg(test)]
mod e05e_tests;
#[cfg(test)]
mod e05f_tests;
#[cfg(test)]
mod e05g_tests;
#[cfg(all(test, feature = "experiments"))]
mod e05h_tests;
#[cfg(all(test, feature = "experiments"))]
mod e05i_tests;
#[cfg(all(test, feature = "experiments"))]
mod e05j_tests;
#[cfg(all(test, feature = "experiments"))]
mod e05k_tests;
#[cfg(test)]
mod e06a_tests;
#[cfg(all(test, feature = "experiments"))]
mod e06c_tests;
#[cfg(test)]
mod e06d_tests;
#[cfg(all(test, feature = "experiments"))]
mod e06e_tests;
#[cfg(test)]
mod e06f_tests;
#[cfg(test)]
mod e06g_tests;
#[cfg(all(test, feature = "experiments"))]
mod e06h_tests;
#[cfg(test)]
mod e06i_tests;
#[cfg(test)]
mod e07a2_tests;
#[cfg(test)]
mod e07a_tests;
#[cfg(all(test, feature = "experiments"))]
mod e07b_tests;
#[cfg(test)]
mod e08a_tests;
#[cfg(test)]
mod e08b_tests;
#[cfg(test)]
mod e08c_tests;
#[cfg(test)]
mod e08d_tests;
#[cfg(all(test, feature = "experiments"))]
mod e08e_tests;
#[cfg(test)]
mod e09a_tests;
#[cfg(test)]
mod e09c_tests;
#[cfg(test)]
mod e10a_tests;
#[cfg(test)]
mod e10b_tests;
#[cfg(test)]
mod e10d_tests;
#[cfg(test)]
mod e11b_tests;
#[cfg(test)]
mod e11c_tests;
#[cfg(all(test, feature = "experiments"))]
mod e14_tests;
#[cfg(all(test, feature = "experiments"))]
mod e14b_tests;
#[cfg(all(test, feature = "experiments"))]
mod e16_tests;
#[cfg(all(test, feature = "experiments"))]
mod e17_tests;
#[cfg(all(test, feature = "experiments"))]
mod e19_tests;
#[cfg(test)]
mod e22_tests;
#[cfg(test)]
mod e29_tests;
#[cfg(test)]
mod e30_tests;
#[cfg(test)]
mod e31_tests;
#[cfg(test)]
mod e32_tests;
#[cfg(test)]
mod e33_tests;
#[cfg(test)]
mod e36_tests;
#[cfg(all(test, feature = "experiments", feature = "resample"))]
mod e39_tests;
#[cfg(test)]
mod e42_tests;
#[cfg(test)]
mod e43_tests;
#[cfg(test)]
mod e46_tests;
#[cfg(test)]
mod e47_tests;
#[cfg(test)]
mod e49_tests;
#[cfg(test)]
mod e50_tests;
#[cfg(test)]
mod e51_tests;
#[cfg(test)]
mod e54_tests;
#[cfg(test)]
mod e55_tests;
#[cfg(test)]
mod e57_tests;
#[cfg(test)]
mod e58_tests;
#[cfg(test)]
mod e59_tests;
#[cfg(test)]
mod e60_tests;
#[cfg(test)]
mod e62_tests;
#[cfg(all(test, feature = "experiments"))]
mod e63_tests;
#[cfg(test)]
mod e71_tests;
#[cfg(test)]
mod e72_tests;
#[cfg(test)]
mod e73_tests;
#[cfg(test)]
mod e77_tests;
#[cfg(test)]
mod e80_tests;
#[cfg(test)]
mod e83_tests;
#[cfg(test)]
mod e86_tests;
#[cfg(test)]
mod e89_tests;
#[cfg(test)]
mod e90_tests;
#[cfg(test)]
mod e91_tests;
#[cfg(test)]
mod e92_tests;
#[cfg(test)]
mod e93_tests;
#[cfg(test)]
mod e94_tests;
#[cfg(test)]
mod e94b_tests;
#[cfg(test)]
mod e95_tests;
#[cfg(test)]
mod e96_tests;
#[cfg(test)]
mod e97_tests;
#[cfg(all(test, feature = "experiments"))]
mod s101_tests;
#[cfg(all(test, feature = "experiments"))]
mod s102_tests;
#[cfg(all(test, feature = "experiments"))]
mod s105_tests;
#[cfg(all(test, feature = "experiments"))]
mod s106_tests;
#[cfg(all(test, feature = "experiments"))]
mod s107_tests;
#[cfg(all(test, feature = "experiments"))]
mod s108_tests;
#[cfg(all(test, feature = "experiments"))]
mod s109_tests;
#[cfg(all(test, feature = "experiments"))]
mod s111_tests;
#[cfg(all(test, feature = "experiments"))]
mod s112_tests;
#[cfg(all(test, feature = "experiments"))]
mod s113_tests;
#[cfg(all(test, feature = "experiments"))]
mod s114_tests;
#[cfg(all(test, feature = "experiments"))]
mod s115_tests;
#[cfg(all(test, feature = "experiments"))]
mod s116_tests;
#[cfg(all(test, feature = "experiments"))]
mod s117_tests;
#[cfg(all(test, feature = "experiments"))]
mod s118_tests;
#[cfg(all(test, feature = "experiments"))]
mod s119_tests;
#[cfg(all(test, feature = "experiments"))]
mod s121_tests;
#[cfg(all(test, feature = "experiments"))]
mod s122_tests;
#[cfg(all(test, feature = "experiments"))]
mod s123_tests;
#[cfg(all(test, feature = "experiments"))]
mod s125_tests;
#[cfg(all(test, feature = "experiments"))]
mod s126_tests;
#[cfg(all(test, feature = "experiments"))]
mod s127_tests;
#[cfg(all(test, feature = "experiments"))]
mod s128_tests;
#[cfg(all(test, feature = "experiments"))]
mod s130_tests;
#[cfg(all(test, feature = "experiments"))]
mod s132_tests;
#[cfg(all(test, feature = "experiments"))]
mod s45_tests;
#[cfg(all(test, feature = "experiments"))]
mod s47_tests;
#[cfg(all(test, feature = "experiments"))]
mod s50_tests;
#[cfg(all(test, feature = "experiments"))]
mod s51_tests;
#[cfg(all(test, feature = "experiments"))]
mod s52_tests;
#[cfg(all(test, feature = "experiments"))]
mod s54_tests;
#[cfg(all(test, feature = "experiments"))]
mod s55_tests;
#[cfg(all(test, feature = "experiments"))]
mod s56_tests;
#[cfg(all(test, feature = "experiments"))]
mod s57_tests;
#[cfg(test)]
mod s57h_tests;
#[cfg(all(test, feature = "experiments"))]
mod s58_tests;
#[cfg(all(test, feature = "experiments"))]
mod s59_tests;
#[cfg(all(test, feature = "experiments"))]
mod s60_tests;
#[cfg(all(test, feature = "experiments"))]
mod s61_tests;
#[cfg(all(test, feature = "experiments"))]
mod s62_tests;
#[cfg(all(test, feature = "experiments"))]
mod s63_tests;
#[cfg(all(test, feature = "experiments"))]
mod s64_tests;
#[cfg(all(test, feature = "experiments"))]
mod s65_tests;
#[cfg(all(test, feature = "experiments"))]
mod s67_tests;
#[cfg(all(test, feature = "experiments"))]
mod s68_tests;
#[cfg(all(test, feature = "experiments"))]
mod s70_tests;
#[cfg(all(test, feature = "experiments"))]
mod s71_tests;
#[cfg(all(test, feature = "experiments"))]
mod s73_tests;
#[cfg(all(test, feature = "experiments"))]
mod s74_tests;
#[cfg(all(test, feature = "experiments"))]
mod s75_tests;
#[cfg(all(test, feature = "experiments"))]
mod s76_tests;
#[cfg(all(test, feature = "experiments"))]
mod s77_tests;
#[cfg(all(test, feature = "experiments"))]
mod s78_tests;
#[cfg(all(test, feature = "experiments"))]
mod s79_tests;
#[cfg(all(test, feature = "experiments"))]
mod s80_tests;
#[cfg(all(test, feature = "experiments"))]
mod s81_tests;
#[cfg(all(test, feature = "experiments"))]
mod s82_tests;
#[cfg(all(test, feature = "experiments"))]
mod s83_tests;
#[cfg(all(test, feature = "experiments"))]
mod s84_tests;
#[cfg(all(test, feature = "experiments"))]
mod s85_tests;
#[cfg(all(test, feature = "experiments"))]
mod s87_tests;
#[cfg(all(test, feature = "experiments"))]
mod s90_tests;
#[cfg(all(test, feature = "experiments"))]
mod s91_tests;
#[cfg(all(test, feature = "experiments"))]
mod s92_tests;
#[cfg(all(test, feature = "experiments"))]
mod s93_tests;
#[cfg(all(test, feature = "experiments"))]
mod s94_tests;
#[cfg(all(test, feature = "experiments"))]
mod s95_tests;
#[cfg(all(test, feature = "experiments"))]
mod s96_tests;
#[cfg(all(test, feature = "experiments"))]
mod s97_tests;
#[cfg(all(test, feature = "experiments"))]
mod s98_tests;
#[cfg(all(test, feature = "experiments"))]
mod s99_tests;
#[cfg(test)]
mod tests;

// Task E-76 (API.md §5.1 E-d): the four internal stages the measurement harness drives
// directly are public only through `lab::{bandwidth, blocks, psy, xform}`. A private module
// cannot be re-exported (E0365), so they live in a private wrapper whose `pub mod`s `lab`
// re-exports; `#[path = "."]` keeps their files where they were (`src/psy/…` etc.).
#[path = "."]
mod stages {
    pub mod bandwidth;
    pub mod blocks;
    pub mod psy;
    pub mod xform;
}
pub(crate) use stages::{bandwidth, blocks, psy, xform};

// Task E-74/E-76: everything outside the user surface lives in [`lab`]. Since E-d the root no
// longer re-exports it; this crate-private glob keeps the many crate-internal
// `crate::EncoderConfig`-style paths working (the used set depends on the features, so a
// named list would not fit every build).
#[allow(clippy::wildcard_imports)]
pub(crate) use lab::*;

// Task E-71 (D-0390, API.md §5.1 E-a): the user façade.
pub use facade::{
    encode, encode_i16, encode_with_progress, ErrorKind, OutputRate, Quality, Settings,
};
// Task E-77 (D-0408): the streaming tag and the re-readable input (additions to 0.1.0).
pub use facade::{
    encode_source, encode_source_to, Finished, PcmReader, PcmSample, PcmSlice, SourceError,
};

pub use sori_mp3_core::Version;
pub use stream::{Encoder, EncoderLimits, EncoderStats, ENC_DELAY};

/// Why the encoder refused a configuration or a call (design 10 §3.1). Only caller errors:
/// encoding itself cannot fail, and corrupt input (NaN, ±∞) is coded as 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodeError {
    /// Sample rate that is not an MPEG-1 (32/44.1/48 kHz) or MPEG-2 (16/22.05/24 kHz) rate
    /// (MPEG-2.5 rates are not encoded, D-0053 ⑪), or, when resampling
    /// ([`RateSelect`], design 18), an input rate outside 4–384 kHz or above 12 × the
    /// stream rate.
    InvalidSampleRate(u32),
    /// Channel count other than 1 or 2.
    InvalidChannels(u8),
    /// Bitrate (kbit/s) that is not in the bitrate table of the MPEG version (no free
    /// format).
    InvalidBitrate {
        /// Requested bitrate.
        kbps: u16,
        /// MPEG version of the sample rate.
        version: Version,
    },
    /// VBR quality above 9.
    InvalidQuality(u8),
    /// A feature this stage does not implement yet.
    Unsupported(Feature),
    /// [`Encoder::push`] after [`Encoder::flush`].
    PushAfterFlush,
    /// [`InfoTagMode::Exact`] promised `expected` samples per channel, `got` were pushed. The
    /// audio is complete; [`Encoder::info_frame`] has the corrected tag.
    SampleCountMismatch {
        /// Promised samples per channel.
        expected: u64,
        /// Pushed samples per channel.
        got: u64,
    },
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::InvalidSampleRate(hz) => write!(
                f,
                "unsupported sample rate {hz} Hz (MPEG-1/2 rates; resampled input 4–384 kHz, ratio ≤ 12)"
            ),
            Self::InvalidChannels(n) => write!(f, "unsupported channel count {n} (1 or 2)"),
            Self::InvalidBitrate { kbps, version } => {
                write!(f, "bitrate {kbps} kbit/s not allowed for {version:?}")
            }
            Self::InvalidQuality(q) => write!(f, "VBR quality {q} out of range 0..=9"),
            Self::Unsupported(feat) => write!(f, "{feat} is not supported yet"),
            Self::PushAfterFlush => f.write_str("push after flush"),
            Self::SampleCountMismatch { expected, got } => write!(
                f,
                "Info tag promised {expected} samples per channel, got {got}"
            ),
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for EncodeError {}
