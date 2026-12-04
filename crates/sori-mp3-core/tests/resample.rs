//! Resampler checks of design 18 §7 ③–⑦, ⑪, ⑬. Hand example ① and the
//! `no_std` maths ⑫ are unit tests in `src/resample.rs`; the Gopang golden ② is
//! `tests/resample_golden.rs`; the encoder side (⑦ stream, ⑧–⑩) is in the encoder crate.
#![cfg(feature = "resample")]
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]

use sori_mp3_core::resample::{ResampleError, Resampler};
use std::f64::consts::TAU;

fn run(input: &[f32], from: u32, to: u32, ch: u8, chunk: usize) -> Vec<f32> {
    let mut r = Resampler::new(from, to, ch).unwrap();
    let mut out = Vec::new();
    for c in input.chunks(chunk.max(1)) {
        r.push(c, &mut out);
    }
    r.finish(&mut out);
    out
}

fn sine(rate: u32, freq: f64, n: usize, amp: f64) -> Vec<f32> {
    (0..n)
        .map(|i| (amp * (i as f64 * freq * TAU / f64::from(rate)).sin()) as f32)
        .collect()
}

fn rms(x: impl Iterator<Item = f64>) -> f64 {
    let (s, n) = x.fold((0.0, 0usize), |(s, n), v| (s + v * v, n + 1));
    (s / n.max(1) as f64).sqrt()
}

fn db(x: f64) -> f64 {
    20.0 * x.log10()
}

/// Least-squares amplitude of a tone at `f` Hz in `y` (sampled at `fs`) over `range`.
fn tone_amp(y: &[f32], fs: u32, f: f64, range: std::ops::Range<usize>) -> f64 {
    let (mut ss, mut cc, mut sc, mut ys, mut yc) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for k in range {
        let w = TAU * f * k as f64 / f64::from(fs);
        let (s, c) = w.sin_cos();
        let v = f64::from(y[k]);
        ss += s * s;
        cc += c * c;
        sc += s * c;
        ys += v * s;
        yc += v * c;
    }
    let det = ss * cc - sc * sc;
    let a = (ys * cc - yc * sc) / det;
    let b = (yc * ss - ys * sc) / det;
    (a * a + b * b).sqrt()
}

/// ③ the Gopang sine checks: 1 kHz 44.1 → 48 kHz SNR > 80 dB against the ideal sine.
#[test]
fn upsampled_sine_snr_above_80_db() {
    let input = sine(44_100, 1000.0, 44_100, 0.5);
    let out = run(&input, 44_100, 48_000, 1, 4096);
    let ideal = sine(48_000, 1000.0, 48_000, 0.5);
    let err = rms((200..47_800).map(|i| f64::from(out[i] - ideal[i])));
    let sig = rms((200..47_800).map(|i| f64::from(ideal[i])));
    let snr = db(sig / err);
    println!("1 kHz 44.1 → 48 kHz SNR {snr:.1} dB");
    assert!(snr > 80.0, "SNR {snr:.1} dB");
}

/// ③ the Gopang down-sampling checks: 48 → 16 kHz, 6 kHz passes (|gain| < 0.1 dB),
/// 10 kHz is stopped (< −70 dB).
#[test]
fn downsampling_keeps_passband_and_blocks_aliases() {
    let n = 48_000;
    let full = 0.5 / 2f64.sqrt();
    let pass = run(&sine(48_000, 6000.0, n, 0.5), 48_000, 16_000, 1, 1000);
    let g = db(rms(pass[200..15_800].iter().map(|&v| f64::from(v))) / full);
    assert!(g.abs() < 0.1, "passband gain {g:.3} dB");
    let stop = run(&sine(48_000, 10_000.0, n, 0.5), 48_000, 16_000, 1, 1000);
    let l = db(rms(stop[200..15_800].iter().map(|&v| f64::from(v))) / full);
    assert!(l < -70.0, "stopband {l:.1} dB");
}

/// ③ 18 §4.2 targets on the seven conversions of 18 §4.1: passband ripple ≤ 0.1 dB to
/// 0.8 × the lower Nyquist; aliases of input tones at 1.05 / 1.1 / 1.2 × the output Nyquist
/// ≤ −50 / −85 / −85 dB (tones above the input Nyquist skipped).
#[test]
fn response_targets_on_encoder_ratios() {
    let pairs = [
        (44_100u32, 32_000u32),
        (44_100, 22_050),
        (48_000, 32_000),
        (48_000, 24_000),
        (48_000, 44_100),
        (44_100, 48_000),
        (32_000, 48_000),
    ];
    for (fr, to) in pairs {
        let n_in = (fr / 5) as usize; // 0.2 s
        let nyq_low = f64::from(fr.min(to)) / 2.0;
        let mut ripple = 0.0f64;
        for i in 1..=8 {
            let f = nyq_low * 0.1 * f64::from(i);
            let out = run(&sine(fr, f, n_in, 0.5), fr, to, 1, 4096);
            let m = out.len();
            let g = db(tone_amp(&out, to, f, 300..m - 300) / 0.5);
            ripple = ripple.max(g.abs());
        }
        assert!(ripple <= 0.1, "{fr}→{to}: ripple {ripple:.4} dB");
        let mut alias = Vec::new();
        if to < fr {
            let nyq_out = f64::from(to) / 2.0;
            for (mul, lim) in [(1.05, -50.0), (1.1, -85.0), (1.2, -85.0)] {
                let f = nyq_out * mul;
                if f >= f64::from(fr) / 2.0 {
                    continue;
                }
                let out = run(&sine(fr, f, n_in, 0.5), fr, to, 1, 4096);
                let m = out.len();
                let l =
                    db(rms(out[300..m - 300].iter().map(|&v| f64::from(v))) / (0.5 / 2f64.sqrt()));
                assert!(l <= lim, "{fr}→{to}: alias at {mul}·Nyq {l:.1} dB > {lim}");
                alias.push(l);
            }
        }
        println!("{fr}→{to}: ripple {ripple:.4} dB, alias {alias:.1?} dB");
    }
}

/// ④ log chirp 20 Hz → input Nyquist (10 s): level change ≤ 0.1 dB where the instantaneous
/// frequency is below 0.8 × the output Nyquist; output RMS ≤ −85 dB above 1.1 × it.
#[test]
fn log_chirp_passband_and_stopband() {
    for (fr, to) in [(44_100u32, 22_050u32), (48_000, 32_000)] {
        let fs = f64::from(fr);
        let (f0, f1, dur) = (20.0, fs / 2.0, 10.0);
        let n = (fs * dur) as usize;
        let k = (f1 / f0).ln();
        let phase = |t: f64| TAU * f0 * dur / k * ((t * k / dur).exp() - 1.0);
        let freq = |t: f64| f0 * (t * k / dur).exp();
        let amp = 0.5;
        let x: Vec<f32> = (0..n)
            .map(|i| (amp * phase(i as f64 / fs).sin()) as f32)
            .collect();
        let y = run(&x, fr, to, 1, 8192);
        let nyq_out = f64::from(to) / 2.0;
        let win = 0.05; // s
        let (mut worst_pass, mut worst_stop) = (0.0f64, f64::NEG_INFINITY);
        let mut t = 0.1;
        while t + win < dur - 0.05 {
            let (fa, fb) = (freq(t), freq(t + win));
            let xs = (t * fs) as usize..((t + win) * fs) as usize;
            let ys = (t * f64::from(to)) as usize..((t + win) * f64::from(to)) as usize;
            let xr = rms(x[xs].iter().map(|&v| f64::from(v)));
            let yr = rms(y[ys].iter().map(|&v| f64::from(v)));
            if fb < 0.8 * nyq_out && fa > 100.0 {
                worst_pass = worst_pass.max(db(yr / xr).abs());
            } else if fa > 1.1 * nyq_out {
                worst_stop = worst_stop.max(db(yr / (amp / 2f64.sqrt())));
            }
            t += win;
        }
        println!("chirp {fr}→{to}: pass |Δ| {worst_pass:.4} dB, stop {worst_stop:.1} dB");
        assert!(
            worst_pass <= 0.1,
            "{fr}→{to}: passband level {worst_pass:.3} dB"
        );
        assert!(
            worst_stop <= -85.0,
            "{fr}→{to}: stopband {worst_stop:.1} dB"
        );
    }
}

/// ⑤ impulse: zero delay (peak at the output frame nearest `n0·out/in`), symmetric to 1e-4
/// when on the output grid; DC 0.5 stays within 1e-4 away from the edges.
#[test]
fn impulse_peak_symmetry_and_dc() {
    for (fr, to) in [
        (32_000u32, 48_000u32),
        (44_100, 48_000),
        (48_000, 44_100),
        (48_000, 32_000),
        (44_100, 22_050),
        (16_000, 48_000),
    ] {
        let n = 2000;
        for n0 in [600usize, 777, 1001] {
            let mut x = vec![0f32; n];
            x[n0] = 1.0;
            let y = run(&x, fr, to, 1, 333);
            let ideal = n0 as f64 * f64::from(to) / f64::from(fr);
            let peak = y
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .unwrap()
                .0;
            assert_eq!(peak, ideal.round() as usize, "{fr}→{to} n0 {n0}");
            if (ideal - ideal.round()).abs() < 1e-9 {
                for d in 1..60 {
                    let diff = (y[peak + d] - y[peak - d]).abs();
                    assert!(diff <= 1e-4, "{fr}→{to} n0 {n0} d {d}: asym {diff:e}");
                }
            }
        }
        let y = run(&vec![0.5; 6000], fr, to, 1, 1000);
        let w = 2 * 24 * (fr / to.min(fr) + 1) as usize;
        for (i, &v) in y.iter().enumerate().take(y.len() - 2 * w).skip(2 * w) {
            assert!((v - 0.5).abs() < 1e-4, "{fr}→{to} DC at {i}: {v}");
        }
    }
}

/// ⑥ length `⌈n·out/in⌉`: the five Gopang cases and random pairs.
#[test]
fn lengths_are_exact() {
    for (from, to, n, want) in [
        (44_100, 48_000, 44_100, 48_000),
        (48_000, 16_000, 48_000, 16_000),
        (22_050, 44_100, 1001, 2002),
        (48_000, 44_100, 7, 7),
        (8000, 48_000, 3, 18),
    ] {
        let out = run(&vec![0.1; n * 2], from, to, 2, 333 * 2);
        assert_eq!(out.len(), want * 2, "{from}→{to} n={n}");
    }
    let rates = [
        8000u32, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 88_200, 96_000,
        37_800, 192_000,
    ];
    let mut s: u64 = 12345;
    let mut next = || {
        s = s.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        s >> 33
    };
    for _ in 0..60 {
        let fr = rates[(next() % rates.len() as u64) as usize];
        let to = rates[(next() % rates.len() as u64) as usize];
        if fr > 12 * to {
            continue;
        }
        let n = (next() % 3000) as usize;
        let ch = 1 + (next() % 2) as u8;
        let out = run(&vec![0.25; n * usize::from(ch)], fr, to, ch, 777);
        let want = (n as u64 * u64::from(to)).div_ceil(u64::from(fr));
        assert_eq!(out.len() as u64, want * u64::from(ch), "{fr}→{to} n={n}");
        let r = Resampler::new(fr, to, ch).unwrap();
        assert_eq!(r.output_len(n as u64), want);
    }
}

/// ⑦ chunk independence: chunks 1, 7, 333, 4096 and whole, including chunk lengths that
/// are not a multiple of the channel count.
#[test]
fn chunking_does_not_change_result() {
    let mut x = Vec::new();
    for i in 0..20_000 {
        let t = f64::from(i) / 44_100.0;
        x.push((0.4 * (TAU * 3000.0 * t).sin()) as f32);
        x.push((0.3 * (TAU * 517.0 * t).sin()) as f32);
    }
    for (fr, to) in [(44_100u32, 32_000u32), (44_100, 48_000), (44_100, 22_050)] {
        let one = run(&x, fr, to, 2, x.len());
        for chunk in [1usize, 7, 333, 4096, 2 * 4096] {
            let got = run(&x, fr, to, 2, chunk);
            assert!(
                got.iter()
                    .zip(&one)
                    .all(|(a, b)| a.to_bits() == b.to_bits())
                    && got.len() == one.len(),
                "{fr}→{to} chunk {chunk}"
            );
        }
        // Uneven chunks of varying length.
        let mut r = Resampler::new(fr, to, 2).unwrap();
        let mut out = Vec::new();
        let mut i = 0;
        let mut len = 1;
        while i < x.len() {
            let e = (i + len).min(x.len());
            r.push(&x[i..e], &mut out);
            i = e;
            len = len * 3 % 1001 + 1;
        }
        r.finish(&mut out);
        assert!(out
            .iter()
            .zip(&one)
            .all(|(a, b)| a.to_bits() == b.to_bits()));
        assert_eq!(out.len(), one.len());
        assert_eq!(r.frames_in(), 20_000);
        assert_eq!(r.frames_out() * 2, out.len() as u64);
    }
}

/// An odd trailing value is completed with zeros by `finish` (one more input frame).
#[test]
fn trailing_partial_frame_is_zero_padded() {
    let x = [0.1f32, 0.2, 0.3, 0.4, 0.5];
    let a = run(&x, 44_100, 32_000, 2, 5);
    let b = run(&[0.1, 0.2, 0.3, 0.4, 0.5, 0.0], 44_100, 32_000, 2, 6);
    assert_eq!(a, b);
}

/// ⑪ errors.
#[test]
fn constructor_errors() {
    for (i, o) in [(0u32, 44_100u32), (3999, 44_100), (384_001, 44_100)] {
        assert_eq!(
            Resampler::new(i, o, 1).unwrap_err(),
            ResampleError::InvalidRate(i)
        );
        assert_eq!(
            Resampler::new(o, i, 1).unwrap_err(),
            ResampleError::InvalidRate(i)
        );
    }
    assert_eq!(
        Resampler::new(192_000, 15_999, 1).unwrap_err(),
        ResampleError::InvalidRate(15_999)
    );
    assert!(Resampler::new(192_000, 16_000, 1).is_ok());
    assert!(Resampler::new(4000, 384_000, 1).is_ok());
    assert_eq!(
        Resampler::new(44_100, 48_000, 0).unwrap_err(),
        ResampleError::InvalidChannels(0)
    );
    assert_eq!(
        Resampler::new(44_100, 48_000, 9).unwrap_err(),
        ResampleError::InvalidChannels(9)
    );
    assert!(Resampler::new(44_100, 48_000, 8).is_ok());
}

/// ⑬ resampler alone ≥ 200× real time (native release, stereo 48 → 22.05 kHz, 106 taps).
/// `cargo test --release -p sori-mp3-core --features resample --test resample -- --ignored`
#[test]
#[ignore = "timing; run in release"]
fn speed_48k_to_22050_stereo() {
    let secs = 20usize;
    for (fr, to) in [(48_000u32, 22_050u32), (44_100, 32_000), (44_100, 48_000)] {
        let x: Vec<f32> = (0..fr as usize * secs * 2)
            .map(|i| ((i as f64 * 0.0123).sin() * 0.5) as f32)
            .collect();
        let mut best = f64::MAX;
        for _ in 0..5 {
            let t = std::time::Instant::now();
            let y = run(&x, fr, to, 2, 4096);
            best = best.min(t.elapsed().as_secs_f64());
            assert_eq!(y.len(), to as usize * secs * 2);
        }
        let xrt = secs as f64 / best;
        println!("{fr} → {to} stereo: {xrt:.0}× real time");
        if (fr, to) == (48_000, 22_050) {
            assert!(xrt >= 200.0, "{xrt:.0}×");
        }
    }
}
