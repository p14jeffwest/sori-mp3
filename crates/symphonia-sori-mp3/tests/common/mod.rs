//! Shared by the integration tests: run a stream through Symphonia's MPEG audio reader
//! with a chosen codec registry.
#![allow(dead_code)]

use std::io::Cursor;
use std::path::PathBuf;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CodecRegistry, DecoderOptions};
use symphonia::core::errors::Error;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// What came out of one decode.
#[derive(Debug, Default)]
pub struct Decoded {
    /// Interleaved samples.
    pub pcm: Vec<f32>,
    pub rate: u32,
    pub channels: usize,
    /// Packets the reader delivered.
    pub packets: usize,
    /// Packets the decoder returned an error for.
    pub decode_errors: usize,
    /// Encoder delay and padding the reader reports for the track.
    pub delay: Option<u32>,
    pub padding: Option<u32>,
    /// Frames the reader reports for the track.
    pub n_frames: Option<u64>,
}

/// Symphonia's own decoders (the `mp3` feature of the dev-dependency).
pub fn symphonia_registry() -> CodecRegistry {
    let mut r = CodecRegistry::new();
    symphonia::default::register_enabled_codecs(&mut r);
    r
}

/// Symphonia's decoders with MP3 replaced by sori, the way the README shows.
pub fn sori_registry() -> CodecRegistry {
    let mut r = symphonia_registry();
    symphonia_sori_mp3::register(&mut r);
    r
}

pub fn open(data: &[u8], gapless: bool) -> Option<Box<dyn FormatReader>> {
    let mss = MediaSourceStream::new(
        Box::new(Cursor::new(data.to_vec())),
        MediaSourceStreamOptions::default(),
    );
    let mut hint = Hint::new();
    hint.with_extension("mp3");
    let opts = FormatOptions {
        enable_gapless: gapless,
        ..Default::default()
    };
    symphonia::default::get_probe()
        .format(&hint, mss, &opts, &MetadataOptions::default())
        .ok()
        .map(|p| p.format)
}

/// Decode everything; `seek_to`: seek to that sample (accurate mode) before decoding.
pub fn decode(
    data: &[u8],
    codecs: &CodecRegistry,
    gapless: bool,
    seek_to: Option<u64>,
) -> Option<Decoded> {
    let mut format = open(data, gapless)?;
    let track = format.default_track()?.clone();
    let mut decoder = codecs
        .make(&track.codec_params, &DecoderOptions::default())
        .ok()?;
    let mut out = Decoded {
        delay: track.codec_params.delay,
        padding: track.codec_params.padding,
        n_frames: track.codec_params.n_frames,
        ..Decoded::default()
    };
    let mut skip = 0u64;
    if let Some(ts) = seek_to {
        let to = format
            .seek(
                SeekMode::Accurate,
                SeekTo::TimeStamp {
                    ts,
                    track_id: track.id,
                },
            )
            .ok()?;
        decoder.reset();
        skip = to.required_ts.saturating_sub(to.actual_ts);
    }
    let mut sbuf: Option<SampleBuffer<f32>> = None;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(Error::IoError(_)) => break,
            Err(e) => panic!("reader: {e}"),
        };
        if packet.track_id() != track.id {
            continue;
        }
        out.packets += 1;
        match decoder.decode(&packet) {
            Ok(buf) => {
                let spec = *buf.spec();
                out.rate = spec.rate;
                out.channels = spec.channels.count();
                let sb = sbuf.get_or_insert_with(|| SampleBuffer::new(1152, spec));
                if sb.capacity() < buf.frames() * out.channels {
                    *sb = SampleBuffer::new(1152, spec);
                }
                sb.copy_interleaved_ref(buf);
                let mut samples = sb.samples();
                let drop = usize::try_from(skip)
                    .unwrap_or(usize::MAX)
                    .min(samples.len() / out.channels.max(1));
                skip -= drop as u64;
                samples = &samples[drop * out.channels..];
                out.pcm.extend_from_slice(samples);
            }
            Err(Error::DecodeError(_)) => out.decode_errors += 1,
            Err(e) => panic!("decoder: {e}"),
        }
    }
    Some(out)
}

/// The ISO conformance vectors: `SORI_VECTOR_DIR`, else `<repo>/refs/mp3_vectors` (fetched
/// by `crates/conformance/scripts/fetch-vectors.sh`, never committed).
pub fn vector_dir() -> Option<PathBuf> {
    let d = std::env::var_os("SORI_VECTOR_DIR").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../refs/mp3_vectors"),
        PathBuf::from,
    );
    d.is_dir().then_some(d)
}

/// MP3 files to compare on: every `.mp3` in `SORI_FIXTURE_DIR` (not set: no files).
pub fn fixture_files() -> Vec<PathBuf> {
    std::env::var_os("SORI_FIXTURE_DIR")
        .map(PathBuf::from)
        .map_or_else(Vec::new, |d| mp3_files(&d))
}

/// `frames` silent MPEG-1 Layer III frames, 128 kbit/s, 44.1 kHz, no CRC: a header and
/// all-zero side info and main data (`part2_3_length` 0 — digital silence). `mono`: single
/// channel instead of stereo.
pub fn silent_stream(frames: usize, mono: bool) -> Vec<u8> {
    let mut frame = vec![0u8; 417];
    frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, if mono { 0xC0 } else { 0x00 }]);
    frame.repeat(frames)
}

fn mp3_files(d: &std::path::Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(d)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "mp3"))
        .collect();
    v.sort();
    v
}

/// RMS and largest absolute difference over the common length.
pub fn diff(a: &[f32], b: &[f32]) -> (f64, f64) {
    let n = a.len().min(b.len());
    let (mut e2, mut mx) = (0.0f64, 0.0f64);
    for (&x, &y) in a[..n].iter().zip(&b[..n]) {
        let d = f64::from(x) - f64::from(y);
        e2 += d * d;
        mx = mx.max(d.abs());
    }
    #[allow(clippy::cast_precision_loss)]
    ((e2 / n.max(1) as f64).sqrt(), mx)
}
