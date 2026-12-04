//! 18 §7 ②: the core resampler gives the same output as the Gopang (gopang.app)
//! resampler it was ported from — golden files in `tests/data/resample/`
//! (see the README there).
#![cfg(feature = "resample")]
#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]

use sori_mp3_core::resample::Resampler;

/// Input generator — the same code made the golden files.
const FRAMES: usize = 4096;
fn signal(kind: &str, rate: u32, ch: usize) -> Vec<f32> {
    let fs = f64::from(rate);
    let mut v = Vec::with_capacity(FRAMES * ch);
    let mut x: u64 = 0x5EED_1234_ABCD_0001;
    for i in 0..FRAMES {
        let t = i as f64 / fs;
        for c in 0..ch {
            let s = match kind {
                "sine" => {
                    if c == 0 {
                        0.5 * (std::f64::consts::TAU * 997.0 * t).sin()
                    } else {
                        0.3 * (std::f64::consts::TAU * 1499.0 * t + 0.5).sin()
                    }
                }
                "chirp" => {
                    let (f0, f1, dur) = (50.0, 0.95 * fs / 2.0, FRAMES as f64 / fs);
                    let ph = std::f64::consts::TAU * (f0 * t + (f1 - f0) * t * t / (2.0 * dur));
                    if c == 0 {
                        0.5 * ph.sin()
                    } else {
                        -0.4 * ph.sin()
                    }
                }
                _ => {
                    x = x
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1_442_695_040_888_963_407);
                    ((x >> 40) as f64 / (1u64 << 24) as f64) - 0.5
                }
            };
            v.push(s as f32);
        }
    }
    v
}

#[test]
fn same_output_as_gopang_7ee7bb3() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/resample");
    let pairs = [
        (44_100u32, 48_000u32),
        (48_000, 44_100),
        (44_100, 22_050),
        (48_000, 32_000),
        (32_000, 48_000),
        (96_000, 48_000),
        (8_000, 16_000),
    ];
    let (mut files, mut identical, mut worst) = (0, 0, 0.0f32);
    for (fr, to) in pairs {
        for ch in [1u8, 2] {
            for kind in ["sine", "chirp", "noise"] {
                let x = signal(kind, fr, usize::from(ch));
                let mut r = Resampler::new(fr, to, ch).unwrap();
                let mut out = Vec::new();
                r.push(&x, &mut out);
                r.finish(&mut out);
                let path = format!("{dir}/{fr}_{to}_{ch}ch_{kind}.f32");
                let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
                let gold: Vec<f32> = bytes
                    .chunks_exact(4)
                    .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                    .collect();
                assert_eq!(out.len(), gold.len(), "{path}: length");
                let d = out
                    .iter()
                    .zip(&gold)
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0f32, f32::max);
                assert!(d <= 1e-6, "{path}: max |Δ| = {d:e}");
                worst = worst.max(d);
                files += 1;
                if out
                    .iter()
                    .zip(&gold)
                    .all(|(a, b)| a.to_bits() == b.to_bits())
                {
                    identical += 1;
                }
            }
        }
    }
    println!("golden: {identical}/{files} files bit-identical, max |Δ| = {worst:e}");
    assert_eq!(files, 42);
}
