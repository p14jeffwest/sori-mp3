//! S-58 (design 16 §1.3.2): the `pred_mdct` gate on the mid-band tonality index —
//! engineering-sample tests.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]

extern crate std;

use alloc::vec::Vec;
use core::fmt::Write as _;

use crate::analysis::Analysis;
use crate::e04_tests::Rng;
use crate::e07a_tests::{cfg, decode, run};
use crate::psy::fft::Cplx;
use crate::psy::flags::{PmCap, PmGate, PsyFlags, Tonality};
use crate::psy::{gate_dense, Psy};
use crate::{EncodeError, Encoder, EncoderConfig, Feature, Overrides};

/// A sung vowel (25 harmonics of 220 Hz with vibrato) — tonal — or, `dense`, the same under
/// a loud band-limited noise bed (a dense mix stand-in).
fn voice(n: usize, fs: u32, seed: u64, dense: bool) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut ph = 0.0f64;
    let (mut a, mut b) = (0.0f32, 0.0f32);
    let mut out = Vec::with_capacity(2 * n);
    for t in 0..n {
        let s = t as f64 / f64::from(fs);
        let f0 = 220.0 * (1.0 + 0.012 * (2.0 * core::f64::consts::PI * 5.0 * s).sin());
        ph += 2.0 * core::f64::consts::PI * f0 / f64::from(fs);
        let mut v = 0.0f64;
        for k in 1..=25 {
            v += (0.25 / f64::from(k)) * (f64::from(k) * ph).sin();
        }
        let mut x = v as f32 + 0.002 * rng.gauss();
        if dense {
            // two one-pole stages: a noise bed with most energy under ~4 kHz
            a = 0.7 * a + 0.3 * rng.gauss();
            b = 0.7 * b + 0.3 * a;
            x = 0.4 * x + 0.8 * b;
        }
        out.push(x);
        out.push(x);
    }
    out
}

fn pm(kbps: u16, f: impl Fn(&mut Overrides)) -> EncoderConfig {
    cfg(44_100, 2, kbps, |o: &mut Overrides| {
        o.tonality = Some(Tonality::PredMdct);
        o.pm_cap = Some(PmCap::TbFloor(2));
        f(o);
    })
}

/// `gate_dense`: a flat spectrum has `ι = 0` (dense), a few lines among empty ones `ι ≈ 1`
/// (tonal); the running mean moves by `2^{−k}` of the step and a silent granule leaves it.
#[test]
fn s58_index() {
    let c = |re: f32| Cplx { re, im: 0.0 };
    let flat: Vec<Cplx> = (0..56).map(|_| c(1.0)).collect();
    let lines: Vec<Cplx> = (0..56)
        .map(|k| c(if k % 8 == 0 { 1.0 } else { 0.0 }))
        .collect();
    let g = PmGate::Index { tau: 90, smooth: 0 };
    let mut ton = None;
    let (d, i, m) = gate_dense(g, &flat, &mut ton);
    assert!(d && i.abs() < 1e-5 && m.abs() < 1e-5);
    let (d, i, _) = gate_dense(g, &lines, &mut ton);
    assert!(!d && i > 0.999, "{i}");
    let g4 = PmGate::Index { tau: 90, smooth: 4 };
    let mut ton = Some(1.0);
    let (_, _, m) = gate_dense(g4, &flat, &mut ton);
    assert!((m - (1.0 - 1.0 / 16.0)).abs() < 1e-6, "{m}");
    let (d, i, m2) = gate_dense(g4, &[c(0.0); 56], &mut ton);
    assert!(i.is_nan() && (m2 - m).abs() < 1e-9 && !d);
    // before any non-silent granule the gate keeps `pred_mdct`
    let mut none = None;
    assert!(!gate_dense(g, &[c(0.0); 56], &mut none).0);
    assert!(gate_dense(PmGate::Always, &lines, &mut None).0);
}

/// The gate off is today's bytes (Ⓟ off default, and Ⓟ+a2); a gate that never trips (a
/// tonal voice, τ 0.80 with the running mean) is Ⓟ+a2's bytes; on a dense mix the gate changes the bytes, and
/// `Always` is close to Ⓟ off; each arm decodes and is deterministic.
#[test]
fn s58_bytes() {
    assert_eq!(Overrides::default().pm_gate, None);
    let fs = 44_100;
    let tonal = voice(fs as usize * 2, fs, 0x5801, false);
    let dense = voice(fs as usize * 2, fs, 0x5802, true);
    let def = cfg(fs, 2, 128, |_| {});
    assert_eq!(
        run(def, &tonal, None).0,
        run(cfg(fs, 2, 128, |o| o.pm_gate = None), &tonal, None).0
    );
    let pa = run(pm(128, |_| {}), &tonal, None).0;
    let low = PmGate::Index { tau: 80, smooth: 6 };
    let (g, mut enc) = run(pm(128, |o| o.pm_gate = Some(low)), &tonal, None);
    assert_eq!(g, pa, "a gate that never trips");
    if let Some(crate::encoder::Model::Iso(p)) = enc.coder_mut().psy_model() {
        assert!(!p.gate_log.is_empty() && p.gate_log.iter().all(|e| !e.2));
    }
    let pd = run(pm(128, |_| {}), &dense, None).0;
    for gt in [PmGate::Index { tau: 95, smooth: 5 }, PmGate::Always] {
        let a = run(pm(128, |o| o.pm_gate = Some(gt)), &dense, None).0;
        assert_ne!(a, pd, "{gt:?}");
        assert_eq!(a, run(pm(128, |o| o.pm_gate = Some(gt)), &dense, None).0);
        let _ = decode(&a);
    }
}

/// Refused: no `pred_mdct`, values outside 16 §1.3.2.
#[test]
fn s58_ranges() {
    let refused = |c: EncoderConfig| {
        matches!(
            Encoder::new(c),
            Err(EncodeError::Unsupported(Feature::PmGate))
        )
    };
    assert!(refused(cfg(44_100, 2, 96, |o| {
        o.pm_gate = Some(PmGate::Always);
    })));
    for (tau, smooth) in [(79u8, 0u8), (98, 0), (90, 3), (90, 7)] {
        assert!(refused(
            pm(96, |o| o.pm_gate = Some(PmGate::Index { tau, smooth }))
        ));
    }
    for g in [PmGate::Index { tau: 90, smooth: 5 }, PmGate::Always] {
        assert!(Encoder::new(pm(96, |o| o.pm_gate = Some(g))).is_ok());
    }
}

/// Probe (not a check): per file in `S58_PCM` (mono f32le, rate in `S58_FS`), the mean
/// in-encoder index `ι` and the share of `pred_mdct` granules a gate would switch off.
#[test]
#[ignore = "diagnostic: needs S58_PCM"]
fn s58_probe() {
    let Ok(dir) = std::env::var("S58_PCM") else {
        return;
    };
    let fs: u32 = std::env::var("S58_FS").map_or(44_100, |v| v.parse().unwrap());
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    paths.sort();
    let gates = [(85u8, 5u8), (86, 5), (87, 5), (88, 5), (86, 6), (87, 6)];
    for p in paths {
        let b = std::fs::read(&p).unwrap();
        let x: Vec<f32> = b
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        let mut a = Analysis::new();
        let mut ps = Psy::new(fs, 1).unwrap();
        assert!(ps.set_flags(PsyFlags {
            tonality: Some(Tonality::PredMdct),
            ..PsyFlags::BASE
        }));
        assert!(ps.set_pm_gate(PmGate::Always));
        for g in 0..x.len() / 576 {
            let pcm: [f32; 576] = core::array::from_fn(|i| x[576 * g + i]);
            let mut sub = [[0.0f32; 32]; 18];
            for (t, s) in sub.iter_mut().enumerate() {
                let slot: [f32; 32] = core::array::from_fn(|j| pcm[32 * t + j]);
                *s = a.slot(&slot);
            }
            ps.push(0, g as u64, &sub, &pcm);
            if g > 0 {
                let _ = ps.granule_lagged(0, g as u64 - 1);
            }
        }
        let idx: Vec<f32> = ps
            .gate_log
            .iter()
            .map(|e| e.0)
            .filter(|v| !v.is_nan())
            .collect();
        let mean = idx.iter().sum::<f32>() / idx.len() as f32;
        let mut row = std::string::String::new();
        for &(tau, smooth) in &gates {
            let g = PmGate::Index { tau, smooth };
            let mut ton = None;
            let mut n = 0usize;
            for &i in &idx {
                // replay the index through the gate rule
                let m = ton.unwrap_or(1.0);
                ton = Some(if smooth > 0 {
                    m + (i - m) / f32::from(1u16 << smooth)
                } else {
                    i
                });
                n += usize::from(ton.unwrap() < f32::from(g_tau(g)) / 100.0);
            }
            let _ = write!(row, "\t{:.2}", n as f32 / idx.len() as f32);
        }
        std::println!(
            "{}\t{mean:.3}{row}",
            p.file_name().unwrap().to_string_lossy()
        );
    }
}

fn g_tau(g: PmGate) -> u8 {
    match g {
        PmGate::Index { tau, .. } => tau,
        PmGate::Always => 101,
    }
}
