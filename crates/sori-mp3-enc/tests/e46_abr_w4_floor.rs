//! Task E-46 (D-0316 ②): E-42's ABR 96·192 segment narrowed to `N ≥ 96`. Both builds:
//!
//! - ABR 80·88 stereo and 64 mono (T-141's 'narrow' cells) = the pre-E-42 path — the bytes
//!   with `no_abr_inherit` + `no_abr_w4` ([`E11C`], main's with both switches on) — and no
//!   longer main's default ([`MAIN`], E-42's w4);
//! - ABR 96·192 (stereo and mono), CBR 80·96 and VBR V6 = main's default bytes.
//!
//! [`MAIN`] and [`E11C`] were taken on main `2cace5b` ([`dump`] uses only API main has).
//! VBR probes pin E-47's `no_v4_c44`·`no_v6_c44` off-switches (the V6 row is pre-C44 bytes).
//! Inputs: `e21_signals.rs` (2 s, wide and clicks).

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

const SECS: f32 = 2.0;
const KINDS: [Kind; 2] = [Kind::Wide, Kind::Clicks];

/// Input rate, channels, mode.
#[derive(Clone, Copy, Debug)]
struct Probe(u32, u8, RateMode);

const fn abr(fs: u32, ch: u8, kbps: u16) -> Probe {
    Probe(fs, ch, RateMode::Abr { kbps })
}

/// T-141's `N < 96` cells (the stereo ones on the default 32 kHz stream and at 48 kHz).
const BELOW: [Probe; 5] = [
    abr(44_100, 2, 80),
    abr(44_100, 2, 88),
    abr(48_000, 2, 88),
    abr(44_100, 1, 64),
    abr(48_000, 1, 64),
];

/// Streams that keep main's default bytes.
const KEEP: [Probe; 8] = [
    abr(44_100, 2, 96),
    abr(44_100, 1, 96),
    abr(44_100, 2, 192),
    abr(44_100, 1, 192),
    Probe(44_100, 2, RateMode::Cbr { kbps: 80 }),
    Probe(44_100, 2, RateMode::Cbr { kbps: 96 }),
    Probe(44_100, 1, RateMode::Cbr { kbps: 64 }),
    Probe(44_100, 2, RateMode::Vbr { quality: 6 }),
];

fn config(Probe(fs, ch, mode): Probe) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = mode;
    // E-49 (D-0326): mono 64·80·112 take their key's stereo bundle — the switch
    // keeps the former bytes (`e49_mono_bundle_key` pins the new ones).
    c.overrides.no_mono_bundle_key = true;
    if matches!(mode, RateMode::Vbr { .. }) {
        // E-47 moved the V4·V6 defaults to C44; the V6 row is main's (pre-E-47) bytes.
        c.overrides.no_v4_c44 = true;
        c.overrides.no_v6_c44 = true;
    }
    c
}

fn e11c(p: Probe) -> EncoderConfig {
    let mut c = config(p);
    c.overrides.no_abr_inherit = true;
    c.overrides.no_abr_w4 = true;
    c
}

fn fp(c: EncoderConfig, k: Kind) -> String {
    let x = signal(k, c.sample_rate, usize::from(c.channels), SECS);
    md5(&encode_to_vec(c, &x).unwrap())
}

/// main's default: [`BELOW`] then [`KEEP`], each × [`KINDS`] (wide, clicks).
const MAIN: [[&str; 2]; 13] = [
    [
        "4dd34802e1f8b742bf9a4f0a6a8bed6e",
        "a390b830f83d76af17277bb4e049dc29",
    ], // ABR 80 44.1 st
    [
        "d14884cefdf3e26f93aa2bef018f14ab",
        "e88b8342fbb2e6bf01387b9c09600cac",
    ], // ABR 88 44.1 st
    [
        "0a5b6885b9949da9be62ca907da9cbad",
        "fedf75a23e23d238b9f29deeb0d78e1d",
    ], // ABR 88 48 st
    [
        "4745ab4449876be108f0c673ac2a50fc",
        "699770fceed60abfc0611c391cefdf9a",
    ], // ABR 64 44.1 mono
    [
        "5833753b4bc15f85d4f351e6a3409a9c",
        "9a4351347ec5856b719c8031f8a10987",
    ], // ABR 64 48 mono
    [
        "5f8205881cdb1f80893106e042f86b6b",
        "c826d3ddbe668e82a9d567c0a81d5add",
    ], // ABR 96 st
    [
        "9d79781b07486ee31745fefd1f98505b",
        "299c1134c26016e6913f72e5660aee10",
    ], // ABR 96 mono
    [
        "531d0f3dfd139723d1463bd99ec58e90",
        "1a70bbcffd96bbebd81c0b8268f0862b",
    ], // ABR 192 st
    [
        "7340b822c196fc3acba474a885b14a34",
        "20f92099f5925ad620e490ef40561e2e",
    ], // ABR 192 mono
    [
        "7f93c111769dca52e1fa83656534eebf",
        "0f913fa8eaceac873441c552c021eaed",
    ], // CBR 80 st
    [
        "45fdd817463f7bb8bbcd2d35b3e32bc0",
        "7f7285602044122b2ed72fdc7ec76bf2",
    ], // CBR 96 st
    [
        "46f7e3547feaae8b3e4175897cc07a7a",
        "7105969a624b2c46bbeb38b55ce7c8d3",
    ], // CBR 64 mono
    [
        "0f922498486104e4bb920d3ce1e0a3b0",
        "b6b0908927fdeea12183e4c01be994e8",
    ], // V6 st
];

/// main's [`BELOW`] bytes with `no_abr_inherit` + `no_abr_w4` (the pre-E-42 path).
const E11C: [[&str; 2]; 5] = [
    [
        "0a3e96399daa57da92472c3e36e8b2e3",
        "7a2daba3520c07c0c581c140e095e1d9",
    ], // ABR 80 44.1 st
    [
        "44f678f6c43d2e9a02538aa6ce3b259a",
        "3fcdeb97eb28f3c9a4f6e9ef4660d148",
    ], // ABR 88 44.1 st
    [
        "0b9fb7ce5dd70123964548ac09036ea5",
        "22c0c24de8669e0a1b07901d74a5692c",
    ], // ABR 88 48 st
    [
        "5866e108473028bea3c1b7ceb438f513",
        "b769a6e64fcbd4628f4ee86cb4e55672",
    ], // ABR 64 44.1 mono
    [
        "42a1840e271c8c14b0e3c25de4aa2213",
        "3a3f04bfd2ae5a1a5fd667c80ceb0b83",
    ], // ABR 64 48 mono
];

#[test]
fn below_96_is_pre_e42_path() {
    for (i, p) in BELOW.into_iter().enumerate() {
        for (j, k) in KINDS.into_iter().enumerate() {
            let got = fp(config(p), k);
            assert_eq!(got, E11C[i][j], "{p:?} {k:?}");
            assert_ne!(got, MAIN[i][j], "{p:?} {k:?}: not E-42 w4");
            assert_eq!(fp(e11c(p), k), E11C[i][j], "{p:?} {k:?}: switches");
        }
    }
}

#[test]
fn from_96_and_others_keep_main() {
    for (i, p) in KEEP.into_iter().enumerate() {
        for (j, k) in KINDS.into_iter().enumerate() {
            assert_eq!(fp(config(p), k), MAIN[BELOW.len() + i][j], "{p:?} {k:?}");
        }
    }
}

#[test]
fn deterministic() {
    let c = config(BELOW[0]);
    assert_eq!(fp(c, Kind::Clicks), fp(c, Kind::Clicks));
}

#[test]
#[ignore = "fingerprint dump (main's API only)"]
fn dump() {
    println!("MAIN");
    for p in BELOW.into_iter().chain(KEEP) {
        let row: Vec<String> = KINDS.into_iter().map(|k| fp(config(p), k)).collect();
        println!("    [\"{}\", \"{}\"], // {p:?}", row[0], row[1]);
    }
    println!("E11C");
    for p in BELOW {
        let row: Vec<String> = KINDS.into_iter().map(|k| fp(e11c(p), k)).collect();
        println!("    [\"{}\", \"{}\"], // {p:?}", row[0], row[1]);
    }
}
