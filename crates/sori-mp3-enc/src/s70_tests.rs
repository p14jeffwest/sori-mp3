//! S-70 (design 17 §10.18.2): the V1 G-k first-pass forms — engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::vbr::GK_V1_L_PRIME;
use crate::{
    encode_to_vec, encode_to_vec_v1, EncodeError, EncoderConfig, Feature, RateMode, V1Pass,
};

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

fn v(q: u8) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    c.mode = RateMode::Vbr { quality: q };
    c
}

/// G10 (whole-item first pass): E-60's off switch of the light default.
fn g10(pcm: &[f32]) -> Vec<u8> {
    let mut c = v(1);
    c.overrides.no_v1_light = true;
    encode_to_vec(c, pcm).unwrap()
}

/// (가): both tapes give `encode_to_vec`'s bytes; the small tape is the smaller one; a
/// non-V1 stream passes through with an empty report.
#[test]
fn s70_reuse_same_bytes() {
    let pcm = sig(6, 0x7001);
    let g10 = g10(&pcm);
    let (full, rf) = encode_to_vec_v1(v(1), &pcm, V1Pass::Reuse).unwrap();
    let (min, rm) = encode_to_vec_v1(v(1), &pcm, V1Pass::ReuseMin).unwrap();
    assert_eq!(full, g10, "full tape");
    assert_eq!(min, g10, "small tape");
    assert!(
        rm.tape_packed > 0 && rm.tape_packed < rf.tape_packed / 3,
        "{rm:?} {rf:?}"
    );
    assert!(rm.tape_bytes < rf.tape_bytes);
    assert_eq!((rf.k, rf.item_l), (rm.k, rm.item_l));
    assert_eq!(rf.first_samples, 6 * 44_100);
    let (b4, r4) = encode_to_vec_v1(v(4), &pcm, V1Pass::ReuseMin).unwrap();
    assert_eq!(b4, encode_to_vec(v(4), &pcm).unwrap());
    assert_eq!(r4, crate::V1PassReport::default());
}

/// (나): the whole item in one segment (100 %, segments up to 60 s) is G10's first pass —
/// the same `k`, `L` and bytes; a quarter in 1 s segments codes a quarter of the samples and
/// lands near `k`; shares and segments out of range are refused.
#[test]
fn s70_light() {
    let pcm = sig(8, 0x7002);
    let g10 = g10(&pcm);
    let (_, rf) = encode_to_vec_v1(v(1), &pcm, V1Pass::ReuseMin).unwrap();
    let whole = V1Pass::Light {
        frac_pct: 100,
        seg_s: 60,
        l_prime: GK_V1_L_PRIME,
    };
    let (b, r) = encode_to_vec_v1(v(1), &pcm, whole).unwrap();
    assert_eq!((r.k, r.item_l), (rf.k, rf.item_l));
    assert_eq!(b, g10);
    let quarter = V1Pass::Light {
        frac_pct: 25,
        seg_s: 1,
        l_prime: GK_V1_L_PRIME,
    };
    let (_, rq) = encode_to_vec_v1(v(1), &pcm, quarter).unwrap();
    assert_eq!(rq.first_samples, 2 * 44_100);
    assert!((rq.k / rf.k - 1.0).abs() < 0.15, "k̂ {} vs k {}", rq.k, rf.k);
    let refused = |p| {
        matches!(
            encode_to_vec_v1(v(1), &pcm, p),
            Err(EncodeError::Unsupported(Feature::VbrRef))
        )
    };
    // E-60: the default is N50 (E-70: held on this short item by `no_v1_short_guard`).
    let n50 = V1Pass::Light {
        frac_pct: 50,
        seg_s: 4,
        l_prime: crate::vbr::GK_V1_L_PRIME_F,
    };
    let mut held = v(1);
    held.overrides.no_v1_short_guard = true;
    assert_eq!(
        encode_to_vec_v1(v(1), &pcm, n50).unwrap().0,
        encode_to_vec(held, &pcm).unwrap()
    );
    for (f, s) in [(0, 4), (101, 4), (25, 0), (25, 61)] {
        assert!(refused(V1Pass::Light {
            frac_pct: f,
            seg_s: s,
            l_prime: GK_V1_L_PRIME
        }));
    }
}
