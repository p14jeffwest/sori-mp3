//! E-02 stream-level tests: E-02 vs E-01 round-trip SNR at the same bitrate, rate-control
//! statistics on music-like input (task E-02 `## 결과`).

#![allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::format_push_string,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

extern crate std;

use alloc::vec::Vec;
use std::println;

use sori_mp3_dec::decode::decode_stream;

use crate::encoder::{
    frame_count, BlockMode, Config, FrameEncoder, GranuleLog, Quantiser, CODEC_DELAY,
};
use crate::rate::{Analysed, BANDS};

/// Encode with an explicit rate mode; returns the stream and the per-granule log.
pub(crate) fn encode_with(
    pcm: &[f32],
    nch: u8,
    fs: u32,
    kbps: u16,
    rate: Quantiser,
) -> (Vec<u8>, Vec<GranuleLog>) {
    encode_masked(pcm, nch, fs, kbps, rate, None)
}

/// As [`encode_with`] with a mask replacing the flat one.
pub(crate) fn encode_masked(
    pcm: &[f32],
    nch: u8,
    fs: u32,
    kbps: u16,
    rate: Quantiser,
    mask: Option<fn(&Analysed, usize) -> [f32; BANDS]>,
) -> (Vec<u8>, Vec<GranuleLog>) {
    let mut cfg = Config::new(nch, fs, kbps).unwrap();
    cfg.rate = rate;
    // E-02/E-03b measure long blocks; block switching (E-04) is tested on its own.
    cfg.blocks = BlockMode::Long;
    let n = pcm.len() / usize::from(nch);
    let spf = cfg.samples_per_frame();
    let block = spf * usize::from(nch);
    let mut enc = FrameEncoder::new(cfg);
    enc.mask_override = mask;
    let mut out = Vec::new();
    for f in 0..frame_count(n, spf) {
        let lo = (f * block).min(pcm.len());
        let hi = ((f + 1) * block).min(pcm.len());
        enc.encode_frame(&pcm[lo..hi], &mut out);
    }
    (out, core::mem::take(&mut enc.log))
}

pub(crate) fn snr(pcm: &[f32], mp3: &[u8], nch: usize) -> f64 {
    let d = decode_stream(mp3);
    let n = pcm.len() / nch;
    let (mut s, mut e) = (0.0f64, 0.0f64);
    for i in 1152..n.saturating_sub(1152) {
        for c in 0..nch {
            let x = f64::from(pcm[i * nch + c]);
            let y = f64::from(d.pcm[(i + CODEC_DELAY) * nch + c]);
            s += x * x;
            e += (y - x) * (y - x);
        }
    }
    10.0 * (s / e.max(1e-300)).log10()
}

pub(crate) struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    pub fn uniform(&mut self) -> f32 {
        ((self.next() >> 40) as f32 / (1u64 << 24) as f32) - 0.5
    }
}

/// Music-like test signals (mono): `(name, samples)`.
pub(crate) fn signals(n: usize, fs: f32) -> Vec<(&'static str, Vec<f32>)> {
    use core::f32::consts::PI;
    let chord: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f32 / fs;
            let mut v = 0.0f32;
            for (k, &f) in [220.0f32, 277.18, 329.63, 440.0, 659.25].iter().enumerate() {
                let f = if t > 0.5 && k == 2 { f * 1.0595 } else { f };
                for h in 1..5 {
                    let ph = 2.0 * PI * f * h as f32 * t + 0.3 * (2.0 * PI * 5.0 * t).sin();
                    v += 0.06 / h as f32 * ph.sin();
                }
            }
            v
        })
        .collect();
    // Bright "pop": harmonics up to 10 kHz with 1/h roll-off, beats, pink-ish noise floor.
    let mut rng = Rng(77);
    let mut lp = 0.0f32;
    let pop: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f32 / fs;
            let mut v = 0.0f32;
            for &f in &[110.0f32, 164.8, 246.9] {
                let mut h = 1.0f32;
                while f * h < 10_000.0 {
                    v += 0.05 / h * (2.0 * PI * f * h * t).sin();
                    h += 1.0;
                }
            }
            let env = 0.5 + 0.5 * (2.0 * PI * 2.0 * t).sin().max(0.0);
            lp = 0.9 * lp + 0.1 * rng.uniform();
            v * env + 0.05 * lp + 0.01 * rng.uniform()
        })
        .collect();
    // Percussive: decaying noise bursts every 0.25 s over a bass tone.
    let mut rng = Rng(99);
    let drums: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f32 / fs;
            let ph = (t * 4.0).fract();
            let burst = (-(ph * 30.0)).exp() * rng.uniform() * 0.8;
            burst + 0.2 * (2.0 * PI * 55.0 * t).sin()
        })
        .collect();
    std::vec![("chord", chord), ("pop", pop), ("drums", drums)]
}

/// Experiment (D-0071): "white" mask — the same noise per line in every band (`M_b ∝ w_b`),
/// the MSE-optimal shape — to separate the mask's effect from the search's. Its level is
/// the temporary mask's total, `Σ M_b = FLAT_RATIO · Σ E_b`, so only the shape differs.
fn white_mask(an: &Analysed, row: usize) -> [f32; BANDS] {
    let w = |b: usize| {
        f32::from(
            sori_mp3_core::tables::SFB_LONG[row][b + 1] - sori_mp3_core::tables::SFB_LONG[row][b],
        )
    };
    let total: f32 = an.energy.iter().sum();
    core::array::from_fn(|b| crate::rate::FLAT_RATIO * total / 576.0 * w(b))
}

/// E-02 vs E-01 decode round-trip SNR and E-02 statistics (task E-02 `## 결과`).
/// D-0071: with the white mask the mean SNR over the music-like signals must stay within
/// 1 dB of E-01 for every configuration; the temporary-mask SNR is only reported.
#[test]
fn e02_vs_e01_snr_and_statistics() {
    for fs in [44_100u32, 48_000, 32_000] {
        let n = fs as usize * 2;
        let sig = signals(n, fs as f32);
        for nch in [1u8, 2] {
            for kbps in [64u16, 96, 128, 192] {
                if fs != 44_100 && (kbps != 128 || nch != 2) {
                    continue;
                }
                let (mut s1, mut s2, mut s3) = (0.0, 0.0, 0.0);
                let mut line = std::string::String::new();
                for (name, x) in &sig {
                    let pcm: Vec<f32> = if nch == 1 {
                        x.clone()
                    } else {
                        x.iter()
                            .zip(x.iter().skip(37))
                            .flat_map(|(&a, &b)| [a, b])
                            .collect()
                    };
                    let (a, la) = encode_with(&pcm, nch, fs, kbps, Quantiser::Flat);
                    let (b, lb) = encode_with(&pcm, nch, fs, kbps, Quantiser::Iso);
                    let (c, _) =
                        encode_masked(&pcm, nch, fs, kbps, Quantiser::Iso, Some(white_mask));
                    let (e1, e2) = (snr(&pcm, &a, nch.into()), snr(&pcm, &b, nch.into()));
                    let e3 = snr(&pcm, &c, nch.into());
                    s1 += e1;
                    s2 += e2;
                    s3 += e3;
                    let nmr = |l: &[GranuleLog]| {
                        let (n, s, o) = l.iter().fold((0u32, 0.0, 0u32), |a, g| {
                            (a.0 + g.nmr.0, a.1 + g.nmr.1, a.2 + g.nmr.2)
                        });
                        (s / f64::from(n), 100.0 * f64::from(o) / f64::from(n))
                    };
                    let (m1, o1) = nmr(&la);
                    let (m2, o2) = nmr(&lb);
                    line += &std::format!(
                        " {name} {e1:.1}/{e2:.1}/{e3:.1} [NMR {m1:.1}/{m2:.1} dB, >M {o1:.0}/{o2:.0} %]"
                    );
                }
                let (m1, m2, m3) = (s1 / 3.0, s2 / 3.0, s3 / 3.0);
                println!(
                    "SNR E-01/E-02/white {fs} Hz {nch} ch {kbps} kbps:{line} | mean {m1:.2}/{m2:.2}/{m3:.2} (white − E-01 {:+.2})",
                    m3 - m1
                );
                assert!(
                    m3 - m1 >= -1.0,
                    "white-mask SNR {m3:.2} dB more than 1 dB under E-01 {m1:.2} dB \
                     ({fs} Hz, {nch} ch, {kbps} kbps)"
                );
            }
        }
    }
}

/// Rate-control statistics on the music-like signals (task E-02 `## 결과` tables):
/// quantisation counts, start-point accuracy (R-03 §8 ①), fallbacks, part-2 share.
#[test]
fn e02_search_statistics() {
    for kbps in [64u16, 96, 128, 192] {
        let fs = 44_100u32;
        let mut logs = Vec::new();
        for (_, x) in signals(fs as usize * 2, fs as f32) {
            let pcm: Vec<f32> = x
                .iter()
                .zip(x.iter().skip(37))
                .flat_map(|(&a, &b)| [a, b])
                .collect();
            logs.extend(encode_with(&pcm, 2, fs, kbps, Quantiser::Iso).1);
        }
        let n = logs.len() as f64;
        let mut hist = [0u32; 24];
        let (mut w5, mut w10, mut meas, mut fb, mut scale, mut p2, mut used) =
            (0, 0, 0, 0, 0, 0u64, 0u64);
        for g in &logs {
            hist[(g.quantizations as usize).min(23)] += 1;
            fb += u32::from(g.fallback);
            scale += u32::from(g.scale);
            p2 += u64::from(g.part2);
            used += u64::from(g.used);
            if let Some(r) = g.r_at_gg1 {
                meas += 1;
                let rel = (f64::from(r) - f64::from(g.budget)).abs() / f64::from(g.budget);
                w5 += u32::from(rel <= 0.05);
                w10 += u32::from(rel <= 0.10);
            }
        }
        let mean = hist
            .iter()
            .enumerate()
            .map(|(q, &c)| q as f64 * f64::from(c))
            .sum::<f64>()
            / n;
        let max = hist.iter().rposition(|&c| c > 0).unwrap_or(0);
        println!(
            "E-02 stats 44.1k st {kbps}: granules {n}, quant mean {mean:.2} max {max} hist {:?}, \
             |R(gg1)−B|/B ≤5% {:.1}% ≤10% {:.1}%, fallback {fb}, scale=1 {:.1}%, part2 share {:.1}%",
            &hist[..=max],
            100.0 * f64::from(w5) / f64::from(meas),
            100.0 * f64::from(w10) / f64::from(meas),
            100.0 * f64::from(scale) / n,
            100.0 * p2 as f64 / used as f64,
        );
        assert!(logs.iter().all(|g| g.used <= g.budget));
    }
}
