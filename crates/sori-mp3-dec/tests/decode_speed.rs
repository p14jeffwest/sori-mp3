//! D-07: whole-file decode speed (file bytes → interleaved `f32` PCM) in multiples of real
//! time. Ignored by default; run in release with the T-08 fixtures:
//!
//! ```text
//! SORI_FIXTURE_DIR=target/huff-fixtures \
//!   cargo test --release -p sori-mp3-dec --test decode_speed -- --ignored --nocapture
//! ```
//!
//! Every 44.1 kHz stereo `.mp3` in the directory is decoded `REPS` times; the best run
//! counts. In a release build the test fails below 10× real time (D-07 completion
//! condition).

// Uses the heap API (`decode_all`, `Decoder::push`, …); the heap-free build is covered by
// `tests/noalloc_identity.rs` (task D-13).
#![cfg(feature = "alloc")]
#![allow(clippy::cast_precision_loss)]

use std::time::Instant;

use sori_mp3_dec::decode::decode_stream;

const REPS: usize = 20;

#[test]
#[ignore = "speed measurement; run explicitly in release"]
fn decode_speed_44k_stereo() {
    let Ok(dir) = std::env::var("SORI_FIXTURE_DIR") else {
        println!("SORI_FIXTURE_DIR not set — skipped");
        return;
    };
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .expect("fixture dir")
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            p.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp3"))
                && n.contains("-44100-")
                && !n.contains("-mono-")
        })
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no 44.1 kHz stereo fixture in {dir}");
    let mut worst = f64::INFINITY;
    for path in &files {
        let data = std::fs::read(path).expect("read");
        let mut best = f64::INFINITY;
        let mut secs_audio = 0.0;
        for _ in 0..REPS {
            let t = Instant::now();
            let d = decode_stream(&data);
            let el = t.elapsed().as_secs_f64();
            secs_audio = d.pcm.len() as f64 / f64::from(d.channels) / f64::from(d.sample_rate);
            best = best.min(el);
        }
        let x = secs_audio / best;
        worst = worst.min(x);
        println!(
            "{}: {secs_audio:.2} s audio in {:.2} ms → {x:.0}× real time",
            path.file_name().unwrap().to_string_lossy(),
            best * 1e3
        );
    }
    println!("slowest file: {worst:.0}× real time");
    if !cfg!(debug_assertions) {
        assert!(worst >= 10.0, "{worst}× real time < 10×");
    }
}
