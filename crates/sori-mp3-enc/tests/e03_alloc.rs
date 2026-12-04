//! Design 10 §9 ⑪ (task E-03a): the encoder's heap peak does not depend on the input
//! length (CBR). A counting global allocator (D-0065: test binary only, forwards to `System`)
//! tracks live bytes; the peak over a whole encode — `Encoder::new`, pushes of 4096 values,
//! `drain_into` a reused sink, `flush` — must be the same for 30 s, 3 min and 10 min of
//! stereo 44.1 kHz 128 kbps input (optimised builds). Unoptimised builds (plain
//! `cargo test`) run 5 s / 15 s / 30 s to stay fast; the release figures are in E-03a
//! `## 결과` (`cargo test --release -p sori-mp3-enc --test e03_alloc`).
//!
//! Only the measuring thread's allocations count (a thread-local flag; the test harness's
//! other threads allocated concurrently and made the first measurement +900 B now and then
//! — D-0081 ④), and one warm-up encode runs first so one-time initialisations of the
//! process are not part of any measurement.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::manual_midpoint
)] // (done + j) / 2 is a sample index

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicIsize, Ordering};

use sori_mp3_enc::{
    lab::{EncoderConfig, InfoTagMode},
    Encoder,
};

struct Counting;

/// Live bytes allocated by tracked threads (signed: a tracked thread may free memory it
/// allocated before tracking started).
static LIVE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    /// This thread's allocations are counted (const-initialised `Cell`: no allocation and no
    /// destructor, so it is safe to read from inside the allocator).
    static TRACK: Cell<bool> = const { Cell::new(false) };
}

fn tracked() -> bool {
    TRACK.try_with(Cell::get).unwrap_or(false)
}

fn grow(n: usize) {
    if tracked() {
        let n = n as isize;
        let now = LIVE.fetch_add(n, Ordering::Relaxed) + n;
        PEAK.fetch_max(now, Ordering::Relaxed);
    }
}

fn shrink(n: usize) {
    if tracked() {
        LIVE.fetch_sub(n as isize, Ordering::Relaxed);
    }
}

// SAFETY: every method forwards unchanged to `System` (no memory is touched here; only
// counters are updated), so the GlobalAlloc contract is exactly System's. Test-only (D-0065).
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: same contract as the caller's.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            grow(layout.size());
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        shrink(layout.size());
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: same contract as the caller's.
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            shrink(layout.size());
            grow(new_size);
        }
        p
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// Heap peak (bytes above the level before `Encoder::new`) and output size for `seconds`
/// of synthetic stereo input.
fn peak_for(seconds: usize) -> (usize, u64) {
    let fs = 44_100usize;
    let total = seconds * fs * 2;
    let mut buf = vec![0.0f32; 4096];
    let mut sink: Vec<u8> = Vec::with_capacity(1 << 16);
    let mut st = 0x1234_5678u32;
    let base = LIVE.load(Ordering::Relaxed);
    PEAK.store(base, Ordering::Relaxed);
    TRACK.with(|t| t.set(true));
    let mut cfg =
        EncoderConfig::cbr(44_100, 2, 128).with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
    cfg.info_tag = InfoTagMode::Placeholder;
    let mut enc = Encoder::new(cfg).unwrap();
    let mut done = 0usize;
    let mut bytes = 0u64;
    while done < total {
        let k = buf.len().min(total - done);
        for (j, v) in buf[..k].iter_mut().enumerate() {
            let i = (done + j) / 2;
            st = st.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (st >> 8) as f32 / (1u32 << 24) as f32 - 0.5;
            let t = i as f32 / fs as f32;
            *v = 0.3 * (2.0 * std::f32::consts::PI * (220.0 + 30.0 * (t * 0.5).sin()) * t).sin()
                + 0.05 * noise;
        }
        enc.push(&buf[..k]).unwrap();
        bytes += enc.drain_into(&mut sink) as u64;
        sink.clear();
        done += k;
    }
    enc.flush().unwrap();
    bytes += enc.drain_into(&mut sink) as u64;
    assert!(enc.info_frame().is_some());
    let peak = PEAK.load(Ordering::Relaxed) - base;
    drop(enc);
    TRACK.with(|t| t.set(false));
    (peak as usize, bytes)
}

#[test]
fn heap_peak_independent_of_length() {
    let lengths: [usize; 3] = if cfg!(debug_assertions) {
        [5, 15, 30]
    } else {
        [30, 180, 600]
    };
    // Warm-up: one-time initialisations happen here, outside the measurements.
    let _ = peak_for(1);
    let mut peaks = Vec::new();
    for s in lengths {
        let (peak, bytes) = peak_for(s);
        println!("{s:>4} s stereo 44.1 kHz 128 kbps: heap peak {peak} B, output {bytes} B");
        peaks.push(peak);
    }
    let lim = Encoder::limits(
        &EncoderConfig::cbr(44_100, 2, 128).with_output_rate(sori_mp3_enc::lab::RateSelect::Input),
    )
    .unwrap();
    println!("EncoderLimits::state_bytes {}", lim.state_bytes);
    assert!(
        peaks.iter().all(|&p| p == peaks[0]),
        "heap peak depends on the input length: {peaks:?}"
    );
}
