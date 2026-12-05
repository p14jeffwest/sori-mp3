//! Decode an MP3 file with Symphonia, MP3 frames going to sori-mp3-dec.
//!
//! ```text
//! cargo run --release -p symphonia-sori-mp3 --example decode -- in.mp3 [out.f32] [--builtin]
//! ```
//!
//! Prints the format, the number of samples and the time taken; with `out.f32` writes the
//! samples as interleaved little-endian `f32` (what `ffmpeg -f f32le` writes). `--builtin`
//! leaves MP3 with Symphonia's own decoder, to compare.

use std::fs::File;
use std::io::Write;
use std::time::Instant;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CodecRegistry, DecoderOptions};
use symphonia::core::errors::Error;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut paths = Vec::new();
    let mut builtin = false;
    for arg in std::env::args().skip(1) {
        if arg == "--builtin" {
            builtin = true;
        } else {
            paths.push(arg);
        }
    }
    let Some(input) = paths.first() else {
        eprintln!("usage: decode in.mp3 [out.f32] [--builtin]");
        std::process::exit(2);
    };

    // The registry: Symphonia's codecs, then sori for MP3.
    let mut codecs = CodecRegistry::new();
    symphonia::default::register_enabled_codecs(&mut codecs);
    if !builtin {
        symphonia_sori_mp3::register(&mut codecs);
    }

    let source = MediaSourceStream::new(
        Box::new(File::open(input)?),
        MediaSourceStreamOptions::default(),
    );
    let mut hint = Hint::new();
    hint.with_extension("mp3");
    let format_options = FormatOptions {
        enable_gapless: true,
        ..Default::default()
    };
    let mut format = symphonia::default::get_probe()
        .format(&hint, source, &format_options, &MetadataOptions::default())?
        .format;
    let track = format.default_track().ok_or("no audio track")?.clone();
    let mut decoder = codecs.make(&track.codec_params, &DecoderOptions::default())?;

    let start = Instant::now();
    let mut pcm: Vec<f32> = Vec::new();
    let mut samples: Option<SampleBuffer<f32>> = None;
    let (mut rate, mut channels, mut failed) = (0, 0, 0usize);
    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(Error::IoError(_)) => break, // end of the file
            Err(e) => return Err(e.into()),
        };
        if packet.track_id() != track.id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(buf) => {
                let spec = *buf.spec();
                if spec.rate != rate || spec.channels.count() != channels {
                    (rate, channels) = (spec.rate, spec.channels.count());
                    samples = Some(SampleBuffer::new(1152, spec));
                }
                if let Some(samples) = samples.as_mut() {
                    samples.copy_interleaved_ref(buf);
                    pcm.extend_from_slice(samples.samples());
                }
            }
            Err(Error::DecodeError(_)) => failed += 1,
            Err(e) => return Err(e.into()),
        }
    }
    let elapsed = start.elapsed();

    let frames = pcm.len() / channels.max(1);
    #[allow(clippy::cast_precision_loss)]
    let seconds = frames as f64 / f64::from(rate.max(1));
    println!(
        "{}: {rate} Hz, {channels} ch, {frames} samples ({seconds:.2} s), {failed} packets \
         failed, decoded in {:.1} ms ({:.0}× real time) by {}",
        input,
        elapsed.as_secs_f64() * 1e3,
        seconds / elapsed.as_secs_f64().max(1e-9),
        codecs
            .get_codec(track.codec_params.codec)
            .map_or("?", |d| d.long_name),
    );
    if let Some(output) = paths.get(1) {
        let mut bytes = Vec::with_capacity(pcm.len() * 4);
        for x in &pcm {
            bytes.extend_from_slice(&x.to_le_bytes());
        }
        File::create(output)?.write_all(&bytes)?;
    }
    Ok(())
}
