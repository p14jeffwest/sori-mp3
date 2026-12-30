//! Task E-50 (C51, D-0322 ②): ABR 128·160 default = T-146 `d2` — E-39's inheritance + w4
//! (`ABR_W4_KNOBS`) + E-45 G2 `abr_guard_short = 2`. Both builds:
//!
//! - ABR 128·160 (stereo and mono, 44.1 and 48 kHz) = the new bytes [`NEW`], not main's
//!   default ([`MAIN`]);
//! - the off switch `no_abr_d2_128_160` = main's ABR 128·160 bytes ([`MAIN`]);
//! - ABR 96·112·192·224, CBR 128·160 and VBR V2 = main's default bytes ([`MAIN`]).
//!
//! `experiments` adds: the new default = the T-146 `d2` flags spelled out on the off path
//! (inheritance on, w4 knobs, `abr_guard_short = 2`).
//!
//! [`MAIN`] was taken on main `5c13818` (a one-off dump there: the same probes with the
//! API main has). Inputs: `e21_signals.rs` (2 s, wide and clicks).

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

/// Tasks E-89·E-90·E-91 (D-0469·D-0470·D-0471): the bytes pinned here are main's before C70
/// became the CBR 256 / VBR V2 default, C71 the CBR 112 / 128 default and all3 the VBR V2
/// default — the off paths (`no_hf21`, `no_rescue`, `no_v2_all3`; task E-93 (D-0475): and
/// `no_hf_keep` for C74's V0·V2·V4 hold; task E-94b (D-0487): and `no_region_search`, the
/// Huffman region search of every stream; task E-95 (D-0513): and `no_short_dl`, V2's
/// SHORT-granule `ΔL`; task E-96 (D-0560): and `no_c320_qc`, CBR 320's QC bundle).
fn pre89(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.no_hf21 = true;
    c.overrides.no_rescue = true;
    c.overrides.no_v2_all3 = true;
    c.overrides.no_hf_keep = true;
    c.overrides.no_region_search = true;
    c.overrides.no_short_dl = true;
    c.overrides.no_c320_qc = true;
    c
}

const SECS: f32 = 2.0;
const KINDS: [Kind; 2] = [Kind::Wide, Kind::Clicks];

/// Input rate, channels, mode.
#[derive(Clone, Copy, Debug)]
struct Probe(u32, u8, RateMode);

const fn abr(fs: u32, ch: u8, kbps: u16) -> Probe {
    Probe(fs, ch, RateMode::Abr { kbps })
}

/// The ABR 128·160 segment's streams.
const SEG: [Probe; 6] = [
    abr(44_100, 2, 128),
    abr(48_000, 2, 128),
    abr(44_100, 1, 128),
    abr(44_100, 2, 160),
    abr(48_000, 2, 160),
    abr(44_100, 1, 160),
];

/// Streams that keep main's default bytes.
const KEEP: [Probe; 7] = [
    abr(44_100, 2, 96),
    abr(44_100, 2, 112),
    abr(44_100, 2, 192),
    abr(44_100, 2, 224),
    Probe(44_100, 2, RateMode::Cbr { kbps: 128 }),
    Probe(44_100, 2, RateMode::Cbr { kbps: 160 }),
    Probe(44_100, 2, RateMode::Vbr { quality: 2 }),
];

fn config(Probe(fs, ch, mode): Probe) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = mode;
    c
}

fn off(p: Probe) -> EncoderConfig {
    let mut c = config(p);
    c.overrides.no_abr_d2_128_160 = true;
    c
}

fn fp(c: EncoderConfig, k: Kind) -> String {
    let x = signal(k, c.sample_rate, usize::from(c.channels), SECS);
    md5(&encode_to_vec(pre89(c), &x).unwrap())
}

/// The new default of [`SEG`] × [`KINDS`] (wide, clicks).
const NEW: [[&str; 2]; 6] = [
    [
        "8ce9d62db866c3a51133b24565b9cc6e",
        "5bc383f03ee514c11620041693c4e293",
    ], // ABR 128 44.1 st
    [
        "99053414876f855cd2c7c9882b36df57",
        "4aab46631db032efbc5bee6f30ee1185",
    ], // ABR 128 48 st
    [
        "589fb936daeb73c7244eff8cf8a8b003",
        "40f99a066c0d277f9145058a2c5169a7",
    ], // ABR 128 44.1 mono
    [
        "09f8fcc34f649b659b770f5b5a6c967a",
        "6a7ca983b45861767ae73ae3f09f369a",
    ], // ABR 160 44.1 st
    [
        "b34196a246071367c6f6ea4544fe3333",
        "0386cf5d8c9c51bb24e3ef03c2e2848c",
    ], // ABR 160 48 st
    [
        "55b2917d0de9feb6514c772037265cfa",
        "cb9c5e3e6ef4c9ffd61cc323e22d2963",
    ], // ABR 160 44.1 mono
];

/// main's default: [`SEG`] then [`KEEP`], each × [`KINDS`].
const MAIN: [[&str; 2]; 13] = [
    [
        "94293f8bc924984a2404b7e8f526c46c",
        "0e0a6d5e589b30bddfa49e4f9a2c6012",
    ], // ABR 128 44.1 st
    [
        "a9c0b2670acee4b776f4fa265aea57c8",
        "84ca9fbb86787ea7b704590af1ae21a4",
    ], // ABR 128 48 st
    [
        "a1fb40df4d80eab10a15341a2857d32f",
        "180e912c96bdcae955da2688ca8949ea",
    ], // ABR 128 44.1 mono
    [
        "af82574da46e87b8e738414ab51034d7",
        "63d237a9c67d6c1362df5d9be8d1c0fb",
    ], // ABR 160 44.1 st
    [
        "8ed96a6b7209b97db2235bc178e1d43f",
        "c5fd8fea8543af5dc9aab9e14f860873",
    ], // ABR 160 48 st
    [
        "a8ae17c98dbe8bb705522699d22b89ea",
        "1d532054bd03fb702f123506379c6071",
    ], // ABR 160 44.1 mono
    [
        "5f8205881cdb1f80893106e042f86b6b",
        "c826d3ddbe668e82a9d567c0a81d5add",
    ], // ABR 96 st
    [
        "816db03002ff07950ed2d028a5f9c72c",
        "ba627f02deea6a71b1b5558d87ae7116",
    ], // ABR 112 st
    [
        "531d0f3dfd139723d1463bd99ec58e90",
        "1a70bbcffd96bbebd81c0b8268f0862b",
    ], // ABR 192 st
    [
        "dc7e7f257a833437346fd4597c8322ef",
        "7ec242ca1f5a070d6dcf46b061623185",
    ], // ABR 224 st
    [
        "27e184fdbd022c03230d362dd4473007",
        "ff78773afd58653c373c8f49e6b25218",
    ], // CBR 128 st
    [
        "c4303af96d0372f2e9d3749193222e84",
        "24c46cc6aeaf84e29a0636f48ac84a8b",
    ], // CBR 160 st
    [
        "2df7d5dcd1bc2c612be48f5948f972cd",
        "94be6165dd2e18e72fdee8e12152fcf0",
    ], // V2 st
];

#[test]
fn e50_seg_default_is_d2() {
    for (i, &p) in SEG.iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            let got = fp(config(p), k);
            assert_eq!(got, NEW[i][j], "{p:?} {k:?}");
            assert_ne!(got, MAIN[i][j], "{p:?} {k:?}: still main's bytes");
        }
    }
}

#[test]
fn e50_off_switch_is_main() {
    for (i, &p) in SEG.iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            assert_eq!(fp(off(p), k), MAIN[i][j], "{p:?} {k:?}");
        }
    }
}

#[test]
fn e50_other_rates_keep_main() {
    for (i, &p) in KEEP.iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            assert_eq!(fp(config(p), k), MAIN[SEG.len() + i][j], "{p:?} {k:?}");
            // The off switch touches only the 128·160 rows.
            assert_eq!(fp(off(p), k), MAIN[SEG.len() + i][j], "{p:?} {k:?} off");
        }
    }
}

/// T-146 `d2` = `--abr-inherit on --abr-knobs 32:4:256:8 --abr-guard-short 2`: spelled out
/// on the off path, the same bytes as the new default.
#[cfg(feature = "experiments")]
#[test]
fn e50_default_is_t146_d2_flags() {
    use sori_mp3_enc::lab::AbrKnobs;
    for &p in &SEG {
        for &k in &KINDS {
            let mut c = off(p);
            c.overrides.abr_inherit_segment = true;
            c.overrides.abr_knobs = AbrKnobs {
                k_1024: 32,
                lambda0_frames: 4,
                boost_frames: 256,
                boost_gain: 8,
            };
            c.overrides.abr_guard_short = 2;
            assert_eq!(fp(c, k), fp(config(p), k), "{p:?} {k:?}");
        }
    }
}

/// Without `experiments` a caller's own G2 value is refused (D-0138 ①); the fill is not.
#[cfg(not(feature = "experiments"))]
#[test]
fn e50_explicit_guard_needs_feature() {
    let mut c = config(SEG[0]);
    c.overrides.abr_guard_short = 2;
    let x = signal(Kind::Wide, c.sample_rate, 2, 0.1);
    assert!(encode_to_vec(pre89(c), &x).is_err());
}

/// `cargo test --release -p sori-mp3-enc --features resample --test e50_abr_d2_128_160 --
/// --ignored --nocapture dump` prints this tree's [`NEW`] (default) and off-switch rows.
#[test]
#[ignore = "fingerprint dump"]
fn dump() {
    for &p in SEG.iter().chain(&KEEP) {
        let n: Vec<String> = KINDS.iter().map(|&k| fp(config(p), k)).collect();
        let o: Vec<String> = KINDS.iter().map(|&k| fp(off(p), k)).collect();
        println!("{p:?}\tnew {n:?}\toff {o:?}");
    }
}
