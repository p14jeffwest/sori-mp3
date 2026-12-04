//! E-03b crate-internal tests: the psychoacoustic mask in the encoder, and the D-0071 X1
//! re-measurement (initialisation accuracy of the E-02 search under the reference model's
//! mask vs the temporary flat mask; task E-03b `## 결과`).

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

extern crate std;

use alloc::vec::Vec;
use std::println;

use crate::e02_tests::{signals, snr};
use crate::encoder::{frame_count, BlockMode, Config, FrameEncoder, GranuleLog, MaskSource};
use crate::stream::{encode_to_vec, EncoderConfig, Overrides};

/// Frame-by-frame E-02 placement (no reservoir) with the given mask source.
fn encode(
    pcm: &[f32],
    nch: u8,
    fs: u32,
    kbps: u16,
    mask: MaskSource,
) -> (Vec<u8>, Vec<GranuleLog>) {
    let mut cfg = Config::new(nch, fs, kbps).unwrap();
    cfg.mask = mask;
    // E-02/E-03b measure long blocks; block switching (E-04) is tested on its own.
    cfg.blocks = BlockMode::Long;
    let n = pcm.len() / usize::from(nch);
    let spf = cfg.samples_per_frame();
    let block = spf * usize::from(nch);
    let mut enc = FrameEncoder::new(cfg);
    let mut out = Vec::new();
    for f in 0..frame_count(n, spf) {
        let lo = (f * block).min(pcm.len());
        let hi = ((f + 1) * block).min(pcm.len());
        enc.encode_frame(&pcm[lo..hi], &mut out);
    }
    (out, core::mem::take(&mut enc.log))
}

fn stereo(x: &[f32]) -> Vec<f32> {
    x.iter()
        .zip(x.iter().skip(37))
        .flat_map(|(&a, &b)| [a, b])
        .collect()
}

/// The default configuration uses the model; `Overrides::flat_mask` brings the temporary
/// mask back (and changes the stream); LSF rates have no model (E-01 quantiser).
#[test]
fn default_mask_is_the_model() {
    let fs = 44_100u32;
    let x = stereo(&signals(fs as usize, fs as f32)[1].1);
    let cfg = EncoderConfig::cbr(fs, 2, 128).with_output_rate(crate::RateSelect::Input);
    assert!(FrameEncoder::psy_for(&Config::new(2, fs, 128).unwrap()).is_some());
    assert!(FrameEncoder::psy_for(&Config::new(2, 22_050, 64).unwrap()).is_none());
    let mut flat = cfg;
    flat.overrides = Overrides {
        flat_mask: true,
        ..Overrides::default()
    };
    let a = encode_to_vec(cfg, &x).unwrap();
    let b = encode_to_vec(flat, &x).unwrap();
    assert_ne!(a, b);
    // Same as the frame coder with the model mask (reservoir aside): both decode cleanly.
    assert!(snr(&x, &encode(&x, 2, fs, 128, MaskSource::Psy).0, 2) > 5.0);
}

/// D-0071 X1: quantisations per granule, start point `|R(gg1) − B|/B`, `scalefac_scale`
/// and part-2 share under the model's mask vs the flat mask (44.1 kHz stereo, the three
/// music-like signals of E-02). Reported, not asserted (R-03 §8 targets are a judgement for
/// `## 결과`, D-0071).
#[test]
fn x1_initialisation_statistics() {
    let fs = 44_100u32;
    let sig: Vec<Vec<f32>> = signals(fs as usize * 2, fs as f32)
        .into_iter()
        .map(|(_, x)| stereo(&x))
        .collect();
    for kbps in [64u16, 96, 128, 192] {
        for mask in [MaskSource::Flat, MaskSource::Psy] {
            let mut logs = Vec::new();
            let mut snr_sum = 0.0;
            for x in &sig {
                let (mp3, l) = encode(x, 2, fs, kbps, mask);
                snr_sum += snr(x, &mp3, 2);
                logs.extend(l);
            }
            let n = logs.len() as f64;
            let (mut q, mut qmax, mut w5, mut w10, mut meas, mut fb, mut scale) =
                (0u64, 0u32, 0u32, 0u32, 0u32, 0u32, 0u32);
            let (mut p2, mut used) = (0u64, 0u64);
            for g in &logs {
                q += u64::from(g.quantizations);
                qmax = qmax.max(g.quantizations);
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
            println!(
                "X1 44.1k st {kbps} {mask:?}: granules {n}, quant mean {:.2} max {qmax}, \
                 ±5% {:.1}% ±10% {:.1}%, fallback {fb}, scale=1 {:.1}%, part2 {:.1}%, SNR mean {:.2} dB",
                q as f64 / n,
                100.0 * f64::from(w5) / f64::from(meas.max(1)),
                100.0 * f64::from(w10) / f64::from(meas.max(1)),
                100.0 * f64::from(scale) / n,
                100.0 * p2 as f64 / used.max(1) as f64,
                snr_sum / sig.len() as f64,
            );
            assert!(logs.iter().all(|g| g.used <= g.budget));
        }
    }
}
