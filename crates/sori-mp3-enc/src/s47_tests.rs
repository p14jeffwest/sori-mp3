//! S-47 (design 09 §6.10.3 C28, 11 §2.6.10 C29): SHORT-granule α and the high-band OR leg
//! of the (b2) pre-gate — engineering-sample tests (experiment only).

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::semicolon_if_nothing_returned,
    clippy::many_single_char_names
)]

extern crate std;

use alloc::format;
use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::e07a_tests::{cfg, decode, run, signal};
use crate::{
    EncodeError, Encoder, EncoderConfig, Feature, HfBand, Overrides, PreGateHf, QuantSearch,
    QuantShape,
};

const HF15: PreGateHf = PreGateHf {
    band: HfBand::Above6k,
    db: 15,
};

/// A loud low tone (bass/voice stand-in) with quiet high-band clicks every ~0.3 s: the
/// full-band (b2) ratio of a click is small, its high-band ratio large (R-28 §1.3).
fn hf_clicks_over_bass(n: usize, fs: u32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let w = 2.0 * core::f32::consts::PI / fs as f32;
    let mut x: Vec<f32> = (0..n)
        .map(|i| 0.5 * (w * 110.0 * i as f32).sin() + 0.2 * (w * 220.0 * i as f32).sin())
        .collect();
    let step = (fs as usize * 3) / 10;
    let mut t = step / 2;
    while t + 64 < n {
        // a short burst of alternating-sign noise: energy mostly above 10 kHz
        for k in 0..48 {
            let s = if k % 2 == 0 { 1.0 } else { -1.0 };
            x[t + k] += 0.08 * s * (1.0 + 0.3 * rng.gauss()) * (-(k as f32) / 16.0).exp();
        }
        t += step + (rng.next() % 500) as usize;
    }
    let mut out = Vec::with_capacity(2 * n);
    for v in x {
        out.push(v);
        out.push(v);
    }
    out
}

fn short_frames(c: EncoderConfig, pcm: &[f32]) -> (Vec<u8>, usize) {
    let (mp3, enc) = run(c, pcm, None);
    let n = enc.frame_log.iter().filter(|r| r.short).count();
    (mp3, n)
}

/// The high band's first subband: `⌈6000·64/f_s⌉` and 16.
#[test]
fn s47_hf_subband() {
    for (fs, sb) in [(44_100, 9), (48_000, 8), (32_000, 12)] {
        assert_eq!(HfBand::Above6k.first_subband(fs), sb, "{fs}");
        assert_eq!(HfBand::QuarterFs.first_subband(fs), 16, "{fs}");
    }
}

/// Zero settings are the old bytes: `quant_shape_short` = the long α (α ½ at 128) and a
/// C29 leg while (b2) is off; a non-zero C28 changes the bytes, decodes, is deterministic,
/// and leaves a stream without SHORT granules untouched.
#[test]
fn s47_c28_bytes() {
    let fs = 44_100;
    let pcm = signal(fs as usize * 2, 2, fs, 0x5471);
    let (def, def_n) = short_frames(cfg(fs, 2, 128, |_| {}), &pcm);
    assert!(def_n > 0, "no SHORT frame");
    let same = |o: &mut Overrides| o.quant_shape_short = Some(QuantShape::Partial { eighths: 4 });
    assert_eq!(
        short_frames(cfg(fs, 2, 128, same), &pcm).0,
        def,
        "α ½ = default"
    );
    let gate_off = |o: &mut Overrides| {
        o.attack_pre_gate_db = None;
        o.attack_pre_gate_hf = Some(HF15);
    };
    let off = |o: &mut Overrides| o.attack_pre_gate_db = None;
    assert_eq!(
        short_frames(cfg(fs, 2, 128, gate_off), &pcm).0,
        short_frames(cfg(fs, 2, 128, off), &pcm).0,
        "C29 without (b2) has no effect"
    );
    for q in [
        QuantShape::None,
        QuantShape::Mask,
        QuantShape::Partial { eighths: 2 },
    ] {
        let c = cfg(fs, 2, 128, |o| o.quant_shape_short = Some(q));
        let (a, n) = short_frames(c, &pcm);
        let (b, _) = short_frames(c, &pcm);
        assert_eq!(a, b, "{q:?} deterministic");
        assert_ne!(a, def, "{q:?} no effect");
        assert_eq!(n, def_n, "{q:?}: C28 does not move block decisions");
        let _ = decode(&a);
    }
    // No SHORT granule: identical bytes.
    let long = |o: &mut Overrides| o.long_blocks_only = true;
    let (l0, _) = short_frames(cfg(fs, 2, 128, long), &pcm);
    let (l1, _) = short_frames(
        cfg(fs, 2, 128, |o| {
            long(o);
            o.quant_shape_short = Some(QuantShape::None);
        }),
        &pcm,
    );
    assert_eq!(l0, l1, "long-only stream unchanged");
}

/// C29 lets the high-band clicks over a loud bass through the (b2) gate: more SHORT frames
/// than the full-band gate alone, deterministic, decodable; the high band at `f_s/4` too.
#[test]
fn s47_c29_hf_clicks() {
    let fs = 44_100;
    let pcm = hf_clicks_over_bass(fs as usize * 3, fs, 0x5472);
    let (base, n0) = short_frames(cfg(fs, 2, 128, |_| {}), &pcm);
    let mut seen = Vec::new();
    for band in [HfBand::Above6k, HfBand::QuarterFs] {
        let c = cfg(fs, 2, 128, |o| {
            o.attack_pre_gate_hf = Some(PreGateHf { band, db: 15 })
        });
        let (a, n) = short_frames(c, &pcm);
        assert_eq!(a, short_frames(c, &pcm).0, "{band:?} deterministic");
        assert!(n > n0, "{band:?}: SHORT frames {n} vs {n0}");
        assert_ne!(a, base);
        let _ = decode(&a);
        seen.push(n);
    }
    // G_hf 20 lets through no more than G_hf 15.
    let (_, n20) = short_frames(
        cfg(fs, 2, 128, |o| {
            o.attack_pre_gate_hf = Some(PreGateHf {
                band: HfBand::Above6k,
                db: 20,
            })
        }),
        &pcm,
    );
    assert!(n20 <= seen[0], "G 20 {n20} vs G 15 {}", seen[0]);
}

/// Ranges and combinations; both are experiment values.
#[test]
fn s47_refusals() {
    let unsup = |f: &dyn Fn(&mut Overrides), fs: u32, kbps: u16, feat: Feature| {
        let c = cfg(fs, 2, kbps, f);
        assert_eq!(
            Encoder::new(c).err(),
            Some(EncodeError::Unsupported(feat)),
            "{feat:?}"
        );
    };
    unsup(
        &|o| o.quant_shape_short = Some(QuantShape::Auto),
        44_100,
        128,
        Feature::QuantShapeRange,
    );
    unsup(
        &|o| o.quant_shape_short = Some(QuantShape::Partial { eighths: 9 }),
        44_100,
        128,
        Feature::QuantShapeRange,
    );
    unsup(
        &|o| o.quant_shape_short = Some(QuantShape::None),
        22_050,
        64,
        Feature::QuantShapeLsf,
    );
    unsup(
        &|o| {
            o.quant_shape_short = Some(QuantShape::None);
            o.quant_search = QuantSearch::Hull;
            o.quant_shape = QuantShape::Mask;
        },
        44_100,
        128,
        Feature::QuantShapeCombo,
    );
    unsup(
        &|o| o.attack_pre_gate_hf = Some(PreGateHf { db: 17, ..HF15 }),
        44_100,
        128,
        Feature::AttackGateRange,
    );
    let c = cfg(44_100, 2, 128, |o| {
        o.quant_shape_short = Some(QuantShape::None)
    });
    assert!(c.overrides.is_experiment());
    let c = cfg(44_100, 2, 128, |o| o.attack_pre_gate_hf = Some(HF15));
    assert!(c.overrides.is_experiment());
    assert!(
        Encoder::new(c).is_ok(),
        "{}",
        format!("{:?}", c.overrides.attack_pre_gate_hf)
    );
}
