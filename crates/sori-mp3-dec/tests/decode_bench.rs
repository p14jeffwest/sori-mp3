//! D-14: decode speed of whole files, for before/after tables and for profiling.
//!
//! ```text
//! SORI_BENCH_DIR=<dir of .mp3> cargo test --release -p sori-mp3-dec --test decode_bench \
//!   -- --ignored --nocapture
//! ```
//!
//! Every `.mp3` of the directory is decoded `SORI_BENCH_RUNS` times (default 5) through the
//! push API (`push_some`, 4096-byte pieces, gapless trim; the PCM is summed, not stored);
//! the median counts. Output: one tab-separated line per file — name, seconds of audio,
//! median ms, × real time — and a digest of all PCM bits, so two builds (Huffman lookup
//! tables on/off, `alloc` on/off) can be compared for speed and for identical output in one
//! run. With `SORI_BENCH_RUNS=1` the test is a plain single decode, e.g. under callgrind.

#![allow(clippy::cast_precision_loss)]

use std::path::PathBuf;
use std::time::Instant;

use sori_mp3_dec::stream::{Decoder, DecoderOptions, Event};

/// Decode `data`; returns (samples per channel, sample rate, FNV-1a 64 of the PCM bits).
fn decode(data: &[u8]) -> (u64, u32, u64) {
    let mut dec = Decoder::new(DecoderOptions::default());
    let mut rest = data;
    let mut frames = 0u64;
    let mut rate = 0u32;
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    loop {
        if rest.is_empty() {
            dec.finish();
        } else {
            let n = dec.push_some(&rest[..rest.len().min(4096)]).unwrap();
            rest = &rest[n..];
        }
        let mut ended = false;
        while let Some(ev) = dec.next_event() {
            match ev {
                Event::Format(f) => rate = f.sample_rate,
                Event::Pcm(a) => {
                    frames += a.frames as u64;
                    for s in a.pcm {
                        h = (h ^ u64::from(s.to_bits())).wrapping_mul(0x0000_0100_0000_01b3);
                    }
                }
                Event::End { .. } => ended = true,
                Event::Tag(_) => {}
            }
        }
        if ended {
            return (frames, rate, h);
        }
    }
}

#[test]
#[ignore = "speed measurement; run explicitly in release with SORI_BENCH_DIR"]
fn decode_bench() {
    let Some(dir) = std::env::var_os("SORI_BENCH_DIR").map(PathBuf::from) else {
        println!("SORI_BENCH_DIR not set — skipped");
        return;
    };
    let runs: usize = std::env::var("SORI_BENCH_RUNS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(5)
        .max(1);
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("SORI_BENCH_DIR readable")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "mp3"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no .mp3 in {}", dir.display());
    let (mut total_audio, mut total_ms) = (0.0, 0.0);
    for p in &files {
        let data = std::fs::read(p).unwrap();
        let mut ms = Vec::with_capacity(runs);
        let mut out = (0, 0, 0);
        for _ in 0..runs {
            let t = Instant::now();
            out = std::hint::black_box(decode(std::hint::black_box(&data)));
            ms.push(t.elapsed().as_secs_f64() * 1e3);
        }
        ms.sort_by(f64::total_cmp);
        let med = ms[ms.len() / 2];
        let secs = out.0 as f64 / f64::from(out.1.max(1));
        total_audio += secs;
        total_ms += med;
        println!(
            "bench\t{}\t{secs:.2}\t{med:.2}\t{:.0}\t{:016x}",
            p.file_name().unwrap().to_string_lossy(),
            secs * 1e3 / med,
            out.2
        );
    }
    println!(
        "bench\tTOTAL\t{total_audio:.2}\t{total_ms:.2}\t{:.0}\t-",
        total_audio * 1e3 / total_ms
    );
}
