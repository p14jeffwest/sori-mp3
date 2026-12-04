//! S-50 (design 11 §3.1 C30 ①, §7.2.1 C30 ②): STOP-aware spill of an attack to the next
//! block and `subblock_gain` from the windows' noise targets — engineering-sample tests.

#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]

extern crate std;

use alloc::vec::Vec;

use sori_mp3_core::BlockType;

use crate::e04_tests::Rng;
use crate::e07a_tests::{cfg, decode, run, signal};
use crate::rate::{subblock_gains_target, Analysed, Layout, MAX_BANDS};
use crate::{EncoderConfig, Overrides};

fn shorts(c: EncoderConfig, pcm: &[f32]) -> (Vec<u8>, usize, usize) {
    let (mp3, enc) = run(c, pcm, None);
    let n = enc.frame_log.iter().filter(|r| r.short).count();
    let f = enc.frame_log.len();
    (mp3, n, f)
}

/// Quiet noise floor with decaying clicks at random sample offsets (so onsets fall at
/// every slot `j` of their granules), stereo interleaved.
fn clicks(n: usize, fs: u32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut x: Vec<f32> = (0..n).map(|_| 0.001 * rng.gauss()).collect();
    let mut t = 2000usize;
    while t + 4000 < n {
        for k in 0..3000 {
            x[t + k] += 0.4 * rng.gauss() * (-(k as f32) / 400.0).exp();
        }
        t += (fs as usize) / 5 + (rng.next() % 4000) as usize;
    }
    let mut out = Vec::with_capacity(2 * n);
    for v in x {
        out.push(v);
        out.push(v);
    }
    out
}

/// ① never adds a SHORT block, keeps every attack granule SHORT (fewer or equal SHORT
/// frames), decodes, is deterministic; off = default bytes.
#[test]
fn s50_cover_stop() {
    let fs = 44_100;
    let pcm = clicks(fs as usize * 4, fs, 0x5501);
    let (def, n0, _) = shorts(cfg(fs, 2, 128, |_| {}), &pcm);
    let off = |o: &mut Overrides| o.attack_cover_stop = false;
    assert_eq!(shorts(cfg(fs, 2, 128, off), &pcm).0, def);
    let on = cfg(fs, 2, 128, |o| o.attack_cover_stop = true);
    let (a, n1, _) = shorts(on, &pcm);
    assert_eq!(a, shorts(on, &pcm).0, "deterministic");
    assert!(n1 <= n0 && n1 > 0, "SHORT frames {n1} vs {n0}");
    assert_ne!(a, def, "no effect");
    let _ = decode(&a);
}

/// ② only touches SHORT granules: a long-only stream keeps its bytes; with blocks it
/// changes them, decodes and is deterministic.
#[test]
fn s50_sbg_target_bytes() {
    let fs = 44_100;
    let pcm = signal(fs as usize * 2, 2, fs, 0x5502);
    let long = |o: &mut Overrides| o.long_blocks_only = true;
    let l0 = shorts(cfg(fs, 2, 128, long), &pcm).0;
    let l1 = shorts(
        cfg(fs, 2, 128, |o| {
            long(o);
            o.sbg_target = true;
        }),
        &pcm,
    )
    .0;
    assert_eq!(l0, l1, "long-only stream unchanged");
    let def = shorts(cfg(fs, 2, 128, |_| {}), &pcm).0;
    let on = cfg(fs, 2, 128, |o| o.sbg_target = true);
    let (a, _, _) = shorts(on, &pcm);
    assert_eq!(a, shorts(on, &pcm).0, "deterministic");
    assert_ne!(a, def, "no effect");
    let _ = decode(&a);
}

/// Hand example of 11 §7.2.1 (= `verify_short_cover.py` 2): a short granule whose window 0
/// is 30 dB quieter than windows 1, 2 with the same mask ratio — `sbg = (2, 0, 0)` (24 dB
/// of the 30 in window steps), and a window without energy takes 0.
#[test]
fn s50_sbg_target_hand() {
    let lay = Layout::new(0, BlockType::Short, [0; 3]);
    let mut x = [0.0f32; 576];
    // Huffman order: band b (sfb b/3, window b%3) — fill sfb 0..6 of every window
    for b in 0..18 {
        let w = b % 3;
        let amp = if w == 0 {
            10f32.powf(-30.0 / 20.0)
        } else {
            1.0
        };
        for i in lay.band(b) {
            x[i] = amp * if i % 2 == 0 { 0.5 } else { -0.4 };
        }
    }
    let an = Analysed::with_layout(&x, lay);
    let mask: [f32; MAX_BANDS] = core::array::from_fn(|b| 0.01 * an.energy[b]);
    assert_eq!(subblock_gains_target(&an, &mask), [2, 0, 0]);
    // window 2 silent
    for b in (2..18).step_by(3) {
        for i in lay.band(b) {
            x[i] = 0.0;
        }
    }
    let an = Analysed::with_layout(&x, lay);
    let mask: [f32; MAX_BANDS] = core::array::from_fn(|b| 0.01 * an.energy[b]);
    assert_eq!(subblock_gains_target(&an, &mask), [2, 0, 0]);
}

/// ②b: only the windows before the loudest one gain steps (clamped to 7); silent windows
/// and `boost = 0` stay; a stream with the boost decodes and differs from the default.
#[test]
fn s50_sbg_pre_boost() {
    use crate::rate::boost_pre_windows;
    let mut xr = [0.0f32; 576];
    for sb in 0..32 {
        for j in 0..6 {
            xr[18 * sb + j] = 0.01; // window 0 quiet
            xr[18 * sb + 6 + j] = 1.0; // window 1 loudest
            xr[18 * sb + 12 + j] = 0.5; // window 2 after it
        }
    }
    let mut g = [2, 0, 1];
    boost_pre_windows(&mut g, &xr, 0);
    assert_eq!(g, [2, 0, 1]);
    boost_pre_windows(&mut g, &xr, 1);
    assert_eq!(g, [3, 0, 1]);
    let mut g = [6, 0, 0];
    boost_pre_windows(&mut g, &xr, 3);
    assert_eq!(g, [7, 0, 0], "clamped");
    let mut g = [2, 1, 1];
    boost_pre_windows(&mut g, &xr, -1);
    assert_eq!(g, [1, 1, 1], "coarser before the loudest window only");
    let mut g = [0, 0, 0];
    boost_pre_windows(&mut g, &xr, -2);
    assert_eq!(g, [0, 0, 0], "clamped at 0");
    for sb in 0..32 {
        for j in 0..6 {
            xr[18 * sb + j] = 0.0;
        }
    }
    let mut g = [0, 0, 0];
    boost_pre_windows(&mut g, &xr, 2);
    assert_eq!(g, [0, 0, 0], "silent window stays");
    let fs = 44_100;
    let pcm = clicks(fs as usize * 2, fs, 0x5503);
    let def = shorts(cfg(fs, 2, 128, |_| {}), &pcm).0;
    for boost in [1i8, -1] {
        let on = cfg(fs, 2, 128, |o| o.sbg_pre_boost = boost);
        let (a, _, _) = shorts(on, &pcm);
        assert_eq!(a, shorts(on, &pcm).0, "deterministic");
        assert_ne!(a, def, "{boost}: no effect");
        let _ = decode(&a);
    }
    let bad = cfg(fs, 2, 128, |o| o.sbg_pre_boost = 4);
    assert!(crate::Encoder::new(bad).is_err(), "range");
    assert!(cfg(fs, 2, 128, |o| o.sbg_pre_boost = -1)
        .overrides
        .is_experiment());
}
