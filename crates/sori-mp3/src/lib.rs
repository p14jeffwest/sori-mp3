//! `sori-mp3` — a pure-Rust MP3 decoder and, as an optional feature, encoder. The default
//! build (the decoder) is MIT OR Apache-2.0; the `encoder` feature links GPL-3.0-only code.
//!
//! **License.** This crate and its default build (the decoder) are MIT OR Apache-2.0.
//! Turning on the `encoder` feature links [`sori-mp3-enc`](https://crates.io/crates/sori-mp3-enc),
//! which is GPL-3.0-only (or under a commercial license from the copyright holder — see its
//! `COMMERCIAL.md`), so the GPL then applies to what you build. License checkers such as
//! `cargo deny` report the GPL dependency only when the feature is on.
//!
//! This crate contains no code of its own: it gives the sori-mp3 crates one name.
//!
//! | here | from | |
//! |---|---|---|
//! | the crate root, [`info`] | [`sori-mp3-dec`](https://docs.rs/sori-mp3-dec) | the decoder: MPEG-1/2/2.5 Layer III, ISO/IEC 11172-4 full accuracy, gapless, seeking, push and pull streaming |
//! | [`dec`] | `sori-mp3-dec` | the whole decoder crate, with its building blocks |
//! | `enc` (feature `encoder`) | [`sori-mp3-enc`](https://docs.rs/sori-mp3-enc) | the encoder: CBR, ABR, VBR, gapless tag, built-in resampling |
//!
//! # Decode
//!
//! ```
//! # #[cfg(feature = "alloc")] {
//! use sori_mp3::{decode_all, DecoderOptions};
//!
//! # let bytes: &[u8] = &[];
//! // let bytes = std::fs::read("song.mp3")?;
//! let out = decode_all(bytes, DecoderOptions::default());
//! // Interleaved f32 samples in [-1, 1]; `out.format` has the rate and channel count.
//! println!("{} samples", out.pcm.len());
//! # }
//! ```
//!
//! [`Decoder`] takes the input in pieces of any size and lends the PCM as it is decoded;
//! [`PullDecoder`] reads from a [`ByteSource`].
//!
//! # Features
//!
//! | feature | default | what |
//! |---|---|---|
//! | `alloc` | yes | the heap-using decoder API (`Decoder::push`, `decode_all`). Off: a decoder that needs no heap at all |
//! | `huffman-lut` | yes | faster Huffman decoding through lookup tables (about 14 KB of constants) |
//! | `std` | no | `StdRead` (a [`ByteSource`] over `std::io::Read`), `std::error::Error` impls |
//! | `encoder` | no | the encoder as `sori_mp3::enc` — **GPL-3.0-only or commercial**, see above |

#![no_std]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

/// The examples of `README.md`, compiled and run as doctests (they use the encoder).
#[cfg(all(doctest, feature = "encoder"))]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

/// The whole decoder crate, [`sori-mp3-dec`](https://docs.rs/sori-mp3-dec): everything at
/// this crate's root, and the stages a decoder is built from (`granule`, `spectrum`,
/// `hybrid`, `synth`, …).
#[doc(no_inline)]
pub use sori_mp3_dec as dec;

#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub use sori_mp3_dec::stream::StdRead;
#[cfg(feature = "alloc")]
#[cfg_attr(docsrs, doc(cfg(feature = "alloc")))]
pub use sori_mp3_dec::{decode_all, DecodedAll};
pub use sori_mp3_dec::{
    info, preroll_frames, AudioFrame, ByteSource, ChannelMode, DecodeError, Decoder,
    DecoderOptions, Event, FrameFlags, FrameHeader, HeaderError, PullDecoder, SeekTarget, SideInfo,
    SideInfoError, StreamFormat, Trim, Version,
};

/// The encoder, from [`sori-mp3-enc`](https://docs.rs/sori-mp3-enc): one call from PCM to a
/// complete MP3 file.
///
/// **GPL-3.0-only** (or a commercial license from the copyright holder): this module exists
/// only with the `encoder` feature, and that feature links `sori-mp3-enc`, so the GPL
/// applies to a program built with it.
///
/// ```
/// use sori_mp3::enc::{encode, Quality, Settings};
///
/// # let pcm = vec![0.0f32; 2 * 4410];
/// // Interleaved f32 PCM in [-1, 1], stereo, 44.1 kHz.
/// let mp3 = encode(&Settings::new(44_100, 2, Quality::Standard), &pcm)?;
/// # assert!(!mp3.is_empty());
/// # Ok::<(), sori_mp3::enc::EncodeError>(())
/// ```
///
/// The streaming encoder, the pull path and the measurement interfaces are in
/// `sori-mp3-enc` itself; depend on it directly for those.
#[cfg(feature = "encoder")]
#[cfg_attr(docsrs, doc(cfg(feature = "encoder")))]
pub mod enc {
    pub use sori_mp3_enc::{
        encode, encode_i16, encode_with_progress, EncodeError, ErrorKind, OutputRate, Quality,
        Settings,
    };
}

/// Version of this crate.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
