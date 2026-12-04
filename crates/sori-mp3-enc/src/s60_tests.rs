//! S-60 (design 17 §10.12–§10.13): the VBR gain reference (C44) and the SHORT/STOP noise
//! offset (C45) — engineering-sample tests.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names
)]

extern crate std;

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::e07a_tests::{decode, run};
use crate::rate::{self, Analysed, Init, Layout, MAX_BANDS};
use crate::{EncodeError, Encoder, EncoderConfig, Feature, LoopCap, Overrides, RateMode, VbrRef};

/// A tone with a noise band and clicks every 0.41 s, the same in both channels.
fn music(n: usize, fs: u32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let period = fs as usize * 41 / 100;
    let mut lp = 0.0f32;
    let mut out = Vec::with_capacity(2 * n);
    for t in 0..n {
        let ph = 2.0 * core::f32::consts::PI * 330.0 * t as f32 / fs as f32;
        lp = 0.8 * lp + 0.2 * rng.gauss();
        let k = t % period;
        let click = if k < 600 {
            0.9 * (-(k as f32) / 60.0).exp() * rng.gauss()
        } else {
            0.0
        };
        let v = 0.03 * ph.sin() + 0.01 * lp + click + 0.001 * rng.gauss();
        out.push(v);
        out.push(v);
    }
    out
}

fn vbr(q: u8, f: impl Fn(&mut Overrides)) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, 128).with_output_rate(crate::RateSelect::Input);
    c.mode = RateMode::Vbr { quality: q };
    c.overrides.block_switching = true;
    f(&mut c.overrides);
    c
}

/// A long layout with bands of energy 1 at the given target steps (`E_MAX` = no energy).
fn init_of(es: &[i32], scale: bool, sf: &[u8]) -> (Analysed, Init) {
    let lay = Layout::long(0);
    let xh = [0.0f32; 576];
    let mut an = Analysed::with_layout(&xh, lay);
    let mut e_star = [rate::E_MAX; MAX_BANDS];
    let mut zero = [true; MAX_BANDS];
    let mut s = [0u8; MAX_BANDS];
    for (b, &e) in es.iter().enumerate() {
        e_star[b] = e;
        zero[b] = e >= rate::E_MAX;
        an.energy[b] = if zero[b] { 0.0 } else { 1.0 + b as f32 };
        s[b] = sf.get(b).copied().unwrap_or(0);
    }
    let gg0 = 210
        + es.iter()
            .copied()
            .filter(|&e| e < rate::E_MAX)
            .max()
            .unwrap();
    let init = Init {
        gg0: u8::try_from(gg0).unwrap(),
        scale,
        sf: s,
        zero,
        e_star,
    };
    (an, init)
}

/// C44 on one granule: p75 is the ⌈0.75 n⌉-th smallest target, the energy mean is rounded,
/// both reshape the scalefactors from the new gain; the loop moves the gain by
/// `clamp(round(x̄ − t), −2, 2)` and keeps the scalefactors; `Max` is a no-op.
#[test]
fn s60_reference() {
    // targets 0, 4, 8, 12 → p75 = the 3rd smallest = 8
    let (an, init) = init_of(&[0, 4, 8, 12], false, &[]);
    let mut i = init;
    assert_eq!(rate::vbr_reference(&an, &mut i, VbrRef::Max, 4), 0);
    assert_eq!(i, init);
    let mut i = init;
    assert_eq!(
        rate::vbr_reference(&an, &mut i, VbrRef::Quantile(75), 4),
        -4
    );
    assert_eq!(i.gg0, 218);
    // α ½, g 2: sf = ⌈4·d/16⌉ with d = 8 − e*: 8, 4, 0, (−4 → 0)
    assert_eq!(&i.sf[..4], &[2, 1, 0, 0]);
    // energies 1, 2, 3, 4 → Σ e·t / Σ e = (0 + 8 + 24 + 48)/10 = 8
    let mut i = init;
    assert_eq!(rate::vbr_reference(&an, &mut i, VbrRef::EnergyMean, 4), -4);
    // loop: sf 0 everywhere at gg0 222 → x_b = 12 − e*_b = 12, 8, 4, 0, x̄ = 6
    for (t, d) in [(1u8, -2), (4, -2), (5, -1), (6, 0), (7, 1), (8, 2)] {
        let mut i = init;
        assert_eq!(
            rate::vbr_reference(&an, &mut i, VbrRef::Loop(t), 4),
            d,
            "t {t}"
        );
        assert_eq!(i.sf, init.sf);
        assert_eq!(i32::from(i.gg0), 222 + d);
    }
}

/// Defaults are today's VBR bytes; each knob changes them, decodes and is deterministic; a
/// finer SHORT/STOP target spends more bytes.
#[test]
fn s60_bytes() {
    assert_eq!(Overrides::default().vbr_ref, VbrRef::Max);
    assert_eq!(Overrides::default().vbr_short_dl, 0);
    let fs = 44_100;
    let pcm = music(fs as usize * 3, fs, 0x6001);
    let def = run(vbr(4, |_| {}), &pcm, None).0;
    assert_eq!(
        run(
            vbr(4, |o| {
                o.vbr_ref = VbrRef::Max;
                o.vbr_short_dl = 0;
            }),
            &pcm,
            None
        )
        .0,
        def
    );
    for r in [VbrRef::Quantile(75), VbrRef::EnergyMean, VbrRef::Loop(3)] {
        let (a, mut e) = run(vbr(4, |o| o.vbr_ref = r), &pcm, None);
        let st = e.coder_mut().vbr_ref_stats;
        std::println!(
            "{r:?}: {} bytes (Ⓝ {}), moved {} of {}, ΣΔ {}",
            a.len(),
            def.len(),
            st.1,
            st.0,
            st.2
        );
        assert!(st.0 > 0 && st.1 > 0, "{r:?}");
        assert_ne!(a, def, "{r:?}");
        assert_eq!(
            a,
            run(vbr(4, |o| o.vbr_ref = r), &pcm, None).0,
            "deterministic"
        );
        let _ = decode(&a);
    }
    let (mut last, mut n) = (def.len(), 0);
    for dl in [384u16, 768] {
        let (a, mut e) = run(vbr(4, |o| o.vbr_short_dl = dl), &pcm, None);
        let sh = e
            .coder_mut()
            .blocks
            .iter()
            .filter(|b| **b != sori_mp3_core::BlockType::Normal)
            .count();
        std::println!("ΔL {dl}: {} bytes, non-long granules {sh}", a.len());
        assert!(a.len() > last, "ΔL {dl}");
        last = a.len();
        n += 1;
        let _ = decode(&a);
    }
    assert_eq!(n, 2);
}

/// Refused: CBR, off-grid values.
#[test]
fn s60_ranges() {
    let refused = |c: EncoderConfig| {
        matches!(
            Encoder::new(c),
            Err(EncodeError::Unsupported(Feature::VbrRef))
        )
    };
    let cbr = |f: &dyn Fn(&mut Overrides)| {
        let mut c = EncoderConfig::cbr(44_100, 2, 128);
        f(&mut c.overrides);
        c
    };
    assert!(refused(cbr(&|o| o.vbr_ref = VbrRef::Quantile(75))));
    assert!(refused(cbr(&|o| o.vbr_short_dl = 384)));
    for r in [VbrRef::Quantile(50), VbrRef::Loop(0), VbrRef::Loop(9)] {
        assert!(refused(vbr(4, |o| o.vbr_ref = r)), "{r:?}");
    }
    assert!(refused(vbr(4, |o| o.vbr_short_dl = 100)));
    for r in [
        VbrRef::Quantile(75),
        VbrRef::EnergyMean,
        VbrRef::Loop(1),
        VbrRef::Loop(8),
    ] {
        for dl in [0u16, 384, 768] {
            assert!(Encoder::new(vbr(6, |o| {
                o.vbr_ref = r;
                o.vbr_short_dl = dl;
            }))
            .is_ok());
        }
    }
}

/// Probe (not a check): the loop's gain moves on the PCM files in `S60_PCM` (stereo
/// 44.1 kHz f32le), for choosing `t` before the ES.
#[test]
#[ignore = "diagnostic: needs S60_PCM"]
fn s60_probe() {
    let Ok(dir) = std::env::var("S60_PCM") else {
        return;
    };
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        let b = std::fs::read(&p).unwrap();
        let pcm: Vec<f32> = b
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        for v in [4u8, 6] {
            let base = run(vbr(v, |_| {}), &pcm, None).0.len();
            for t in 1..=8u8 {
                let (a, mut enc) = run(vbr(v, |o| o.vbr_ref = VbrRef::Loop(t)), &pcm, None);
                let st = enc.coder_mut().vbr_ref_stats;
                std::println!(
                    "{} V{v} t{t}: bytes {:.3}× moved {:.2} mean Δ {:+.2}",
                    p.file_name().unwrap().to_string_lossy(),
                    a.len() as f64 / base as f64,
                    st.1 as f64 / st.0 as f64,
                    st.2 as f64 / st.0 as f64
                );
            }
        }
    }
}

/// Task E-37: the loop's asymmetric caps on one granule — x̄ = 6 (as in [`s60_reference`]),
/// the move before caps `round(x̄ − t)` is then clamped to `[−coarse, fine]`.
#[test]
fn e37_loop_caps() {
    let (an, init) = init_of(&[0, 4, 8, 12], false, &[]);
    assert_eq!(rate::loop_excess(&an, &init), Some((24, 4)));
    // (t, coarse, fine, gg after − before; negative = finer)
    for (t, c, f, d) in [
        (1u8, 2u8, 2u8, -2),
        (1, 2, 1, -1),
        (1, 0, 1, -1),
        (4, 0, 2, -2),
        (8, 2, 2, 2),
        (8, 1, 2, 1),
        (8, 0, 2, 0),
        (8, 0, 1, 0),
        (7, 1, 1, 1),
        (6, 0, 1, 0),
    ] {
        let cap = LoopCap { coarse: c, fine: f };
        let mut i = init;
        assert_eq!(
            rate::vbr_reference_capped(&an, &mut i, VbrRef::Loop(t), 4, cap),
            d,
            "t {t} cap {c}:{f}"
        );
        assert_eq!(i.sf, init.sf);
        assert_eq!(i32::from(i.gg0), 222 + d);
    }
    // the default cap is S-60's loop
    for t in 1..=8u8 {
        let (mut a, mut b) = (init, init);
        assert_eq!(
            rate::vbr_reference(&an, &mut a, VbrRef::Loop(t), 4),
            rate::vbr_reference_capped(&an, &mut b, VbrRef::Loop(t), 4, LoopCap::DEFAULT)
        );
        assert_eq!(a, b);
    }
}

/// Task E-37: `loop:5` bytes = `loop:5:2:2` bytes; a coarse cap of 0 never moves coarser and
/// changes the bytes; the trace's histograms count every loop unit; refusals.
#[test]
fn e37_cap_bytes_and_trace() {
    assert_eq!(Overrides::default().vbr_ref_cap, LoopCap::DEFAULT);
    let fs = 44_100;
    let pcm = music(fs as usize * 3, fs, 0x6001);
    let lp5 = |o: &mut Overrides| o.vbr_ref = VbrRef::Loop(5);
    let (a, mut ea) = run(vbr(4, lp5), &pcm, None);
    let b = run(
        vbr(4, |o| {
            lp5(o);
            o.vbr_ref_cap = LoopCap { coarse: 2, fine: 2 };
        }),
        &pcm,
        None,
    )
    .0;
    assert_eq!(a, b, "loop:5 = loop:5:2:2");
    let tr = ea.coder_mut().vbr_ref_trace;
    let st = ea.coder_mut().vbr_ref_stats;
    assert_eq!(tr.units[0] + tr.units[1], st.0);
    assert_eq!(tr.moved[0] + tr.moved[1], st.1);
    assert_eq!(tr.sum[0] + tr.sum[1], st.2);
    for s in 0..2 {
        let h: u64 = tr.hist[s].iter().sum();
        assert_eq!(h, tr.raw[s].iter().sum::<u64>());
        assert_eq!(h, tr.xbar[s].iter().sum::<u64>());
        assert!(h <= tr.units[s]);
        assert_eq!(tr.moved[s], h - tr.hist[s][2]);
    }
    let (c0, mut e0) = run(
        vbr(4, |o| {
            lp5(o);
            o.vbr_ref_cap = LoopCap { coarse: 0, fine: 2 };
        }),
        &pcm,
        None,
    );
    let t0 = e0.coder_mut().vbr_ref_trace;
    std::println!("lp5 {:?}\nlp5:0:2 {:?}", tr.hist, t0.hist);
    assert_eq!(
        t0.hist[0][0] + t0.hist[0][1] + t0.hist[1][0] + t0.hist[1][1],
        0
    );
    if tr.hist[0][0] + tr.hist[0][1] > 0 {
        assert_ne!(c0, a);
        assert!(c0.len() > a.len(), "no coarser move spends more");
    }
    let _ = decode(&c0);
    let refused = |c: EncoderConfig| {
        matches!(
            Encoder::new(c),
            Err(EncodeError::Unsupported(Feature::VbrRef))
        )
    };
    let cap = |c: u8, f: u8| LoopCap { coarse: c, fine: f };
    // a cap without the loop
    assert!(refused(vbr(4, |o| o.vbr_ref_cap = cap(1, 2))));
    assert!(refused(vbr(4, |o| {
        o.vbr_ref = VbrRef::Quantile(75);
        o.vbr_ref_cap = cap(1, 2);
    })));
    for (c, f) in [(3u8, 2u8), (2, 0), (2, 3)] {
        assert!(refused(vbr(4, |o| {
            lp5(o);
            o.vbr_ref_cap = cap(c, f);
        })));
    }
    for c in 0..=2u8 {
        for f in 1..=2u8 {
            assert!(Encoder::new(vbr(6, |o| {
                lp5(o);
                o.vbr_ref_cap = cap(c, f);
            }))
            .is_ok());
        }
    }
}
