//! S-63 (design 17 §10.15, C52): VBR V1 on the 192 key and `dhgr` on it — engineering-sample
//! tests.

#![allow(clippy::cast_precision_loss, clippy::many_single_char_names)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::e07a_tests::{decode, run};
use crate::{
    AthShape, EncodeError, Encoder, EncoderConfig, Feature, Overrides, RateMode, ShortReservoirDraw,
};

/// A bright stereo mix: a tone, a band-limited noise bed with energy to 20 kHz and clicks.
fn bright(n: usize, fs: u32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let period = fs as usize / 3;
    let mut out = Vec::with_capacity(2 * n);
    let mut p = 0.0f32;
    for t in 0..n {
        let ph = 2.0 * core::f32::consts::PI * 440.0 * t as f32 / fs as f32;
        let w = rng.gauss();
        let hiss = w - p;
        p = w;
        let k = t % period;
        let click = if k < 200 {
            0.5 * (-(k as f32) / 30.0).exp() * rng.gauss()
        } else {
            0.0
        };
        let v = 0.2 * ph.sin() + 0.02 * hiss + click;
        out.push(v);
        out.push(0.8 * v + 0.01 * rng.gauss());
    }
    out
}

/// The VBR `q` measured configuration (`DEF` of the ES: blocks, gate 15, M/S rule, `Auto`
/// shape, the rate table) with `f`.
fn vbr(q: u8, f: impl Fn(&mut Overrides)) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, 128).with_output_rate(crate::RateSelect::Input);
    c.mode = RateMode::Vbr { quality: q };
    c.overrides.block_switching = true;
    f(&mut c.overrides);
    c
}

/// Off = today's bytes (V1, and V0·V2 with the knobs set — only V1 is keyed); (가) gives V1
/// the 192 band row and changes its bytes; (나) adds C39·C41·g0 but not C46; deterministic,
/// decodable.
#[test]
fn s63_bytes_and_config() {
    let d = Overrides::default();
    assert_eq!((d.vbr_seg_v1, d.vbr_dhgr), (0, false));
    let fs = 44_100;
    let pcm = bright(fs as usize * 3, fs, 0x6301);
    let v1 = run(vbr(1, |_| {}), &pcm, None).0;
    assert_eq!(
        v1,
        run(
            vbr(1, |o| {
                o.vbr_seg_v1 = 0;
                o.vbr_dhgr = false;
            }),
            &pcm,
            None
        )
        .0
    );
    for q in [0u8, 2] {
        assert_eq!(
            run(vbr(q, |_| {}), &pcm, None).0,
            run(vbr(q, |o| o.vbr_seg_v1 = 192), &pcm, None).0,
            "V{q} is not keyed"
        );
    }
    let a = vbr(1, |o| o.vbr_seg_v1 = 192);
    let ad = vbr(1, |o| {
        o.vbr_seg_v1 = 192;
        o.vbr_dhgr = true;
    });
    let (c0, ca, cad) = (
        vbr(1, |_| {}).validate().unwrap(),
        a.validate().unwrap(),
        ad.validate().unwrap(),
    );
    assert!(
        ca.cut.long > c0.cut.long,
        "192 row: {} > {}",
        ca.cut.long,
        c0.cut.long
    );
    assert_eq!((c0.gg_shift, ca.gg_shift, cad.gg_shift), (0, 0, 4));
    assert_eq!(cad.psy_flags.ath_shape, AthShape::HfCap(10));
    assert_eq!(cad.hf_cap_guard, Some(0));
    assert_eq!(cad.short_draw, ca.short_draw, "no C46 on VBR");
    assert!(!matches!(cad.short_draw, ShortReservoirDraw::Rule(_)));
    let ba = run(a, &pcm, None).0;
    let bad = run(ad, &pcm, None).0;
    assert!(ba != v1 && bad != ba);
    assert_eq!(bad, run(ad, &pcm, None).0);
    let _ = (decode(&ba), decode(&bad));
}

/// Refused: on CBR/ABR, `dhgr` without the 192 key (V1 on 160, V2), off-grid keys.
#[test]
fn s63_ranges() {
    let refused = |c: EncoderConfig| {
        matches!(
            Encoder::new(c),
            Err(EncodeError::Unsupported(Feature::VbrRef))
        )
    };
    let mut cbr = vbr(1, |o| o.vbr_seg_v1 = 192);
    cbr.mode = RateMode::Cbr { kbps: 192 };
    assert!(refused(cbr));
    let mut abr = vbr(1, |o| o.vbr_dhgr = true);
    abr.mode = RateMode::Abr { kbps: 192 };
    assert!(refused(abr));
    assert!(refused(vbr(1, |o| o.vbr_dhgr = true)));
    assert!(refused(vbr(2, |o| {
        o.vbr_seg_v1 = 192;
        o.vbr_dhgr = true;
    })));
    for k in [160u16, 224, 1] {
        assert!(refused(vbr(1, |o| o.vbr_seg_v1 = k)));
    }
    assert!(Encoder::new(vbr(1, |o| {
        o.vbr_seg_v1 = 192;
        o.vbr_dhgr = true;
    }))
    .is_ok());
}
