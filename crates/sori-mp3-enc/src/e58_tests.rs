//! E-58 (D-0355, T-162 #1): a finite but huge input (|x| ≥ 1e28) used to drive the attack
//! detector's energies to `+Inf`, its background average to `+Inf` and `r = Inf/Inf = NaN`
//! for a whole granule, leaving the (b2) anchor at slot 0 — a debug panic in `gate_sums`
//! (release: a wrong ring slot). The background average `ē` now saturates at
//! `attack::E_SAT` and the granule's `max_t` starts at its first slot.

use crate::attack::Detector;
use crate::{encode_to_vec, EncoderConfig, RateMode};
use alloc::format;
use alloc::vec;
use alloc::vec::Vec;
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};

/// The T-162 #1 reproduction: 1228 samples of silence with two spikes of `v`.
fn spikes(v: f32, channels: usize) -> Vec<f32> {
    let mut pcm = vec![0f32; 1228 * channels];
    pcm[797 * channels] = v;
    pcm[1225 * channels] = v;
    pcm
}

fn configs() -> Vec<EncoderConfig> {
    let mut v = vec![
        EncoderConfig::cbr(44_100, 1, 64),
        EncoderConfig::cbr(44_100, 2, 128),
        EncoderConfig::cbr(22_050, 1, 32),
        EncoderConfig::cbr(48_000, 2, 320),
    ];
    for mode in [
        RateMode::Vbr { quality: 1 },
        RateMode::Vbr { quality: 5 },
        RateMode::Abr { kbps: 128 },
    ] {
        let mut c = EncoderConfig::cbr(44_100, 2, 128);
        c.mode = mode;
        v.push(c);
    }
    v
}

fn decode(mp3: &[u8]) -> sori_mp3_dec::stream::DecodedAll {
    decode_all(
        mp3,
        DecoderOptions {
            trim: Trim::Gapless,
            output_channels: None,
        },
    )
}

#[test]
fn huge_spikes_encode_and_decode() {
    for value in [1e28, 1e30, 1e38, f32::MAX, -f32::MAX] {
        for cfg in configs() {
            let ch = usize::from(cfg.channels);
            let tag = format!("{value:e} {} Hz {ch} ch {:?}", cfg.sample_rate, cfg.mode);
            let mp3 = encode_to_vec(cfg, &spikes(value, ch)).expect(&tag);
            assert!(!mp3.is_empty(), "{tag}");
            let d = decode(&mp3);
            assert!(
                d.flags
                    .iter()
                    .all(|(_, f)| !f.concealed && !f.main_data_missing),
                "{tag}: decode errors"
            );
            // Same length as silence (V5–V9 stereo resample to their output rate).
            let silent = decode(&encode_to_vec(cfg, &spikes(0.0, ch)).expect(&tag));
            assert_eq!(d.pcm.len(), silent.pcm.len(), "{tag}: length");
            assert!(d.pcm.iter().all(|x| x.is_finite()), "{tag}: non-finite PCM");
        }
    }
}

#[test]
fn detector_stays_anchored() {
    let mut d = Detector::new();
    for g in 0u64..8 {
        // Granules 1–3 overflow every slot sum (v² = +Inf; `f32::MAX` subbands).
        let v = if (1..4).contains(&g) { f32::MAX } else { 0.0 };
        let sub = [[v; 32]; 18];
        if let Some(a) = d.granule(&sub) {
            assert!(a.anchor < 18, "granule {}: anchor {}", g - 1, a.anchor);
            assert!(a.onset.is_none_or(|o| o < 18));
        }
    }
}

#[test]
fn background_recovers_after_overflow() {
    let mut d = Detector::new();
    // Longer than the freeze `H`, so the `+Inf` energies reach ē.
    for _ in 0..12 {
        let _ = d.slot(&[f32::MAX; 32]);
    }
    // ē ≤ E_SAT now; it decays back so a later onset is detected again.
    for _ in 0..1000 {
        let _ = d.slot(&[0.0; 32]);
    }
    let (m, _) = d.slot(&[0.5; 32]);
    assert!(m.candidate, "detector blind after an overflow: r = {}", m.r);
}
