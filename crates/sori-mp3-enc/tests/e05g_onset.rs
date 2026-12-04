//! Task E-05g (T-40 finding G, D-0141 ①): `QuantSearch::Hull` + `HullGg1::Log` must not code a
//! loud onset granule as all zero. On a synthetic clapping signal (noise bursts + a decaying
//! 3-partial tone over a −85 dBFS floor), 44.1/48 kHz × mono/stereo × CBR 64/96/128 with
//! block switching off: no granule/channel where the `Search` start spends more than 500 bits
//! is coded with `part2_3_length = 0` by `Log`. Before E-05g the same signal gave such zeros
//! (`e05g_tests::e05g_synth_reproduces_before_fix` checks that inside the crate).

// D-0138 ①: `QuantSearch::Hull` is an experiment value.
#![cfg_attr(not(feature = "experiments"), allow(dead_code, unused_imports))]
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

use sori_mp3_core::{FrameIter, InfoTag, SideInfo};
use sori_mp3_enc::lab::{encode_to_vec, EncoderConfig, HullGg1, QuantSearch};

/// Every 0.35 s a noise burst (decay 30 ms, peak 0.8) plus a decaying 3-partial 440 Hz tone,
/// over a uniform floor (≈ −85 dBFS); channel 2 is 3 ms later. Interleaved.
fn onset_signal(seconds: f32, fs: u32, ch: usize) -> Vec<f32> {
    let (period, tau, amp) = (0.35f32, 0.03f32, 0.8f32);
    let mut s = 0xe059u64;
    let mut uni = move || {
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((s >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
    };
    let n = (seconds * fs as f32) as usize;
    let mut out = Vec::with_capacity(ch * n);
    for i in 0..n {
        let t = i as f32 / fs as f32;
        for off in [0.0f32, 0.003].iter().take(ch) {
            let ph = (t + off) % period;
            let env = (-ph / tau).exp();
            let tone = (1..=3)
                .map(|k| (2.0 * core::f32::consts::PI * 440.0 * k as f32 * ph).sin() / k as f32)
                .sum::<f32>();
            out.push(amp * env * (0.7 * uni() + 0.15 * tone) + 1e-4 * uni());
        }
    }
    out
}

/// `part2_3_length` per granule/channel in stream order (Info frame skipped).
fn p23(mp3: &[u8]) -> Vec<u32> {
    let mut v = Vec::new();
    for (k, f) in FrameIter::new(mp3).enumerate() {
        if k == 0 && InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
            continue;
        }
        let si = SideInfo::parse_frame(&f.header, f.bytes).expect("side info");
        for gr in 0..usize::from(si.granules()) {
            for c in 0..usize::from(f.header.channels()) {
                v.push(u32::from(si.gr[gr][c].part2_3_length));
            }
        }
    }
    v
}

fn encode(fs: u32, ch: usize, kbps: u16, gg1: HullGg1, pcm: &[f32]) -> Vec<u32> {
    let mut c = EncoderConfig::cbr(fs, ch as u8, kbps)
        .with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
    c.overrides.block_switching = false;
    c.overrides.quant_search = QuantSearch::Hull;
    c.overrides.hull_gg1 = gg1;
    p23(&encode_to_vec(c, pcm).unwrap())
}

#[cfg(feature = "experiments")]
#[test]
fn log_codes_no_loud_onset_as_zero() {
    for fs in [44_100u32, 48_000] {
        for ch in [1usize, 2] {
            let pcm = onset_signal(1.5, fs, ch);
            for kbps in [64u16, 96, 128] {
                let s = encode(fs, ch, kbps, HullGg1::Search, &pcm);
                let l = encode(fs, ch, kbps, HullGg1::Log, &pcm);
                assert_eq!(s.len(), l.len());
                let zeros: Vec<usize> = s
                    .iter()
                    .zip(&l)
                    .enumerate()
                    .filter(|&(_, (&a, &b))| a > 500 && b == 0)
                    .map(|(i, _)| i)
                    .collect();
                assert!(
                    zeros.is_empty(),
                    "{fs} ch{ch} {kbps}: Log zero where Search > 500 bits at {zeros:?}"
                );
            }
        }
    }
}
