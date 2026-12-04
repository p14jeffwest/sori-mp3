//! E-54 ① (D-0349): the count-only first pass of `encode_to_vec` counts the same bytes as
//! the writing pass it replaced (the frames drained and summed, tag frame included), on
//! every rate mode, stream version, channel count and with the CRC word.

extern crate std;

use std::vec::Vec;

use crate::stream::{count_bytes, Encoder};
use crate::{EncoderConfig, InfoTagMode, RateMode};

/// The pre-E-54 first pass: write every frame, drain and sum.
fn count_bytes_ref(mut enc: Encoder, pcm: &[f32]) -> u64 {
    let mut sink = Vec::new();
    let mut n = 0u64;
    for c in pcm.chunks(4096) {
        enc.push(c).unwrap();
        n += enc.drain_into(&mut sink) as u64;
        sink.clear();
    }
    enc.flush().unwrap();
    n + enc.drain_into(&mut sink) as u64
}

/// Seeded test signal: two drifting tones, noise, a click train and a silent stretch.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn signal(fs: u32, ch: usize, secs: f32, seed: u64) -> Vec<f32> {
    let n = (fs as f32 * secs) as usize;
    let mut s = seed;
    let mut out = Vec::with_capacity(n * ch);
    for i in 0..n {
        let t = i as f32 / fs as f32;
        for c in 0..ch {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            let noise = ((s >> 40) as f32 / (1u64 << 24) as f32 - 0.5) * 0.2;
            let f = 220.0 * (1.0 + c as f32) + 300.0 * t;
            let tone = 0.4 * libm_sin(2.0 * core::f32::consts::PI * f * t)
                + 0.2 * libm_sin(2.0 * core::f32::consts::PI * 3.1 * f * t);
            let click = if i % (fs as usize / 3) < 40 { 0.8 } else { 0.0 };
            let quiet = if (t * 2.0) as usize % 5 == 3 {
                0.0
            } else {
                1.0
            };
            out.push(quiet * (tone + noise + click));
        }
    }
    out
}

/// `sin` by a short Taylor series after range reduction (test signal only).
fn libm_sin(x: f32) -> f32 {
    let tau = 2.0 * core::f32::consts::PI;
    let mut y = x % tau;
    if y > core::f32::consts::PI {
        y -= tau;
    }
    let y2 = y * y;
    y * (1.0 - y2 / 6.0 * (1.0 - y2 / 20.0 * (1.0 - y2 / 42.0 * (1.0 - y2 / 72.0))))
}

#[test]
fn e54_count_only_matches_written_bytes() {
    let modes = [
        RateMode::Cbr { kbps: 128 },
        RateMode::Cbr { kbps: 32 },
        RateMode::Vbr { quality: 0 },
        RateMode::Vbr { quality: 1 },
        RateMode::Vbr { quality: 5 },
        RateMode::Vbr { quality: 9 },
        RateMode::Abr { kbps: 128 },
    ];
    let mut n = 0;
    for (fs, ch) in [
        (44_100, 2u8),
        (44_100, 1),
        (32_000, 2),
        (22_050, 2),
        (16_000, 1),
    ] {
        let pcm = signal(fs, usize::from(ch), 1.3, 0x5eed ^ u64::from(fs));
        for mode in modes {
            for (crc, tag) in [
                (false, InfoTagMode::Placeholder),
                (true, InfoTagMode::Placeholder),
                (false, InfoTagMode::None),
            ] {
                let mut cfg = EncoderConfig::cbr(fs, ch, 64);
                cfg.mode = mode;
                cfg.crc = crc;
                cfg.info_tag = tag;
                let Ok(a) = Encoder::new(cfg) else { continue };
                let b = Encoder::new(cfg).unwrap();
                let want = count_bytes_ref(b, &pcm);
                assert_eq!(
                    count_bytes(a, &pcm).unwrap(),
                    want,
                    "{fs} {ch} {mode:?} crc {crc} {tag:?}"
                );
                n += 1;
            }
        }
    }
    assert!(n >= 75, "{n} configurations");
}
