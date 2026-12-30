//! Task E-23 (D-0221 ③④): the S2 segment's default takes T-73 ⑦ "R1 v2" —
//! `gain_ms_split = AudibleCapped` (12 §3.2.1 v2, E-19) and `ms_stereo = MsAlways` — filled in
//! by [`RateTable::Auto`] for `Preset::Normal` ∧ CBR ∧ two channels ∧ a 44.1/48 kHz stream ∧
//! the gain search on the `Draw` outer layer ∧ kbps ∈ {128, 64 (MPEG-1 stream, i.e. the input
//! rate kept)}; everything else keeps the former default.
//!
//! The MD5 tables were taken on main `47cf127` (E-22 merged — the base of this task) with
//! `e21_signals.rs`/`e22_signals.rs` and the L = R input below: [`S2_EXPLICIT`] =
//! `EncoderConfig::cbr(..).with_output_rate(RateSelect::Input)` with the two ⑦ values set
//! explicitly (`--features experiments`), [`BASE_SEG`] and the out-of-segment tables = the
//! same configurations unchanged.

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
use sori_mp3_enc::{
    lab::{
        EncoderConfig, GainMsSplit, GainMsStats, InfoTagMode, MsStereo, Overrides, Preset,
        RateMode, RateSelect, RateTable, StereoMode,
    },
    EncodeError, Encoder,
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

/// The E-23 inputs: wide stereo, near-mono, L = R (the near-mono left channel on both),
/// clicks (1 s) and castanets (1.5 s).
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

/// The ⑦ values given explicitly to the E-22 default (`47cf127`).
const S2_EXPLICIT: [(u16, u32, Sig, &str); 20] = [
    (128, 44_100, WIDE, "294bf28eebc6edc4f1afd46bcee4c6f8"),
    (128, 44_100, NEAR, "da8ef1b893d24c1383b710d1ae839dc0"),
    (128, 44_100, LR, "27bb67ec2bee81ea8d91fe85f937c3f8"),
    (128, 44_100, CLICKS, "5214aa9de89fd8f2c90c39b2fe9d4b12"),
    (128, 44_100, CAST, "6f5e88d4a11311ee868f63e336bfcec1"),
    (128, 48_000, WIDE, "e68a5dd3cea20e042fdc0a55296339f7"),
    (128, 48_000, NEAR, "a3fe18f9e0082184906a5d6f9dd2dd3d"),
    (128, 48_000, LR, "c2a28a41fceb3dd86850d9102317c791"),
    (128, 48_000, CLICKS, "ad480ea209f7e8d0ddc8d82e7cb163dc"),
    (128, 48_000, CAST, "6eb87bbd9c67151ba680707a401db34e"),
    (64, 44_100, WIDE, "4065c838267208197063cfedce7650fa"),
    (64, 44_100, NEAR, "88ad962a88e391d1a13053873bf02b2e"),
    (64, 44_100, LR, "acf0bae8a1ee2610ad30cd7a9a8e2311"),
    (64, 44_100, CLICKS, "a2417e1872b3186c176321ad426e6c29"),
    (64, 44_100, CAST, "3d1642a5695b37b757db7afe9f1ecabf"),
    (64, 48_000, WIDE, "047f46454e81199a8f805363befe9786"),
    (64, 48_000, NEAR, "2f146ba903e59f8986753f705051faa7"),
    (64, 48_000, LR, "aebd70f20df933c0f895e43669226a16"),
    (64, 48_000, CLICKS, "fca6d81e8069f5059759ff8ef06c19fe"),
    (64, 48_000, CAST, "06b2ac010358a0823fa32254d50efecd"),
];

/// The E-22 default (`RateSelect::Input`) on the same inputs, main `47cf127`: E-23 changes
/// every one of these.
const BASE_SEG: [(u16, u32, Sig, &str); 20] = [
    (128, 44_100, WIDE, "2450ed9119b5526231e7ca8cf83bfa85"),
    (128, 44_100, NEAR, "e7df9c0dd04460aedd73f24981deed2c"),
    (128, 44_100, LR, "b7977d3902b6e8aaec35b2dcf30c0907"),
    (128, 44_100, CLICKS, "33b885f66ed7f02c6da934676bca6a7e"),
    (128, 44_100, CAST, "2bb45cdc4c05158cd02b692114fbceb3"),
    (128, 48_000, WIDE, "9e8ba5b0734266901ad372b049f059f2"),
    (128, 48_000, NEAR, "a02df8aa8aff387eeff7be961ca6baba"),
    (128, 48_000, LR, "934741ea4ddf317df092dbc79a5b0684"),
    (128, 48_000, CLICKS, "6617792f31cf43d67311bcc02c4374ac"),
    (128, 48_000, CAST, "a53ff7ecadafae8986e02851e0a7c0eb"),
    (64, 44_100, WIDE, "539f101633d3bcc8aec6b7b92d29d130"),
    (64, 44_100, NEAR, "2dd753657f745366c90221a0d3f0fe42"),
    (64, 44_100, LR, "63de1e0400a369f5cdeb2a51418fb401"),
    (64, 44_100, CLICKS, "52bf4ab56e6cbd84416ee8464089d83f"),
    (64, 44_100, CAST, "e3322d92a49de2bedd3ae7efef3bfbd8"),
    (64, 48_000, WIDE, "6579db98d03c3ef016016bd33e518dd9"),
    (64, 48_000, NEAR, "be3cda1a20b0e555e289760c5e6399fc"),
    (64, 48_000, LR, "f24cfb263319c8ec0542d6313251fbee"),
    (64, 48_000, CLICKS, "71ebf87be44cec425e412fa7dc5d9085"),
    (64, 48_000, CAST, "0755f2729a02657bdd3e3acf6c7fb4be"),
];

/// Defaults outside the segment, `47cf127`: (preset, rate, channels, kbps, wide, near-mono,
/// castanets). Stereo 64 at 44.1/48 kHz runs at E-18's half rate (LSF) — outside.
type OutRow = (
    Preset,
    u32,
    u8,
    u16,
    &'static str,
    &'static str,
    &'static str,
);
const BASE_OUT: [OutRow; 18] = [
    (
        Preset::Normal,
        44_100,
        2,
        64,
        "b2741776a35db6c5c8c107de29c1b2c0",
        "268ab11c0eb2145cd4200d80a98b8cd3",
        "e8b26ae9b863eec473685f1b4da6ee73",
    ),
    (
        Preset::Normal,
        48_000,
        2,
        64,
        "80494aed8d2a431d1916a612f5ae8897",
        "08d7708a07f502e606b29358550484fc",
        "8bd44b30df04bbd555afc97f3a782e05",
    ),
    (
        Preset::Normal,
        44_100,
        2,
        96,
        "a4436333fe46b5512381bdee52a4d07b",
        "3fae20376e26e3156eb6fb38fd7f80c1",
        "8d6d7f7245f900c4b415338135e8fc3d",
    ),
    (
        Preset::Normal,
        48_000,
        2,
        96,
        "0fb3d84ff09dff188c6a1d58c2ff994a",
        "52b88e251b265fdf0e96d85bb2077bd9",
        "eded783771f86cf931810005949e30db",
    ),
    (
        Preset::Normal,
        44_100,
        2,
        112,
        "2a17a18b810d96fb44e9d1c3629f64a6",
        "472dad50e12a1ec2cece15d6dfb8bf61",
        "ce5ce84bbb4402027f1f9d943d1837fb",
    ),
    (
        Preset::Normal,
        48_000,
        2,
        112,
        "c8c1bfd4af83fc5f4ebd962940bd958b",
        "c803e79724e48520c89361853a631540",
        "8f7b22c4ca0d3b623d84b7d761ffd90b",
    ),
    (
        Preset::Normal,
        44_100,
        2,
        160,
        "d108c861d9cdfc87dcb1181f506a7da4",
        "0e1590f9594d8b5690ae5f62ad1d744c",
        "626667c022ac2875df72b6b2398cf4cf",
    ),
    (
        Preset::Normal,
        44_100,
        2,
        192,
        "98dc09dd051e9d19ae636f2d88b820da",
        "f9b5eb8877cb6d1a9ca3e81a9ccfc786",
        "b02b223435501a5ad0a7eda5d90c1b81",
    ),
    (
        Preset::Normal,
        44_100,
        1,
        128,
        "7af740707c6eb8e7d03592eae477ccd3",
        "abe8141f9c7e381a12a8730cb0fd1f4d",
        "324de46c51d03464f999c63819a7c5df",
    ),
    (
        Preset::Normal,
        48_000,
        1,
        128,
        "1b98f423e6f42f38b64f2cc14f8d1a0a",
        "749155be440cc83595615fc51db3f32f",
        "97134237febe22842ef0f247341bb1e5",
    ),
    (
        Preset::Normal,
        44_100,
        1,
        64,
        "9d959585046691a43179f12bdf181280",
        "3b83f04ab0c3e7aad5d8c2b1ec331a29",
        "a41aab423384110f828fbb1369733a03",
    ),
    (
        Preset::Normal,
        32_000,
        2,
        128,
        "6a79a7ecb1053a47eef4f823ff8e8dc4",
        "51b487cc69866c1eefab1bd6e96cdf03",
        "0b9792ec8c65f837aed8b56316f66811",
    ),
    (
        Preset::Normal,
        32_000,
        2,
        64,
        "f49a011d1e5365e9cbe9b19787552d7e",
        "a1cc96519343535fbc3ac68efdd2bf6e",
        "b36603e57924030fe80a947dc573d939",
    ),
    (
        Preset::Normal,
        22_050,
        2,
        64,
        "4214924b7c597d6943b91544276a672b",
        "9ab12170b68ac9b8da9213ec01268f5a",
        "676255b1212446ef9a75fcb8826a0985",
    ),
    (
        Preset::Normal,
        24_000,
        1,
        64,
        "ddd37cf72e0d3e15b90c7b71b5c99890",
        "b623ef58bd02629bf784fda3addf8f18",
        "cdd5e5b1737839cc8e5562f6d0cc8f08",
    ),
    (
        Preset::Fast,
        44_100,
        2,
        128,
        "95e476dea0f06ecb0bbf89fca1de1ad9",
        "7cbd7eeaede16694f64a51725c095bd0",
        "ec604058185ee6f99c1eb39e2e9ff0d6",
    ),
    (
        Preset::Fast,
        48_000,
        2,
        128,
        "9d687a8df9876376fb88c4d28ac19ed5",
        "036be90ff540c29f028a7b458296d8be",
        "16e5a98ba4fd7f80f28bfc18d60d400e",
    ),
    (
        Preset::Fast,
        44_100,
        2,
        64,
        "b2741776a35db6c5c8c107de29c1b2c0",
        "268ab11c0eb2145cd4200d80a98b8cd3",
        "e8b26ae9b863eec473685f1b4da6ee73",
    ),
];

const BASE_32K_64_INPUT: [&str; 2] = [
    "f49a011d1e5365e9cbe9b19787552d7e",
    "a1cc96519343535fbc3ac68efdd2bf6e",
];

#[cfg(feature = "experiments")]
const BASE_PATHS: [(&str, &str, &str); 5] = [
    (
        "hull",
        "11a0b455c667064d611dde2ed7e7f2c6",
        "121cb3ce07062363872009f78affbacd",
    ),
    (
        "hull-log",
        "ed1f7ac5b3dd082c9978c2431830a2e2",
        "fb94e6277eeed04f58b3261891e0b56f",
    ),
    (
        "flat",
        "a6550b8988a2d9c2a4d0b25bdd148e91",
        "411ff082f375cb98b866d2d36ab15da1",
    ),
    (
        "fastv1",
        "cc458614bf3b28b22d3e73d021762259",
        "2f6d9e85a91a219ef0163e0bc1f18a95",
    ),
    (
        "hull64",
        "edf5e241fe296b541382ed2b62d06556",
        "f20bd956eaaf548776f647073a2a95e2",
    ),
];

/// `stereo = LeftRight` at 128 (44.1 kHz, wide): no M/S frame, so the E-22 bytes.
const BASE_LEFT_RIGHT: &str = "5ca2b73bd1f3a9e56127d7a266cc7b5a";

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

fn enc(c: EncoderConfig, s: Sig) -> Result<Vec<u8>, EncodeError> {
    encode_to_vec(pre89(c), &pcm(&c, s))
}

fn md5_of(c: EncoderConfig, s: Sig) -> String {
    md5(&enc(c, s).unwrap())
}

/// The segment's configuration: 128 as is, 64 with the input rate kept (MPEG-1 stream).
fn seg(fs: u32, kbps: u16) -> EncoderConfig {
    EncoderConfig::cbr(fs, 2, kbps).with_output_rate(RateSelect::Input)
}

fn off(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.rate_table = RateTable::Off;
    c
}

fn stats(c: EncoderConfig, s: Sig) -> GainMsStats {
    let mut e = Encoder::new(pre89(c)).unwrap();
    e.push(&pcm(&c, s)).unwrap();
    e.flush().unwrap();
    e.stats().gain_ms
}

#[test]
fn default_overrides_hold_the_former_values() {
    let d = Overrides::DEFAULT;
    assert_eq!(d.gain_ms_split, GainMsSplit::Equal);
    assert_eq!(d.ms_stereo, MsStereo::MsRule);
    assert_eq!(d.rate_table, RateTable::Auto);
}

/// ② The new default bytes = the E-22 default + the ⑦ values given explicitly, and they
/// differ from the E-22 default (the fill is not a no-op on any input).
#[test]
fn segment_default_is_r1_v2_bytes() {
    for ((kbps, fs, s, want), (k2, f2, s2, old)) in S2_EXPLICIT.iter().zip(&BASE_SEG) {
        assert_eq!((kbps, fs, s), (k2, f2, s2));
        let got = md5_of(seg(*fs, *kbps), *s);
        // E-33 (D-0277): 128 takes T-112 `128-d33pg` on top — no flag gives the E-23 default
        // back there, so its bytes move (`e33_default_d33pg_128.rs` pins the new ones).
        if *kbps == 128 {
            assert_ne!(&got, want, "{kbps} {fs} Hz {s:?}: E-33");
            continue;
        }
        assert_eq!(
            &got, want,
            "{kbps} {fs} Hz {s:?}: default ≠ E-22 + ⑦ explicit"
        );
        assert_ne!(want, old, "{kbps} {fs} Hz {s:?}");
    }
    // 128 needs no rate flag: `RateSelect::Auto` keeps 44.1/48 kHz there.
    assert_eq!(
        enc(EncoderConfig::cbr(44_100, 2, 128), NEAR),
        enc(seg(44_100, 128), NEAR)
    );
}

/// D-0217 ② (가): `RateTable::Off` gives the former default back (the E-22 bytes, which at
/// 64 with `Input` were never in a segment; at 128 the B4/r3/C29 values go too, so the
/// 128 check is `Auto` ≠ `Off`).
#[test]
fn rate_table_off_is_the_former_default() {
    for (kbps, fs, s, old) in BASE_SEG.iter().filter(|r| r.0 == 64) {
        assert_eq!(&md5_of(off(seg(*fs, *kbps)), *s), old, "{kbps} {fs} {s:?}");
    }
    assert_ne!(
        enc(seg(44_100, 128), NEAR),
        enc(off(seg(44_100, 128)), NEAR)
    );
}

/// ③ Outside the segment the default bytes do not change (table): 64 stereo on the default
/// LSF path, 96, 112, 160, 192, mono, 32 kHz (also 64 with `Input`), the fast preset, the
/// LSF rates; `LeftRight`; ABR and VBR (refused today) give the same answer.
#[test]
fn out_of_segment_defaults_unchanged() {
    for (p, fs, ch, kbps, wide, near, cast) in BASE_OUT {
        let mut c = EncoderConfig::cbr(fs, ch, kbps);
        c.preset = p;
        // E-49 (D-0326): mono 64·80·112 take their key's stereo bundle — the switch
        // keeps the former bytes (`e49_mono_bundle_key` pins the new ones).
        c.overrides.no_mono_bundle_key = true;
        // E-24 (D-0226): stereo 64 on the half rate takes S2 v2 + `MsAlways` — its former
        // bytes are `RateTable::Off`'s.
        if p == Preset::Normal && ch == 2 && kbps == 64 && [44_100, 48_000].contains(&fs) {
            c = off(c);
        }
        // E-25 (D-0229): stereo 96 from 44.1/48 kHz takes T-82 ④ (32 kHz + B4 + S2) — its
        // former bytes are `RateTable::Off`'s.
        if p == Preset::Normal && ch == 2 && kbps == 96 && [44_100, 48_000].contains(&fs) {
            c = off(c);
        }
        // E-28 (D-0243): stereo 160·192 at 44.1/48 kHz take the 128 row (T-91 Ⓒ) — their
        // former bytes are `RateTable::Off`'s.
        if p == Preset::Normal
            && ch == 2
            && matches!(kbps, 160 | 192)
            && [44_100, 48_000].contains(&fs)
        {
            c = off(c);
        }
        // E-33 (D-0277): mono 128 at 44.1/48 kHz takes T-112 `128-d33pg` — its former bytes
        // are `RateTable::Off`'s.
        if p == Preset::Normal && ch == 1 && kbps == 128 && [44_100, 48_000].contains(&fs) {
            c = off(c);
        }
        let tag = format!("{p:?} {fs} Hz {ch} ch {kbps}");
        assert_eq!(md5_of(c, WIDE), wide, "{tag} wide");
        assert_eq!(md5_of(c, NEAR), near, "{tag} near-mono");
        assert_eq!(md5_of(c, CAST), cast, "{tag} castanets");
    }
    let c = seg(32_000, 64);
    assert_eq!(
        [md5_of(c, WIDE), md5_of(c, NEAR)],
        BASE_32K_64_INPUT,
        "32 kHz 64 Input"
    );
    // E-33 (D-0277): `LeftRight` 128 is in T-112 `128-d33pg`'s segment: its bytes move.
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    c.stereo = StereoMode::LeftRight;
    assert_ne!(md5_of(c, WIDE), BASE_LEFT_RIGHT, "LeftRight: E-33");
    // E-35 (C43): V4 runs the 128 bundle now — the DEFAULT-row VBR probe is V0 (224).
    for mode in [RateMode::Abr { kbps: 128 }, RateMode::Vbr { quality: 0 }] {
        let mut c = EncoderConfig::cbr(44_100, 2, 128);
        c.mode = mode;
        // VBR encodes since E-11a; E-11b keys it on `SEG_V` — V0's 224 row has no bundle
        // (the same as the table off). E-11c: ABR codes, on its segment's bundle (17 §10.1).
        assert!(enc(c, NEAR).is_ok(), "{mode:?}");
        if matches!(mode, RateMode::Vbr { .. }) {
            assert_eq!(enc(c, NEAR), enc(off(c), NEAR), "{mode:?}");
        } else {
            assert_ne!(enc(c, NEAR), enc(off(c), NEAR), "{mode:?}");
        }
    }
}

/// ③ The experiment quantisation paths and outer layer keep their bytes (no fill there):
/// `Hull` (its `hull_gg1 = Search` default and `Log`), the flat quantiser, `FastV1`, and
/// `Hull` at 64 with `Input`.
#[cfg(feature = "experiments")]
#[test]
fn experiment_paths_unchanged() {
    use sori_mp3_enc::lab::{HullGg1, Outer, QuantSearch, Quantiser};
    for (name, near, cast) in BASE_PATHS {
        let mut c = EncoderConfig::cbr(44_100, 2, 128);
        match name {
            "hull" => c.overrides.quant_search = QuantSearch::Hull,
            "hull-log" => {
                c.overrides.quant_search = QuantSearch::Hull;
                c.overrides.hull_gg1 = HullGg1::Log;
            }
            "flat" => c.overrides.quantiser = Quantiser::Flat,
            "fastv1" => c.overrides.outer = Outer::FastV1,
            "hull64" => {
                c = seg(44_100, 64);
                c.overrides.quant_search = QuantSearch::Hull;
            }
            _ => unreachable!(),
        }
        // E-33 (D-0277): `FastV1` at 128 takes T-112 `128-d33pg` (not a `Draw` rule — E-31's
        // precedent), so its bytes move (`e33_default_d33pg_128.rs` pins the new ones).
        if name == "fastv1" {
            assert_ne!(md5_of(c, CAST), cast, "{name} castanets: E-33");
            continue;
        }
        assert_eq!(md5_of(c, NEAR), near, "{name} near-mono");
        assert_eq!(md5_of(c, CAST), cast, "{name} castanets");
    }
}

/// Explicit values keep precedence field by field (D-0217 ② (가)), and an explicit S1 keeps
/// its configuration valid (no S2 filled next to it).
#[cfg(feature = "experiments")]
#[test]
fn explicit_values_take_precedence() {
    use sori_mp3_enc::lab::MsBitShift;
    let base = seg(44_100, 64);
    let with = |f: &dyn Fn(&mut Overrides)| {
        let mut c = base;
        f(&mut c.overrides);
        c
    };
    // `ms = LrOnly`: no M/S frame, so the split never runs.
    let lr = with(&|o| o.ms_stereo = MsStereo::LrOnly);
    assert_eq!(enc(lr, NEAR), enc(off(lr), NEAR));
    assert_eq!(stats(lr, NEAR), GainMsStats::default());
    // `gain_ms_split = Audible`: kept, `ms` still filled.
    let a = with(&|o| o.gain_ms_split = GainMsSplit::Audible);
    let a_explicit = with(&|o| {
        o.gain_ms_split = GainMsSplit::Audible;
        o.ms_stereo = MsStereo::MsAlways;
        o.rate_table = RateTable::Off;
    });
    assert_eq!(enc(a, NEAR), enc(a_explicit, NEAR));
    assert_eq!(stats(a, NEAR).capped, 0);
    // S1: valid, the split stays `Equal`.
    let shift = Some(MsBitShift {
        phi_max_pct: 33,
        s_floor: 0,
    });
    let s1 = with(&|o| o.ms_bit_shift = shift);
    let s1_explicit = with(&|o| {
        o.ms_bit_shift = shift;
        o.ms_stereo = MsStereo::MsAlways;
        o.rate_table = RateTable::Off;
    });
    assert_eq!(enc(s1, NEAR), enc(s1_explicit, NEAR));
    assert_eq!(stats(s1, NEAR), GainMsStats::default());
}

/// An explicit ⑦ value is still an experiment value without the feature (D-0138 ①,
/// D-0217 ② (가)), with or without the table.
#[cfg(not(feature = "experiments"))]
#[test]
fn explicit_values_need_experiments() {
    use sori_mp3_enc::lab::Feature;
    let exp = Some(EncodeError::Unsupported(Feature::Experiments));
    let with = |f: &dyn Fn(&mut Overrides)| {
        let mut c = EncoderConfig::cbr(44_100, 2, 128);
        f(&mut c.overrides);
        Encoder::new(pre89(c)).err()
    };
    assert_eq!(with(&|o| o.gain_ms_split = GainMsSplit::AudibleCapped), exp);
    assert_eq!(with(&|o| o.ms_stereo = MsStereo::MsAlways), exp);
    assert_eq!(
        with(&|o| {
            o.rate_table = RateTable::Off;
            o.gain_ms_split = GainMsSplit::AudibleCapped;
        }),
        exp
    );
}

/// The side metric `EncoderStats::gain_ms` in both builds (T regressions): weighted granules
/// in the segment (64 and 128), some capped on the wide input, 0 outside and with `Off`.
#[test]
fn gain_ms_side_metric() {
    for kbps in [128, 64] {
        let on = stats(seg(44_100, kbps), WIDE);
        assert!(
            on.granules > 0 && on.capped <= on.granules,
            "{kbps}: {on:?}"
        );
        // MsAlways: every granule of the stream is an M/S granule.
        let frames = {
            let c = seg(44_100, kbps);
            let mut e = Encoder::new(pre89(c)).unwrap();
            e.push(&pcm(&c, WIDE)).unwrap();
            e.flush().unwrap();
            e.stats().ms_frames
        };
        assert_eq!(on.granules, 2 * frames, "{kbps}");
        assert_eq!(stats(off(seg(44_100, kbps)), WIDE), GainMsStats::default());
    }
    // E-25 (D-0229): 96 is in the segment on its 32 kHz stream, not at the input rate.
    assert_eq!(
        stats(off(EncoderConfig::cbr(44_100, 2, 96)), WIDE),
        GainMsStats::default()
    );
    assert_eq!(
        stats(
            EncoderConfig::cbr(44_100, 2, 96).with_output_rate(RateSelect::Input),
            WIDE
        ),
        GainMsStats::default()
    );
    // E-24 (D-0226): 64 on the default half rate (LSF) is in the segment; E-20 (D-0227): 48
    // too (with ⑧'s quantiser), not with the input rate kept.
    assert!(
        stats(EncoderConfig::cbr(44_100, 2, 64), WIDE).granules > 0,
        "64 LSF"
    );
    assert!(
        stats(EncoderConfig::cbr(44_100, 2, 48), WIDE).granules > 0,
        "48 LSF"
    );
    assert_eq!(
        stats(
            EncoderConfig::cbr(44_100, 2, 48)
                .with_output_rate(sori_mp3_enc::lab::RateSelect::Input),
            WIDE
        ),
        GainMsStats::default(),
        "48 kept rate"
    );
}

/// Determinism (D-0012): two runs and push chunks of 1, 577 and 8195 samples give the same
/// bytes (64 `Input`, near-mono).
#[test]
fn deterministic_across_push_chunks() {
    let mut c = seg(48_000, 64);
    c.info_tag = InfoTagMode::None;
    let x = pcm(&c, NEAR);
    let whole = encode_to_vec(pre89(c), &x).unwrap();
    assert_eq!(whole, encode_to_vec(pre89(c), &x).unwrap(), "two runs");
    for chunk in [1usize, 577, 8195] {
        let mut e = Encoder::new(pre89(c)).unwrap();
        let mut out = Vec::new();
        for part in x.chunks(2 * chunk) {
            e.push(part).unwrap();
            e.drain_into(&mut out);
        }
        e.flush().unwrap();
        e.drain_into(&mut out);
        assert_eq!(out, whole, "push chunk {chunk}");
    }
}
