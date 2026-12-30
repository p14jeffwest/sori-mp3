//! Task E-39 (D-0291 ③·D-0294 ④): the experiment knob `Overrides::abr_inherit_segment` — ABR
//! `--abr N` takes the caller-mode CBR bundle of the nearest rate of {96, 128, 160, 192, 256}
//! (ties go down). Off (the default, and the only state without `experiments`), the ABR bytes
//! are main's.
//!
//! [`MAIN`] was taken on main `fdaded4` (`--features experiments`, [`dump`]) before the change.
//! Inputs: `e21_signals.rs`/`e22_signals.rs`.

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sig {
    Near,
    Cast,
}

/// main `fdaded4` ABR bytes, in [`rows`] order.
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

fn pcm(c: &EncoderConfig, s: Sig) -> Vec<f32> {
    let nch = usize::from(c.channels);
    match s {
        Sig::Near => signal(Kind::NearMono, c.sample_rate, nch, 1.0),
        Sig::Cast => attack(Attack::Castanets, c.sample_rate, nch, 1.5),
    }
}

/// ABR `kbps` with E-42's 96·192 segment defaults (inheritance, w4) switched out — the
/// knob alone is measured here; `e42_abr_w4_default.rs` covers the defaults.
fn abr(fs: u32, ch: u8, kbps: u16) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = RateMode::Abr { kbps };
    c.overrides.no_abr_inherit = true;
    c.overrides.no_abr_w4 = true;
    c.overrides.no_abr_d2_128_160 = true; // E-50: ABR 128·160 = T-146 `d2`
    c.overrides.no_abr_ms_corr = true; // E-62: ABR 128 = C65 `x:10:10`
    c
}

fn md5_of(c: EncoderConfig, s: Sig) -> String {
    md5(&encode_to_vec(c, &pcm(&c, s)).unwrap())
}

/// The rows of [`MAIN`]: ABR 96/128/160/192 on 44.1 kHz stereo and mono and 48 kHz stereo,
/// near-mono tones and castanets.
fn rows() -> Vec<(u32, u8, u16, Sig)> {
    let mut v = Vec::new();
    for (fs, ch) in [(44_100u32, 2u8), (44_100, 1), (48_000, 2)] {
        for kbps in [96u16, 128, 160, 192] {
            for s in [Sig::Near, Sig::Cast] {
                v.push((fs, ch, kbps, s));
            }
        }
    }
    v
}

/// Prints [`MAIN`] (run on main before the change).
#[test]
#[ignore = "table dump"]
fn dump() {
    for (fs, ch, kbps, s) in rows() {
        println!("\"{}\",", md5_of(abr(fs, ch, kbps), s));
    }
}

/// The knob off (E-42: with the 96·192 segment defaults switched out): ABR 96/128/160/192
/// encode as on main, in both builds.
#[test]
fn e39_knob_off_is_main() {
    for ((fs, ch, kbps, s), want) in rows().into_iter().zip(MAIN) {
        assert_eq!(
            md5_of(abr(fs, ch, kbps), s),
            want,
            "{fs} {ch} ABR {kbps} {s:?}"
        );
    }
}

/// The knob on: the ABR streams still encode and decode; the stereo rows (each with a
/// caller-mode CBR row) and mono 128/192 change bytes, mono 96/160 (no mono row at 96 on the
/// 44.1 stream, no mono 160 row) do not.
#[cfg(feature = "experiments")]
#[test]
fn e39_knob_on_changes_the_bundled_rows() {
    use sori_mp3_dec::stream::{decode_all, DecoderOptions};
    for ((fs, ch, kbps, s), main) in rows().into_iter().zip(MAIN) {
        let mut c = abr(fs, ch, kbps);
        c.overrides.abr_inherit_segment = true;
        c.overrides.no_abr_inherit = false;
        let bytes = encode_to_vec(c, &pcm(&c, s)).unwrap();
        let d = decode_all(&bytes, DecoderOptions::default());
        assert!(
            d.audio_frames > 0 && !d.pcm.is_empty(),
            "{fs} {ch} ABR {kbps} {s:?} decodes"
        );
        // 96 stereo: the 32 kHz stream's bundle was already ABR 96's (key 96 = nearest 96).
        let same = kbps == 96 || (ch == 1 && kbps == 160);
        assert_eq!(md5(&bytes) == main, same, "{fs} {ch} ABR {kbps} {s:?}");
    }
}
