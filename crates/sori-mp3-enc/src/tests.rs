//! Unit tests of the E-01 front end (design 08 §8 ②): analysis → inversion → MDCT →
//! encoder butterflies → the decoder's real code path (alias reduction → IMDCT/overlap →
//! frequency inversion → synthesis) gives the input back, delayed by 1057 samples.

#![allow(
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]

extern crate std;

use alloc::vec::Vec;

use sori_mp3_dec::hybrid::{HybridBlock, HybridState};
use sori_mp3_dec::synth::SynthState;

use crate::analysis::Analysis;
use crate::encoder::CODEC_DELAY;
use crate::hybrid::{GranuleSubbands, Hybrid};
use crate::{encode_to_vec, EncoderConfig};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// Uniform in [−0.5, 0.5).
    fn uniform(&mut self) -> f32 {
        ((self.next() >> 40) as f32 / (1u64 << 24) as f32) - 0.5
    }
}

/// A chord of five harmonic notes with slow vibrato and a note change — "music-like".
fn chord(n: usize, fs: f32) -> Vec<f32> {
    let notes = [220.0f32, 277.18, 329.63, 440.0, 659.25];
    (0..n)
        .map(|i| {
            let t = i as f32 / fs;
            let mut v = 0.0f32;
            for (k, &f) in notes.iter().enumerate() {
                let f = if t > 0.5 && k == 2 { f * 1.0595 } else { f };
                for h in 1..4 {
                    let ph = 2.0 * core::f32::consts::PI * f * h as f32 * t
                        + 0.3 * (2.0 * core::f32::consts::PI * 5.0 * t).sin();
                    v += 0.06 / h as f32 * ph.sin();
                }
            }
            v
        })
        .collect()
}

fn snr_db(x: &[f32], y: &[f32], delay: usize, lo: usize, hi: usize) -> f64 {
    let (mut sig, mut err) = (0.0f64, 0.0f64);
    for n in lo..hi {
        let a = f64::from(x[n]);
        let d = f64::from(y[n + delay]) - a;
        sig += a * a;
        err += d * d;
    }
    10.0 * (sig / err.max(1e-300)).log10()
}

/// Encoder front end + decoder back end without quantisation, one channel.
fn front_end_round_trip(x: &[f32]) -> Vec<f32> {
    let mut ana = Analysis::new();
    let mut hyb = Hybrid::new();
    let mut dh = HybridState::new();
    let mut ds = SynthState::new();
    let mut out = Vec::with_capacity(x.len());
    for g in x.chunks_exact(576) {
        let mut sub: GranuleSubbands = [[0.0; 32]; 18];
        for (t, s) in sub.iter_mut().enumerate() {
            let slot: [f32; 32] = core::array::from_fn(|j| g[32 * t + j]);
            *s = ana.slot(&slot);
        }
        let mut xr = hyb.granule_long(&sub);
        let sbs = dh.granule(0, &mut xr, HybridBlock::Long(0));
        out.extend_from_slice(&ds.granule(0, &sbs));
    }
    out
}

#[test]
fn front_end_round_trip_delay_1057_snr_80db() {
    let ngr = 40;
    let mut rng = Rng(0x0123_4567_89ab_cdef);
    let noise: Vec<f32> = (0..576 * ngr).map(|_| rng.uniform()).collect();
    let music = chord(576 * ngr, 44_100.0);
    for (name, x) in [("noise", noise), ("chord", music)] {
        let y = front_end_round_trip(&x);
        let lo = 2000;
        let hi = x.len() - CODEC_DELAY - 600;
        // The best integer delay is 1057 …
        let best = (1000..1100)
            .max_by(|&a, &b| {
                snr_db(&x, &y, a, lo, hi)
                    .partial_cmp(&snr_db(&x, &y, b, lo, hi))
                    .unwrap()
            })
            .unwrap();
        assert_eq!(best, CODEC_DELAY, "{name}");
        // … and the reconstruction is near-perfect (design script: 84.3 dB).
        let snr = snr_db(&x, &y, CODEC_DELAY, lo, hi);
        std::println!("front end round trip {name}: delay {best}, SNR {snr:.1} dB");
        assert!(snr >= 80.0, "{name}: {snr:.1} dB");
    }
}

#[test]
fn deterministic_bytes() {
    let x = chord(44_100 / 4, 44_100.0);
    let st: Vec<f32> = x.iter().flat_map(|&v| [v, -0.5 * v]).collect();
    let cfg = EncoderConfig::cbr(44_100, 2, 128).with_output_rate(crate::RateSelect::Input);
    let a = encode_to_vec(cfg, &st).unwrap();
    let b = encode_to_vec(cfg, &st).unwrap();
    assert_eq!(a, b);
}
