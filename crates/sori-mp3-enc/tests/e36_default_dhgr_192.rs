//! Task E-36 (D-0290): the CBR 192 default = the previous default + DH (C39 `gg_shift 4`, C41
//! `ath_shape HfCap(10)`) + the S-59 attack guard g0 (`hf_cap_attack_guard Some(0)`) + C46
//! `short_reservoir_draw Rule { 6, 4, 0, 1 }` in place of r3 (T-123 `dhgr`). Filled by
//! [`RateTable::Auto`] for `Preset::Normal` ∧ CBR 192 (the caller's mode) ∧ an MPEG-1 44.1/48
//! kHz stream, stereo and mono (T-123's judgement set holds both), in both builds.
//!
//! The MD5 tables were taken on main `276aa43` (`--features experiments,resample`, [`dump`]):
//! `DHGR_EXPLICIT` = the 192 default with the four values given explicitly (the new default),
//! `FORMER` = the main 192 default, `BASE_OUT` / `BASE_VBR` / `BASE_RATE` = the main default
//! outside the segment (E-36 leaves them alone).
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

/// main `276aa43` 192 default + the four T-123 `dhgr` values given explicitly:
/// (rate, channels, signal, md5) — the new default.
const DHGR_EXPLICIT: [(u32, u8, Sig, &str); 18] = [
    (44_100, 2, WIDE, "d19c862d05e07223704e174a85185997"),
    (44_100, 2, NEAR, "92e437b9627b08d54ddc84d415b13492"),
    (44_100, 2, LR, "9b661a5a2045bfcee5c5c21d8e7087cb"),
    (44_100, 2, CLICKS, "fdb6758700e7dc39672fc3f20a2da449"),
    (44_100, 2, CAST, "8f2c0aceb01f1d3a7d88650843e54d06"),
    (44_100, 1, WIDE, "4588885624ff09f62cc041587a826e54"),
    (44_100, 1, NEAR, "32cb50dfbc611512064c5c0d6ed017a9"),
    (44_100, 1, CLICKS, "07f0249aff26b7963afea246297cb554"),
    (44_100, 1, CAST, "696326d11117c6d525acc8b46ebd2c62"),
    (48_000, 2, WIDE, "baff6f3a08e5ac527a3418e3de945044"),
    (48_000, 2, NEAR, "3b8d018465d6a006c829a20e36558359"),
    (48_000, 2, LR, "b88b0719c2fb19b3d14a3ff124d5a9c9"),
    (48_000, 2, CLICKS, "ffdac319fc4377c01e7240a11ef5330c"),
    (48_000, 2, CAST, "45735064dface852de7510e44f4d7029"),
    (48_000, 1, WIDE, "efa755ae84424f3ee31d92fc8ece7a09"),
    (48_000, 1, NEAR, "5ffef0134d4d660020e7b67d3c249887"),
    (48_000, 1, CLICKS, "fc9b5d0ec96f9222be6630092c38585e"),
    (48_000, 1, CAST, "242daebebb88ab6106f945780ef04d97"),
];

/// main `276aa43` 192 default (the former default), same rows as [`DHGR_EXPLICIT`].
const FORMER: [&str; 18] = [
    "8b49fdeb5a56bcb641ac8942a25f0562",
    "ee61e4628a70349baa597d35ac8e7d9b",
    "8a09ba411caf290be0d57aac71a12e2a",
    "a1f3bc68b76d315074c532d24afe87bb",
    "4d85fbc35671d79135b1c0415f018c5f",
    "170fd34c82800b4bb4e695fa0cfd1d81",
    "c0a8d14102a4f4a44d5093106a53f3ed",
    "f020741a3e6b325bbf172ec009e231e2",
    "2011da3ca980b70815096c13a7207aa1",
    "652881133ed1fe766bb562943ab10923",
    "0bcb77bc2902c62f92951227438e8e68",
    "a9313688a0aca7437fe818d259cbfa20",
    "dd3dfb31879d585a5bceaa22466a3793",
    "32b7892a2665c02ed1712b89dcd6d7bc",
    "66dcffc18ebeead9da0ee58796b0ddaa",
    "b78ef12bb6728454d1b5b5efa8f95b0d",
    "01705313ccae122c21ed0a162ea5b3d5",
    "4f3dfb154a8e7e1ed90a180fe2513520",
];

/// Outside the segment, main `276aa43`: (preset, rate, channels, kbps) → [near-mono, castanets].
const OUT: [(Preset, u32, u8, u16); 12] = [
    (Preset::Normal, 44_100, 2, 128),
    (Preset::Normal, 48_000, 2, 160),
    (Preset::Normal, 44_100, 2, 224),
    (Preset::Normal, 48_000, 2, 256),
    (Preset::Normal, 44_100, 2, 320),
    (Preset::Normal, 44_100, 1, 160),
    (Preset::Normal, 48_000, 1, 224),
    (Preset::Fast, 44_100, 2, 192),
    (Preset::Fast, 48_000, 1, 192),
    (Preset::Normal, 32_000, 2, 192),
    (Preset::Normal, 32_000, 1, 192),
    (Preset::Normal, 24_000, 2, 128),
];
const BASE_OUT: [[&str; 2]; 12] = [
    [
        "01a1ff04e7d99ac86ca345d03d2728bb",
        "89070b2e816dd11cf34bae1bb739e680",
    ],
    [
        "daf8ac0a804e3dcfd9e081d76e47e5b9",
        "cd3a779f6c20b9f86f87838325667419",
    ],
    [
        "fb9af7404e28fcb08ec0c58ed46487d8",
        "b77aa89d48e81ca1cacc194e53aac720",
    ],
    [
        "8715062d0a92fb706ce3b7528c9a314b",
        "14aa368d35453ecea83ecba05bcb9458",
    ],
    [
        "d51b57c807ca9fe05cb763cd4c196b44",
        "46f2dac1da4fdf1b5256e109106edb88",
    ],
    [
        "2547e3fca6af704077cc4c184ebbfac1",
        "42786a680df3d6a291ec89ea3ed6ab95",
    ],
    [
        "10bda01b983e5add019033a412ce99b7",
        "edba610c5a0488ddee08bf762f799671",
    ],
    [
        "f9b5eb8877cb6d1a9ca3e81a9ccfc786",
        "b02b223435501a5ad0a7eda5d90c1b81",
    ],
    [
        "b78ef12bb6728454d1b5b5efa8f95b0d",
        "4f3dfb154a8e7e1ed90a180fe2513520",
    ],
    [
        "526e0da57ff3c66bcc6120d647590326",
        "6e8b2e7cbc8dc9b3aa64ba7ee936eb43",
    ],
    [
        "0ff4f2d5e259adecde0aa811566ccab4",
        "d7a84990428e078731bc6113ed7335dc",
    ],
    [
        "4d4ef8b194dc443a48312af2e6af0b1f",
        "c32b918b8f09a5da47169ca6fef23873",
    ],
];
/// VBR V0–V4 (44.1 kHz stereo, near-mono), main `276aa43` (V4 = E-35 `0cf579c`).
const BASE_VBR: [&str; 5] = [
    "1b67473be964dc3862bd546ec5b1657d",
    "7e4321cf1fcd0ebf3fac8e3ca9b92257",
    "169a2f31aa03455a07fdb4e8d6ed9619",
    "7bc26eb7a946aef888b15ac3eb51ae0b",
    "c09ac9057140d568ef2a6e700288ddb1",
];
/// An explicit 32 kHz output from a 44.1 kHz 192 input (stereo, mono; castanets), main
/// `276aa43`.
#[cfg(feature = "resample")]
const BASE_RATE: [&str; 2] = [
    "42242cede297c45dff425f908e212540",
    "a8359086db8b53cd257bd2f05f4be55f",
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

fn try_enc(c: EncoderConfig, s: Sig) -> Result<Vec<u8>, EncodeError> {
    encode_to_vec(pre89(c), &pcm(&c, s))
}

fn enc(c: EncoderConfig, s: Sig) -> Vec<u8> {
    try_enc(c, s).unwrap()
}

fn md5_of(c: EncoderConfig, s: Sig) -> String {
    md5(&enc(c, s))
}

fn seg(fs: u32, ch: u8) -> EncoderConfig {
    EncoderConfig::cbr(fs, ch, 192)
}

/// The rows of [`DHGR_EXPLICIT`]: stereo with all five inputs, mono without the L = R one.
fn rows() -> Vec<(u32, u8, Sig)> {
    let mut v = Vec::new();
    for fs in [44_100u32, 48_000] {
        for ch in [2u8, 1] {
            for s in [WIDE, NEAR, LR, CLICKS, CAST] {
                if ch == 1 && s == LR {
                    continue;
                }
                v.push((fs, ch, s));
            }
        }
    }
    v
}

fn out_cfg((p, fs, ch, kbps): (Preset, u32, u8, u16)) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, kbps);
    c.preset = p;
    // E-73 (D-0396): fingerprints predate CBR 128's M/S correlation row; pin the off path
    // (`e73_cbr128_ms_corr` pins the new bytes).
    c.overrides.no_cbr_ms_corr = true;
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
fn rate_cfgs() -> [(EncoderConfig, Sig); 2] {
    [
        (
            seg(44_100, 2).with_output_rate(RateSelect::Fixed(32_000)),
            CAST,
        ),
        (
            seg(44_100, 1).with_output_rate(RateSelect::Fixed(32_000)),
            CAST,
        ),
    ]
}

/// T-123 `dhgr`'s four values given explicitly (`--gg-shift 4 --ath-shape hf-cap:10
/// --hf-cap-attack-guard n0 --short-reservoir-draw rule:6,4,0,1`; experiment values when
/// named).
#[cfg(feature = "experiments")]
fn dhgr(mut c: EncoderConfig) -> EncoderConfig {
    let o = &mut c.overrides;
    o.gg_shift = 4;
    o.ath_shape = sori_mp3_enc::lab::AthShape::HfCap(10);
    o.hf_cap_attack_guard = Some(0);
    o.short_reservoir_draw =
        sori_mp3_enc::lab::ShortReservoirDraw::Rule(sori_mp3_enc::lab::ShortDrawRule {
            rho: 6,
            cap: 4,
            stop: 0,
            repay: 1,
            keep: 0,
            target: true,
        });
    c
}

fn off(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.rate_table = RateTable::Off;
    c
}

/// Prints the tables (run on main before the change).
#[cfg(feature = "experiments")]
#[test]
#[ignore = "table dump"]
fn dump() {
    for (fs, ch, s) in rows() {
        println!("({fs}, {ch}, {s:?}, \"{}\"),", md5_of(dhgr(seg(fs, ch)), s));
    }
    println!("--");
    for (fs, ch, s) in rows() {
        println!("\"{}\",", md5_of(seg(fs, ch), s));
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

/// The new default bytes = main + the four T-123 `dhgr` values (both builds — g0 and the
/// C46 rule run without the feature too), and they differ from the former default.
#[test]
fn segment_default_is_main_plus_dhgr_bytes() {
    for ((fs, ch, s, want), old) in DHGR_EXPLICIT.iter().zip(FORMER) {
        assert_eq!(
            &md5_of(seg(*fs, *ch), *s),
            want,
            "{fs} Hz {ch} ch {s:?}: default ≠ main + dhgr"
        );
        assert_ne!(*want, old, "{fs} Hz {ch} ch {s:?}");
    }
    for (row, want) in rows().iter().zip(DHGR_EXPLICIT) {
        assert_eq!(*row, (want.0, want.1, want.2));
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

/// The same, live: the four values named explicitly on top of the default give the same bytes.
#[cfg(feature = "experiments")]
#[test]
fn segment_default_is_dhgr_live() {
    for (fs, ch, s, want) in DHGR_EXPLICIT {
        assert_eq!(md5_of(dhgr(seg(fs, ch)), s), want, "{fs} Hz {ch} ch {s:?}");
    }
}

/// Outside the segment the default bytes do not change: stereo 128·160·224·256·320, mono
/// 160·224, `Fast` 192 stereo·mono, 32 kHz inputs, an LSF input, an explicit 32 kHz output,
/// VBR V0–V4; ABR 192 encodes as before (the caller's CBR mode only).
#[test]
fn out_of_segment_defaults_unchanged() {
    for (k, [near, cast]) in OUT.iter().zip(BASE_OUT) {
        let c = out_cfg(*k);
        assert_eq!(md5_of(c, NEAR), near, "{k:?} near-mono");
        assert_eq!(md5_of(c, CAST), cast, "{k:?} castanets");
    }
    for (q, want) in BASE_VBR.iter().enumerate() {
        assert_eq!(&md5_of(vbr(q as u8), NEAR), want, "V{q}");
    }
    #[cfg(feature = "resample")]
    for ((c, s), want) in rate_cfgs().into_iter().zip(BASE_RATE) {
        assert_eq!(
            md5_of(c, s),
            want,
            "{} {} → 32 kHz",
            c.sample_rate,
            c.channels
        );
    }
    let mut c = seg(44_100, 2);
    c.mode = RateMode::Abr { kbps: 192 };
    assert!(try_enc(c, NEAR).is_ok(), "ABR");
}

/// `RateTable::Off` leaves the segment (none of the four).
#[test]
fn rate_table_off_leaves_the_segment() {
    for (fs, ch) in [(44_100u32, 2u8), (48_000, 1)] {
        assert_ne!(
            enc(off(seg(fs, ch)), CAST),
            enc(seg(fs, ch), CAST),
            "{fs} {ch}: Off ≠ Auto"
        );
    }
}

/// Explicit values win field by field (C39 1, hf-cap 3, the guard's other windows, r3 named
/// back, `Current` through `Off`); `Off` + the four = the default's bytes minus the table's
/// other values; the `FastV1` outer layer takes DH + g0 (not the `Draw`-only rule).
#[cfg(feature = "experiments")]
#[test]
fn explicit_values_and_outer_layers() {
    use sori_mp3_enc::lab::{AthShape, Outer, ShortDrawRule, ShortReservoirDraw};
    let r3 = ShortReservoirDraw::Rule(ShortDrawRule {
        rho: 4,
        cap: 4,
        stop: 0,
        repay: 1,
        keep: 0,
        target: true,
    });
    for ch in [2u8, 1] {
        let base = seg(44_100, ch);
        let mut a = base;
        a.overrides.gg_shift = 1;
        let mut want = dhgr(base);
        want.overrides.gg_shift = 1;
        assert_eq!(enc(a, WIDE), enc(want, WIDE), "{ch}: gg-shift 1");
        let mut a = base;
        a.overrides.ath_shape = AthShape::HfCap(3);
        let mut want = dhgr(base);
        want.overrides.ath_shape = AthShape::HfCap(3);
        assert_eq!(enc(a, NEAR), enc(want, NEAR), "{ch}: hf-cap 3");
        let mut a = base;
        a.overrides.hf_cap_attack_guard = Some(2);
        let mut want = dhgr(base);
        want.overrides.hf_cap_attack_guard = Some(2);
        assert_eq!(enc(a, CAST), enc(want, CAST), "{ch}: guard n2");
        assert_ne!(enc(a, CAST), enc(base, CAST), "{ch}: guard n2 live");
        let mut a = base;
        a.overrides.short_reservoir_draw = r3;
        let mut want = dhgr(base);
        want.overrides.short_reservoir_draw = r3;
        assert_eq!(enc(a, CAST), enc(want, CAST), "{ch}: r3 named");
        assert_ne!(enc(a, CAST), enc(base, CAST), "{ch}: r3 ≠ r6401");
        let mut v1 = base;
        v1.overrides.outer = Outer::FastV1;
        let mut want = dhgr(base);
        want.overrides.outer = Outer::FastV1;
        want.overrides.short_reservoir_draw = ShortReservoirDraw::Current;
        assert_eq!(enc(v1, CAST), enc(want, CAST), "{ch}: FastV1");
    }
    // `LeftRight` is in the segment (as at E-28).
    let mut lr = seg(48_000, 2);
    lr.stereo = sori_mp3_enc::lab::StereoMode::LeftRight;
    assert_eq!(enc(lr, WIDE), enc(dhgr(lr), WIDE), "LeftRight");
}

/// Without the feature the filled values run, and the same values named are still experiment
/// values (refused).
#[cfg(not(feature = "experiments"))]
#[test]
fn explicit_values_need_the_feature() {
    use sori_mp3_enc::lab::{ShortDrawRule, ShortReservoirDraw};
    let mut c = seg(44_100, 2);
    c.overrides.hf_cap_attack_guard = Some(0);
    assert!(matches!(try_enc(c, NEAR), Err(EncodeError::Unsupported(_))));
    let mut c = seg(44_100, 1);
    c.overrides.short_reservoir_draw = ShortReservoirDraw::Rule(ShortDrawRule {
        rho: 6,
        cap: 4,
        stop: 0,
        repay: 1,
        keep: 0,
        target: true,
    });
    assert!(matches!(try_enc(c, NEAR), Err(EncodeError::Unsupported(_))));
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
