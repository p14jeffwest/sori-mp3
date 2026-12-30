//! S-77 (design 17 §10.21): the one-pass G-k on V2–V4 together with C68 h1 — engineering-sample
//! tests of the bundle (each piece has its own tests: S-67, S-76).

#![allow(clippy::cast_precision_loss, clippy::many_single_char_names)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::{Encoder, EncoderConfig, GkTilt, InfoTagMode, RateMode};

/// Stereo: a sparse tone with harmonics up to ~12 kHz over a faint noise bed.
fn sig(secs: usize, seed: u64) -> Vec<f32> {
    let fs = 44_100;
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * fs * secs);
    for t in 0..fs * secs {
        let x = 2.0 * core::f32::consts::PI * 330.0 * t as f32 / fs as f32;
        let mut v = 0.0;
        for h in 1..37 {
            v += 0.15 / h as f32 * (h as f32 * x).sin();
        }
        let v = v + 0.003 * rng.gauss();
        out.push(v);
        out.push(0.9 * v + 0.003 * rng.gauss());
    }
    out
}

fn run(q: u8, pcm: &[f32], g: Option<GkTilt>, h: u16) -> Vec<u8> {
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    // Task E-91: V2's all3 is a later default — these ES tests measure on the off path.
    c.overrides.no_v2_all3 = true;
    c.mode = RateMode::Vbr { quality: q };
    c.info_tag = InfoTagMode::None;
    // E-83: the bundle is built on V4 without its default (the S-77 base, as measured).
    c.overrides.no_vbr_v4_gk = true;
    let mut e = Encoder::new(c).unwrap();
    if let Some(g) = g {
        e.set_vbr_gk(g).unwrap();
    }
    if h > 0 {
        e.set_vbr_hf_keep(h, 8000).unwrap();
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    out
}

const fn gk(beta: u16, kbar: u16, back: u16, fixed: Option<u16>) -> GkTilt {
    GkTilt {
        beta,
        kbar,
        prior: 32,
        back,
        fixed,
        tau: 0,
    }
}

/// The bundle on V2·V3·V4 with the S-77 parameters: both setters take; a neutral G-k (fixed
/// `k = k̄`) leaves C68's bytes; C68 adds bits; the running G-k sees C68's bits (its stream
/// differs from G-k alone and from C68 alone) and is deterministic.
#[test]
fn s77_bundle() {
    let pcm = sig(3, 0x7701);
    for (q, beta, kbar, c) in [
        (2u8, 1700u16, 14_647u16, 4352u16),
        (3, 1300, 13_386, 4032),
        (4, 1000, 11_591, 3840),
    ] {
        let def = run(q, &pcm, None, 0);
        let h = run(q, &pcm, None, 1024);
        assert!(h.len() > def.len(), "V{q}: C68 adds bits");
        assert_eq!(
            run(q, &pcm, Some(gk(beta, kbar, c, Some(kbar))), 1024),
            h,
            "V{q}: neutral G-k"
        );
        let g = run(q, &pcm, Some(gk(beta, kbar, c, None)), 0);
        let gh = run(q, &pcm, Some(gk(beta, kbar, c, None)), 1024);
        assert_ne!(gh, g);
        assert_ne!(gh, h);
        assert_eq!(gh, run(q, &pcm, Some(gk(beta, kbar, c, None)), 1024));
    }
}
