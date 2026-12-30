//! Task E-28 (D-0243): the 160·192 stereo default += the 128 segment's tool bundle (C35,
//! T-91 Ⓒ) — B4 (`sf_smooth = Scfsi{30}`, `sf_repr = Bits`, `ns_profile = Full`,
//! `ath_offset_db = −6`), r3 (`short_reservoir_draw = Rule{4,4,0,1}`), C29
//! (`attack_pre_gate_hf = 6k:15`) and S2 v2 (`gain_ms_split = AudibleCapped`,
//! `ms_stereo = MsAlways`); α ½ is `Auto`'s own `k` from 128 up and needs no fill. Filled by
//! [`RateTable::Auto`] for `Preset::Normal` ∧ CBR 160|192 ∧ two channels ∧ an MPEG-1
//! 44.1/48 kHz stream — the 128 row's conditions. Everything else keeps its bytes.
//!
//! The MD5 tables were taken on main `c4dbb3c` (`--features experiments`, the `Ⓒ` column;
//! the others in both builds) with `e21_signals.rs`/`e22_signals.rs` and the L = R input.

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
use sori_mp3_enc::{
    lab::{
        EncoderConfig, GainMsStats, InfoTagMode, Preset, RateMode, RateSelect, RateTable,
        StereoMode,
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

/// T-91 Ⓒ given explicitly (`rate_table = Off` + the 128 row's nine values, [`t91_c`]) on
/// main `c4dbb3c`: the new default.
const C_EXPLICIT: [(u16, u32, Sig, &str); 20] = [
    (160, 44_100, WIDE, "75029128469f4d93d4477d2d2d65e2f1"),
    (160, 44_100, NEAR, "0af295015d3af630313c23fb2df8a7c4"),
    (160, 44_100, LR, "9da60e7a032f49926423b2ec3eda2f5d"),
    (160, 44_100, CLICKS, "f1543fbc02895a1a80ec655c1e28e786"),
    (160, 44_100, CAST, "1aa0e7d0ef8b62adc29b7dae2a1a3fc9"),
    (160, 48_000, WIDE, "6dde9162e5e748300c5f823ef2c254e4"),
    (160, 48_000, NEAR, "180167e4666f292354935717e44d3553"),
    (160, 48_000, LR, "3f13b08b768949534c2631c4e9c7606c"),
    (160, 48_000, CLICKS, "3e45ea111476b85d26014f3f4a875d54"),
    (160, 48_000, CAST, "8eaa3b0a7e0d2efbac306890d96acb5e"),
    (192, 44_100, WIDE, "8b49fdeb5a56bcb641ac8942a25f0562"),
    (192, 44_100, NEAR, "ee61e4628a70349baa597d35ac8e7d9b"),
    (192, 44_100, LR, "8a09ba411caf290be0d57aac71a12e2a"),
    (192, 44_100, CLICKS, "a1f3bc68b76d315074c532d24afe87bb"),
    (192, 44_100, CAST, "4d85fbc35671d79135b1c0415f018c5f"),
    (192, 48_000, WIDE, "652881133ed1fe766bb562943ab10923"),
    (192, 48_000, NEAR, "0bcb77bc2902c62f92951227438e8e68"),
    (192, 48_000, LR, "a9313688a0aca7437fe818d259cbfa20"),
    (192, 48_000, CLICKS, "dd3dfb31879d585a5bceaa22466a3793"),
    (192, 48_000, CAST, "32b7892a2665c02ed1712b89dcd6d7bc"),
];
/// The former default on the same inputs, main `c4dbb3c`: E-28 changes every one of these.
const BASE_SEG: [(u16, u32, Sig, &str); 20] = [
    (160, 44_100, WIDE, "d108c861d9cdfc87dcb1181f506a7da4"),
    (160, 44_100, NEAR, "0e1590f9594d8b5690ae5f62ad1d744c"),
    (160, 44_100, LR, "a94074ff5df79fbba9662bab13b2e65b"),
    (160, 44_100, CLICKS, "3d1a7b1ce146554865b8cef0952356e0"),
    (160, 44_100, CAST, "626667c022ac2875df72b6b2398cf4cf"),
    (160, 48_000, WIDE, "551c27009ccecbc164f3196163d01467"),
    (160, 48_000, NEAR, "109fbfe4caa117ed399be6a98ea37df2"),
    (160, 48_000, LR, "764617e9f3036088d4582b5d6f78e63e"),
    (160, 48_000, CLICKS, "12f509e24cafe3e23afb291e1f19f471"),
    (160, 48_000, CAST, "3944f939820d6e90efeaaf45dce08f7b"),
    (192, 44_100, WIDE, "98dc09dd051e9d19ae636f2d88b820da"),
    (192, 44_100, NEAR, "f9b5eb8877cb6d1a9ca3e81a9ccfc786"),
    (192, 44_100, LR, "3bf14240277a76b1d0fd4417c2a9a9af"),
    (192, 44_100, CLICKS, "88ce9fa7ad418e80f8b2ce7bf6c05c9a"),
    (192, 44_100, CAST, "b02b223435501a5ad0a7eda5d90c1b81"),
    (192, 48_000, WIDE, "cddaacb763c58e53141333d16923cf84"),
    (192, 48_000, NEAR, "86599064f810f94242a05b9111ec6f2d"),
    (192, 48_000, LR, "18e1c6ef6f2acb987c4964943613c26d"),
    (192, 48_000, CLICKS, "498796ec1d64b9ac12ec723bed45a8df"),
    (192, 48_000, CAST, "e463e2fac0b2dad0368295676c61abba"),
];
/// Outside the segment, main `c4dbb3c`: (preset, rate, channels, kbps, [wide, near-mono,
/// castanets]). Mono 160·192, `Fast` 160·192, the other stereo bitrates (whatever segment
/// they are in), 32 kHz inputs and LSF-rate inputs.
const BASE_OUT: [(Preset, u32, u8, u16, [&str; 3]); 31] = [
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
        Preset::Normal,
        44_100,
        1,
        192,
        [
            "170fd34c82800b4bb4e695fa0cfd1d81",
            "c0a8d14102a4f4a44d5093106a53f3ed",
            "2011da3ca980b70815096c13a7207aa1",
        ],
    ),
    (
        Preset::Fast,
        44_100,
        2,
        192,
        [
            "98dc09dd051e9d19ae636f2d88b820da",
            "f9b5eb8877cb6d1a9ca3e81a9ccfc786",
            "b02b223435501a5ad0a7eda5d90c1b81",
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
        48,
        [
            "e036f7664cac9843fc0e1caa971794ec",
            "a0ddc1d488427b122cd52847441cc2ca",
            "5eff0cb32455ea3a9384099984ec4a6d",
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
        256,
        [
            "09b2f0ffa11f1973a29a001eb3412416",
            "ff066c4bea8f67810274a97d778b4c51",
            "c92d7e500d74ce66543462939f1b2860",
        ],
    ),
    (
        Preset::Normal,
        44_100,
        2,
        320,
        [
            "8db81199c06c58dd7673f0fe539c948a",
            "d146e8cf73cb6947358371b033cb50c6",
            "d94b9fefe15955b224ae5e001ec29c17",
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
        48_000,
        1,
        192,
        [
            "66dcffc18ebeead9da0ee58796b0ddaa",
            "b78ef12bb6728454d1b5b5efa8f95b0d",
            "4f3dfb154a8e7e1ed90a180fe2513520",
        ],
    ),
    (
        Preset::Fast,
        48_000,
        2,
        192,
        [
            "cddaacb763c58e53141333d16923cf84",
            "86599064f810f94242a05b9111ec6f2d",
            "e463e2fac0b2dad0368295676c61abba",
        ],
    ),
    (
        Preset::Normal,
        48_000,
        2,
        32,
        [
            "51e9f1857cadcca2dbe88343eb429b0a",
            "46556163b653e49ce1f36318f73e3a92",
            "fd27f34b073ea39075e7eab8ff4eea26",
        ],
    ),
    (
        Preset::Normal,
        48_000,
        2,
        48,
        [
            "6d25f02fa76cd6c5889766cd000285b2",
            "3c0fd2330c0027c0c51bf59a523e057d",
            "725187b0219aac303bd8bd9e5fb33cbe",
        ],
    ),
    (
        Preset::Normal,
        48_000,
        2,
        64,
        [
            "679213f2a72850ee8858fbb3c6ea4322",
            "0b93cdc78e63751a8a9f33a636859223",
            "18f786321bacc44f27f6451ad70874af",
        ],
    ),
    (
        Preset::Normal,
        48_000,
        2,
        96,
        [
            "c244be7b0c8fd9a5a4e0d6a58b462f22",
            "7098630a26a4dab12430e4926de4d5b1",
            "cbc9589334a25bd4e259bc65e9109251",
        ],
    ),
    (
        Preset::Normal,
        48_000,
        2,
        112,
        [
            "c8c1bfd4af83fc5f4ebd962940bd958b",
            "c803e79724e48520c89361853a631540",
            "8f7b22c4ca0d3b623d84b7d761ffd90b",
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
        256,
        [
            "f3642206608ab675fda17c5b33e04a56",
            "de3c753b9ede07e3576b87df6ce77145",
            "b62c75d7ca8dbf27c5e2c24f3de23143",
        ],
    ),
    (
        Preset::Normal,
        48_000,
        2,
        320,
        [
            "8c1ce1a26195463ae2ac344cebbba777",
            "9ca2ef294709e9e59028a5c6830d2cc1",
            "5fb21404367cd2a7fec76f8388a62bc3",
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
        32_000,
        2,
        192,
        [
            "370986994a2ee8d423aa4b777e6ab0c6",
            "526e0da57ff3c66bcc6120d647590326",
            "6e8b2e7cbc8dc9b3aa64ba7ee936eb43",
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
        160,
        [
            "33ef130c323b5d6a1948a8a312ae0ea9",
            "6eef507e8e27b223bfa49bfb46b23b77",
            "924a3d986070dc19aed4e38ea4b46667",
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
/// Stereo 160·192 from 44.1 kHz with an explicit output rate other than the input rate,
/// main `c4dbb3c`: (kbps, output rate, wide, castanets). 192 has no LSF rate.
#[cfg(feature = "resample")]
const BASE_RATE: [(u16, u32, &str, &str); 4] = [
    (
        160,
        32_000,
        "286e8787e5e2a00743c10538d4d878f0",
        "c8bd4b3b04972dd94e8a3a4ee4e54350",
    ),
    (
        160,
        22_050,
        "158e584b905ced09a4b7f5a548e3ec00",
        "d3d12cfc450a182a1f81af77b75ec782",
    ),
    (
        160,
        24_000,
        "236acf085ff92987358120a591f2ffc5",
        "3321af119fe466c711f7f74262f75fed",
    ),
    (
        192,
        32_000,
        "3b92d1f61ff4f1aef1e3e00f62b8a661",
        "42242cede297c45dff425f908e212540",
    ),
];
/// The experiment quantisation paths at 160·192 (44.1 kHz), main `c4dbb3c`: (kbps, path,
/// near-mono, castanets).
#[cfg(feature = "experiments")]
const BASE_PATHS: [(u16, &str, &str, &str); 6] = [
    (
        160,
        "hull",
        "a633238a4d6c417fedec62cf3fcf8a8a",
        "1b9d172a98e32ca2aca066dfe9e7dba3",
    ),
    (
        160,
        "hull-log",
        "89380a75dccea2e992eb3ade230254bd",
        "4ad1ba1725afe2703f5f7a80b5f4b0e6",
    ),
    (
        160,
        "flat",
        "c538bfcb4c318dc80f3b13144df77f3a",
        "a30871bccd5255bddbaac8013510e744",
    ),
    (
        192,
        "hull",
        "30eaf0ff1b44f0fe1ee3d902e3161c29",
        "34175f5b40d5a793bfe681fc33df4f7f",
    ),
    (
        192,
        "hull-log",
        "78a1ba037b3dba9ddb9d3aa94c69d54e",
        "5089857783e69f293caa16ddabceec6b",
    ),
    (
        192,
        "flat",
        "37479d2195f51d7ad428019a624f87ef",
        "54bd5113a330ddac428002e623345e1b",
    ),
];
/// `stereo = LeftRight` with Ⓒ given explicitly (wide), main `c4dbb3c`: the 128 row fills
/// LR too (as at 128), so this is the new LR default.
const C_LEFT_RIGHT: [(u16, u32, &str); 0] = [];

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

fn seg(fs: u32, kbps: u16) -> EncoderConfig {
    EncoderConfig::cbr(fs, 2, kbps)
}

fn off(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.rate_table = RateTable::Off;
    c
}

/// T-91 Ⓒ (`t91_bundle_cli.rs`): `--rate-table off` + the nine values of the 128 row.
#[cfg(feature = "experiments")]
fn t91_c(c: EncoderConfig) -> EncoderConfig {
    use sori_mp3_enc::lab::{
        GainMsSplit, HfBand, MsStereo, NsProfile, NsScale, PreGateHf, SfRepr, SfSmooth,
        ShortDrawRule, ShortReservoirDraw,
    };
    let mut c = off(c);
    let o = &mut c.overrides;
    o.sf_smooth = SfSmooth::Scfsi { margin_tenths: 30 };
    o.sf_repr = SfRepr::Bits;
    o.ns_profile = NsProfile::Table(NsScale::Full);
    o.ath_offset_db = -6;
    o.short_reservoir_draw = ShortReservoirDraw::Rule(ShortDrawRule {
        rho: 4,
        cap: 4,
        stop: 0,
        repay: 1,
        keep: 0,
        target: true,
    });
    o.attack_pre_gate_hf = Some(PreGateHf {
        band: HfBand::Above6k,
        db: 15,
    });
    o.gain_ms_split = GainMsSplit::AudibleCapped;
    o.ms_stereo = MsStereo::MsAlways;
    c
}

/// The new default bytes = main + T-91 Ⓒ given explicitly, and they differ from the former
/// default (both builds). `RateSelect::Input` is the same stream (the input rate is kept).
#[test]
fn segment_default_is_t91_c_bytes() {
    for ((kbps, fs, s, want), (k2, f2, s2, old)) in C_EXPLICIT.iter().zip(&BASE_SEG) {
        assert_eq!((kbps, fs, s), (k2, f2, s2));
        // E-31 (D-0264): the 160 default is Ⓒ + C39 + C41 now (`e31_default_c39_c41`); Ⓒ
        // alone stays checked live below (`t91_c` is `Off` + Ⓒ).
        // E-36 (D-0290): likewise the 192 default is Ⓒ + T-123 `dhgr` (`e36_default_dhgr_192`).
        if *kbps == 160 || *kbps == 192 {
            continue;
        }
        let got = md5_of(seg(*fs, *kbps), *s);
        assert_eq!(&got, want, "{kbps} {fs} Hz {s:?}: default ≠ main + Ⓒ");
        assert_ne!(want, old, "{kbps} {fs} Hz {s:?}");
    }
    for kbps in [160, 192] {
        let c = seg(48_000, kbps);
        assert_eq!(
            enc(c, CAST),
            enc(c.with_output_rate(RateSelect::Input), CAST),
            "{kbps} Input"
        );
    }
}

/// The same with Ⓒ encoded live (the `experiments` build), and `LeftRight` (filled like 128).
#[cfg(feature = "experiments")]
#[test]
fn segment_default_is_t91_c_live() {
    for (kbps, fs, s, want) in C_EXPLICIT {
        assert_eq!(
            md5_of(t91_c(seg(fs, kbps)), s),
            want,
            "{kbps} {fs} Hz {s:?}"
        );
    }
    for (kbps, fs, want) in C_LEFT_RIGHT {
        let mut c = seg(fs, kbps);
        c.stereo = StereoMode::LeftRight;
        assert_eq!(md5_of(t91_c(c), WIDE), want, "{kbps} {fs} LR live");
    }
}

/// `LeftRight` at 160·192: the default = Ⓒ with `LeftRight` (both builds).
#[test]
fn left_right_takes_the_row() {
    for (kbps, fs, want) in C_LEFT_RIGHT {
        let mut c = seg(fs, kbps);
        c.stereo = StereoMode::LeftRight;
        assert_eq!(md5_of(c, WIDE), want, "{kbps} {fs} LR");
    }
}

/// D-0217 ② (가): `RateTable::Off` gives the former default back.
#[test]
fn rate_table_off_is_the_former_default() {
    for (kbps, fs, s, old) in BASE_SEG {
        assert_eq!(md5_of(off(seg(fs, kbps)), s), old, "{kbps} {fs} Hz {s:?}");
    }
}

/// Outside the segment the default bytes do not change: mono 160·192, `Fast`, the other
/// bitrates, 32 kHz and LSF inputs, explicit output rates; ABR (refused today) and VBR
/// answer the same as with `RateTable::Off`.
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
        // E-29 (D-0249): stereo 256·320 at 44.1/48 kHz take B4 since — `Off` keeps these.
        if matches!(p, Preset::Normal) && ch == 2 && matches!(kbps, 256 | 320) && fs != 32_000 {
            c = off(c);
        }
        // E-36 (D-0290): mono 192 at 44.1/48 kHz takes T-123 `dhgr` — `Off` keeps these.
        if matches!(p, Preset::Normal) && ch == 1 && kbps == 192 && fs != 32_000 {
            c = off(c);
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
    #[cfg(feature = "resample")]
    for (kbps, rate, wide, cast) in BASE_RATE {
        let c = seg(44_100, kbps).with_output_rate(RateSelect::Fixed(rate));
        assert_eq!(md5_of(c, WIDE), wide, "{kbps} → {rate} wide");
        assert_eq!(md5_of(c, CAST), cast, "{kbps} → {rate} castanets");
    }
    // VBR codes since E-11a and, since E-11b, takes the row of its `SEG_V` key — V0's 224
    // row has no bundle: the same as with `Off`. ABR codes since E-11c, on its segment's
    // bundle (160 = the 128 one): not the `Off` bytes.
    // E-35 (C43): V4 runs the 128 bundle now — the DEFAULT-row VBR probe is V0 (224).
    for mode in [RateMode::Abr { kbps: 160 }, RateMode::Vbr { quality: 0 }] {
        let mut c = seg(44_100, 160);
        c.mode = mode;
        assert!(enc(c, NEAR).is_ok(), "{mode:?}");
        if matches!(mode, RateMode::Abr { .. }) {
            assert_ne!(enc(c, NEAR), enc(off(c), NEAR), "{mode:?}");
        } else {
            assert_eq!(enc(c, NEAR), enc(off(c), NEAR), "{mode:?}");
        }
    }
}

/// The experiment paths: `Hull` (both `hull_gg1`) and the flat quantiser keep their bytes
/// (`on_measured_path` is false); the `FastV1` outer layer takes the B4 part only, as at 128
/// (r3, C29 and S2 are `Draw`-only).
#[cfg(feature = "experiments")]
#[test]
fn experiment_paths() {
    use sori_mp3_enc::lab::{
        HullGg1, NsProfile, NsScale, Outer, QuantSearch, Quantiser, SfRepr, SfSmooth,
    };
    for (kbps, name, near, cast) in BASE_PATHS {
        let mut c = seg(44_100, kbps);
        match name {
            "hull" => c.overrides.quant_search = QuantSearch::Hull,
            "hull-log" => {
                c.overrides.quant_search = QuantSearch::Hull;
                c.overrides.hull_gg1 = HullGg1::Log;
            }
            "flat" => c.overrides.quantiser = Quantiser::Flat,
            _ => unreachable!(),
        }
        assert_eq!(md5_of(c, NEAR), near, "{kbps} {name} near-mono");
        assert_eq!(md5_of(c, CAST), cast, "{kbps} {name} castanets");
    }
    for kbps in [128, 160, 192] {
        let mut c = seg(44_100, kbps);
        c.overrides.outer = Outer::FastV1;
        let mut b4 = off(c);
        b4.overrides.sf_smooth = SfSmooth::Scfsi { margin_tenths: 30 };
        b4.overrides.sf_repr = SfRepr::Bits;
        b4.overrides.ns_profile = NsProfile::Table(NsScale::Full);
        b4.overrides.ath_offset_db = -6;
        if kbps == 160 || kbps == 192 {
            // E-31: C39 + C41 at 160 are not `Draw`-only either (E-36: at 192 too).
            b4.overrides.gg_shift = 4;
            b4.overrides.ath_shape = sori_mp3_enc::lab::AthShape::HfCap(10);
        }
        if kbps == 192 {
            // E-36: nor is g0 (the C46 rule is).
            b4.overrides.hf_cap_attack_guard = Some(0);
        }
        if kbps == 128 {
            // E-33: neither is the 128 bundle (C39, C33, Ⓟ+a2, C40).
            b4.lowpass_hz = Some(17_000);
            b4.overrides.gg_shift = 4;
            b4.overrides.tonality = Some(sori_mp3_enc::lab::Tonality::PredMdct);
            b4.overrides.pm_cap = Some(sori_mp3_enc::lab::PmCap::TbFloor(2));
            b4.overrides.energy_match = 10;
        }
        assert_eq!(enc(c, CAST), enc(b4, CAST), "{kbps} FastV1");
    }
}

/// Explicit values keep precedence field by field: `ms_stereo = LrOnly` at 160 is Ⓒ with
/// `LrOnly` (the split never runs); `ath_offset_db = 0` given with `Off` is not the default.
#[cfg(feature = "experiments")]
#[test]
fn explicit_values_take_precedence() {
    use sori_mp3_enc::lab::MsStereo;
    let mut c = seg(44_100, 160);
    c.overrides.ms_stereo = MsStereo::LrOnly;
    let mut want = t91_c(seg(44_100, 160));
    want.overrides.ms_stereo = MsStereo::LrOnly;
    // E-31: and the 160 segment's C39 + C41.
    want.overrides.gg_shift = 4;
    want.overrides.ath_shape = sori_mp3_enc::lab::AthShape::HfCap(10);
    assert_eq!(enc(c, WIDE), enc(want, WIDE));
    let mut e = Encoder::new(pre89(c)).unwrap();
    e.push(&pcm(&c, WIDE)).unwrap();
    e.flush().unwrap();
    assert_eq!(e.stats().gain_ms, GainMsStats::default());
    assert_eq!(e.stats().ms_frames, 0);
    let mut a = seg(44_100, 192);
    a.overrides.ath_offset_db = -3;
    let mut a_want = t91_c(seg(44_100, 192));
    a_want.overrides.ath_offset_db = -3;
    // E-36: and the 192 segment's T-123 `dhgr` (C46 in r3's place).
    a_want.overrides.gg_shift = 4;
    a_want.overrides.ath_shape = sori_mp3_enc::lab::AthShape::HfCap(10);
    a_want.overrides.hf_cap_attack_guard = Some(0);
    a_want.overrides.short_reservoir_draw =
        sori_mp3_enc::lab::ShortReservoirDraw::Rule(sori_mp3_enc::lab::ShortDrawRule {
            rho: 6,
            cap: 4,
            stop: 0,
            repay: 1,
            keep: 0,
            target: true,
        });
    assert_eq!(enc(a, CAST), enc(a_want, CAST));
}

/// S2 v2's side metric: every granule of the wide input at 160·192 is an M/S granule
/// (`MsAlways`) and weighed by the split; none with `Off`.
#[test]
fn gain_ms_side_metric() {
    for kbps in [160, 192] {
        let c = seg(44_100, kbps);
        let mut e = Encoder::new(pre89(c)).unwrap();
        e.push(&pcm(&c, WIDE)).unwrap();
        e.flush().unwrap();
        let st = e.stats();
        assert!(st.gain_ms.granules > 0, "{kbps}: {st:?}");
        assert_eq!(st.gain_ms.granules, 2 * st.ms_frames, "{kbps}");
        let c = off(c);
        let mut e = Encoder::new(pre89(c)).unwrap();
        e.push(&pcm(&c, WIDE)).unwrap();
        e.flush().unwrap();
        assert_eq!(e.stats().gain_ms, GainMsStats::default(), "{kbps} Off");
    }
}

/// Gapless (D-0012 ⑤): the decoded gapless length is the input length, and the LAME tag's
/// delay + length + padding = the frame count × 1152.
#[test]
fn gapless_length() {
    for kbps in [160, 192] {
        for fs in [44_100u32, 48_000] {
            let c = seg(fs, kbps);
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
            assert_eq!(d.pcm.len() as u64, n * 2, "{kbps} {fs}: gapless length");
            let tag = InfoTag::parse(FrameIter::new(&mp3).next().unwrap().bytes).unwrap();
            let lame = tag.lame.unwrap();
            assert_eq!(
                u64::from(lame.enc_delay) + n + u64::from(lame.enc_padding),
                u64::from(tag.frames.unwrap()) * 1152,
                "{kbps} {fs}: delay + N + padding"
            );
        }
    }
}

/// Determinism (D-0012): two runs and push chunks of 1, 577 and 8195 samples give the same
/// bytes (castanets and clicks — the SHORT paths r3 and C29 act on).
#[test]
fn deterministic_across_push_chunks() {
    for (kbps, fs) in [(160, 44_100), (192, 48_000)] {
        for s in [CAST, CLICKS] {
            let mut c = seg(fs, kbps);
            c.info_tag = InfoTagMode::None;
            let x = pcm(&c, s);
            let whole = encode_to_vec(pre89(c), &x).unwrap();
            assert_eq!(
                whole,
                encode_to_vec(pre89(c), &x).unwrap(),
                "{kbps}: two runs"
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
                assert_eq!(out, whole, "{kbps} {s:?} push chunk {chunk}");
            }
        }
    }
}
