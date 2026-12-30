//! Task E-60 (C66 N50, design 17 §10.18.2 (나), D-0359): the VBR V1 default's first pass is
//! the light one — 50 % of the item in segments of at most 4 s, `k̂` → the item `L` at
//! `L′_F` −6221. Both builds:
//!
//! - V1 (44.1 / 48 / 32 kHz stereo, 44.1 / 48 kHz mono, 2 s and 9 s) = the new bytes [`N50`];
//! - the off switch `no_v1_light` = the E-59 bytes (G10, `e52_vbr_v1_gk.rs` `NEW`, and the
//!   9 s [`G10_9S`]);
//! - V0, V2, CBR 192 and ABR 192 = the same with the switch on or off.
//!
//! `experiments` adds: the default = `encode_to_vec_v1` with `V1Pass::Light { 50, 4, −6221 }`
//! (the S-70 / T-163 prototype). Inputs: `e21_signals.rs` (wide and clicks). [`N50`] was
//! taken on this branch; the light pass is T-163's `Ⓝ50` arm (public 24 + long 3 md5 in the
//! task's result).

#![cfg(feature = "resample")]

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;
#[path = "e21_signals.rs"]
mod sig;

use e09a::md5;
use sig::{signal, Kind};
use sori_mp3_enc::lab::{EncoderConfig, RateMode};

/// Task E-94b (D-0487): the bytes pinned here predate the Huffman region search (on by
/// default since E-94b) and V2's SHORT-granule `ΔL` (E-95) — every encode of this file takes
/// their off paths (`no_region_search`, `no_short_dl`; `e94b_tests`·`e95_tests` pin the new bytes).
fn encode_to_vec(
    mut c: sori_mp3_enc::lab::EncoderConfig,
    pcm: &[f32],
) -> Result<Vec<u8>, sori_mp3_enc::EncodeError> {
    c.overrides.no_region_search = true;
    c.overrides.no_short_dl = true;
    c.overrides.no_c320_qc = true;
    sori_mp3_enc::lab::encode_to_vec(c, pcm)
}

const KINDS: [Kind; 2] = [Kind::Wide, Kind::Clicks];

/// Input rate, channels, mode, seconds.
#[derive(Clone, Copy, Debug)]
struct Probe(u32, u8, RateMode, f32);

const V1: RateMode = RateMode::Vbr { quality: 1 };

/// The V1 streams (MPEG-1 rates).
const SEG: [Probe; 6] = [
    Probe(44_100, 2, V1, 2.0),
    Probe(48_000, 2, V1, 2.0),
    Probe(44_100, 1, V1, 2.0),
    Probe(32_000, 2, V1, 2.0),
    Probe(48_000, 1, V1, 2.0),
    Probe(44_100, 2, V1, 9.0),
];

/// Streams the switch does not touch.
const KEEP: [Probe; 4] = [
    Probe(44_100, 2, RateMode::Vbr { quality: 0 }, 2.0),
    Probe(44_100, 2, RateMode::Vbr { quality: 2 }, 2.0),
    Probe(44_100, 2, RateMode::Cbr { kbps: 192 }, 2.0),
    Probe(44_100, 2, RateMode::Abr { kbps: 192 }, 2.0),
];

/// E-70: the probes are shorter than the `short@12` guard, so the light pass is held on every
/// item with `no_v1_short_guard` — the E-60 default's bytes ([`N50`]); `e70_v1_short_guard.rs`
/// holds the new default.
fn config(Probe(fs, ch, mode, _): Probe) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = mode;
    c.overrides.no_v1_short_guard = true;
    c.overrides.no_region_search = true; // E-94b: the pins predate the region search
    c
}

fn off(p: Probe) -> EncoderConfig {
    let mut c = config(p);
    c.overrides.no_v1_light = true;
    c
}

fn pcm(p: Probe, k: Kind) -> Vec<f32> {
    signal(k, p.0, usize::from(p.1), p.3)
}

fn fp(c: EncoderConfig, x: &[f32]) -> String {
    md5(&encode_to_vec(c, x).unwrap())
}

/// The new default of [`SEG`] × [`KINDS`] (wide, clicks).
const N50: [[&str; 2]; 6] = [
    [
        "9a8cbe41773b3f3ad6907d743fbd6044",
        "558c9cfdcd0f8dbe0c9169e0e7020335",
    ], // V1 44.1 st
    [
        "0d9c80cf2b7e50ff8227f8d21cba433d",
        "bd825ea0ca135ab32d0142569370738b",
    ], // V1 48 st
    [
        "96a34dc0c8e5cc5842a67acd9067d435",
        "8b866e4bb99c70b2549272e2b42be262",
    ], // V1 44.1 mono (wide: the same item L as G10)
    [
        "9b78cab98fdd5ee651dc2aa70a434b47",
        "0cecd67873e7dc4ba3c7ac2a5e6dd1c1",
    ], // V1 32 st
    [
        "70de3ba803079bb3f61cf981ef00e0a7",
        "1f9cb057e7bf3b827b825ac41b36d124",
    ], // V1 48 mono
    [
        "ebc4f345fac8887fef312d123fc074cf",
        "8588feb0c4644595abc6eecd037b243b",
    ], // V1 44.1 st, 9 s
];

/// The E-59 bytes of the 9 s probe (the 2 s ones are `e52_vbr_v1_gk.rs` `NEW`).
const G10_9S: [&str; 2] = [
    "a10029f8263957ed07685979291dbd7b",
    "2f52f90a34d59927f61b7011e58f1a4d",
];

#[test]
fn e60_v1_default_is_n50() {
    for (i, &p) in SEG.iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            assert_eq!(fp(config(p), &pcm(p, k)), N50[i][j], "{p:?} {k:?}");
        }
    }
}

/// The off switch keeps the E-59 (G10) bytes.
#[test]
fn e60_off_switch_is_g10() {
    for &k in &KINDS {
        let p = SEG[5];
        let j = usize::from(k == Kind::Clicks);
        assert_eq!(fp(off(p), &pcm(p, k)), G10_9S[j], "{p:?} {k:?}");
    }
}

#[test]
fn e60_switch_only_on_v1() {
    for &p in &KEEP {
        for &k in &KINDS {
            let x = pcm(p, k);
            assert_eq!(fp(config(p), &x), fp(off(p), &x), "{p:?} {k:?}");
        }
    }
}

/// The default is the S-70 / T-163 prototype's `light:50:4:−6221`.
#[cfg(feature = "experiments")]
#[test]
fn e60_default_is_the_prototype_n50() {
    use sori_mp3_enc::lab::{encode_to_vec_v1, V1Pass, GK_V1_L_PRIME_F};
    let n50 = V1Pass::Light {
        frac_pct: 50,
        seg_s: 4,
        l_prime: GK_V1_L_PRIME_F,
    };
    for &p in &SEG {
        for &k in &KINDS {
            let x = pcm(p, k);
            let (b, rep) = encode_to_vec_v1(config(p), &x, n50).unwrap();
            assert_eq!(md5(&b), fp(config(p), &x), "{p:?} {k:?}");
            assert!(rep.first_samples > 0);
        }
    }
}
