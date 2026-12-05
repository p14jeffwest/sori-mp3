//! D-17: the adapter against `sori-mp3-dec` itself and against Symphonia's own MP3 decoder
//! on real files — every `.mp3` in `SORI_FIXTURE_DIR` (for instance the fixtures of
//! `crates/conformance/scripts/make-huffman-fixtures.sh`). Without the variable the tests
//! only report that they were skipped.
//!
//! - Same samples as `sori_mp3_dec::decode_all`, bit for bit, untrimmed and gapless: the
//!   reader's packet trim and sori's own gapless rule (encoder delay + 529 at the start,
//!   padding − 529 at the end) cut the same samples.
//! - Same length as Symphonia's decoder; the RMS and the largest difference are printed
//!   (a report, not a judgement — `cargo test -- --nocapture`).
//! - After a seek the length is exact and the samples are those of an uninterrupted decode
//!   once the bit reservoir and the filter memories have filled again.

mod common;

use common::{decode, diff, fixture_files, sori_registry, symphonia_registry};
use sori_mp3_dec::{decode_all, DecoderOptions, Trim};

/// Frames after which a decoder that started in the middle of a stream is back to the
/// uninterrupted output. The bit reservoir reaches back up to 511 bytes (MPEG-1) or 255
/// bytes (MPEG-2/2.5); at 8 kbit/s and 24 kHz a frame carries 11 bytes of main data, so
/// that is up to 24 frames, and the overlap and synthesis memories need two more.
const WARM_UP_FRAMES: usize = 32;

fn same_bits(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

#[test]
fn same_output_as_sori_and_same_length_as_symphonia() {
    let files = fixture_files();
    if files.is_empty() {
        println!("SORI_FIXTURE_DIR not set or empty — skipped");
        return;
    }
    let (mut worst_rms, mut worst_max, mut shorter) = (0.0f64, 0.0f64, 0usize);
    for path in &files {
        let name = path.file_name().unwrap().to_string_lossy();
        let data = std::fs::read(path).unwrap();
        for gapless in [false, true] {
            let ours = decode(&data, &sori_registry(), gapless, None).expect("opens");
            assert_eq!(ours.decode_errors, 0, "{name}");
            let native = decode_all(
                &data,
                DecoderOptions {
                    trim: if gapless { Trim::Gapless } else { Trim::Raw },
                    output_channels: None,
                },
            );
            assert!(
                same_bits(&ours.pcm, &native.pcm),
                "{name} gapless={gapless}: adapter {} samples, sori-mp3-dec {}",
                ours.pcm.len(),
                native.pcm.len()
            );
            if gapless {
                if let (Some(delay), Some(padding), Some(tag)) =
                    (ours.delay, ours.padding, native.tag.as_ref())
                {
                    println!(
                        "{name}: reader delay {delay} padding {padding}; tag present: {}",
                        tag.lame.is_some()
                    );
                }
            }
            let theirs = decode(&data, &symphonia_registry(), gapless, None).expect("opens");
            let (rms, max) = diff(&ours.pcm, &theirs.pcm);
            println!(
                "{name} gapless={gapless}: {} samples × {} ch; Symphonia's decoder {} \
                 ({} packets failed); difference RMS {rms:.3e}, max {max:.3e}",
                ours.pcm.len() / ours.channels,
                ours.channels,
                theirs.pcm.len() / theirs.channels.max(1),
                theirs.decode_errors
            );
            if theirs.decode_errors == 0 {
                assert_eq!(ours.pcm.len(), theirs.pcm.len(), "{name} gapless={gapless}");
            } else {
                shorter += 1;
            }
            worst_rms = worst_rms.max(rms);
            worst_max = worst_max.max(max);
        }
    }
    println!(
        "{} files: largest RMS difference to Symphonia's decoder {worst_rms:.3e}, largest \
         sample difference {worst_max:.3e}; decodes where Symphonia's decoder dropped \
         packets: {shorter}",
        files.len()
    );
}

#[test]
fn seek_then_decode_matches_the_uninterrupted_decode() {
    let files = fixture_files();
    if files.is_empty() {
        println!("SORI_FIXTURE_DIR not set or empty — skipped");
        return;
    }
    let mut worst = 0usize;
    for path in &files {
        let name = path.file_name().unwrap().to_string_lossy();
        let data = std::fs::read(path).unwrap();
        for gapless in [false, true] {
            let full = decode(&data, &sori_registry(), gapless, None).expect("opens");
            let ch = full.channels;
            let total = full.pcm.len() / ch;
            let per_frame = if full.rate >= 32_000 { 1152 } else { 576 };
            for ts in [1, total / 3, total / 2 + 7, total - 1] {
                let got = decode(&data, &sori_registry(), gapless, Some(ts as u64)).expect("seek");
                let want = &full.pcm[ts * ch..];
                assert_eq!(
                    got.pcm.len(),
                    want.len(),
                    "{name} gapless={gapless} ts={ts}"
                );
                // First sample from which everything is identical.
                let tail = want
                    .iter()
                    .zip(&got.pcm)
                    .rev()
                    .take_while(|(a, b)| a.to_bits() == b.to_bits())
                    .count();
                let warm_up = (want.len() - tail).div_ceil(ch);
                worst = worst.max(warm_up.div_ceil(per_frame));
                assert!(
                    warm_up <= WARM_UP_FRAMES * per_frame,
                    "{name} gapless={gapless} ts={ts}: differs for {warm_up} samples"
                );
            }
        }
    }
    println!(
        "{} files: output identical to an uninterrupted decode at most {worst} frames after \
         a seek",
        files.len()
    );
}
