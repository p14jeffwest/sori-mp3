//! Task E-45 (D-0308, C51 improvement loop 1/3 at 128·160): the 'ABR path' share —
//! counterfactual (a) `Overrides::abr_keep_reset` (keep the 17 §10.3 resets' CBR values on an
//! inheriting ABR stream; its r3 bit is also knob (c), the λ₀ frames' SHORT draw) and the
//! start-of-stream rate guards G1 `abr_guard_head`, G2 `abr_guard_short`, G3
//! `abr_guard_emin` (block type and frame number only — no PE, D-0030). All off (the
//! default; the fields do not exist without `experiments`), ABR/CBR/VBR bytes are main's.
//!
//! [`MAIN_ABR`] = E-41's table; [`MAIN_CBR`]·[`MAIN_VBR`] taken by `dump` on main `7d9507b`
//! before the change. Inputs: `e21_signals.rs`/`e22_signals.rs`.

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sig {
    Near,
    Cast,
}

/// main ABR bytes, in [`rows`] order (= `e41_abr_inherit_cf.rs` `MAIN`).
const MAIN_ABR: [&str; 24] = [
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

/// main CBR bytes, in [`rows`] order (the rate as CBR).
const MAIN_CBR: [&str; 24] = [
    "f8f2380ae0bdf7e07d136b6dc1daae94",
    "b9de301fe3c124d535b18794ae803417",
    "01a1ff04e7d99ac86ca345d03d2728bb",
    "89070b2e816dd11cf34bae1bb739e680",
    "28021b7c6e8cc72ef6ce2eb37d1ffdf4",
    "11dc5a2fd04a5681a6653e0c60064890",
    "92e437b9627b08d54ddc84d415b13492",
    "8f2c0aceb01f1d3a7d88650843e54d06",
    "421ad69ac0a23936add2d5ef88d299d5",
    "36810ad086b7e2ee37be59628ff3011d",
    "90df5b60f9d2b7b77279a36c2bc553bd",
    "eeab7481750c3b739b4b57c93b2a63f3",
    "2547e3fca6af704077cc4c184ebbfac1",
    "42786a680df3d6a291ec89ea3ed6ab95",
    "32cb50dfbc611512064c5c0d6ed017a9",
    "696326d11117c6d525acc8b46ebd2c62",
    "7098630a26a4dab12430e4926de4d5b1",
    "cbc9589334a25bd4e259bc65e9109251",
    "e0abf8a4a5f36a820ed6f363ee69d23e",
    "31a1fd585fb6ab70e98001abda3bfd88",
    "daf8ac0a804e3dcfd9e081d76e47e5b9",
    "cd3a779f6c20b9f86f87838325667419",
    "3b8d018465d6a006c829a20e36558359",
    "45735064dface852de7510e44f4d7029",
];

/// main VBR bytes, in [`vbr_rows`] order.
const MAIN_VBR: [&str; 12] = [
    "169a2f31aa03455a07fdb4e8d6ed9619",
    "4188cc10a93901c6509001291ff216ba",
    "c09ac9057140d568ef2a6e700288ddb1",
    "b07da7d9767e7e0e8c1dae09f9f36940",
    "77b084e73218031f5acaad4136697a19",
    "2f5d676e1936350442304bb0bff3fa2e",
    "99775a05665c027f78a45829147ec4c8",
    "ceb3cc176ca9abd381e505fc2e4a7260",
    "e6d9b8c3229589165b22f755fbf7bbee",
    "7dc0460ea3d65bf1bb387053a0c0526a",
    "8b3944e660d46f17d7309649fb5a4899",
    "8202a8b94360a561fc51df43d84da8a6",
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
    // MAIN_ABR fingerprints predate E-42 (96/192 default = inherit + w4);
    // pin the old E-11c ABR path like e41_abr_inherit_cf.rs does.
    c.overrides.no_abr_inherit = true;
    c.overrides.no_abr_w4 = true;
    c.overrides.no_abr_d2_128_160 = true; // E-50: ABR 128·160 = T-146 `d2`
    c.overrides.no_abr_ms_corr = true; // E-62: ABR 128 = C65 `x:10:10`
    c
}

fn cbr(fs: u32, ch: u8, kbps: u16) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, kbps);
    // MAIN_CBR fingerprints predate E-43 (96 default = PDG + G1a);
    // pin the old 96 path like the E-43 companion tests do.
    c.overrides.no_96_bundle = true;
    // E-49 (D-0326·D-0331): mono 64·80·96·112 take their key's stereo bundle — the
    // switch keeps the former bytes (`e49_mono_bundle_key` pins the new ones).
    c.overrides.no_mono_bundle_key = true;
    // E-73 (D-0396): and predate CBR 128's M/S correlation row (`e73_cbr128_ms_corr`).
    c.overrides.no_cbr_ms_corr = true;
    c
}

fn vbr(fs: u32, ch: u8, quality: u8) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = RateMode::Vbr { quality };
    // MAIN_VBR fingerprints predate E-44 (V6 default = mono L column);
    // pin the old V6 path like the E-44 companion tests do.
    c.overrides.no_v6_mono_column = true;
    // Fingerprints predate E-47 (V4·V6 C44 default); pin the off paths (`e47_c44_default`
    // pins the new bytes).
    c.overrides.no_v4_c44 = true;
    c.overrides.no_v6_c44 = true;
    c
}

fn bytes_of(c: EncoderConfig, s: Sig) -> Vec<u8> {
    encode_to_vec(pre89(c), &pcm(&c, s)).unwrap()
}

/// ABR/CBR rows: 96/128/160/192 on 44.1 kHz stereo and mono and 48 kHz stereo, near-mono
/// tones and castanets.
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

/// VBR rows: V2/V4/V6 on 44.1 kHz stereo and mono, both signals.
fn vbr_rows() -> Vec<(u32, u8, u8, Sig)> {
    let mut v = Vec::new();
    for ch in [2u8, 1] {
        for q in [2u8, 4, 6] {
            for s in [Sig::Near, Sig::Cast] {
                v.push((44_100, ch, q, s));
            }
        }
    }
    v
}

/// The main hashes (run on main before a change: `--ignored --nocapture`).
#[test]
#[ignore = "prints the reference hashes"]
fn dump() {
    for (fs, ch, kbps, s) in rows() {
        println!(
            "CBR {fs} {ch} {kbps} {s:?} {}",
            md5(&bytes_of(cbr(fs, ch, kbps), s))
        );
    }
    for (fs, ch, q, s) in vbr_rows() {
        println!(
            "VBR {fs} {ch} {q} {s:?} {}",
            md5(&bytes_of(vbr(fs, ch, q), s))
        );
    }
}

/// Every new knob off: ABR 96–192, CBR and VBR encode as on main, in both builds.
#[test]
fn e45_knobs_off_is_main() {
    for ((fs, ch, kbps, s), (a, c)) in rows().into_iter().zip(MAIN_ABR.iter().zip(MAIN_CBR)) {
        assert_eq!(
            md5(&bytes_of(abr(fs, ch, kbps), s)),
            *a,
            "{fs} {ch} ABR {kbps} {s:?}"
        );
        assert_eq!(
            md5(&bytes_of(cbr(fs, ch, kbps), s)),
            c,
            "{fs} {ch} CBR {kbps} {s:?}"
        );
    }
    for ((fs, ch, q, s), want) in vbr_rows().into_iter().zip(MAIN_VBR) {
        assert_eq!(
            md5(&bytes_of(vbr(fs, ch, q), s)),
            want,
            "{fs} {ch} V{q} {s:?}"
        );
    }
}

#[cfg(feature = "experiments")]
mod knobs {
    use super::{abr, bytes_of, cbr, md5, pre89, rows, vbr, vbr_rows, Sig, MAIN_CBR, MAIN_VBR};
    use sori_mp3_enc::lab::{keep_reset, AbrKnobs, EncoderConfig};

    /// T-137's w4 (`--abr-knobs 32:4:256:8`).
    const W4: AbrKnobs = AbrKnobs {
        k_1024: 32,
        lambda0_frames: 4,
        boost_frames: 256,
        boost_gain: 8,
    };

    /// One arm's knobs: (`abr_keep_reset`, `abr_guard_head`, `abr_guard_short`, `abr_guard_emin`).
    type Arm = (u8, u8, u8, u8);

    fn set(c: &mut EncoderConfig, (keep, head, short, emin): Arm) {
        c.overrides.abr_keep_reset = keep;
        c.overrides.abr_guard_head = head;
        c.overrides.abr_guard_short = short;
        c.overrides.abr_guard_emin = emin;
    }

    /// `aiw4` (inherit + w4) at `kbps` with `arm`.
    fn aiw4(fs: u32, ch: u8, kbps: u16, inherit: bool, arm: Arm) -> EncoderConfig {
        let mut c = abr(fs, ch, kbps);
        c.overrides.abr_knobs = W4;
        c.overrides.abr_inherit_segment = inherit;
        set(&mut c, arm);
        c
    }

    /// The live arms of the task: (a) each reset and both, G1 M 8/16, G2 d 1/2, G3 10/25 %.
    const ARMS: [Arm; 9] = [
        (keep_reset::R3, 0, 0, 0),
        (keep_reset::S2, 0, 0, 0),
        (keep_reset::ALL, 0, 0, 0),
        (0, 8, 0, 0),
        (0, 16, 0, 0),
        (0, 0, 1, 0),
        (0, 0, 2, 0),
        (0, 0, 0, 10),
        (0, 0, 0, 25),
    ];

    /// The knobs set on CBR and VBR streams change nothing (ABR only).
    #[test]
    fn e45_cbr_vbr_untouched() {
        let all = (keep_reset::ALL, 16, 2, 25);
        for ((fs, ch, kbps, s), want) in rows().into_iter().zip(MAIN_CBR) {
            let mut c = cbr(fs, ch, kbps);
            set(&mut c, all);
            assert_eq!(md5(&bytes_of(c, s)), want, "{fs} {ch} CBR {kbps} {s:?}");
        }
        for ((fs, ch, q, s), want) in vbr_rows().into_iter().zip(MAIN_VBR) {
            let mut c = vbr(fs, ch, q);
            set(&mut c, all);
            assert_eq!(md5(&bytes_of(c, s)), want, "{fs} {ch} V{q} {s:?}");
        }
    }

    /// Each arm is live: on 128/160 stereo castanets it moves the `aiw4` bytes (and (a) the
    /// knob-off `w4` bytes too); with each arm on the stream decodes.
    #[test]
    fn e45_arms_live_and_decodable() {
        use sori_mp3_dec::stream::{decode_all, DecoderOptions};
        for kbps in [128u16, 160] {
            let base = bytes_of(aiw4(44_100, 2, kbps, true, (0, 0, 0, 0)), Sig::Cast);
            let off = bytes_of(aiw4(44_100, 2, kbps, false, (0, 0, 0, 0)), Sig::Cast);
            // G3 acts only when the head's running rate is below the target: a quiet
            // second (near-mono tones at 1 %) before the castanets.
            let quiet: Vec<f32> = {
                let mut x: Vec<f32> = super::signal(super::Kind::NearMono, 44_100, 2, 1.0)
                    .iter()
                    .map(|v| v * 0.01)
                    .collect();
                x.extend(super::attack(super::Attack::Castanets, 44_100, 2, 1.5));
                x
            };
            let enc = |arm: Arm| -> Vec<u8> {
                let c = aiw4(44_100, 2, kbps, true, arm);
                if arm.3 > 0 {
                    sori_mp3_enc::lab::encode_to_vec(c, &quiet).unwrap()
                } else {
                    bytes_of(c, Sig::Cast)
                }
            };
            let base_quiet =
                sori_mp3_enc::lab::encode_to_vec(aiw4(44_100, 2, kbps, true, (0, 0, 0, 0)), &quiet)
                    .unwrap();
            for arm in ARMS {
                let b = enc(arm);
                let want = if arm.3 > 0 { &base_quiet } else { &base };
                assert_ne!(md5(&b), md5(want), "ABR {kbps} {arm:?} live");
                let d = decode_all(&b, DecoderOptions::default());
                assert!(d.audio_frames > 0, "ABR {kbps} {arm:?} decodes");
                // (a) acts on the ABR path with or without the inheritance (ABR's own key
                // fills r3/S2 at 128·160 too, and 17 §10.3 resets them).
                if arm.0 != 0 {
                    let x = bytes_of(aiw4(44_100, 2, kbps, false, arm), Sig::Cast);
                    assert_ne!(md5(&x), md5(&off), "ABR {kbps} {arm:?} without inheritance");
                }
            }
        }
    }

    /// Each guard on every ABR row of 4 s signals: the stream decodes and is within ±5 % of
    /// `aiw4`'s size ((a) is a counterfactual, not a guard — decodes only).
    #[test]
    fn e45_guards_all_rows() {
        use sori_mp3_dec::stream::{decode_all, DecoderOptions};
        use sori_mp3_enc::lab::encode_to_vec;
        for (fs, ch, kbps, s) in rows() {
            let nch = usize::from(ch);
            let x = match s {
                Sig::Near => super::signal(super::Kind::NearMono, fs, nch, 4.0),
                Sig::Cast => super::attack(super::Attack::Castanets, fs, nch, 4.0),
            };
            let base = encode_to_vec(pre89(aiw4(fs, ch, kbps, true, (0, 0, 0, 0))), &x).unwrap();
            for arm in [
                (keep_reset::ALL, 0, 0, 0),
                (0, 16, 0, 0),
                (0, 0, 2, 0),
                (0, 0, 0, 25),
            ] {
                let b = encode_to_vec(pre89(aiw4(fs, ch, kbps, true, arm)), &x).unwrap();
                let d = decode_all(&b, DecoderOptions::default());
                assert!(
                    d.audio_frames > 0,
                    "{fs} {ch} ABR {kbps} {s:?} {arm:?} decodes"
                );
                if arm.0 != 0 {
                    continue;
                }
                assert!(
                    20 * b.len().abs_diff(base.len()) <= base.len(),
                    "{fs} {ch} ABR {kbps} {s:?} {arm:?}: {} vs {}",
                    b.len(),
                    base.len()
                );
            }
        }
    }

    /// Out-of-range values are refused.
    #[test]
    fn e45_ranges() {
        for arm in [
            (4u8, 0u8, 0u8, 0u8),
            (0, 65, 0, 0),
            (0, 0, 5, 0),
            (0, 0, 0, 101),
        ] {
            let c = aiw4(44_100, 2, 128, true, arm);
            assert!(sori_mp3_enc::Encoder::new(c).is_err(), "{arm:?}");
        }
    }
}
