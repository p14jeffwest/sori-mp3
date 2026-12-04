//! S-74 (design 17 §10.18.4, C66): the guarded V1 light first pass — engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::vbr::GK_V1_L_PRIME_F;
use crate::{encode_to_vec, encode_to_vec_v1, EncoderConfig, RateMode, V1Guard, V1Pass};

/// A stereo mix that changes halfway (quiet tone, then noise and clicks), `secs` long.
fn sig(secs: usize, seed: u64) -> Vec<f32> {
    let fs = 44_100;
    let n = fs * secs;
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * n);
    for t in 0..n {
        let ph = 2.0 * core::f32::consts::PI * 440.0 * t as f32 / fs as f32;
        let late = t > n / 2;
        let k = t % (fs / 3);
        let click = if late && k < 200 {
            0.5 * (-(k as f32) / 40.0).exp() * rng.gauss()
        } else {
            0.0
        };
        let v = 0.2 * ph.sin() + if late { 0.05 } else { 0.002 } * rng.gauss() + click;
        out.push(v);
        out.push(0.8 * v + 0.01 * rng.gauss());
    }
    out
}

fn v1() -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    c.mode = RateMode::Vbr { quality: 1 };
    c
}

fn n50(guard: Option<V1Guard>) -> V1Pass {
    match guard {
        None => V1Pass::Light {
            frac_pct: 50,
            seg_s: 4,
            l_prime: GK_V1_L_PRIME_F,
        },
        Some(guard) => V1Pass::Guarded {
            frac_pct: 50,
            seg_s: 4,
            l_prime: GK_V1_L_PRIME_F,
            guard,
        },
    }
}

/// The light pass through `v1_light_segs` keeps the default's bytes and `k̂`; it reports the
/// segments (20 s at 50 % in ≤ 4 s pieces = 3) and a positive spread for a mix that changes;
/// a guard that never fires gives the same bytes and does not fall back.
#[test]
fn s74_segs_same_k() {
    let pcm = sig(20, 0x7401);
    let def = encode_to_vec(v1(), &pcm).unwrap();
    let (b, r) = encode_to_vec_v1(v1(), &pcm, n50(None)).unwrap();
    assert_eq!(b, def);
    assert_eq!(r.segs, 3);
    assert!(r.seg_spread > 0.0, "{r:?}");
    assert!(!r.fell_back);
    for g in [
        V1Guard::Short { secs: 5 },
        V1Guard::Spread { milli: 60_000 },
        V1Guard::ShortSpread {
            secs: 60,
            milli: 60_000,
        },
        V1Guard::MinSeg {
            ms: 3000,
            frac_pct: 75,
        },
    ] {
        let (bg, rg) = encode_to_vec_v1(v1(), &pcm, n50(Some(g))).unwrap();
        assert_eq!(bg, def, "{g:?}");
        assert_eq!((rg.k, rg.item_l, rg.segs), (r.k, r.item_l, r.segs), "{g:?}");
        assert!(!rg.fell_back, "{g:?}");
    }
}

/// On a 10 s item (two light segments, so a spread) a firing fallback guard gives G10's bytes (`ReuseMin`) and `k`; `MinSeg` on a short item
/// codes the wider share instead — the bytes of `Light` at that share.
#[test]
fn s74_guards_fire() {
    let pcm = sig(10, 0x7402);
    let (g10, rg) = encode_to_vec_v1(v1(), &pcm, V1Pass::ReuseMin).unwrap();
    for g in [
        V1Guard::Short { secs: 12 },
        V1Guard::Spread { milli: 0 },
        V1Guard::ShortSpread { secs: 12, milli: 0 },
    ] {
        let (b, r) = encode_to_vec_v1(v1(), &pcm, n50(Some(g))).unwrap();
        assert_eq!(b, g10, "{g:?}");
        assert_eq!((r.k, r.item_l), (rg.k, rg.item_l), "{g:?}");
        assert!(r.fell_back, "{g:?}");
    }
    // 10 s at 50 %: two 2.5 s segments < 3 s → 75 % (two 3.75 s segments).
    let wide = V1Pass::Light {
        frac_pct: 75,
        seg_s: 4,
        l_prime: GK_V1_L_PRIME_F,
    };
    let (bw, rw) = encode_to_vec_v1(v1(), &pcm, wide).unwrap();
    let ms = V1Guard::MinSeg {
        ms: 3000,
        frac_pct: 75,
    };
    let (bm, rm) = encode_to_vec_v1(v1(), &pcm, n50(Some(ms))).unwrap();
    assert_eq!(bm, bw);
    assert_eq!((rm.k, rm.first_samples), (rw.k, rw.first_samples));
    assert!(rm.fell_back);
}
