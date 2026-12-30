//! Task E-70 (C66 `short@12`, design 17 §10.18.4, D-0389): the VBR V1 default runs the light
//! first pass (E-60 N50) only on items of at least [`GK_V1_SHORT_S`] = 12 s; shorter items take
//! G10's whole-item first pass and its small tape (the `no_v1_light` bytes), decided from the
//! length before any first pass. Both builds:
//!
//! - V1 items shorter than 12 s (2 s, 9 s, 12 s less one sample) = the `no_v1_light` bytes,
//!   and the 9 s probe = `e60_vbr_v1_light.rs` `G10_9S`;
//! - V1 items of 12 s and more (exactly 12 s, 13 s) = the `no_v1_short_guard` bytes (the E-60
//!   N50 default);
//! - the light and G10 bytes differ on the clicks mix, so each side is a real choice;
//! - V0, V2, CBR 192 and ABR 192 = the same with `no_v1_short_guard` on or off.
//!
//! `experiments` adds: the default = `encode_to_vec_v1` with
//! `V1Pass::Guarded { 50, 4, −6221, Short { 12 } }` (the S-74 / T-169 `Ⓢ` arm), and a falling
//! back `Short` item runs no light pass (no segments, the first pass = the item).

#![cfg(feature = "resample")]

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;
#[path = "e21_signals.rs"]
mod sig;

use e09a::md5;
use sig::{signal, Kind};
use sori_mp3_enc::lab::{EncoderConfig, RateMode, GK_V1_SHORT_S};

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

const V1: RateMode = RateMode::Vbr { quality: 1 };

fn config(fs: u32, ch: u8, mode: RateMode) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = mode;
    c.overrides.no_region_search = true; // E-94b: the pins predate the region search
    c
}

fn g10(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.no_v1_light = true;
    c
}

fn n50(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.no_v1_short_guard = true;
    c
}

fn enc(c: EncoderConfig, x: &[f32]) -> Vec<u8> {
    encode_to_vec(c, x).unwrap()
}

/// `secs` of `kind` at `fs`, `ch` channels, cut to `n` samples per channel when given.
fn pcm(kind: Kind, fs: u32, ch: u8, secs: f32, n: Option<usize>) -> Vec<f32> {
    let mut x = signal(kind, fs, usize::from(ch), secs);
    if let Some(n) = n {
        x.truncate(n * usize::from(ch));
    }
    x
}

#[test]
fn e70_constant() {
    assert_eq!(GK_V1_SHORT_S, 12);
}

/// Shorter than 12 s: the default is G10's first pass (the `no_v1_light` bytes).
#[test]
fn e70_short_items_take_g10() {
    let mut differ = 0;
    for (fs, ch, secs, cut) in [
        (44_100, 2, 2.0, None),
        (48_000, 1, 2.0, None),
        (32_000, 2, 2.0, None),
        (44_100, 2, 9.0, None),
        (44_100, 1, 12.5, Some(12 * 44_100 - 1)),
    ] {
        for kind in [Kind::Wide, Kind::Clicks] {
            let x = pcm(kind, fs, ch, secs, cut);
            let c = config(fs, ch, V1);
            let def = enc(c, &x);
            assert_eq!(def, enc(g10(c), &x), "{fs} {ch} {secs} {kind:?}");
            differ += usize::from(def != enc(n50(c), &x));
        }
    }
    assert!(differ > 0, "the guard never changed the bytes");
}

/// The 9 s probe of `e60_vbr_v1_light.rs`: the default is now its `G10_9S`.
#[test]
fn e70_9s_default_is_g10_md5() {
    let want = [
        "a10029f8263957ed07685979291dbd7b",
        "2f52f90a34d59927f61b7011e58f1a4d",
    ];
    for (j, kind) in [Kind::Wide, Kind::Clicks].into_iter().enumerate() {
        let x = pcm(kind, 44_100, 2, 9.0, None);
        assert_eq!(md5(&enc(config(44_100, 2, V1), &x)), want[j], "{kind:?}");
    }
}

/// 12 s and more: the default is the light first pass (the E-60 N50 bytes).
#[test]
fn e70_long_items_take_n50() {
    let mut differ = 0;
    for (fs, ch, secs, cut) in [
        (48_000, 1, 12.5, Some(12 * 48_000)),
        (44_100, 2, 13.0, None),
    ] {
        for kind in [Kind::Wide, Kind::Clicks] {
            let x = pcm(kind, fs, ch, secs, cut);
            let c = config(fs, ch, V1);
            let def = enc(c, &x);
            assert_eq!(def, enc(n50(c), &x), "{fs} {ch} {secs} {kind:?}");
            differ += usize::from(def != enc(g10(c), &x));
        }
    }
    assert!(differ > 0, "the light pass never changed the bytes");
}

/// Off the V1 G-k path the switch changes nothing.
#[test]
fn e70_switch_only_on_v1() {
    for mode in [
        RateMode::Vbr { quality: 0 },
        RateMode::Vbr { quality: 2 },
        RateMode::Cbr { kbps: 192 },
        RateMode::Abr { kbps: 192 },
    ] {
        for kind in [Kind::Wide, Kind::Clicks] {
            let x = pcm(kind, 44_100, 2, 2.0, None);
            let c = config(44_100, 2, mode);
            assert_eq!(enc(c, &x), enc(n50(c), &x), "{mode:?} {kind:?}");
        }
    }
}

/// The default is the S-74 / T-169 prototype `guard:50:4:−6221:short@12`; a falling-back
/// `Short` item no longer runs the light pass.
#[cfg(feature = "experiments")]
#[test]
fn e70_default_is_the_prototype_short12() {
    use sori_mp3_enc::lab::{encode_to_vec_v1, V1Guard, V1Pass, GK_V1_L_PRIME_F};
    let pass = V1Pass::Guarded {
        frac_pct: 50,
        seg_s: 4,
        l_prime: GK_V1_L_PRIME_F,
        guard: V1Guard::Short { secs: 12 },
    };
    for (secs, fell) in [(9.0, true), (13.0, false)] {
        for kind in [Kind::Wide, Kind::Clicks] {
            let x = pcm(kind, 44_100, 2, secs, None);
            let c = config(44_100, 2, V1);
            let (b, rep) = encode_to_vec_v1(c, &x, pass).unwrap();
            assert_eq!(b, enc(c, &x), "{secs} {kind:?}");
            assert_eq!(rep.fell_back, fell, "{secs} {kind:?}");
            if fell {
                assert_eq!(rep.segs, 0);
                assert_eq!(rep.first_samples, (x.len() / 2) as u64);
            } else {
                assert!(rep.segs > 0);
            }
        }
    }
}
