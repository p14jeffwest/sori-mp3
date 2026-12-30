//! Task E-41 (D-0306 ②, C51 improvement loop 1/3 at 128·160): two counterfactual knobs of the
//! ABR bundle inheritance (E-39) — ① `Overrides::abr_inherit_exclude` (leave inherited cells
//! out, back to the knob-off value) and ② `Overrides::abr_cbr_budget` (every ABR frame coded
//! as a CBR frame at the target rate). Both off (the default; the fields do not exist without
//! `experiments`), the ABR bytes are main's.
//!
//! [`MAIN`] = E-39's table (main `fdaded4`), checked again on main `17e864c` before the change.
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

/// main ABR bytes, in [`rows`] order (= `e39_abr_inherit.rs` `MAIN`).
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

fn abr(fs: u32, ch: u8, kbps: u16) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = RateMode::Abr { kbps };
    // E-42: the E-11c ABR (the 96·192 segment would otherwise inherit + take w4 by default).
    c.overrides.no_abr_inherit = true;
    c.overrides.no_abr_w4 = true;
    c.overrides.no_abr_d2_128_160 = true; // E-50: ABR 128·160 = T-146 `d2`
    c.overrides.no_abr_ms_corr = true; // E-62: ABR 128 = C65 `x:10:10`
    c
}

fn bytes_of(c: EncoderConfig, s: Sig) -> Vec<u8> {
    encode_to_vec(c, &pcm(&c, s)).unwrap()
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

/// Both knobs off: ABR 96/128/160/192 encode as on main, in both builds.
#[test]
fn e41_knobs_off_is_main() {
    for ((fs, ch, kbps, s), want) in rows().into_iter().zip(MAIN) {
        assert_eq!(
            md5(&bytes_of(abr(fs, ch, kbps), s)),
            want,
            "{fs} {ch} ABR {kbps} {s:?}"
        );
    }
}

#[cfg(feature = "experiments")]
mod knobs {
    use super::{abr, bytes_of, md5, rows, Sig};
    use sori_mp3_enc::{
        lab::{inherit_cell as cell, AbrKnobs, EncoderConfig, RateMode},
        EncodeError,
    };

    /// T-137's w4 (`--abr-knobs 32:4:256:8`).
    const W4: AbrKnobs = AbrKnobs {
        k_1024: 32,
        lambda0_frames: 4,
        boost_frames: 256,
        boost_gain: 8,
    };

    fn arm(fs: u32, ch: u8, kbps: u16, inherit: bool, excl: u16) -> EncoderConfig {
        let mut c = abr(fs, ch, kbps);
        c.overrides.abr_knobs = W4;
        c.overrides.abr_inherit_segment = inherit;
        c.overrides.abr_inherit_exclude = excl;
        c
    }

    /// The cells each rate inherits (the `## 결과` table of E-41).
    fn cells_of(kbps: u16) -> u16 {
        match kbps {
            128 => cell::C39 | cell::C40 | cell::PA2 | cell::C33,
            160 => cell::C39 | cell::C41,
            192 => cell::C39 | cell::C41 | cell::G0,
            _ => 0,
        }
    }

    /// ① every cell out (`ALL`), or only the cells the rate inherits: `aiw4` = `w4` (knob
    /// off) bytes; an empty set = `aiw4`.
    #[test]
    fn e41_exclude_all_is_knob_off() {
        for (fs, ch, kbps, s) in rows() {
            let off = md5(&bytes_of(arm(fs, ch, kbps, false, 0), s));
            let on = md5(&bytes_of(arm(fs, ch, kbps, true, 0), s));
            for m in [cell::ALL, cells_of(kbps)] {
                let got = md5(&bytes_of(arm(fs, ch, kbps, true, m), s));
                let want = if m == 0 { &on } else { &off };
                assert_eq!(&got, want, "{fs} {ch} ABR {kbps} {s:?} mask {m:#x}");
            }
            // Without inheritance the cells do nothing.
            let x = md5(&bytes_of(arm(fs, ch, kbps, false, cell::ALL), s));
            assert_eq!(x, off, "{fs} {ch} ABR {kbps} {s:?} knob off");
        }
    }

    /// ① each inherited cell alone moves the 128/160 stereo castanets bytes (the cell is
    /// live), and no cell the rate does not inherit does.
    #[test]
    fn e41_each_cell_is_live() {
        for kbps in [128u16, 160] {
            let on = md5(&bytes_of(arm(44_100, 2, kbps, true, 0), Sig::Cast));
            for c in [
                cell::C39,
                cell::C41,
                cell::C40,
                cell::PA2,
                cell::C33,
                cell::G0,
                cell::ATH,
                cell::MS,
                cell::REST,
            ] {
                let got = md5(&bytes_of(arm(44_100, 2, kbps, true, c), Sig::Cast));
                let live = cells_of(kbps) & c != 0;
                assert_eq!(got != on, live, "ABR {kbps} cell {c:#x}");
            }
        }
    }

    /// ① a bit outside `ALL` is refused; the names parse.
    #[test]
    fn e41_exclude_range_and_names() {
        let c = arm(44_100, 2, 128, true, cell::ALL + 1);
        assert!(matches!(
            sori_mp3_enc::Encoder::new(c),
            Err(EncodeError::Unsupported(_))
        ));
        assert_eq!(
            cell::parse("c39,pa2, c33"),
            Some(cell::C39 | cell::PA2 | cell::C33)
        );
        assert_eq!(cell::parse("all"), Some(cell::ALL));
        assert_eq!(cell::parse(""), Some(0));
        assert_eq!(cell::parse("c99"), None);
    }

    /// ②′: `p` = 1000 is the knob off; out of 500..=2000 is refused; a larger `p` gives a
    /// larger file on castanets (the control follows the scaled target).
    #[test]
    fn e41_target_permille() {
        for kbps in [128u16, 160] {
            let base = bytes_of(arm(44_100, 2, kbps, true, 0), Sig::Cast);
            let mut c = arm(44_100, 2, kbps, true, 0);
            c.overrides.abr_target_permille = 1000;
            assert_eq!(bytes_of(c, Sig::Cast), base, "ABR {kbps} p 1000");
            for bad in [499u16, 2001] {
                c.overrides.abr_target_permille = bad;
                assert!(sori_mp3_enc::Encoder::new(c).is_err(), "p {bad}");
            }
            c.overrides.abr_target_permille = 1300;
            let up = bytes_of(c, Sig::Cast).len();
            c.overrides.abr_target_permille = 700;
            let down = bytes_of(c, Sig::Cast).len();
            assert!(
                down < base.len() && base.len() < up,
                "ABR {kbps}: {down} {} {up}",
                base.len()
            );
        }
    }

    /// ② on: the ABR file is the CBR file of the same rate within ±2 % (castanets — where
    /// the ABR control moves far from the CBR size — and near-mono tones), with and without
    /// the inheritance; the stream decodes.
    #[test]
    fn e41_cbr_budget_matches_cbr_size() {
        use sori_mp3_dec::stream::{decode_all, DecoderOptions};
        for (fs, ch, kbps, s) in rows() {
            let cbr = {
                let mut c = EncoderConfig::cbr(fs, ch, kbps);
                c.mode = RateMode::Cbr { kbps };
                bytes_of(c, s).len()
            };
            for inherit in [false, true] {
                let mut c = arm(fs, ch, kbps, inherit, 0);
                c.overrides.abr_cbr_budget = true;
                let b = bytes_of(c, s);
                let d = decode_all(&b, DecoderOptions::default());
                assert!(d.audio_frames > 0, "{fs} {ch} ABR {kbps} {s:?} decodes");
                // |len/cbr − 1| ≤ 2 %, in integers.
                assert!(
                    50 * b.len().abs_diff(cbr) <= cbr,
                    "{fs} {ch} ABR {kbps} {s:?} inherit {inherit}: {} vs {cbr}",
                    b.len()
                );
            }
        }
    }
}
