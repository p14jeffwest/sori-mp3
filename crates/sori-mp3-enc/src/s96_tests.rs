//! S-96 (design 14 §2.4.13, C92·C93·C94·C95): the CBR 192 / V2 attack, sparse and bottom-band
//! knobs — engineering-sample tests.

#![allow(clippy::cast_precision_loss, clippy::many_single_char_names)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::shortdraw::{step_draw_q, step_weighted, DrawState};
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode, RateMode, ShortDrawRule};
use sori_mp3_core::BlockType;

/// Stereo 44.1 kHz, `secs` long: a quiet bed with a loud click every 0.25 s (SHORT runs).
fn clicks(secs: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for n in 0..44_100 * secs {
        let click = if n % 11_025 < 200 {
            0.8 * rng.gauss()
        } else {
            0.0
        };
        let a = 0.002 * rng.gauss() + click;
        out.push(a);
        out.push(0.7 * a + 0.001 * rng.gauss());
    }
    out
}

/// Stereo: a 330 Hz tone with three harmonics (few bands) and, with `bass`, nothing below
/// 300 Hz but a −80 dB rumble — the bottom bands almost empty.
fn tones(secs: usize, seed: u64) -> Vec<f32> {
    let fs = 44_100.0;
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for t in 0..44_100 * secs {
        let ph = 2.0 * core::f32::consts::PI * 330.0 * t as f32 / fs;
        let v =
            0.2 * ph.sin() + 0.05 * (2.0 * ph).sin() + 0.02 * (3.0 * ph).sin() + 1e-4 * rng.gauss();
        out.push(v);
        out.push(0.9 * v);
    }
    out
}

fn run(c: EncoderConfig, pcm: &[f32], f: impl FnOnce(&mut Encoder)) -> (Vec<u8>, (u64, u64, u64)) {
    let mut e = Encoder::new(c).unwrap();
    f(&mut e);
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    (out, e.s96_stats())
}

fn cbr192() -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, 192);
    c.info_tag = InfoTagMode::None;
    c
}

fn v2() -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    c.mode = RateMode::Vbr { quality: 2 };
    c.info_tag = InfoTagMode::Placeholder;
    c
}

/// Ranges and refusals of the four setters.
#[test]
fn s96_ranges() {
    let mut e = Encoder::new(cbr192()).unwrap();
    assert!(matches!(
        e.set_onset_draw(17, 8),
        Err(EncodeError::Unsupported(Feature::ShortDrawRule))
    ));
    assert!(e.set_onset_draw(0, 16).is_ok());
    assert!(matches!(
        e.set_sbg_cap(8),
        Err(EncodeError::Unsupported(Feature::QuantShapeCombo))
    ));
    assert!(e.set_sbg_cap(0).is_ok());
    assert!(matches!(
        e.set_low_snr(0, 1),
        Err(EncodeError::Unsupported(Feature::BandFloor))
    ));
    assert!(e.set_low_snr(41, 1).is_err() && e.set_low_snr(20, 6).is_err());
    assert!(e.set_low_snr(40, 5).is_ok());
    assert!(e.set_low_snr_gate(61).is_err() && e.set_low_snr_gate(30).is_ok());
    // C93 is VBR only.
    assert!(matches!(
        e.set_quiet_floor(0, 4, 3072),
        Err(EncodeError::Unsupported(Feature::VbrRef))
    ));
    e.push(&clicks(1, 1)[..2304]).unwrap();
    assert!(e.set_onset_draw(0, 8).is_err() && e.set_low_snr(20, 1).is_err());
    let mut v = Encoder::new(v2()).unwrap();
    assert!(v.set_quiet_floor(1, 4, 3072).is_err()); // level above 0 dB
    assert!(v.set_quiet_floor(0, 0, 3072).is_err() && v.set_quiet_floor(0, 23, 3072).is_err());
    assert!(v.set_quiet_floor(0, 4, 0).is_err() && v.set_quiet_floor(0, 4, 4097).is_err());
    assert!(v.set_quiet_floor(-20, 4, 3072).is_ok());
}

/// `step_weighted` with the rule's own weights is `step_draw_q`, frame by frame.
#[test]
fn s96_weighted_is_rule() {
    let rule = ShortDrawRule {
        rho: 6,
        cap: 4,
        stop: 2,
        repay: 1,
        keep: 0,
        target: true,
    };
    let seqs: [[BlockType; 2]; 5] = [
        [BlockType::Normal, BlockType::Start],
        [BlockType::Short, BlockType::Short],
        [BlockType::Short, BlockType::Stop],
        [BlockType::Normal, BlockType::Normal],
        [BlockType::Normal, BlockType::Normal],
    ];
    let (mut a, mut b) = (DrawState::default(), DrawState::default());
    let mut q = 400;
    for bt in seqs {
        let w: Vec<u32> = bt
            .iter()
            .map(|&x| match x {
                BlockType::Short => 8,
                BlockType::Stop => 2,
                _ => 0,
            })
            .collect();
        let x = step_draw_q(rule, 0, &mut a, &bt, q, q, 591, 511, 8 * 591, false);
        let y = step_weighted(rule, &w, &mut b, &bt, q, q, 591, 511, 8 * 591, false);
        assert_eq!(x, y);
        q = (q + 591).saturating_sub(x.budget / 8).min(511);
    }
}

/// C92 `(8, 8)` is the rule (same bytes); `(0, 8)` takes the run head out of the draw.
#[test]
fn s96_onset() {
    let pcm = clicks(2, 0x9601);
    let (a, _) = run(cbr192(), &pcm, |_| {});
    let (b, sb) = run(cbr192(), &pcm, |e| e.set_onset_draw(8, 8).unwrap());
    assert_eq!(a, b);
    assert!(sb.0 > 0, "{sb:?}");
    let (c, _) = run(cbr192(), &pcm, |e| e.set_onset_draw(0, 8).unwrap());
    assert_eq!(a.len(), c.len());
    assert_ne!(a, c);
}

/// C94 cap 7 never binds (same bytes); cap 0 changes the SHORT granules.
#[test]
fn s96_sbg_cap() {
    let pcm = clicks(2, 0x9602);
    let (a, _) = run(cbr192(), &pcm, |_| {});
    let (b, _) = run(cbr192(), &pcm, |e| e.set_sbg_cap(7).unwrap());
    assert_eq!(a, b);
    let (c, _) = run(cbr192(), &pcm, |e| e.set_sbg_cap(0).unwrap());
    assert_ne!(a, c);
}

/// C95 changes the bottom bands of a CBR stream (same length); C93 lowers the masks of a
/// sparse VBR stream (more bytes) and counts the units.
#[test]
fn s96_low_snr_and_quiet() {
    let pcm = tones(2, 0x9603);
    let (a, _) = run(cbr192(), &pcm, |_| {});
    let (b, _) = run(cbr192(), &pcm, |e| e.set_low_snr(40, 1).unwrap());
    assert_eq!(a.len(), b.len());
    assert_ne!(a, b);
    // Round 2: the gate only narrows which bottom bands take the floor (same CBR length).
    let (g, _) = run(cbr192(), &pcm, |e| {
        e.set_low_snr(40, 1).unwrap();
        e.set_low_snr_gate(60).unwrap();
    });
    assert_eq!(g.len(), b.len());
    let (v, _) = run(v2(), &pcm, |_| {});
    let (w, sw) = run(v2(), &pcm, |e| e.set_quiet_floor(0, 4, 3072).unwrap());
    assert!(sw.1 > 0 && sw.2 >= sw.1, "{sw:?}");
    assert!(w.len() > v.len(), "{} {}", w.len(), v.len());
}

/// The gate of C93: a quiet sparse unit passes; a loud one or a dense one does not.
#[test]
fn s96_quiet_sparse_gate() {
    let mut e = [0.0f32; 22];
    e[3] = 1e-3;
    e[6] = 1e-4;
    assert!(crate::encoder::quiet_sparse(&e, 0, 4));
    assert!(!crate::encoder::quiet_sparse(&e, -40, 4)); // ΣE = 1.1e-3 is above −40 dB
    let dense = [1e-5f32; 22];
    assert!(!crate::encoder::quiet_sparse(&dense, 0, 4));
    assert!(crate::encoder::quiet_sparse(&dense, 0, 22));
    assert!(!crate::encoder::quiet_sparse(&[0.0; 22], 0, 22));
}
