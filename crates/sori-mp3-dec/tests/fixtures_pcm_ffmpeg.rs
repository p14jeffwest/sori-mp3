//! D-06 (design 05 §5 ④): decode real MP3 files end to end (D-01 … D-06) and compare the
//! PCM with ffmpeg (`-f f32le`): RMS(Δ) ≤ 2⁻¹⁵ per file.
//!
//! Since D-09 every file is also decoded through the public stream API (`decode_all`,
//! `Trim::Gapless`) and compared with ffmpeg directly, without any trimming here.
//!
//! Files: every `.mp3` in `SORI_FIXTURE_DIR` (the T-08 fixtures of
//! `crates/conformance/scripts/make-huffman-fixtures.sh`, plus any other MP3 placed
//! there). Without `SORI_FIXTURE_DIR` or without `ffmpeg` on `PATH` the test only reports
//! that it was skipped.
//!
//! Alignment (D-0027): with a LAME tag, ffmpeg drops `enc_delay + 529` samples at the
//! start and outputs `N·spf − enc_delay − max(enc_padding, 529)` samples (N = audio frames);
//! without one it outputs every sample of every audio frame. Our `decode_stream` output
//! is untrimmed, so the test trims it the same way, checks that the lengths agree and
//! also reports the best offset in ±1152 samples as a cross-check. Every tagged file is
//! also decoded a second time with its Xing/Info frame removed (written to a temporary
//! file for ffmpeg), which checks the untagged rule (`start 0`, all samples).

// Uses the heap API (`decode_all`, `Decoder::push`, …); the heap-free build is covered by
// `tests/noalloc_identity.rs` (task D-13).
#![cfg(feature = "alloc")]
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

use std::path::{Path, PathBuf};
use std::process::Command;

use sori_mp3_core::FrameIter;
use sori_mp3_dec::decode::{decode_stream, DecodedStream};
use sori_mp3_dec::stream::{decode_all, DecoderOptions};

const DECODER_DELAY: usize = 529;

fn ffmpeg_f32(path: &Path, channels: u8) -> Option<Vec<f32>> {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args([
            "-ac",
            &channels.to_string(),
            "-f",
            "f32le",
            "-acodec",
            "pcm_f32le",
            "-",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(
        out.stdout
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect(),
    )
}

/// `(start, len)` in samples per channel of the ffmpeg output within ours.
fn trim(d: &DecodedStream, spf: usize) -> (usize, usize) {
    let total = d.frames * spf;
    match d.lame {
        Some(l) => {
            let delay = usize::from(l.enc_delay);
            let pad = usize::from(l.enc_padding).max(DECODER_DELAY);
            (delay + DECODER_DELAY, total.saturating_sub(delay + pad))
        }
        None => (0, total),
    }
}

fn rms_max(a: &[f32], b: &[f32]) -> (f64, f64) {
    let n = a.len().min(b.len());
    let (mut e2, mut mx) = (0.0f64, 0.0f64);
    for (&x, &y) in a[..n].iter().zip(&b[..n]) {
        let d = f64::from(x) - f64::from(y);
        e2 += d * d;
        mx = mx.max(d.abs());
    }
    ((e2 / n.max(1) as f64).sqrt(), mx)
}

#[test]
fn fixtures_pcm_match_ffmpeg() {
    let Some(dir) = std::env::var_os("SORI_FIXTURE_DIR").map(PathBuf::from) else {
        println!("SORI_FIXTURE_DIR not set — skipped");
        return;
    };
    if Command::new("ffmpeg").arg("-version").output().is_err() {
        println!("ffmpeg not found — skipped");
        return;
    }
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("SORI_FIXTURE_DIR readable")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "mp3"))
        .collect();
    paths.sort();
    let mut failures = Vec::new();
    println!("| file | ch | frames | trim (start, len) | RMS(Δ) | max |Δ| | best offset |");
    println!("|---|---|---|---|---|---|---|");
    let tmp = std::env::temp_dir().join(format!("sori-d06-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    for path in &paths {
        let data = std::fs::read(path).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        check_file(&name, path, &data, &mut failures);
        if let Some(untagged) = strip_tag_frame(&data) {
            let p = tmp.join(&name);
            std::fs::write(&p, &untagged).unwrap();
            check_file(&format!("{name} (untagged)"), &p, &untagged, &mut failures);
            let _ = std::fs::remove_file(&p);
        }
    }
    let _ = std::fs::remove_dir(&tmp);
    assert_ne!(paths.len(), 0, "no .mp3 files in {}", dir.display());
    assert_eq!(failures.len(), 0, "{failures:#?}");
}

/// The stream without its leading Xing/Info/VBRI frame, if it has one.
fn strip_tag_frame(data: &[u8]) -> Option<Vec<u8>> {
    let first = FrameIter::new(data).next()?;
    if !first.is_info_tag() {
        return None;
    }
    let mut v = data[..first.offset].to_vec();
    v.extend_from_slice(&data[first.offset + first.bytes.len()..]);
    Some(v)
}

fn check_file(name: &str, path: &Path, data: &[u8], failures: &mut Vec<String>) {
    let limit = 2f64.powi(-15);
    let d = decode_stream(data);
    if d.frames == 0 {
        failures.push(format!("{name}: no audio frames"));
        return;
    }
    let ch = usize::from(d.channels);
    let spf = d.pcm.len() / ch / d.frames;
    let Some(reference) = ffmpeg_f32(path, d.channels) else {
        failures.push(format!("{name}: ffmpeg failed"));
        return;
    };
    let (start, len) = trim(&d, spf);
    let ours = &d.pcm[(start * ch).min(d.pcm.len())..((start + len) * ch).min(d.pcm.len())];
    let (rms, mx) = rms_max(ours, &reference);
    // Cross-check: best whole-sample offset of ffmpeg's output in ours (first 4096
    // samples per channel after the expected start).
    let best = (-1152i64..=1152)
        .filter_map(|off| {
            let s = start as i64 + off;
            (s >= 0).then(|| {
                let s = (s as usize * ch).min(d.pcm.len());
                let probe = &d.pcm[s..];
                let n = probe.len().min(reference.len()).min(ch * 4096);
                (off, rms_max(&probe[..n], &reference[..n]).0)
            })
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map_or(0, |b| b.0);
    println!(
        "| {name} | {ch} | {} | ({start}, {len}) | {rms:.3e} | {mx:.3e} | {best} |",
        d.frames
    );
    if reference.len() != len * ch {
        failures.push(format!(
            "{name}: length {} vs ffmpeg {}",
            len * ch,
            reference.len()
        ));
    }
    if rms.is_nan() || rms > limit {
        failures.push(format!("{name}: RMS {rms:.3e} > 2^-15"));
    }
    if !d.pcm.iter().all(|v| v.is_finite()) {
        failures.push(format!("{name}: non-finite PCM"));
    }
    // D-09: the public stream API in its default mode (`Trim::Gapless`) does this trim
    // itself — compared with ffmpeg at offset 0, no manual trimming.
    let g = decode_all(data, DecoderOptions::default());
    if g.pcm.len() != reference.len() {
        failures.push(format!(
            "{name}: Gapless length {} vs ffmpeg {}",
            g.pcm.len(),
            reference.len()
        ));
    }
    let (grms, _) = rms_max(&g.pcm, &reference);
    if grms.is_nan() || grms > limit {
        failures.push(format!("{name}: Gapless RMS {grms:.3e} > 2^-15"));
    }
    if g.pcm.len() != ours.len()
        || g.pcm
            .iter()
            .zip(ours)
            .any(|(a, b)| a.to_bits() != b.to_bits())
    {
        failures.push(format!(
            "{name}: Gapless output differs from the trimmed Raw output"
        ));
    }
}
