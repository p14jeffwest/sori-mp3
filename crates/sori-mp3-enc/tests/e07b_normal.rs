//! Task E-07b (test role): checks of `Outer::Normal` from outside the crate.
//!
//! - Without the feature `experiments`, `Outer::Normal` is refused with
//!   `Unsupported(Feature::Experiments)` (D-0138 ①, E-13a pattern) — `e13a_experiments`
//!   does not list `Normal` (it needs `Hull`, so it cannot sit in that one-field list).
//! - With the feature, every granule/channel's `part2_3_length` read from the side info
//!   is ≤ 4095 (E-07b round trip condition), at 44.1/48/32 kHz × mono/stereo ×
//!   CBR 64/128/192, block switching on, on a signal with attacks; and SHORT blocks occur.
//!   (`e07b_tests::normal_round_trips` only bounds the frame total.)
//!
//! Without the feature: `cargo test -p sori-mp3-enc --release --test e07b_normal`.

#![cfg_attr(not(feature = "experiments"), allow(dead_code, unused_imports))]
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

use sori_mp3_core::{BlockType, FrameIter, InfoTag, SideInfo};
use sori_mp3_enc::lab::{encode_to_vec, EncoderConfig, HullGg1, Outer, QuantSearch};

/// Noise bursts every 0.3 s (decay 25 ms) plus a held 330 Hz tone, channel 2 2 ms later.
fn signal(seconds: f32, fs: u32, ch: usize) -> Vec<f32> {
    let mut s = 0x07b7u64;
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
        for off in [0.0f32, 0.002].iter().take(ch) {
            let ph = (t + off) % 0.3;
            let burst = 0.8 * (-ph / 0.025).exp() * uni();
            let tone = 0.2 * (2.0 * core::f32::consts::PI * 330.0 * t).sin();
            out.push(burst + tone);
        }
    }
    out
}

fn normal_cfg(fs: u32, ch: u8, kbps: u16) -> EncoderConfig {
    let mut c =
        EncoderConfig::cbr(fs, ch, kbps).with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
    c.overrides.quant_search = QuantSearch::Hull;
    c.overrides.hull_gg1 = HullGg1::Search;
    c.overrides.outer = Outer::Normal;
    c
}

#[cfg(not(feature = "experiments"))]
#[test]
fn normal_refused_without_the_feature() {
    for c in [normal_cfg(44_100, 2, 128), {
        let mut c = EncoderConfig::cbr(44_100, 2, 128)
            .with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
        c.overrides.outer = Outer::Normal;
        c
    }] {
        assert_eq!(
            sori_mp3_enc::Encoder::new(c).err(),
            Some(sori_mp3_enc::EncodeError::Unsupported(
                sori_mp3_enc::lab::Feature::Experiments
            ))
        );
    }
}

/// (`part2_3_length` per granule/channel, SHORT granule/channel count), Info frame skipped.
fn side(mp3: &[u8]) -> (Vec<u32>, usize) {
    let (mut v, mut short) = (Vec::new(), 0usize);
    for (k, f) in FrameIter::new(mp3).enumerate() {
        if k == 0 && InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
            continue;
        }
        let si = SideInfo::parse_frame(&f.header, f.bytes).expect("side info");
        for gr in 0..usize::from(si.granules()) {
            for c in 0..usize::from(f.header.channels()) {
                let g = &si.gr[gr][c];
                v.push(u32::from(g.part2_3_length));
                if g.window_switching_flag && g.block_type == BlockType::Short {
                    short += 1;
                }
            }
        }
    }
    (v, short)
}

#[cfg(feature = "experiments")]
#[test]
fn normal_part23_within_field() {
    for fs in [44_100u32, 48_000, 32_000] {
        for ch in [1u8, 2] {
            let pcm = signal(1.0, fs, usize::from(ch));
            for kbps in [64u16, 128, 192] {
                let mp3 = encode_to_vec(normal_cfg(fs, ch, kbps), &pcm).unwrap();
                let (p23, short) = side(&mp3);
                assert!(!p23.is_empty());
                let max = *p23.iter().max().unwrap();
                assert!(max <= 4095, "{fs} {ch} {kbps}: part2_3_length {max}");
                assert!(short > 0, "{fs} {ch} {kbps}: no SHORT granule");
            }
        }
    }
}
