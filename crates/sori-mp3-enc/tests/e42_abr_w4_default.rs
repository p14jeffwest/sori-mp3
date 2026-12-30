//! Task E-42 (D-0306 ①): the ABR 96·192 segment default — T-137 `aiw4` (bundle inheritance
//! and w4 `32:4:256:8`) on ABR `N` with `inherit_kbps(N)` ∈ {96, 192}; 128·160 keep main's
//! bytes. Both builds.
//!
//! [`MAIN`] = main's ABR bytes before the change (`tests/e39_abr_inherit.rs`, taken on
//! `fdaded4`, still main's at `32f9336`);
//! [`NEW`] was taken with this change ([`dump`]). Inputs: `e21_signals.rs`/`e22_signals.rs`.

#![cfg(feature = "resample")]
#![allow(clippy::cast_possible_truncation)]

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;
#[path = "e21_signals.rs"]
mod sig;
#[path = "e22_signals.rs"]
mod sig22;

use e09a::md5;
use sig::{signal, Kind};
use sig22::{attack, Attack};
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

/// main's ABR bytes (E-39's table), in [`rows`] order.
const MAIN: [&str; 24] = [
    "bea7f9fbc83aa7cbae303ab249b1dc0d",
    "b8214c75e0b52b9c6d8e296e566093a5",
    "fbbb05d2a8a7ca62471162ed692bf4e2",
    "bb69dda846b315e83062b0fdfa9a398d",
    "1286d443a2e28b18e154f46a5094180c",
    "baef2a7d6406969a4eb77284f7103207",
    "df628133c9c15010547cfd3cdd00369a",
    "bc6b3884c849e597ec680b1e8bc0944f",
    "faacb02ea4217f0d4a87528bcfc60154",
    "d2a5ce5dbe3343028d6884c114f4a3f6",
    "7a56f80f1925b5392c7c076a2fc63b85",
    "44024434f31e72fc94591ece93584f08",
    "eabe3c8ce7f2b994f0106917e207f445",
    "558f3995cf59beed97706760b7295ee6",
    "ac5ed20b6e913e902b076c9a99829d59",
    "c52a7176454000809221a072307b690a",
    "0b51c53cb498c72b78eb278f7e59a9bb",
    "174b44f720797d6c7ec9681386f4a20a",
    "bb8afca16a9ac39d6408e5aeb73c29fd",
    "4eca122741bcc93d799a4dcde6d18a70",
    "39ce6d58a3744454bc5c29ecc47d274a",
    "ce3acd2fd6f79975f99f93628f46e30e",
    "3515e32f68c2b4639270860fb679396e",
    "702fc833dbbee016e6dbfcb8b2646230",
];

/// The new default's ABR 96 and 192 bytes, in [`rows`] order (the 96/192 rows only).
const NEW: [&str; 12] = [
    "5dffa68de48fcda805f2bad29ad85f52",
    "92a90afd75707f58baff510617f9fddd",
    "783ac356a4d9fc4107e2a9e5a150fb26",
    "b2b4efba675577ef1a08aea17ea67124",
    "55c59c1d7a19e45c206b420a9b2b126d",
    "a4f6723bf0bf18b9fc3367dda5e40660",
    "3b10b609d27afe80f7dcfb81d508a169",
    "50ad1271cea8bde52fd95dd1270daeea",
    "c3aa173776ff363c1815c8b3248b813e",
    "e95a8c5e03dc1cd23d7a0a991cdcdd0d",
    "4ae19cd3dd72ee60076c94d51923b8ab",
    "ddd2166c59821e212046ff54f2e59172",
];

fn pcm(c: &EncoderConfig, cast: bool) -> Vec<f32> {
    let nch = usize::from(c.channels);
    if cast {
        attack(Attack::Castanets, c.sample_rate, nch, 1.5)
    } else {
        signal(Kind::NearMono, c.sample_rate, nch, 1.0)
    }
}

fn abr(fs: u32, ch: u8, kbps: u16) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = RateMode::Abr { kbps };
    // E-50 moved ABR 128·160 to T-146 `d2` (`e50_abr_d2_128_160`); pin its off path here.
    c.overrides.no_abr_d2_128_160 = true;
    c.overrides.no_abr_ms_corr = true; // E-62: ABR 128 = C65 `x:10:10`
    c
}

/// E-11c: the segment defaults switched out (D-0266 ② form).
fn e11c(fs: u32, ch: u8, kbps: u16) -> EncoderConfig {
    let mut c = abr(fs, ch, kbps);
    c.overrides.no_abr_inherit = true;
    c.overrides.no_abr_w4 = true;
    c
}

fn md5_of(c: EncoderConfig, cast: bool) -> String {
    md5(&encode_to_vec(c, &pcm(&c, cast)).unwrap())
}

/// E-39's `rows` order: 44.1 kHz stereo, mono, 48 kHz stereo × 96/128/160/192 × near-mono,
/// castanets.
fn rows() -> Vec<(u32, u8, u16, bool)> {
    let mut v = Vec::new();
    for (fs, ch) in [(44_100u32, 2u8), (44_100, 1), (48_000, 2)] {
        for kbps in [96u16, 128, 160, 192] {
            for cast in [false, true] {
                v.push((fs, ch, kbps, cast));
            }
        }
    }
    v
}

/// Prints [`NEW`].
#[test]
#[ignore = "table dump"]
fn dump() {
    for (fs, ch, kbps, cast) in rows() {
        if matches!(kbps, 96 | 192) {
            println!("\"{}\",", md5_of(abr(fs, ch, kbps), cast));
        }
    }
}

/// The default: 96·192 = [`NEW`], 128·160 = main.
#[test]
fn e42_default_bytes() {
    let mut new = NEW.iter();
    for ((fs, ch, kbps, cast), main) in rows().into_iter().zip(MAIN) {
        let got = md5_of(abr(fs, ch, kbps), cast);
        if matches!(kbps, 96 | 192) {
            assert_eq!(&got, new.next().unwrap(), "{fs} {ch} ABR {kbps} {cast}");
            assert_ne!(got, main, "{fs} {ch} ABR {kbps} {cast}: w4 changes bytes");
        } else {
            assert_eq!(got, main, "{fs} {ch} ABR {kbps} {cast}");
        }
    }
}

/// Both switches on: every row = main (the E-11c bytes).
#[test]
fn e42_switches_off_is_main() {
    for ((fs, ch, kbps, cast), main) in rows().into_iter().zip(MAIN) {
        assert_eq!(
            md5_of(e11c(fs, ch, kbps), cast),
            main,
            "{fs} {ch} ABR {kbps} {cast}"
        );
    }
}

/// The boundaries on the bytes (44.1 kHz stereo castanets): 113·176·225 = the E-11c bytes,
/// 112·177·224 not.
#[test]
fn e42_boundary_bytes() {
    for (n, inside) in [
        (112u16, true),
        (113, false),
        (176, false),
        (177, true),
        (224, true),
        (225, false),
    ] {
        let got = md5_of(abr(44_100, 2, n), true);
        let old = md5_of(e11c(44_100, 2, n), true);
        assert_eq!(got != old, inside, "ABR {n}");
    }
}

/// With `experiments`: the default = T-137's `aiw4` arm (`--abr-inherit on --abr-knobs
/// 32:4:256:8`) written out as explicit values.
#[cfg(feature = "experiments")]
#[test]
fn e42_default_is_aiw4() {
    for (fs, ch, kbps, cast) in rows() {
        if !matches!(kbps, 96 | 192) {
            continue;
        }
        let mut c = e11c(fs, ch, kbps);
        c.overrides.abr_inherit_segment = true;
        c.overrides.abr_knobs = sori_mp3_enc::lab::AbrKnobs {
            k_1024: 32,
            lambda0_frames: 4,
            boost_frames: 256,
            boost_gain: 8,
        };
        assert_eq!(
            md5_of(c, cast),
            md5_of(abr(fs, ch, kbps), cast),
            "{fs} {ch} ABR {kbps} {cast}"
        );
    }
}
