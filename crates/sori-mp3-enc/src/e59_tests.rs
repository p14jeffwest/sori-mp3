//! Task E-59 (design 17 §10.18.2 (가), S-70 `ReuseMin`): the V1 two-pass default replays the
//! first pass's small model tape — the same bytes as the untaped E-52 form, a tape only on
//! the V1 G-k path, and a tape heap within 1 MB per minute.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::stream::encode_to_vec_e59;
use crate::{encode_to_vec, EncoderConfig, RateMode};

/// `secs` of a mix that changes halfway (quiet tone, then noise and clicks — SHORT
/// granules) at `fs`, `nch` channels.
fn sig(fs: usize, nch: usize, secs: usize, seed: u64) -> Vec<f32> {
    let n = fs * secs;
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(nch * n);
    for t in 0..n {
        let ph = 2.0 * core::f32::consts::PI * 440.0 * t as f32 / fs as f32;
        let late = t > n / 2;
        let k = t % (fs / 4);
        let click = if late && k < 200 {
            0.5 * (-(k as f32) / 40.0).exp() * rng.gauss()
        } else {
            0.0
        };
        let v = 0.2 * ph.sin() + if late { 0.05 } else { 0.002 } * rng.gauss() + click;
        out.push(v);
        if nch == 2 {
            out.push(0.8 * v + 0.01 * rng.gauss());
        }
    }
    out
}

fn cfg(fs: u32, nch: u8, mode: RateMode) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, 128);
    c.mode = mode;
    // E-60: the tape is the `no_v1_light` path's.
    c.overrides.no_v1_light = true;
    c
}

const V1: RateMode = RateMode::Vbr { quality: 1 };

/// The taped V1 default = the untaped reference (both passes run the model), byte for byte,
/// on stereo and mono, 44.1, 48 and 32 kHz; `encode_to_vec` is the taped form.
#[test]
fn e59_taped_v1_is_the_untaped_bytes() {
    for (fs, nch, seed) in [
        (44_100, 2, 0x5901),
        (44_100, 1, 0x5902),
        (48_000, 2, 0x5903),
        (32_000, 2, 0x5904),
    ] {
        let pcm = sig(fs as usize, usize::from(nch), 3, seed);
        let c = cfg(fs, nch, V1);
        let (taped, heap) = encode_to_vec_e59(c, &pcm, true).unwrap();
        let (untaped, none) = encode_to_vec_e59(c, &pcm, false).unwrap();
        assert!(heap > 0 && none == 0, "{fs} {nch}: {heap} {none}");
        assert_eq!(taped, untaped, "{fs} Hz {nch} ch");
        assert_eq!(encode_to_vec(c, &pcm).unwrap(), taped, "{fs} Hz {nch} ch");
    }
}

/// No tape off the V1 G-k path: other VBR qualities, CBR, ABR, LSF V1 (if it codes) and V1 with the
/// G-k switch off.
#[test]
fn e59_no_tape_off_v1() {
    let pcm = sig(44_100, 2, 1, 0x5905);
    for mode in [
        RateMode::Vbr { quality: 0 },
        RateMode::Vbr { quality: 2 },
        RateMode::Cbr { kbps: 128 },
        RateMode::Abr { kbps: 128 },
    ] {
        let (_, heap) = encode_to_vec_e59(cfg(44_100, 2, mode), &pcm, true).unwrap();
        assert_eq!(heap, 0, "{mode:?}");
    }
    // LSF V1: refused today; if it codes, it codes without a tape.
    let lsf = sig(22_050, 2, 1, 0x5906);
    if let Ok((_, heap)) = encode_to_vec_e59(cfg(22_050, 2, V1), &lsf, true) {
        assert_eq!(heap, 0, "LSF V1");
    }
    let mut off = cfg(44_100, 2, V1);
    off.overrides.no_vbr_v1_gk = true;
    let (_, heap) = encode_to_vec_e59(off, &pcm, true).unwrap();
    assert_eq!(heap, 0, "V1 G-k off");
}

/// The tape heap stays within 1 MB per minute of audio (17 §10.18.2's memory rule) on a
/// signal with SHORT granules, stereo and mono.
#[test]
fn e59_tape_heap_per_minute() {
    for nch in [2u8, 1] {
        let secs = 4;
        let pcm = sig(44_100, usize::from(nch), secs, 0x5907);
        let (_, heap) = encode_to_vec_e59(cfg(44_100, nch, V1), &pcm, true).unwrap();
        let per_min = heap as f64 * 60.0 / secs as f64;
        assert!(per_min <= 1.0e6, "{nch} ch: {heap} B → {per_min:.0} B/min");
    }
}
