//! Task E-33 (D-0277 rule D): the CBR 128 default = the previous default + C39 `gg_shift 4` +
//! C33 `lowpass 17 000 Hz` + Ⓟ+a2 (`tonality = PredMdct`, `pm_cap = TbFloor(2)`) + C40
//! `energy_match 10` (T-112 `128-d33pg`). Filled by [`RateTable::Auto`] for `Preset::Normal` ∧
//! CBR 128 (the caller's mode) ∧ an MPEG-1 44.1/48 kHz stream, stereo and mono (T-112's 44
//! items), any outer layer (E-31's precedent: `FastV1` takes them too). C40 alone is switched
//! off by `Overrides::no_energy_match` (D-0266 ②).
//!
//! The MD5 tables were taken on main `5c16278` (`--features experiments,resample`, [`dump`]):
//! `D33PG_EXPLICIT` = the 128 default with the five values given explicitly, `NO_C40` = the
//! same without `energy_match`, `BASE_OUT` / `BASE_VBR` / `BASE_RATE` = the main default
//! outside the segment (E-33 leaves them alone).
//! Inputs: `e21_signals.rs`/`e22_signals.rs` and the L = R input.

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
use sori_mp3_core::{FrameIter, InfoTag};
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};
#[cfg(feature = "resample")]
use sori_mp3_enc::lab::RateSelect;
#[cfg(feature = "experiments")]
use sori_mp3_enc::lab::RateTable;
use sori_mp3_enc::{
    lab::{EncoderConfig, InfoTagMode, Preset, RateMode},
    Encoder,
};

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
    T75(Kind),
    SameLr,
    Att(Attack),
}

const WIDE: Sig = Sig::T75(Kind::Wide);
const NEAR: Sig = Sig::T75(Kind::NearMono);
const LR: Sig = Sig::SameLr;
const CLICKS: Sig = Sig::T75(Kind::Clicks);
const CAST: Sig = Sig::Att(Attack::Castanets);
#[cfg(feature = "experiments")]
const SIGS: [Sig; 5] = [WIDE, NEAR, LR, CLICKS, CAST];

/// main `5c16278` 128 default + the five T-112 `128-d33pg` values given explicitly:
/// (rate, channels, signal, md5) — the new default.
const D33PG_EXPLICIT: [(u32, u8, Sig, &str); 18] = [
    (44_100, 2, WIDE, "9c6ab590782be9ab5894d11504b8c65c"),
    (44_100, 2, NEAR, "01a1ff04e7d99ac86ca345d03d2728bb"),
    (44_100, 2, LR, "0e18f844d12196515a2285e977234506"),
    (44_100, 2, CLICKS, "84edb2b678ba9d07566c9c96bf38bf43"),
    (44_100, 2, CAST, "89070b2e816dd11cf34bae1bb739e680"),
    (44_100, 1, WIDE, "eef58aa7b4a98cc9cfc93814e2b897bb"),
    (44_100, 1, NEAR, "90df5b60f9d2b7b77279a36c2bc553bd"),
    (44_100, 1, CLICKS, "2a1052f25a94a902f6c1d2f221464062"),
    (44_100, 1, CAST, "eeab7481750c3b739b4b57c93b2a63f3"),
    (48_000, 2, WIDE, "4c8591bf77287c1e0c44f2c3bf21a2cb"),
    (48_000, 2, NEAR, "e0abf8a4a5f36a820ed6f363ee69d23e"),
    (48_000, 2, LR, "5f323287529e0700af7351743fa1b939"),
    (48_000, 2, CLICKS, "893328e2171147feb1ecd10c8de702df"),
    (48_000, 2, CAST, "31a1fd585fb6ab70e98001abda3bfd88"),
    (48_000, 1, WIDE, "98a82b9a7d2351d5edce0133a15318e8"),
    (48_000, 1, NEAR, "ed2e6f0be7d22b9ff6370f867a84d955"),
    (48_000, 1, CLICKS, "56ec9a2c8e6803bc4fd9e8d81dd0bbc5"),
    (48_000, 1, CAST, "b4ad042ca2597b7223976532374b9444"),
];

/// The same without C40 (`no_energy_match`): (rate, channels, signal, md5).
const NO_C40: [(u32, u8, Sig, &str); 4] = [
    (44_100, 2, CAST, "e394be039f2f2242651066b6843b50e7"),
    (44_100, 2, CLICKS, "86353f9b5245758a8c921083a9fde4f3"),
    (48_000, 1, CAST, "23f21be32207c513b5341ab9aec26f3d"),
    (48_000, 1, CLICKS, "e65d295683b335e276cae8f164e5fb73"),
];

/// Outside the segment, main `5c16278`: (preset, rate, channels, kbps) → [near-mono, castanets].
const OUT: [(Preset, u32, u8, u16); 14] = [
    (Preset::Normal, 44_100, 2, 32),
    (Preset::Normal, 48_000, 2, 64),
    (Preset::Normal, 44_100, 2, 96),
    (Preset::Normal, 48_000, 2, 112),
    (Preset::Normal, 44_100, 2, 160),
    (Preset::Normal, 48_000, 2, 192),
    (Preset::Normal, 44_100, 2, 256),
    (Preset::Normal, 44_100, 1, 32),
    (Preset::Normal, 48_000, 1, 112),
    (Preset::Normal, 44_100, 1, 160),
    (Preset::Normal, 48_000, 1, 320),
    (Preset::Fast, 44_100, 2, 128),
    (Preset::Fast, 48_000, 1, 128),
    (Preset::Normal, 32_000, 2, 128),
];
const BASE_OUT: [[&str; 2]; 14] = [
    [
        "fd44db6c8e96fcbd82ebbec45d4d12d8",
        "6c729425da8d7ef1b68623daec03e1ed",
    ],
    [
        "0b93cdc78e63751a8a9f33a636859223",
        "18f786321bacc44f27f6451ad70874af",
    ],
    [
        "f8f2380ae0bdf7e07d136b6dc1daae94",
        "b9de301fe3c124d535b18794ae803417",
    ],
    [
        "c803e79724e48520c89361853a631540",
        "8f7b22c4ca0d3b623d84b7d761ffd90b",
    ],
    [
        "28021b7c6e8cc72ef6ce2eb37d1ffdf4",
        "11dc5a2fd04a5681a6653e0c60064890",
    ],
    [
        "0bcb77bc2902c62f92951227438e8e68",
        "32b7892a2665c02ed1712b89dcd6d7bc",
    ],
    [
        "ad00602ccf937d8539cea9c79a5fedb6",
        "d6fe8e2add1ef2090c7127b89651ced0",
    ],
    [
        "7f2e3878ce56d1b84e2a685277af7902",
        "44ec8a47ef51693e781fd15e4b9dbd50",
    ],
    [
        "8a7bbcd24113b025af21f35869a3b847",
        "547eb74a7ecfe2dcdc9033748007b3f8",
    ],
    [
        "2547e3fca6af704077cc4c184ebbfac1",
        "42786a680df3d6a291ec89ea3ed6ab95",
    ],
    [
        "7e8a48ef734716a70520d652b2a5365d",
        "83f3cc8d9d2419f9b606008e7c03c2b0",
    ],
    [
        "7cbd7eeaede16694f64a51725c095bd0",
        "ec604058185ee6f99c1eb39e2e9ff0d6",
    ],
    [
        "749155be440cc83595615fc51db3f32f",
        "97134237febe22842ef0f247341bb1e5",
    ],
    [
        "51b487cc69866c1eefab1bd6e96cdf03",
        "0b9792ec8c65f837aed8b56316f66811",
    ],
];
/// VBR V0–V4 (44.1 kHz stereo, near-mono; V3's segment key is 128), main `5c16278` — V4
/// is E-35's (C43 moved V4 to the 128 key with a new `L_v`; main `5c16278` had
/// `932ecb67…`): E-33 keys on the caller's CBR 128, so VBR V3·V4 keep E-35's bytes.
const BASE_VBR: [&str; 5] = [
    "1b67473be964dc3862bd546ec5b1657d",
    "7e4321cf1fcd0ebf3fac8e3ca9b92257",
    "169a2f31aa03455a07fdb4e8d6ed9619",
    "7bc26eb7a946aef888b15ac3eb51ae0b",
    "c09ac9057140d568ef2a6e700288ddb1",
];
/// LSF 24 kHz stereo 128, 32 kHz mono 128 and an explicit 32 kHz output from a 44.1 kHz 128
/// input (castanets), main `5c16278`.
#[cfg(feature = "resample")]
const BASE_RATE: [&str; 3] = [
    "c32b918b8f09a5da47169ca6fef23873",
    "ce907f8d23060f44b8d87ac4f5983985",
    "12dec60b6c072abf236387a0ed9d24b9",
];

fn pcm(c: &EncoderConfig, s: Sig) -> Vec<f32> {
    let nch = usize::from(c.channels);
    match s {
        Sig::T75(k) => signal(k, c.sample_rate, nch, 1.0),
        Sig::Att(a) => attack(a, c.sample_rate, nch, 1.5),
        Sig::SameLr => {
            let m = signal(Kind::NearMono, c.sample_rate, 1, 1.0);
            if nch == 1 {
                m
            } else {
                m.iter().flat_map(|&v| [v, v]).collect()
            }
        }
    }
}

fn enc(c: EncoderConfig, s: Sig) -> Vec<u8> {
    encode_to_vec(pre89(c), &pcm(&c, s)).unwrap()
}

fn md5_of(c: EncoderConfig, s: Sig) -> String {
    md5(&enc(c, s))
}

fn seg(fs: u32, ch: u8) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    // E-73 (D-0396): fingerprints predate CBR 128's M/S correlation row; pin the off path
    // (`e73_cbr128_ms_corr` pins the new bytes).
    c.overrides.no_cbr_ms_corr = true;
    c
}

fn out_cfg((p, fs, ch, kbps): (Preset, u32, u8, u16)) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, kbps);
    c.preset = p;
    // E-49 (D-0326): mono 64·80·112 take their key's stereo bundle — the switch
    // keeps the former bytes (`e49_mono_bundle_key` pins the new ones).
    c.overrides.no_mono_bundle_key = true;
    c
}

fn vbr(quality: u8) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, 320);
    c.mode = RateMode::Vbr { quality };
    // E-51 (D-0341): fingerprints predate the T-155 rows of V3·V4·V7·V8·V9; pin the off
    // path (`e51_vbr_t155` pins the new bytes).
    c.overrides.no_vbr_t155 = true;
    c.overrides.no_v5_t158 = true;
    // Fingerprints predate E-47 (V4·V6 C44 default); pin the off paths (`e47_c44_default`
    // pins the new bytes).
    c.overrides.no_v4_c44 = true;
    c.overrides.no_v6_c44 = true;
    // E-52 (C52): V1's fingerprints predate the two-pass G10 default; pin its off path.
    c.overrides.no_vbr_v1_gk = true;
    c
}

#[cfg(feature = "resample")]
fn rate_cfgs() -> [(EncoderConfig, Sig); 3] {
    [
        (EncoderConfig::cbr(24_000, 2, 128), CAST),
        (EncoderConfig::cbr(32_000, 1, 128), CAST),
        (
            seg(44_100, 2).with_output_rate(RateSelect::Fixed(32_000)),
            CAST,
        ),
    ]
}

/// T-112 `128-d33pg` without C40, given explicitly (`experiments` build: the values are
/// experiment values when named).
#[cfg(feature = "experiments")]
fn d33p(mut c: EncoderConfig) -> EncoderConfig {
    c.lowpass_hz = Some(17_000);
    let o = &mut c.overrides;
    o.gg_shift = 4;
    o.tonality = Some(sori_mp3_enc::lab::Tonality::PredMdct);
    o.pm_cap = Some(sori_mp3_enc::lab::PmCap::TbFloor(2));
    c
}

/// T-112 `128-d33pg` given explicitly.
#[cfg(feature = "experiments")]
fn d33pg(c: EncoderConfig) -> EncoderConfig {
    let mut c = d33p(c);
    c.overrides.energy_match = 10;
    c
}

#[cfg(feature = "experiments")]
fn off(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.rate_table = RateTable::Off;
    c
}

/// Prints the tables (run on main before the change).
#[cfg(feature = "experiments")]
#[test]
#[ignore = "table dump"]
fn dump() {
    for fs in [44_100u32, 48_000] {
        for ch in [2u8, 1] {
            for s in SIGS {
                if ch == 1 && s == LR {
                    continue;
                }
                println!(
                    "({fs}, {ch}, {s:?}, \"{}\"),",
                    md5_of(d33pg(seg(fs, ch)), s)
                );
            }
        }
    }
    println!("--");
    for (fs, ch) in [(44_100u32, 2u8), (48_000, 1)] {
        for s in [CAST, CLICKS] {
            println!("({fs}, {ch}, {s:?}, \"{}\"),", md5_of(d33p(seg(fs, ch)), s));
        }
    }
    println!("--");
    for k in OUT {
        let c = out_cfg(k);
        println!("[\"{}\", \"{}\"],", md5_of(c, NEAR), md5_of(c, CAST));
    }
    println!("--");
    for q in 0..=4 {
        println!("\"{}\",", md5_of(vbr(q), NEAR));
    }
    #[cfg(feature = "resample")]
    for (c, s) in rate_cfgs() {
        println!("\"{}\",", md5_of(c, s));
    }
}

/// The new default bytes = main + the five T-112 `128-d33pg` values (both builds).
#[test]
fn segment_default_is_main_plus_d33pg_bytes() {
    for (fs, ch, s, want) in D33PG_EXPLICIT {
        assert_eq!(
            md5_of(seg(fs, ch), s),
            want,
            "{fs} Hz {ch} ch {s:?}: default ≠ main + d33pg"
        );
    }
    #[cfg(feature = "resample")]
    {
        let c = seg(48_000, 2);
        assert_eq!(
            enc(c, CAST),
            enc(c.with_output_rate(RateSelect::Input), CAST)
        );
    }
}

/// The same, live: the five values named explicitly on top of the default give the same bytes.
#[cfg(feature = "experiments")]
#[test]
fn segment_default_is_d33pg_live() {
    for (fs, ch, s, want) in D33PG_EXPLICIT {
        assert_eq!(md5_of(d33pg(seg(fs, ch)), s), want, "{fs} Hz {ch} ch {s:?}");
    }
}

/// D-0266 ②: `no_energy_match` takes C40 alone out of the default (both builds) — the bytes
/// of main + C39 + C33 + Ⓟ+a2; it also drops an explicit `energy_match`.
#[test]
fn no_energy_match_turns_c40_off() {
    for (fs, ch, s, want) in NO_C40 {
        let mut c = seg(fs, ch);
        c.overrides.no_energy_match = true;
        assert_eq!(md5_of(c, s), want, "{fs} Hz {ch} ch {s:?}");
        assert_ne!(
            md5_of(seg(fs, ch), s),
            want,
            "{fs} Hz {ch} ch {s:?}: C40 live"
        );
        #[cfg(feature = "experiments")]
        {
            c.overrides.energy_match = 5;
            assert_eq!(
                md5_of(c, s),
                want,
                "{fs} Hz {ch} ch {s:?}: explicit θ dropped"
            );
        }
    }
}

/// Outside the segment the default bytes do not change: 32…112, 160, 192, 256 stereo, mono
/// 32·112·160·320, `Fast` 128 stereo·mono, 32 kHz input, LSF input, mono 32 kHz input, an
/// explicit 32 kHz output, VBR V0–V4 (V3's key is 128); ABR 128 encodes.
#[test]
fn out_of_segment_defaults_unchanged() {
    for (k, [near, cast]) in OUT.iter().zip(BASE_OUT) {
        // E-36 (D-0290): 192 `Normal` took T-123 `dhgr` (`e36_default_dhgr_192` pins it).
        if matches!(k.0, Preset::Normal) && k.3 == 192 {
            continue;
        }
        let mut c = out_cfg(*k);
        // E-43 (D-0310): 96 from 44.1/48 kHz takes T-138 G1a — `no_96_bundle` keeps
        // the former bytes (`e43_default_g1a_96` pins the new ones).
        if matches!(k.0, Preset::Normal) && k.3 == 96 && k.1 != 32_000 {
            c.overrides.no_96_bundle = true;
        }
        assert_eq!(md5_of(c, NEAR), near, "{k:?} near-mono");
        assert_eq!(md5_of(c, CAST), cast, "{k:?} castanets");
    }
    for (q, want) in BASE_VBR.iter().enumerate() {
        assert_eq!(&md5_of(vbr(q as u8), NEAR), want, "V{q}");
    }
    #[cfg(feature = "resample")]
    for ((c, s), want) in rate_cfgs().into_iter().zip(BASE_RATE) {
        assert_eq!(md5_of(c, s), want, "{} {}", c.sample_rate, c.channels);
    }
    let mut c = seg(44_100, 2);
    c.mode = RateMode::Abr { kbps: 128 };
    assert!(encode_to_vec(pre89(c), &pcm(&c, NEAR)).is_ok());
}

/// Explicit values win (C39 2, C40 0.5, another tonality → no a2, an explicit cut);
/// `RateTable::Off` keeps the default before E-21; `FastV1` takes the bundle too (E-31's
/// precedent: C39/C41 are not `Draw` rules).
#[cfg(feature = "experiments")]
#[test]
fn explicit_values_and_outer_layers() {
    use sori_mp3_enc::lab::{Outer, Tonality, TonalityMap};
    let base = seg(44_100, 2);
    let mut a = base;
    a.overrides.gg_shift = 2;
    let mut want = d33pg(base);
    want.overrides.gg_shift = 2;
    assert_eq!(enc(a, CAST), enc(want, CAST), "gg-shift 2");
    let mut a = base;
    a.overrides.energy_match = 5;
    let mut want = d33pg(base);
    want.overrides.energy_match = 5;
    assert_eq!(enc(a, CAST), enc(want, CAST), "energy-match 0.5");
    let mut a = base;
    a.lowpass_hz = Some(16_000);
    let mut want = d33pg(base);
    want.lowpass_hz = Some(16_000);
    assert_eq!(enc(a, NEAR), enc(want, NEAR), "lowpass 16 kHz");
    let mut a = base;
    a.overrides.tonality = Some(Tonality::SfmMdct(TonalityMap::Flatness));
    let mut want = d33pg(base);
    want.overrides.tonality = a.overrides.tonality;
    want.overrides.pm_cap = None;
    assert_eq!(enc(a, NEAR), enc(want, NEAR), "sfm tonality: no a2");
    // `Off`: none of the five (the old default's own `Off` bytes).
    let o = off(base);
    let mut o_named = off(d33pg(base));
    o_named.lowpass_hz = None;
    o_named.overrides.gg_shift = 0;
    o_named.overrides.tonality = None;
    o_named.overrides.pm_cap = None;
    o_named.overrides.energy_match = 0;
    assert_eq!(enc(o, CAST), enc(o_named, CAST), "Off");
    // `LeftRight` is in the segment (as at E-21…E-23).
    let mut lr = base;
    lr.stereo = sori_mp3_enc::lab::StereoMode::LeftRight;
    assert_eq!(enc(lr, WIDE), enc(d33pg(lr), WIDE), "LeftRight");
    assert_ne!(enc(lr, WIDE), enc(off(lr), WIDE), "LeftRight ≠ Off");
    for ch in [2u8, 1] {
        let mut v1 = seg(48_000, ch);
        v1.overrides.outer = Outer::FastV1;
        let mut want = d33pg(seg(48_000, ch));
        want.overrides.outer = Outer::FastV1;
        for s in [CAST, NEAR] {
            assert_eq!(enc(v1, s), enc(want, s), "FastV1 {ch} ch {s:?}");
        }
    }
}

/// Gapless (D-0012 ⑤): the decoded gapless length is the input length, and the LAME tag's
/// delay + length + padding = the frame count × 1152 (stereo and mono).
#[test]
fn gapless_length() {
    for fs in [44_100u32, 48_000] {
        for ch in [2u8, 1] {
            for s in [CAST, CLICKS] {
                let c = seg(fs, ch);
                let x = pcm(&c, s);
                let n = (x.len() / usize::from(ch)) as u64;
                let mp3 = encode_to_vec(pre89(c), &x).unwrap();
                let d = decode_all(
                    &mp3,
                    DecoderOptions {
                        trim: Trim::Gapless,
                        output_channels: None,
                    },
                );
                assert_eq!(
                    d.pcm.len() as u64,
                    n * u64::from(ch),
                    "{fs} {ch} {s:?}: gapless length"
                );
                let tag = InfoTag::parse(FrameIter::new(&mp3).next().unwrap().bytes).unwrap();
                let lame = tag.lame.unwrap();
                assert_eq!(
                    u64::from(lame.enc_delay) + n + u64::from(lame.enc_padding),
                    u64::from(tag.frames.unwrap()) * 1152,
                    "{fs} {ch} {s:?}: delay + N + padding"
                );
            }
        }
    }
}

/// Determinism (D-0012): two runs and push chunks of 1, 577 and 8195 samples give the same
/// bytes (stereo and mono).
#[test]
fn deterministic_across_push_chunks() {
    for (fs, ch) in [(44_100u32, 2u8), (48_000, 2), (44_100, 1)] {
        for s in [CAST, LR] {
            let mut c = seg(fs, ch);
            c.info_tag = InfoTagMode::None;
            let x = pcm(&c, s);
            let whole = encode_to_vec(pre89(c), &x).unwrap();
            assert_eq!(
                whole,
                encode_to_vec(pre89(c), &x).unwrap(),
                "{fs} {ch}: two runs"
            );
            let n = usize::from(ch);
            for chunk in [1usize, 577, 8195] {
                let mut e = Encoder::new(pre89(c)).unwrap();
                let mut out = Vec::new();
                for part in x.chunks(n * chunk) {
                    e.push(part).unwrap();
                    e.drain_into(&mut out);
                }
                e.flush().unwrap();
                e.drain_into(&mut out);
                assert_eq!(out, whole, "{fs} {ch} {s:?} push chunk {chunk}");
            }
        }
    }
}
