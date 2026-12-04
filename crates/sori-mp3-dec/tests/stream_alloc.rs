//! D-09 (design 07 §3.4, change proposal 2): in the steady state the stream decoder does
//! not allocate per frame. A counting global allocator records every allocation; after a
//! warm-up of 3 PCM events (the synchroniser's buffer reaching its working size) decoding the rest
//! of the stream must not allocate at all — pushed in 4096-byte pieces, and pushed whole.
//!
//! Streams: hand-built silent frames (always) and every fixture of `SORI_FIXTURE_DIR`.

// Uses the heap API (`decode_all`, `Decoder::push`, …); the heap-free build is covered by
// `tests/noalloc_identity.rs` (task D-13).
#![cfg(feature = "alloc")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use sori_mp3_dec::stream::{Decoder, DecoderOptions, Event};

struct Counting;

static COUNT: AtomicUsize = AtomicUsize::new(0);
static ARMED: AtomicBool = AtomicBool::new(false);

// SAFETY: every method forwards unchanged to `System` (no memory is touched
// here), so the GlobalAlloc contract is exactly System's. Test-only (D-0065).
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ARMED.load(Ordering::Relaxed) {
            COUNT.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if ARMED.load(Ordering::Relaxed) {
            COUNT.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: same contract as the caller's.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// Allocations while decoding `data` after the first `warm` PCM events.
fn steady_allocs(data: &[u8], chunk: usize, warm: usize) -> (usize, usize) {
    let mut dec = Decoder::new(DecoderOptions::default());
    let mut events = 0usize;
    let mut frames = 0usize;
    let mut drain = |dec: &mut Decoder| {
        while let Some(ev) = dec.next_event() {
            if let Event::Pcm(a) = ev {
                frames += a.frames;
                events += 1;
                if events == warm {
                    COUNT.store(0, Ordering::Relaxed);
                    ARMED.store(true, Ordering::Relaxed);
                }
            }
        }
    };
    for piece in data.chunks(chunk) {
        dec.push(piece).unwrap();
        drain(&mut dec);
    }
    dec.finish();
    drain(&mut dec);
    ARMED.store(false, Ordering::Relaxed);
    assert!(events > warm, "stream too short");
    (COUNT.load(Ordering::Relaxed), frames)
}

fn silent_stream(word: u32, len: usize, n: usize) -> Vec<u8> {
    let mut v = Vec::new();
    for _ in 0..n {
        let mut f = vec![0u8; len];
        f[..4].copy_from_slice(&word.to_be_bytes());
        v.extend(f);
    }
    v
}

#[test]
fn no_allocation_per_frame() {
    // The decoder must not allocate in the steady state, whatever the stream.
    let mut streams = vec![
        (
            "mono 128k".to_string(),
            silent_stream(0xFFFB_90C4, 417, 200),
        ),
        (
            "joint 128k".to_string(),
            silent_stream(0xFFFB_9064, 417, 200),
        ),
        ("lsf 64k".to_string(), silent_stream(0xFFF3_80C4, 208, 200)),
    ];
    if let Some(dir) = std::env::var_os("SORI_FIXTURE_DIR").map(PathBuf::from) {
        let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "mp3"))
            .collect();
        paths.sort();
        for p in paths {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            streams.push((name, std::fs::read(&p).unwrap()));
        }
    } else {
        println!("SORI_FIXTURE_DIR not set — hand-built streams only");
    }
    for (name, data) in &streams {
        for chunk in [4096, data.len()] {
            let (n, frames) = steady_allocs(data, chunk, 3);
            assert_eq!(
                n, 0,
                "{name}, chunk {chunk}: {n} allocations over {frames} samples"
            );
        }
    }
    println!("{} streams: 0 allocations after warm-up", streams.len());
}
