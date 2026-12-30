//! Task E-31 (D-0249·D-0264): the CBR 160 stereo default += C39 (`gg_shift = 4`, 09 §6.13.1,
//! T-106 `d160`) and C41 (`ath_shape = HfCap(10)`, T-107 `h`) on top of E-28's bundle. Filled
//! by [`RateTable::Auto`] for `Preset::Normal` ∧ CBR 160 ∧ two channels ∧ an MPEG-1 44.1/48 kHz
//! stream; C40 (`energy_match`) is not (unit test `e31_tests`). Everything else keeps its bytes.
//!
//! The MD5 tables were taken on main `00d2905` (`--features experiments,resample`; the
//! `EXPLICIT` column = the default + `--gg-shift 4 --ath-shape hf-cap:10`) with
//! `e21_signals.rs`/`e22_signals.rs` and the L = R input. 256 has its own table
//! ([`BASE_256`], E-30's `CMpA` + E-32's `HfCap(5)` default).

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
use sori_mp3_enc::{
    lab::{EncoderConfig, InfoTagMode, Preset, RateMode, RateTable},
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

/// (rate, signal, main + `--gg-shift 4 --ath-shape hf-cap:10` = the new default, the former
/// default, `--rate-table off`) at CBR 160 stereo, main `00d2905`.
const SEG: [(u32, Sig, &str, &str, &str); 10] = [
    (
        44_100,
        WIDE,
        "6fff4d56063ef8bb4567395302ae0aed",
        "75029128469f4d93d4477d2d2d65e2f1",
        "d108c861d9cdfc87dcb1181f506a7da4",
    ),
    (
        44_100,
        NEAR,
        "28021b7c6e8cc72ef6ce2eb37d1ffdf4",
        "0af295015d3af630313c23fb2df8a7c4",
        "0e1590f9594d8b5690ae5f62ad1d744c",
    ),
    (
        44_100,
        LR,
        "b10e5415fd2315e88fbe432eec4479f9",
        "9da60e7a032f49926423b2ec3eda2f5d",
        "a94074ff5df79fbba9662bab13b2e65b",
    ),
    (
        44_100,
        CLICKS,
        "ac3ff21b5f849774c37b71936dbff6af",
        "f1543fbc02895a1a80ec655c1e28e786",
        "3d1a7b1ce146554865b8cef0952356e0",
    ),
    (
        44_100,
        CAST,
        "11dc5a2fd04a5681a6653e0c60064890",
        "1aa0e7d0ef8b62adc29b7dae2a1a3fc9",
        "626667c022ac2875df72b6b2398cf4cf",
    ),
    (
        48_000,
        WIDE,
        "636104ffabec643a43cdfdb1c9361544",
        "6dde9162e5e748300c5f823ef2c254e4",
        "551c27009ccecbc164f3196163d01467",
    ),
    (
        48_000,
        NEAR,
        "daf8ac0a804e3dcfd9e081d76e47e5b9",
        "180167e4666f292354935717e44d3553",
        "109fbfe4caa117ed399be6a98ea37df2",
    ),
    (
        48_000,
        LR,
        "1fd133fba895273d1760bd6877864f41",
        "3f13b08b768949534c2631c4e9c7606c",
        "764617e9f3036088d4582b5d6f78e63e",
    ),
    (
        48_000,
        CLICKS,
        "182f4e076a4e61e1e1a751ab7d7ce207",
        "3e45ea111476b85d26014f3f4a875d54",
        "12f509e24cafe3e23afb291e1f19f471",
    ),
    (
        48_000,
        CAST,
        "cd3a779f6c20b9f86f87838325667419",
        "8eaa3b0a7e0d2efbac306890d96acb5e",
        "3944f939820d6e90efeaaf45dce08f7b",
    ),
];
/// Outside the segment, main `00d2905`: (preset, rate, channels, kbps, [wide, near-mono,
/// castanets]). Mono 160, `Fast` 160, stereo 32…128·192·224·320, 32 kHz and LSF inputs.
const BASE_OUT: [(Preset, u32, u8, u16, [&str; 3]); 19] = [
    (
        Preset::Normal,
        44_100,
        1,
        160,
        [
            "3545c09aa92859bf168cad9c76d334af",
            "2547e3fca6af704077cc4c184ebbfac1",
            "42786a680df3d6a291ec89ea3ed6ab95",
        ],
    ),
    (
        Preset::Normal,
        48_000,
        1,
        160,
        [
            "31d7c86eacb619a4435685803aee67bd",
            "a3f803776565ef8fd7d148fba730651a",
            "cc007373c7e8e81be639fc984b4a1bd9",
        ],
    ),
    (
        Preset::Fast,
        44_100,
        2,
        160,
        [
            "d108c861d9cdfc87dcb1181f506a7da4",
            "0e1590f9594d8b5690ae5f62ad1d744c",
            "626667c022ac2875df72b6b2398cf4cf",
        ],
    ),
    (
        Preset::Fast,
        48_000,
        2,
        160,
        [
            "551c27009ccecbc164f3196163d01467",
            "109fbfe4caa117ed399be6a98ea37df2",
            "3944f939820d6e90efeaaf45dce08f7b",
        ],
    ),
    (
        Preset::Normal,
        44_100,
        2,
        32,
        [
            "3429dfda6d132df91599b8bc2bea2362",
            "fd44db6c8e96fcbd82ebbec45d4d12d8",
            "6c729425da8d7ef1b68623daec03e1ed",
        ],
    ),
    (
        Preset::Normal,
        44_100,
        2,
        64,
        [
            "4bc601cd5c72424a813866823e345d10",
            "055f24802371a1a0ded0fc3596b52080",
            "a149af95c2cab8f6f7cf683222ea913d",
        ],
    ),
    (
        Preset::Normal,
        44_100,
        2,
        96,
        [
            "9efceabf3edef1fb40be9fa785229954",
            "f8f2380ae0bdf7e07d136b6dc1daae94",
            "b9de301fe3c124d535b18794ae803417",
        ],
    ),
    (
        Preset::Normal,
        44_100,
        2,
        112,
        [
            "2a17a18b810d96fb44e9d1c3629f64a6",
            "472dad50e12a1ec2cece15d6dfb8bf61",
            "ce5ce84bbb4402027f1f9d943d1837fb",
        ],
    ),
    (
        Preset::Normal,
        44_100,
        2,
        128,
        [
            "294bf28eebc6edc4f1afd46bcee4c6f8",
            "da8ef1b893d24c1383b710d1ae839dc0",
            "6f5e88d4a11311ee868f63e336bfcec1",
        ],
    ),
    (
        Preset::Normal,
        44_100,
        2,
        192,
        [
            "8b49fdeb5a56bcb641ac8942a25f0562",
            "ee61e4628a70349baa597d35ac8e7d9b",
            "4d85fbc35671d79135b1c0415f018c5f",
        ],
    ),
    (
        Preset::Normal,
        44_100,
        2,
        224,
        [
            "1ace621daadf403a8144324ca3fa852c",
            "fb9af7404e28fcb08ec0c58ed46487d8",
            "b77aa89d48e81ca1cacc194e53aac720",
        ],
    ),
    (
        Preset::Normal,
        44_100,
        2,
        320,
        [
            "0c504bfa442aa76c415d0bf20e678ff5",
            "d51b57c807ca9fe05cb763cd4c196b44",
            "46f2dac1da4fdf1b5256e109106edb88",
        ],
    ),
    (
        Preset::Normal,
        48_000,
        2,
        128,
        [
            "e68a5dd3cea20e042fdc0a55296339f7",
            "a3fe18f9e0082184906a5d6f9dd2dd3d",
            "6eb87bbd9c67151ba680707a401db34e",
        ],
    ),
    (
        Preset::Normal,
        48_000,
        2,
        192,
        [
            "652881133ed1fe766bb562943ab10923",
            "0bcb77bc2902c62f92951227438e8e68",
            "32b7892a2665c02ed1712b89dcd6d7bc",
        ],
    ),
    (
        Preset::Normal,
        48_000,
        2,
        224,
        [
            "5461fd322dec316481a8f5a8aa27378b",
            "bd333742c662a218505de8837c3f67fc",
            "3414225e0a2491f7b040ddd71619d370",
        ],
    ),
    (
        Preset::Normal,
        48_000,
        2,
        320,
        [
            "4a302f3be4a9b4470e08a22a9430e672",
            "103a9f86aba900890cbaa79811410ad1",
            "cd3faedd270bc6b9e1b3219822ceb6db",
        ],
    ),
    (
        Preset::Normal,
        32_000,
        2,
        160,
        [
            "ff5f765f420a8a5810554f4d746c12dc",
            "6478d8016c4d4f6155502b946e06f073",
            "579ecc7dab6ebf7713044520f5903059",
        ],
    ),
    (
        Preset::Normal,
        22_050,
        2,
        160,
        [
            "9890c525e2506c56d59fc16122949be9",
            "585523acb8fcaf580e51c571094e91bd",
            "a5f59b7f047564aa158f162a2f8661df",
        ],
    ),
    (
        Preset::Normal,
        24_000,
        2,
        128,
        [
            "c4871abe022b26be687a79c0ad1f3928",
            "4d4ef8b194dc443a48312af2e6af0b1f",
            "c32b918b8f09a5da47169ca6fef23873",
        ],
    ),
];
/// Stereo 256 after E-32 (= `e32_default_hc5_256`'s `HC5_EXPLICIT`: E-30's T-104 `CMpA` +
/// `HfCap(5)`; the wide input's bytes are E-30's): (rate, [wide, near-mono, castanets]). E-31
/// does not change them.
const BASE_256: [(u32, [&str; 3]); 2] = [
    (
        44_100,
        [
            "f10d12416c2be4f36f4c04b0618b6c32",
            "ad00602ccf937d8539cea9c79a5fedb6",
            "d6fe8e2add1ef2090c7127b89651ced0",
        ],
    ),
    (
        48_000,
        [
            "00821709cbbd344de8a68a6f2ba3a379",
            "8715062d0a92fb706ce3b7528c9a314b",
            "14aa368d35453ecea83ecba05bcb9458",
        ],
    ),
];
/// An explicit 32 kHz output from a 44.1 kHz input (leaves the segment), main `00d2905`:
/// (kbps, rate, wide, castanets).
#[cfg(feature = "resample")]
const BASE_RATE: [(u16, u32, &str, &str); 1] = [(
    160,
    32_000,
    "286e8787e5e2a00743c10538d4d878f0",
    "c8bd4b3b04972dd94e8a3a4ee4e54350",
)];
/// VBR (44.1 kHz stereo near-mono), main `00d2905`: V1·V2 take the 160 key's bundle but not
/// C39/C41 (the segment is keyed on the caller's CBR mode).
/// E-11c: the T-103 `L_v` constants — the bytes of main `0b6e297` with
/// `overrides.vbr_l = <T-103 L_v>` (checked on that tree).
const BASE_VBR: [(u8, &str); 4] = [
    (0, "1b67473be964dc3862bd546ec5b1657d"),
    (1, "7e4321cf1fcd0ebf3fac8e3ca9b92257"),
    (2, "169a2f31aa03455a07fdb4e8d6ed9619"),
    (3, "7bc26eb7a946aef888b15ac3eb51ae0b"),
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

fn enc(c: EncoderConfig, s: Sig) -> Result<Vec<u8>, EncodeError> {
    encode_to_vec(pre89(c), &pcm(&c, s))
}

fn md5_of(c: EncoderConfig, s: Sig) -> String {
    md5(&enc(c, s).unwrap())
}

fn seg(fs: u32) -> EncoderConfig {
    EncoderConfig::cbr(fs, 2, 160)
}

fn off(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.rate_table = RateTable::Off;
    c
}

/// `--gg-shift 4 --ath-shape hf-cap:10` on top of `c` (the T-106/T-107 flags).
#[cfg(feature = "experiments")]
fn flags(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.gg_shift = 4;
    c.overrides.ath_shape = sori_mp3_enc::lab::AthShape::HfCap(10);
    c
}

/// The new default bytes = main + the two flags given explicitly, and they differ from the
/// former default (both builds — the feature-off build runs C39 too). `RateSelect::Input` is
/// the same stream.
#[test]
fn segment_default_is_main_plus_flags_bytes() {
    for (fs, s, want, old, _) in SEG {
        let got = md5_of(seg(fs), s);
        assert_eq!(got, want, "{fs} Hz {s:?}: default ≠ main + flags");
        assert_ne!(want, old, "{fs} Hz {s:?}");
    }
    #[cfg(feature = "resample")]
    {
        let c = seg(48_000);
        assert_eq!(
            enc(c, CAST),
            enc(c.with_output_rate(RateSelect::Input), CAST),
            "Input"
        );
    }
}

/// The same with the flags encoded live on the E-28 default (the `experiments` build).
#[cfg(feature = "experiments")]
#[test]
fn segment_default_is_main_plus_flags_live() {
    for (fs, s, want, _, _) in SEG {
        assert_eq!(md5_of(flags(seg(fs)), s), want, "{fs} Hz {s:?}");
    }
}

/// D-0217 ② (가): `RateTable::Off` keeps its bytes (no segment value at all).
#[test]
fn rate_table_off_unchanged() {
    for (fs, s, _, _, was) in SEG {
        assert_eq!(md5_of(off(seg(fs)), s), was, "{fs} Hz {s:?}");
    }
}

/// Outside the segment the default bytes do not change: mono 160, `Fast`, 32…128·192·224·256·
/// 320, 32 kHz and LSF inputs, an explicit 32 kHz output, VBR (V1·V2 included); ABR is refused as
/// before.
#[test]
fn out_of_segment_defaults_unchanged() {
    for (p, fs, ch, kbps, [wide, near, cast]) in BASE_OUT {
        let mut c = EncoderConfig::cbr(fs, ch, kbps);
        c.preset = p;
        // E-43 (D-0310): 96 from 44.1/48 kHz takes T-138 G1a — `no_96_bundle` keeps
        // the former bytes (`e43_default_g1a_96` pins the new ones).
        if p == Preset::Normal && kbps == 96 && [44_100, 48_000].contains(&fs) {
            c.overrides.no_96_bundle = true;
        }
        // E-36 (D-0290): 192 `Normal` took T-123 `dhgr` (`e36_default_dhgr_192` pins it).
        if matches!(p, Preset::Normal) && kbps == 192 && [44_100, 48_000].contains(&fs) {
            continue;
        }
        let tag = format!("{p:?} {fs} Hz {ch} ch {kbps}");
        // E-33 (D-0277): 128 at 44.1/48 kHz takes T-112 `128-d33pg` — mono's former bytes
        // are `RateTable::Off`'s; stereo's former default (E-23's) is no longer reachable by
        // any flag, so its bytes move (`e33_default_d33pg_128.rs` checks the new ones).
        if matches!(p, Preset::Normal) && kbps == 128 && [44_100, 48_000].contains(&fs) {
            if ch == 1 {
                c = off(c);
            } else {
                assert_ne!(md5_of(c, WIDE), wide, "{tag} wide: E-33");
                assert_ne!(md5_of(c, CAST), cast, "{tag} castanets: E-33");
                continue;
            }
        }
        assert_eq!(md5_of(c, WIDE), wide, "{tag} wide");
        assert_eq!(md5_of(c, NEAR), near, "{tag} near-mono");
        assert_eq!(md5_of(c, CAST), cast, "{tag} castanets");
    }
    for (fs, [wide, near, cast]) in BASE_256 {
        let c = EncoderConfig::cbr(fs, 2, 256);
        assert_eq!(md5_of(c, WIDE), wide, "256 {fs} wide");
        assert_eq!(md5_of(c, NEAR), near, "256 {fs} near-mono");
        assert_eq!(md5_of(c, CAST), cast, "256 {fs} castanets");
    }
    #[cfg(feature = "resample")]
    for (kbps, rate, wide, cast) in BASE_RATE {
        let c = EncoderConfig::cbr(44_100, 2, kbps).with_output_rate(RateSelect::Fixed(rate));
        assert_eq!(md5_of(c, WIDE), wide, "{kbps} → {rate} wide");
        assert_eq!(md5_of(c, CAST), cast, "{kbps} → {rate} castanets");
    }
    for (quality, want) in BASE_VBR {
        let mut c = EncoderConfig::cbr(44_100, 2, 320);
        c.mode = RateMode::Vbr { quality };
        // E-52 (C52): V1's fingerprint predates the two-pass G10 default.
        c.overrides.no_vbr_v1_gk = true;
        // E-51 (D-0341): fingerprints predate the T-155 rows of V3·V4·V7·V8·V9; pin the off
        // path (`e51_vbr_t155` pins the new bytes).
        c.overrides.no_vbr_t155 = true;
        c.overrides.no_v5_t158 = true;
        assert_eq!(md5_of(c, NEAR), want, "V{quality}");
    }
    let mut c = seg(44_100);
    c.mode = RateMode::Abr { kbps: 160 };
    // E-11c: ABR 160 codes, on the 160 segment's 128 bundle without C39 + C41 (the
    // caller's CBR 160 only).
    assert!(enc(c, NEAR).is_ok(), "ABR");
    assert_ne!(enc(c, NEAR), enc(off(c), NEAR), "ABR");
}

/// The experiment paths: `Hull` and the flat quantiser keep their bytes (`on_measured_path`
/// is false); the `FastV1` outer layer takes C39 + C41 (as E-29's B4 — not `Draw`-only).
#[cfg(feature = "experiments")]
#[test]
fn experiment_paths() {
    use sori_mp3_enc::lab::{Outer, QuantSearch, Quantiser};
    let mut h = seg(44_100);
    h.overrides.quant_search = QuantSearch::Hull;
    assert_eq!(enc(h, CAST), enc(off(h), CAST), "hull");
    let mut f = seg(48_000);
    f.overrides.quantiser = Quantiser::Flat;
    assert_eq!(enc(f, NEAR), enc(off(f), NEAR), "flat");
    let mut v1 = seg(44_100);
    v1.overrides.outer = Outer::FastV1;
    // main `00d2905`: FastV1 default / + the two flags / `Off`.
    assert_eq!(
        md5_of(v1, CAST),
        "3b48ed0dc39ea012e3e1061cc2bdd2f8",
        "FastV1"
    );
    assert_eq!(md5_of(flags(v1), CAST), "3b48ed0dc39ea012e3e1061cc2bdd2f8");
    assert_eq!(md5_of(off(v1), CAST), "9f86cd4cd237de9a811026358f51c225");
}

/// Explicit values keep precedence field by field.
#[cfg(feature = "experiments")]
#[test]
fn explicit_values_take_precedence() {
    use sori_mp3_enc::lab::AthShape;
    let mut a = seg(44_100);
    a.overrides.gg_shift = 1;
    let mut want = off(seg(44_100));
    want.overrides.rate_table = RateTable::Auto;
    want.overrides.gg_shift = 1;
    want.overrides.ath_shape = AthShape::HfCap(10);
    assert_eq!(enc(a, WIDE), enc(want, WIDE), "gg_shift 1");
    assert_ne!(enc(a, WIDE), enc(seg(44_100), WIDE));
    let mut b = seg(48_000);
    b.overrides.ath_shape = AthShape::HfCap(3);
    let mut want = seg(48_000);
    want.overrides.gg_shift = 4;
    want.overrides.ath_shape = AthShape::HfCap(3);
    assert_eq!(enc(b, NEAR), enc(want, NEAR), "hf-cap 3");
    assert_ne!(enc(b, NEAR), enc(seg(48_000), NEAR));
}

/// Without the feature an explicit C39 value is still an experiment (refused); the filled one
/// runs.
#[cfg(not(feature = "experiments"))]
#[test]
fn explicit_gg_shift_needs_the_feature() {
    let mut c = seg(44_100);
    c.overrides.gg_shift = 4;
    assert!(matches!(enc(c, NEAR), Err(EncodeError::Unsupported(_))));
}

/// Gapless (D-0012 ⑤): the decoded gapless length is the input length, and the LAME tag's
/// delay + length + padding = the frame count × 1152.
#[test]
fn gapless_length() {
    for fs in [44_100u32, 48_000] {
        let c = seg(fs);
        let x = pcm(&c, CAST);
        let n = (x.len() / 2) as u64;
        let mp3 = encode_to_vec(pre89(c), &x).unwrap();
        let d = decode_all(
            &mp3,
            DecoderOptions {
                trim: Trim::Gapless,
                output_channels: None,
            },
        );
        assert_eq!(d.pcm.len() as u64, n * 2, "{fs}: gapless length");
        let tag = InfoTag::parse(FrameIter::new(&mp3).next().unwrap().bytes).unwrap();
        let lame = tag.lame.unwrap();
        assert_eq!(
            u64::from(lame.enc_delay) + n + u64::from(lame.enc_padding),
            u64::from(tag.frames.unwrap()) * 1152,
            "{fs}: delay + N + padding"
        );
    }
}

/// Determinism (D-0012): two runs and push chunks of 1, 577 and 8195 samples give the same
/// bytes.
#[test]
fn deterministic_across_push_chunks() {
    for fs in [44_100, 48_000] {
        for s in [CAST, CLICKS, LR] {
            let mut c = seg(fs);
            c.info_tag = InfoTagMode::None;
            let x = pcm(&c, s);
            let whole = encode_to_vec(pre89(c), &x).unwrap();
            assert_eq!(
                whole,
                encode_to_vec(pre89(c), &x).unwrap(),
                "{fs}: two runs"
            );
            for chunk in [1usize, 577, 8195] {
                let mut e = Encoder::new(pre89(c)).unwrap();
                let mut out = Vec::new();
                for part in x.chunks(2 * chunk) {
                    e.push(part).unwrap();
                    e.drain_into(&mut out);
                }
                e.flush().unwrap();
                e.drain_into(&mut out);
                assert_eq!(out, whole, "{fs} {s:?} push chunk {chunk}");
            }
        }
    }
}
