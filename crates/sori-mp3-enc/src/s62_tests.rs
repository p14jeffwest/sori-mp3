//! S-62 (design 17 §10.12.1): the C44 loop's dense-mix guard — engineering-sample tests.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]

extern crate std;

use alloc::vec::Vec;
use core::fmt::Write as _;

use crate::e04_tests::Rng;
use crate::e07a_tests::{decode, run};
use crate::rate::{slow_step, DenseGuard};
use crate::{
    EncodeError, Encoder, EncoderConfig, Feature, LoopCap, MsStereo, Overrides, RateMode, VbrRef,
};

/// `dense` = a loud broadband noise bed (a dense mix stand-in: the model leaves little excess);
/// otherwise a quiet tone with clicks every 0.4 s (sparse).
fn sig(n: usize, fs: u32, seed: u64, dense: bool) -> Vec<f32> {
    let mut rng = Rng(seed);
    let period = fs as usize * 2 / 5;
    let (mut a, mut b) = (0.0f32, 0.0f32);
    let mut out = Vec::with_capacity(2 * n);
    for t in 0..n {
        let ph = 2.0 * core::f32::consts::PI * 330.0 * t as f32 / fs as f32;
        let v = if dense {
            a = 0.6 * a + 0.4 * rng.gauss();
            b = 0.9 * b + 0.1 * rng.gauss();
            0.15 * a + 0.3 * b + 0.05 * ph.sin()
        } else {
            let k = t % period;
            let click = if k < 400 {
                0.8 * (-(k as f32) / 50.0).exp() * rng.gauss()
            } else {
                0.0
            };
            0.03 * ph.sin() + click + 0.001 * rng.gauss()
        };
        out.push(v);
        out.push(0.9 * v + 0.02 * rng.gauss());
    }
    out
}

/// VBR `q` with the c1 loop (`loop:5:1:2`) and `f`.
fn c1(q: u8, f: impl Fn(&mut Overrides)) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, 128).with_output_rate(crate::RateSelect::Input);
    c.mode = RateMode::Vbr { quality: q };
    c.overrides.block_switching = true;
    c.overrides.attack_pre_gate_db = Some(15);
    c.overrides.ms_stereo = MsStereo::MsRule;
    c.overrides.vbr_ref = VbrRef::Loop(5);
    c.overrides.vbr_ref_cap = LoopCap { coarse: 1, fine: 2 };
    f(&mut c.overrides);
    c
}

/// The slow mean steps by `⌊(x̄ − x̃)/64⌋` (1/256 e) and reaches `x̄` from `t`; `dense` is
/// `x̃ < lo/10` (exactly at the threshold is not dense).
#[test]
fn s62_slow_mean() {
    assert_eq!(slow_step(1280, 1280), 1280);
    assert_eq!(slow_step(1280, 768), 1280 - 8);
    assert_eq!(slow_step(1280, 1281), 1280);
    assert_eq!(slow_step(1280, 1279), 1279); // floor of −1/64
    let mut s = 1280;
    let mut n = 0;
    while s >= 1024 {
        s = slow_step(s, 768); // x̄ = 3: from t = 5 under 4.0
        n += 1;
    }
    assert!((40..=50).contains(&n), "{n} units");
    let g = DenseGuard { lo: 40, sep: false };
    assert!(g.dense(1023) && !g.dense(1024));
    assert!(
        DenseGuard { lo: 45, sep: true }.dense(1151)
            && !DenseGuard { lo: 45, sep: true }.dense(1152)
    );
}

/// No guard = today's c1 bytes (and the default is `None`); on a dense signal the guard
/// catches units and changes the bytes (`sep` again); on a sparse one it catches none and
/// the bytes stay; deterministic, decodable.
#[test]
fn s62_bytes() {
    assert_eq!(Overrides::default().vbr_ref_dense, None);
    let fs = 44_100;
    for dense in [true, false] {
        let pcm = sig(fs as usize * 4, fs, 0x6201, dense);
        let base = run(c1(4, |_| {}), &pcm, None).0;
        assert_eq!(base, run(c1(4, |o| o.vbr_ref_dense = None), &pcm, None).0);
        let mut seen = Vec::new();
        // a calibrated `L` 200 under `L_V` (the separation acts on the difference)
        let l = Some(crate::vbr::L_V[4] - 200);
        for sep in [false, true] {
            let g = Some(DenseGuard { lo: 40, sep });
            let at = |o: &mut Overrides| {
                o.vbr_ref_dense = g;
                o.vbr_l = l;
            };
            let base = run(c1(4, |o| o.vbr_l = l), &pcm, None).0;
            let (a, mut e) = run(c1(4, at), &pcm, None);
            let caught = e.coder_mut().vbr_ref_trace.dense;
            assert_eq!(a, run(c1(4, at), &pcm, None).0);
            let _ = decode(&a);
            if dense {
                assert!(caught > 0 && a != base, "sep {sep}: {caught}");
            } else {
                assert_eq!((caught, &a), (0, &base), "sparse, sep {sep}");
            }
            seen.push(a);
        }
        if dense {
            assert_ne!(seen[0], seen[1], "separation moves the mask");
        }
    }
}

/// Refused: without the loop, on ABR, off-grid thresholds.
#[test]
fn s62_ranges() {
    let refused = |c: EncoderConfig| {
        matches!(
            Encoder::new(c),
            Err(EncodeError::Unsupported(Feature::VbrRef))
        )
    };
    let g = Some(DenseGuard { lo: 40, sep: true });
    assert!(refused(c1(4, |o| {
        o.vbr_ref = VbrRef::Max;
        o.vbr_ref_cap = LoopCap::DEFAULT;
        o.vbr_ref_dense = g;
    })));
    let mut abr = c1(4, |o| o.vbr_ref_dense = g);
    abr.mode = RateMode::Abr { kbps: 128 };
    assert!(refused(abr));
    for lo in [0u8, 25, 42, 55] {
        assert!(refused(
            c1(4, |o| o.vbr_ref_dense = Some(DenseGuard { lo, sep: false }))
        ));
    }
    assert!(Encoder::new(c1(6, |o| o.vbr_ref_dense = g)).is_ok());
}

/// Probe (not a check): per stereo f32le file in `S62_PCM` (44.1 kHz) at VBR `S62_V`, the
/// mean loop excess `x̄` of the long units and the share the guard catches per threshold.
#[test]
#[ignore = "diagnostic: needs S62_PCM"]
fn s62_probe() {
    let Ok(dir) = std::env::var("S62_PCM") else {
        return;
    };
    let v: u8 = std::env::var("S62_V").map_or(4, |x| x.parse().unwrap());
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    paths.sort();
    for p in paths {
        let b = std::fs::read(&p).unwrap();
        let pcm: Vec<f32> = b
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        let mut row = std::string::String::new();
        let mut xbar = 0.0;
        for lo in [30u8, 35, 40, 45, 50] {
            let g = Some(DenseGuard { lo, sep: false });
            let (_, mut e) = run(c1(v, |o| o.vbr_ref_dense = g), &pcm, None);
            let t = e.coder_mut().vbr_ref_trace;
            let n: u64 = t.hist[0].iter().sum();
            if lo == 30 {
                xbar = t.xbar_q8[0] as f64 / 256.0 / n.max(1) as f64;
            }
            let _ = write!(row, "\t{:.2}", t.dense as f64 / n.max(1) as f64);
        }
        std::println!(
            "{}\t{xbar:.2}{row}",
            p.file_stem().unwrap().to_string_lossy()
        );
    }
}
