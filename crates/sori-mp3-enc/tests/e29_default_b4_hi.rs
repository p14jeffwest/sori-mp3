//! Task E-29 (D-0249·D-0251): the 256·320 stereo default += B4's four values only (T-94
//! `B`: `sf_smooth = Scfsi{30}`, `sf_repr = Bits`, `ns_profile = Full`,
//! `ath_offset_db = −6`). Filled by [`RateTable::Auto`] for `Preset::Normal` ∧ CBR 256|320 ∧
//! two channels ∧ an MPEG-1 44.1/48 kHz stream. r3, C29 and S2 v2 stay off there (unit test
//! `e29_tests`); everything else keeps its bytes.
//!
//! The MD5 tables were taken on main `fb5b95b` (`--features experiments,resample`; the
//! `B_EXPLICIT` column = `--rate-table off` + B4 with `--ms rule`, the default) with
//! `e21_signals.rs`/`e22_signals.rs` and the L = R input.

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

/// T-94 `B` given explicitly (`rate_table = Off` + B4's four values, [`t94_b`]) on main
/// `fb5b95b`: the new default.
const B_EXPLICIT: [(u16, u32, Sig, &str); 20] = [
    (256, 44_100, WIDE, "49fbde0b92a86bdb2120cb27791d1c9e"),
    (256, 44_100, NEAR, "e0a00b9d80d9eb5dcca19058ba801f89"),
    (256, 44_100, LR, "475b4b8abef17a24f41eddebfd916662"),
    (256, 44_100, CLICKS, "593d0e02c4d23ace846185a4a5caede1"),
    (256, 44_100, CAST, "db9a92483a85ddaf451f05f759e319e0"),
    (256, 48_000, WIDE, "5b9c0036c16555d9bacb3cd6cfa0d511"),
    (256, 48_000, NEAR, "dc301f957baebea095927894856120d2"),
    (256, 48_000, LR, "3e3c26449b474c8dc1a42c1397b6fb85"),
    (256, 48_000, CLICKS, "bed05eafcc88ccc89ef409ecadd3963b"),
    (256, 48_000, CAST, "75333054f5e3ff1f9d8fe92df93e9c85"),
    (320, 44_100, WIDE, "0c504bfa442aa76c415d0bf20e678ff5"),
    (320, 44_100, NEAR, "d51b57c807ca9fe05cb763cd4c196b44"),
    (320, 44_100, LR, "c02951095b577a24142ff4fb60cc6aab"),
    (320, 44_100, CLICKS, "982ee237b3e0bf20528fa2961504fbda"),
    (320, 44_100, CAST, "46f2dac1da4fdf1b5256e109106edb88"),
    (320, 48_000, WIDE, "4a302f3be4a9b4470e08a22a9430e672"),
    (320, 48_000, NEAR, "103a9f86aba900890cbaa79811410ad1"),
    (320, 48_000, LR, "d03909e5d95002eef5d95c79a3a1f079"),
    (320, 48_000, CLICKS, "c43ee1258d743d32293be20f751b2b95"),
    (320, 48_000, CAST, "cd3faedd270bc6b9e1b3219822ceb6db"),
];
/// The former default on the same inputs, main `fb5b95b`: E-29 changes every one of these.
const BASE_SEG: [(u16, u32, Sig, &str); 20] = [
    (256, 44_100, WIDE, "09b2f0ffa11f1973a29a001eb3412416"),
    (256, 44_100, NEAR, "ff066c4bea8f67810274a97d778b4c51"),
    (256, 44_100, LR, "b77c8c216ce70b781a95119c50170f27"),
    (256, 44_100, CLICKS, "11911a19970871a24f16d16fd27dd9c6"),
    (256, 44_100, CAST, "c92d7e500d74ce66543462939f1b2860"),
    (256, 48_000, WIDE, "f3642206608ab675fda17c5b33e04a56"),
    (256, 48_000, NEAR, "de3c753b9ede07e3576b87df6ce77145"),
    (256, 48_000, LR, "c27591df942ce5231b7ad8a37947200d"),
    (256, 48_000, CLICKS, "9ac3f94c8c20605d8609e3927ad87313"),
    (256, 48_000, CAST, "b62c75d7ca8dbf27c5e2c24f3de23143"),
    (320, 44_100, WIDE, "8db81199c06c58dd7673f0fe539c948a"),
    (320, 44_100, NEAR, "d146e8cf73cb6947358371b033cb50c6"),
    (320, 44_100, LR, "7ca64fb79e033d51cbbc13b36848f944"),
    (320, 44_100, CLICKS, "ab8456e203aedd51c145e13f9d77269d"),
    (320, 44_100, CAST, "d94b9fefe15955b224ae5e001ec29c17"),
    (320, 48_000, WIDE, "8c1ce1a26195463ae2ac344cebbba777"),
    (320, 48_000, NEAR, "9ca2ef294709e9e59028a5c6830d2cc1"),
    (320, 48_000, LR, "a035f2dc073dfb9ca66fa0daf769c464"),
    (320, 48_000, CLICKS, "1d1b0fd283993732339f01eb24fefbb7"),
    (320, 48_000, CAST, "5fb21404367cd2a7fec76f8388a62bc3"),
];
/// Outside the segment, main `fb5b95b`: (preset, rate, channels, kbps, [wide, near-mono,
/// castanets]). Mono 256·320, `Fast` 256·320, stereo 32…224 (whatever segment they are in),
/// 32 kHz inputs and LSF-rate inputs.
const BASE_OUT: [(Preset, u32, u8, u16, [&str; 3]); 26] = [
    (
        Preset::Normal,
        44_100,
        1,
        256,
        [
            "5af9496e52b84eb67393efe48f45e96d",
            "c2a88af52abbdf4b4fa3d3df99111a34",
            "38d23a19f4a855c92c9a312e9c69f8c6",
        ],
    ),
    (
        Preset::Normal,
        44_100,
        1,
        320,
        [
            "8bce85a222eccdc5aecfa4412f5adb4e",
            "c8c9548091a8bd2c57db252d20bef169",
            "20d4c1a383d9516e79112bea86903980",
        ],
    ),
    (
        Preset::Fast,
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
        Preset::Fast,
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
        160,
        [
            "75029128469f4d93d4477d2d2d65e2f1",
            "0af295015d3af630313c23fb2df8a7c4",
            "1aa0e7d0ef8b62adc29b7dae2a1a3fc9",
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
        48_000,
        1,
        256,
        [
            "1955016ca19bbf52e319be02179a5a9f",
            "753413cb56b781f5d33264ce19cb8fd0",
            "4f2c4de52fb36f4a2c89f19e19fd5052",
        ],
    ),
    (
        Preset::Normal,
        48_000,
        1,
        320,
        [
            "3845968a78921065ccd9a602c0dbf8be",
            "7e8a48ef734716a70520d652b2a5365d",
            "83f3cc8d9d2419f9b606008e7c03c2b0",
        ],
    ),
    (
        Preset::Fast,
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
        Preset::Fast,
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
        160,
        [
            "6dde9162e5e748300c5f823ef2c254e4",
            "180167e4666f292354935717e44d3553",
            "8eaa3b0a7e0d2efbac306890d96acb5e",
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
        32_000,
        2,
        256,
        [
            "0003c5994dc03d952e6aea2fc0914220",
            "0d5d654f1db5d7203fda40bf9cccce86",
            "599fe6e80473800a8eaa60531a977c82",
        ],
    ),
    (
        Preset::Normal,
        32_000,
        2,
        320,
        [
            "802f0120d105d6e8bf388b84160aa665",
            "0d01ba2dc99ec8e209ccf65977999f74",
            "5bc850826f2bd52ed710261848143428",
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
/// Explicit output rates from a 44.1 kHz input that leave the segment (32 kHz; 256·320 have
/// no LSF rate), main `fb5b95b`: (kbps, rate, wide, castanets). An explicit 48 kHz output is
/// a 48 kHz stream and takes the row, as at 128·160·192 (the row keys on the stream rate).
#[cfg(feature = "resample")]
const BASE_RATE: [(u16, u32, &str, &str); 2] = [
    (
        256,
        32_000,
        "16bfe02803613155e8b7ad908e152acd",
        "5f5f1573ca6a8b3ea99d6bee83d9d799",
    ),
    (
        320,
        32_000,
        "714ea8350ee1fc599204aa1e76246c79",
        "fc47a01042fa2a27a4ccc0823c89aeda",
    ),
];
/// VBR (44.1 kHz stereo near-mono), `enc/E-11b` `48dcb47` (VBR keyed on `SEG_V`, whose
/// largest key 224 is outside the 256·320 row): (quality, md5). E-29 leaves them alone.
/// E-11c: the T-103 `L_v` constants — the bytes of main `0b6e297` with
/// `overrides.vbr_l = <T-103 L_v>` (checked on that tree).
const BASE_VBR: [(u8, &str); 3] = [
    (0, "1b67473be964dc3862bd546ec5b1657d"),
    (2, "169a2f31aa03455a07fdb4e8d6ed9619"),
    (5, "36c7c06a1a4dd172a0576717d4028d31"),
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

fn seg(fs: u32, kbps: u16) -> EncoderConfig {
    EncoderConfig::cbr(fs, 2, kbps)
}

fn off(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.rate_table = RateTable::Off;
    c
}

/// T-94 `B` (`t94-run.sh` `B`): `--rate-table off --ms rule` + B4's four values.
#[cfg(feature = "experiments")]
fn t94_b(c: EncoderConfig) -> EncoderConfig {
    use sori_mp3_enc::lab::{NsProfile, NsScale, SfRepr, SfSmooth};
    let mut c = off(c);
    let o = &mut c.overrides;
    o.sf_smooth = SfSmooth::Scfsi { margin_tenths: 30 };
    o.sf_repr = SfRepr::Bits;
    o.ns_profile = NsProfile::Table(NsScale::Full);
    o.ath_offset_db = -6;
    c
}

/// The new default bytes = main + T-94 `B` given explicitly, and they differ from the former
/// default (both builds). `RateSelect::Input` is the same stream (the input rate is kept).
#[test]
fn segment_default_is_t94_b_bytes() {
    for ((kbps, fs, s, want), (k2, f2, s2, old)) in B_EXPLICIT.iter().zip(&BASE_SEG) {
        assert_eq!((kbps, fs, s), (k2, f2, s2));
        let got = md5_of(seg(*fs, *kbps), *s);
        if *kbps == 256 {
            // E-30 (D-0263): 256 is T-104 `CMpA` now (`e30_default_cm256.rs`).
            assert_ne!(&got, want, "{kbps} {fs} Hz {s:?}: 256 still B alone");
            continue;
        }
        assert_eq!(&got, want, "{kbps} {fs} Hz {s:?}: default ≠ main + B");
        assert_ne!(want, old, "{kbps} {fs} Hz {s:?}");
    }
    #[cfg(feature = "resample")]
    for kbps in [256, 320] {
        let c = seg(48_000, kbps);
        assert_eq!(
            enc(c, CAST),
            enc(c.with_output_rate(RateSelect::Input), CAST),
            "{kbps} Input"
        );
    }
}

/// The same with `B` encoded live (the `experiments` build).
#[cfg(feature = "experiments")]
#[test]
fn segment_default_is_t94_b_live() {
    for (kbps, fs, s, want) in B_EXPLICIT {
        assert_eq!(
            md5_of(t94_b(seg(fs, kbps)), s),
            want,
            "{kbps} {fs} Hz {s:?}"
        );
    }
}

/// D-0217 ② (가): `RateTable::Off` gives the former default back.
#[test]
fn rate_table_off_is_the_former_default() {
    for (kbps, fs, s, old) in BASE_SEG {
        assert_eq!(md5_of(off(seg(fs, kbps)), s), old, "{kbps} {fs} Hz {s:?}");
    }
}

/// Outside the segment the default bytes do not change: mono 256·320, `Fast`, 32…224, 32 kHz
/// and LSF inputs, explicit output rates, VBR; ABR is refused as before.
#[test]
fn out_of_segment_defaults_unchanged() {
    for (p, fs, ch, kbps, [wide, near, cast]) in BASE_OUT {
        // E-31 (D-0264): stereo 160 `Normal` took C39 + C41 (`e31_default_c39_c41` pins it).
        if p == Preset::Normal && ch == 2 && kbps == 160 && fs != 22_050 {
            continue;
        }
        // E-36 (D-0290): 192 `Normal` took T-123 `dhgr` (`e36_default_dhgr_192` pins it).
        if p == Preset::Normal && kbps == 192 && [44_100, 48_000].contains(&fs) {
            continue;
        }
        let mut c = EncoderConfig::cbr(fs, ch, kbps);
        c.preset = p;
        // E-43 (D-0310): 96 from 44.1/48 kHz takes T-138 G1a — `no_96_bundle` keeps
        // the former bytes (`e43_default_g1a_96` pins the new ones).
        if p == Preset::Normal && kbps == 96 && [44_100, 48_000].contains(&fs) {
            c.overrides.no_96_bundle = true;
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
    for (quality, want) in BASE_VBR {
        let mut c = seg(44_100, 320);
        c.mode = RateMode::Vbr { quality };
        // E-55: V5's bytes before T-158 `F″` (its off path).
        c.overrides.no_v5_t158 = true;
        assert_eq!(md5_of(c, NEAR), want, "V{quality}");
    }
    // E-11c: ABR 256 codes, on the 256 row (B4).
    let mut c = seg(44_100, 256);
    c.mode = RateMode::Abr { kbps: 256 };
    assert!(enc(c, NEAR).is_ok(), "ABR");
    assert_ne!(enc(c, NEAR), enc(off(c), NEAR), "ABR");
}

/// The experiment paths: `Hull` and the flat quantiser keep their bytes (`on_measured_path`
/// is false); the `FastV1` outer layer takes B4 as at 128·160·192 (at 256 with ATH −12 since
/// E-30, `e30_default_cm256.rs`, and `HfCap(5)` since E-32).
#[cfg(feature = "experiments")]
#[test]
fn experiment_paths() {
    use sori_mp3_enc::lab::{Outer, QuantSearch, Quantiser};
    for kbps in [256, 320] {
        let mut h = seg(44_100, kbps);
        h.overrides.quant_search = QuantSearch::Hull;
        assert_eq!(enc(h, CAST), enc(off(h), CAST), "{kbps} hull");
        let mut f = seg(48_000, kbps);
        f.overrides.quantiser = Quantiser::Flat;
        assert_eq!(enc(f, NEAR), enc(off(f), NEAR), "{kbps} flat");
        let mut v1 = seg(44_100, kbps);
        v1.overrides.outer = Outer::FastV1;
        let mut want = t94_b(v1);
        want.overrides.outer = Outer::FastV1;
        if kbps == 256 {
            want.overrides.ath_offset_db = -12;
            // E-32 (D-0267): and C41 `HfCap(5)` (`e32_default_hc5_256.rs`).
            want.overrides.ath_shape = sori_mp3_enc::lab::AthShape::HfCap(5);
        }
        assert_eq!(enc(v1, CAST), enc(want, CAST), "{kbps} FastV1");
        assert_ne!(enc(v1, CAST), enc(off(v1), CAST), "{kbps} FastV1 changes");
    }
}

/// Explicit values keep precedence field by field.
#[cfg(feature = "experiments")]
#[test]
fn explicit_values_take_precedence() {
    use sori_mp3_enc::lab::SfSmooth;
    let mut a = seg(44_100, 320);
    a.overrides.ath_offset_db = -3;
    let mut want = t94_b(seg(44_100, 320));
    want.overrides.ath_offset_db = -3;
    assert_eq!(enc(a, CAST), enc(want, CAST));
    let mut s = seg(48_000, 320);
    s.overrides.sf_smooth = SfSmooth::Scfsi { margin_tenths: 5 };
    let mut want = t94_b(seg(48_000, 320));
    want.overrides.sf_smooth = SfSmooth::Scfsi { margin_tenths: 5 };
    assert_eq!(enc(s, WIDE), enc(want, WIDE));
}

/// No S2 v2 at 256·320: the split never runs and the M/S choice is the former rule's.
#[test]
fn no_s2_split() {
    for kbps in [256, 320] {
        let c = seg(44_100, kbps);
        let mut e = Encoder::new(pre89(c)).unwrap();
        e.push(&pcm(&c, WIDE)).unwrap();
        e.flush().unwrap();
        assert_eq!(e.stats().gain_ms.granules, 0, "{kbps}");
    }
}

/// Gapless (D-0012 ⑤): the decoded gapless length is the input length, and the LAME tag's
/// delay + length + padding = the frame count × 1152.
#[test]
fn gapless_length() {
    for kbps in [256, 320] {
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
/// bytes.
#[test]
fn deterministic_across_push_chunks() {
    for (kbps, fs) in [(256, 44_100), (320, 48_000)] {
        for s in [CAST, CLICKS, LR] {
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
