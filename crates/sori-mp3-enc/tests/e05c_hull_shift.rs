//! Task E-05c (design 09 §6.1.1): `Overrides::hull_shift`. `HullShift::Centered` gives the
//! bytes of E-05b's `QuantSearch::Hull` (FNV-1a fingerprints taken from main `8b4ef4c` with
//! `quant_search = Hull` and this file's inputs), and with `QuantSearch::Gain` no
//! `hull_shift` value changes a byte. Inputs use `+ − ×` only, so they are the same on
//! every IEEE-754 target.

// D-0138 ①: the experiment-value tests (and their helpers) need `experiments`.
#![cfg_attr(not(feature = "experiments"), allow(dead_code, unused_imports))]
#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]

use sori_mp3_enc::lab::HullShift;
use sori_mp3_enc::lab::{encode_to_vec, EncoderConfig, QuantSearch};

/// E-06f (D-0172): `EncoderConfig::cbr` with the default before `MsRule` + α ½
/// (`ms_stereo = LrOnly`, `quant_shape = Mask`) — the fingerprints here predate it.
fn cbr(fs: u32, nch: u8, kbps: u16) -> EncoderConfig {
    let mut c =
        EncoderConfig::cbr(fs, nch, kbps).with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
    c.overrides.ms_stereo = sori_mp3_enc::lab::MsStereo::LrOnly;
    c.overrides.quant_shape = sori_mp3_enc::lab::QuantShape::Mask;
    c
}

/// FNV-1a 64.
fn fnv(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Noise through a one-pole low-pass plus a triangle wave, interleaved.
fn signal(n: usize, nch: usize, seed: u64) -> Vec<f32> {
    let mut s = seed;
    let mut lp = [0.0f32; 2];
    let mut out = Vec::with_capacity(n * nch);
    for i in 0..n {
        for (ch, l) in lp.iter_mut().enumerate().take(nch) {
            s = s
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let u = ((s >> 33) % 20_001) as f32 / 10_000.0 - 1.0;
            *l = 0.7 * *l + 0.3 * u;
            let p = ((i * (3 + ch)) % 200) as f32 / 100.0 - 1.0;
            let tri = if p < 0.0 { -p } else { p } - 0.5;
            out.push(0.15 * *l + 0.05 * u + 0.3 * tri);
        }
    }
    out
}

/// `(fs, channels, kbps)` and the E-05b (main `8b4ef4c`) fingerprint of the Hull encode.
const CENTERED: [(u32, usize, u16, u64); 6] = [
    (44_100, 2, 128, 0x8e23_0a40_5576_8ad3),
    (44_100, 1, 64, 0xba44_4276_166e_0e46),
    (48_000, 2, 64, 0xc9cb_7215_2e34_6c98),
    (48_000, 2, 128, 0xceae_1f42_4e13_603b),
    (32_000, 2, 96, 0x811a_0a9d_a01b_b512),
    (32_000, 1, 128, 0x8bf8_ffd1_4110_f984),
];

fn hull_encode(fs: u32, nch: usize, kbps: u16, edit: impl Fn(&mut EncoderConfig)) -> Vec<u8> {
    let mut cfg = cbr(fs, nch as u8, kbps);
    cfg.overrides.block_switching = false; // E-04g: the fingerprints predate D-0126
    cfg.overrides.quant_search = QuantSearch::Hull;
    cfg.overrides.hull_gg1 = sori_mp3_enc::lab::HullGg1::Linear; // D-0122: the pre-E-05e start
    edit(&mut cfg);
    encode_to_vec(
        cfg,
        &signal(fs as usize / 2, nch, u64::from(fs) + kbps as u64),
    )
    .unwrap()
}

const ALL: [HullShift; 5] = [
    HullShift::Centered,
    HullShift::Zero,
    HullShift::SlackRerun,
    HullShift::Headroom,
    HullShift::ErrorAdaptive,
];

#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn centered_is_e05b() {
    for (fs, nch, kbps, want) in CENTERED {
        let b = hull_encode(fs, nch, kbps, |c| {
            c.overrides.hull_shift = HullShift::Centered;
        });
        assert_eq!(fnv(&b), want, "{fs} Hz {nch} ch {kbps} kbps");
    }
}

#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn hull_default_is_zero() {
    // D-0109: the Hull path's default window shift is (A) `Zero`.
    assert_eq!(cbr(44_100, 2, 128).overrides.hull_shift, HullShift::Zero);
    let (fs, nch, kbps, _) = CENTERED[3];
    let a = hull_encode(fs, nch, kbps, |_| {});
    let b = hull_encode(fs, nch, kbps, |c| {
        c.overrides.hull_shift = HullShift::Zero;
    });
    assert_eq!(a, b);
}

#[test]
fn gain_path_ignores_hull_shift() {
    for (fs, nch, kbps, _) in CENTERED {
        let pcm = signal(fs as usize / 2, nch, 7);
        let base = encode_to_vec(cbr(fs, nch as u8, kbps), &pcm).unwrap();
        for m in ALL {
            let mut c = cbr(fs, nch as u8, kbps);
            c.overrides.hull_shift = m;
            assert_eq!(
                encode_to_vec(c, &pcm).unwrap(),
                base,
                "{m:?} {fs} {nch} {kbps}"
            );
        }
    }
}
