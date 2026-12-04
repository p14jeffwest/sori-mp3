//! D-06 / D-07: synthesis filterbank against test-only `f64` references (design 05 §5 ②③).
//!
//! ② the `f32` synthesis vs an `f64` synthesis with `std` `cos` on random subband
//!   input `|S| ≤ 1`: RMS(Δ)/RMS(ref) ≤ 1e-6 and every |Δ| ≤ 2⁻¹⁸ (design 05 §4.3) — the
//!   fast default path always, the slow reference with the `reference` feature.
//! ③ round trip: `f64` analysis filterbank (Annex C, Figure C.4, `C = D / 32`) followed by
//!   our (fast) `f32` synthesis: delay 481 samples, SNR ≥ 80 dB.

// Uses the heap API (`decode_all`, `Decoder::push`, …); the heap-free build is covered by
// `tests/noalloc_identity.rs` (task D-13).
#![cfg(feature = "alloc")]
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::needless_range_loop,
    clippy::many_single_char_names
)]

use std::f64::consts::PI;

use sori_mp3_core::synth::D_K;
use sori_mp3_dec::synth::SynthChannel;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// Uniform in [−a, a].
    fn uniform(&mut self, a: f64) -> f64 {
        ((self.next() >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0) * a
    }
}

fn d64() -> Vec<f64> {
    D_K.iter().map(|&k| f64::from(k) / 65536.0).collect()
}

/// `f64` Figure A.2 with `std` `cos`.
struct Synth64 {
    v: Vec<f64>,
    n: Vec<[f64; 32]>,
    d: Vec<f64>,
}

impl Synth64 {
    fn new() -> Self {
        let n = (0..64)
            .map(|i| {
                core::array::from_fn(|k| ((16 + i) as f64 * (2 * k + 1) as f64 * PI / 64.0).cos())
            })
            .collect();
        Self {
            v: vec![0.0; 1024],
            n,
            d: d64(),
        }
    }
    fn step(&mut self, s: &[f64; 32]) -> [f64; 32] {
        self.v.copy_within(0..960, 64);
        for i in 0..64 {
            self.v[i] = (0..32).map(|k| self.n[i][k] * s[k]).sum();
        }
        let mut out = [0.0; 32];
        for j in 0..32 {
            for i in 0..16 {
                let vi = 128 * (i / 2) + if i % 2 == 0 { j } else { 96 + j };
                out[j] += self.v[vi] * self.d[j + 32 * i];
            }
        }
        out
    }
}

/// Run `step` against [`Synth64`] on 6000 random steps; returns (RMS ratio, max |Δ|).
fn vs_f64(mut step: impl FnMut(&[f32; 32]) -> [f32; 32]) -> (f64, f64) {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut r = Synth64::new();
    let (mut err2, mut ref2, mut max_d) = (0.0f64, 0.0f64, 0.0f64);
    // Several scales so that small and full-range signals are both covered.
    for k in 0..6000 {
        let a = [1.0, 0.1, 1.0, 1e-3][k / 1500];
        let s64: [f64; 32] = core::array::from_fn(|_| rng.uniform(a));
        let s32: [f32; 32] = core::array::from_fn(|k| s64[k] as f32);
        // Reference on the same (f32-rounded) input.
        let s64r: [f64; 32] = core::array::from_fn(|k| f64::from(s32[k]));
        let got = step(&s32);
        let want = r.step(&s64r);
        for j in 0..32 {
            let d = f64::from(got[j]) - want[j];
            err2 += d * d;
            ref2 += want[j] * want[j];
            max_d = max_d.max(d.abs());
        }
    }
    ((err2 / ref2).sqrt(), max_d)
}

#[test]
fn fast_f32_vs_f64_reference() {
    let mut ch = SynthChannel::new();
    let (ratio, max_d) = vs_f64(|s| ch.step(s));
    println!(
        "fast: RMS ratio {ratio:.3e}, max |Δ| {max_d:.3e} (2^-18 = {:.3e})",
        2f64.powi(-18)
    );
    assert!(ratio <= 1e-6, "RMS ratio {ratio}");
    assert!(max_d <= 2f64.powi(-18), "max |Δ| {max_d}");
}

#[cfg(feature = "reference")]
#[test]
fn slow_f32_vs_f64_reference() {
    use sori_mp3_dec::synth::{synth_step, V_LEN};
    let mut v = [0.0f32; V_LEN];
    let (ratio, max_d) = vs_f64(|s| synth_step(s, &mut v));
    println!(
        "slow: RMS ratio {ratio:.3e}, max |Δ| {max_d:.3e} (2^-18 = {:.3e})",
        2f64.powi(-18)
    );
    assert!(ratio <= 1e-6, "RMS ratio {ratio}");
    assert!(max_d <= 2f64.powi(-18), "max |Δ| {max_d}");
}

#[test]
fn analysis_then_synthesis_round_trip() {
    const DELAY: usize = 481;
    let frames = 300;
    let c: Vec<f64> = d64().iter().map(|d| d / 32.0).collect();
    let m: Vec<[f64; 64]> = (0..32)
        .map(|i| {
            core::array::from_fn(|k| ((2 * i + 1) as f64 * (k as f64 - 16.0) * PI / 64.0).cos())
        })
        .collect();
    let mut rng = Rng(1);
    let x: Vec<f64> = (0..32 * frames).map(|_| rng.uniform(0.5)).collect();
    let mut xa = vec![0.0f64; 512];
    let mut ch = SynthChannel::new();
    let mut y = Vec::with_capacity(x.len());
    for t in (0..x.len()).step_by(32) {
        // Analysis, Figure C.4: shift by 32, newest sample at X[0].
        xa.copy_within(0..480, 32);
        for i in 0..32 {
            xa[i] = x[t + 31 - i];
        }
        let z: Vec<f64> = (0..512).map(|i| c[i] * xa[i]).collect();
        let yy: [f64; 64] = core::array::from_fn(|i| (0..8).map(|j| z[i + 64 * j]).sum());
        let s: [f32; 32] =
            core::array::from_fn(|i| (0..64).map(|k| m[i][k] * yy[k]).sum::<f64>() as f32);
        y.extend(ch.step(&s).iter().map(|&p| f64::from(p)));
    }
    let snr = |delay: usize| {
        let (lo, hi) = (1000, x.len() - delay - 1000);
        let err: f64 = (lo..hi).map(|n| (y[n + delay] - x[n]).powi(2)).sum();
        let sig: f64 = (lo..hi).map(|n| x[n] * x[n]).sum();
        10.0 * (sig / err).log10()
    };
    let best = (400..560)
        .max_by(|&a, &b| snr(a).total_cmp(&snr(b)))
        .unwrap();
    let s = snr(DELAY);
    println!("round trip: best delay {best}, SNR at 481 = {s:.2} dB");
    assert_eq!(best, DELAY);
    assert!(s >= 80.0, "SNR {s}");
}
