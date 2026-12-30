//! Task E-26 (D-0237): the 96 stereo default += T-88 Ⓑ² — C32's 15.1 kHz band
//! (`lowpass_hz = 15 100`), S-45 r3 (`short_reservoir_draw = Rule{4,4,0,1}`), C29
//! (`attack_pre_gate_hf = 6k:15`) and C30 ②b (`sbg_pre_boost = −1`) on the E-25 segment:
//! `Preset::Normal` ∧ CBR 96 ∧ two channels ∧ a 44.1/48 kHz input ∧ `RateSelect::Auto`
//! (the 32 kHz stream) ∧ the gain search on the `Draw` outer layer. Everything else keeps its
//! bytes (mono 96, 32 kHz and LSF inputs at 96, explicit output rates, the other bitrates,
//! `Fast`, the experiment paths, ABR, VBR).
//!
//! The MD5 tables were taken on main `aa05bc0` (E-25 merged — the base of this task) with
//! `e21_signals.rs`/`e22_signals.rs` and the L = R input below (`--features experiments`):
//! [`B2_EXPLICIT`] = `EncoderConfig::cbr(fs, 2, 96)` with the four Ⓑ² values set
//! explicitly (= T-88 `B2` flags on top of the default), [`BASE_SEG`] = the same
//! configuration unchanged (the E-25 default), [`BASE_OUT`] and [`BASE_PATHS`] = the listed
//! configurations unchanged.

#![cfg(feature = "resample")]
#![allow(clippy::cast_possible_truncation, clippy::many_single_char_names)]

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
    lab::{EncoderConfig, InfoTagMode, Preset, RateMode, RateSelect, RateTable},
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

/// T-88 Ⓑ² given explicitly on top of the default stereo 96, main `aa05bc0`.
const B2_EXPLICIT: [(u32, Sig, &str); 10] = [
    (44_100, WIDE, "9efceabf3edef1fb40be9fa785229954"),
    (44_100, NEAR, "f8f2380ae0bdf7e07d136b6dc1daae94"),
    (44_100, LR, "164fee392fb472dc2575716f9f50dbea"),
    (44_100, CLICKS, "a8045fbf5ff0891e06a6e7a441932124"),
    (44_100, CAST, "b9de301fe3c124d535b18794ae803417"),
    (48_000, WIDE, "c244be7b0c8fd9a5a4e0d6a58b462f22"),
    (48_000, NEAR, "7098630a26a4dab12430e4926de4d5b1"),
    (48_000, LR, "3ec010ff5fea12d47dbf36238253163c"),
    (48_000, CLICKS, "0f7e096c04e84605928a2372e0a0ce41"),
    (48_000, CAST, "cbc9589334a25bd4e259bc65e9109251"),
];

/// The default stereo 96 on the same inputs, main `aa05bc0` (= E-25 `S32_EXPLICIT`): E-26
/// changes every one.
const BASE_SEG: [(u32, Sig, &str); 10] = [
    (44_100, WIDE, "ab5e37bd3d0cb1c296061b1e380d87e9"),
    (44_100, NEAR, "422db627fe12d39606ef848b6365515f"),
    (44_100, LR, "3f51cec9fe9af511a1d1c9136d99d6c9"),
    (44_100, CLICKS, "9dc9c6d5e670df9c44e33b633d31edab"),
    (44_100, CAST, "864a928e373db4691599b1f98b83e11e"),
    (48_000, WIDE, "f67e7b739adf7d5d12d5f7b44a599eb8"),
    (48_000, NEAR, "b40dd46eac04af682a9a8737eee94fb7"),
    (48_000, LR, "d9f0c06fde293a40d4ee5f0dad12e3eb"),
    (48_000, CLICKS, "02f7d7a184f0177603ff69bafd150302"),
    (48_000, CAST, "2ceb3cf6fdd74b0177f734c3ab70530b"),
];

/// A configuration outside the segment.
#[derive(Debug, Clone, Copy)]
enum Out {
    /// `EncoderConfig::cbr(fs, ch, kbps)` with the preset.
    Cbr(Preset, u32, u8, u16),
    /// Stereo 96 from `fs` with an explicit output rate.
    Rate(u32, RateSelect),
}

const N: Preset = Preset::Normal;

/// Outside the segment: (configuration, wide, near-mono, castanets), main `aa05bc0`.
const BASE_OUT: [(Out, &str, &str, &str); 19] = [
    (
        Out::Cbr(N, 44_100, 1, 96),
        "da2ead9e230943a19a00472662244406",
        "421ad69ac0a23936add2d5ef88d299d5",
        "36810ad086b7e2ee37be59628ff3011d",
    ),
    (
        Out::Cbr(N, 48_000, 1, 96),
        "ecece4b084b58dbf304a28959bf33bae",
        "29ab6671dbe0afdcbd3eb58d438cc0c5",
        "7500231af6e38101975886974c569168",
    ),
    (
        Out::Cbr(N, 32_000, 2, 96),
        "e2750151fee659aefd3abc2ce111c442",
        "3e1bbbea4ead91640ed77cd5ed847e72",
        "bdf1fd43bfd631d75a9153edc2e93ba4",
    ),
    (
        Out::Cbr(N, 22_050, 2, 96),
        "da53a73e88cabb3891f279093fd6bf99",
        "21d2b311b0f4ccbd7993b750478f47b8",
        "1936575afbf645f533bed22dbe3fa6f3",
    ),
    (
        Out::Cbr(N, 24_000, 2, 96),
        "aef005561b43f09e96cdb6b7bc836e3f",
        "8972dc45be6d8a19f308772630aae050",
        "2fa800ff76c3f0512b5e9354aa26b198",
    ),
    (
        Out::Cbr(N, 44_100, 2, 48),
        "e036f7664cac9843fc0e1caa971794ec",
        "a0ddc1d488427b122cd52847441cc2ca",
        "5eff0cb32455ea3a9384099984ec4a6d",
    ),
    (
        Out::Cbr(N, 44_100, 2, 64),
        "4bc601cd5c72424a813866823e345d10",
        "055f24802371a1a0ded0fc3596b52080",
        "a149af95c2cab8f6f7cf683222ea913d",
    ),
    (
        Out::Cbr(N, 48_000, 2, 64),
        "679213f2a72850ee8858fbb3c6ea4322",
        "0b93cdc78e63751a8a9f33a636859223",
        "18f786321bacc44f27f6451ad70874af",
    ),
    (
        Out::Cbr(N, 44_100, 2, 112),
        "2a17a18b810d96fb44e9d1c3629f64a6",
        "472dad50e12a1ec2cece15d6dfb8bf61",
        "ce5ce84bbb4402027f1f9d943d1837fb",
    ),
    (
        Out::Cbr(N, 44_100, 2, 128),
        "294bf28eebc6edc4f1afd46bcee4c6f8",
        "da8ef1b893d24c1383b710d1ae839dc0",
        "6f5e88d4a11311ee868f63e336bfcec1",
    ),
    (
        Out::Cbr(N, 48_000, 2, 128),
        "e68a5dd3cea20e042fdc0a55296339f7",
        "a3fe18f9e0082184906a5d6f9dd2dd3d",
        "6eb87bbd9c67151ba680707a401db34e",
    ),
    (
        Out::Cbr(N, 44_100, 2, 160),
        "d108c861d9cdfc87dcb1181f506a7da4",
        "0e1590f9594d8b5690ae5f62ad1d744c",
        "626667c022ac2875df72b6b2398cf4cf",
    ),
    (
        Out::Cbr(N, 48_000, 2, 192),
        "cddaacb763c58e53141333d16923cf84",
        "86599064f810f94242a05b9111ec6f2d",
        "e463e2fac0b2dad0368295676c61abba",
    ),
    (
        Out::Cbr(Preset::Fast, 44_100, 2, 96),
        "a4436333fe46b5512381bdee52a4d07b",
        "3fae20376e26e3156eb6fb38fd7f80c1",
        "8d6d7f7245f900c4b415338135e8fc3d",
    ),
    (
        Out::Cbr(Preset::Fast, 48_000, 2, 96),
        "0fb3d84ff09dff188c6a1d58c2ff994a",
        "52b88e251b265fdf0e96d85bb2077bd9",
        "eded783771f86cf931810005949e30db",
    ),
    // The same 32 kHz chosen explicitly: not the default rate decision T-88 measured.
    (
        Out::Rate(44_100, RateSelect::Fixed(32_000)),
        "24087202be871b0beac2304688c1315a",
        "d0a747c61e81cc51c0ea9729dc13e3dc",
        "e32d2ebf345c673cc4d89321d5c7d2bc",
    ),
    (
        Out::Rate(48_000, RateSelect::Fixed(32_000)),
        "d7d32a55a0bfd97b54f053f3ab9c0fe2",
        "1663b43035498fd49c41a8238678419b",
        "4804d53301d751c3cdc96e082d1b2284",
    ),
    (
        Out::Rate(44_100, RateSelect::Input),
        "a4436333fe46b5512381bdee52a4d07b",
        "3fae20376e26e3156eb6fb38fd7f80c1",
        "8d6d7f7245f900c4b415338135e8fc3d",
    ),
    (
        Out::Rate(48_000, RateSelect::Recommended),
        "0fb3d84ff09dff188c6a1d58c2ff994a",
        "52b88e251b265fdf0e96d85bb2077bd9",
        "eded783771f86cf931810005949e30db",
    ),
];

/// The experiment paths at stereo 96 from 48 kHz, main `aa05bc0`: `Hull` (its default
/// `Search` first step, and `Log`), the flat quantiser, `Hull` + `Normal`, `FastV1`.
#[cfg(feature = "experiments")]
const BASE_PATHS: [(&str, &str, &str, &str); 5] = [
    (
        "hull",
        "d06806cc3eccf29778a99a7283fa1c49",
        "7c83d4c9047e0bfb8f6a1006ae7583c7",
        "22bf5b52c6d5676c6675c9f6598c71a7",
    ),
    (
        "hull-log",
        "1c436f934c0b0da416a860b7a3339ea0",
        "63010b484413852f35e3d69966262278",
        "f49ab45c7424ac0669a40c2859bdef09",
    ),
    (
        "flat",
        "068dc88f86d7bc76523ab347debb1916",
        "e150c98b31f27ade24bd480243fd52ca",
        "09cb6304e334ffa20d07da93f50e9547",
    ),
    (
        "hull-normal",
        "ba2caa91d2454dbcc2634dc7bc1615e5",
        "c9b5f7401fbf0a2db940e088dda2d82f",
        "218f5917281943474624133ee3dab9fb",
    ),
    (
        "fastv1",
        "d5b51f3e236a5e7eb4ce31537b24b65d",
        "dbd19990bec5d2bcea4c30348675c76f",
        "70ba51d7ca83b6b136c201ee1f706060",
    ),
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

/// The segment: stereo 96 with the default output rate.
fn seg(fs: u32) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, 2, 96);
    // E-43 (D-0310): T-138 G1a is the 96 default since — `no_96_bundle` keeps the E-26
    // bytes this file pins (`e43_default_g1a_96` pins the new ones).
    c.overrides.no_96_bundle = true;
    c
}

/// T-88 Ⓑ² given explicitly (`--lowpass hz:15100 --short-reservoir-draw rule:4,4,0,1
/// --attack-pre-gate-hf 6k:15 --sbg-pre-boost -1`) on top of the default.
#[cfg(feature = "experiments")]
fn t88_b2(fs: u32) -> EncoderConfig {
    use sori_mp3_enc::lab::{HfBand, PreGateHf, ShortDrawRule, ShortReservoirDraw};
    let mut c = seg(fs);
    c.lowpass_hz = Some(15_100);
    let o = &mut c.overrides;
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
    o.sbg_pre_boost = -1;
    c
}

fn out_config(o: Out) -> EncoderConfig {
    match o {
        Out::Cbr(p, fs, ch, kbps) => {
            let mut c = EncoderConfig::cbr(fs, ch, kbps);
            c.preset = p;
            // E-49 (D-0326·D-0331): mono 64·80·96·112 take their key's stereo bundle — the
            // switch keeps the former bytes (`e49_mono_bundle_key` pins the new ones).
            c.overrides.no_mono_bundle_key = true;
            // E-28 (D-0243): stereo 160·192 at 44.1/48 kHz take the 128 row (T-91 Ⓒ) — their
            // former bytes are `RateTable::Off`'s.
            if p == Preset::Normal
                && ch == 2
                && matches!(kbps, 160 | 192)
                && [44_100, 48_000].contains(&fs)
            {
                c.overrides.rate_table = RateTable::Off;
            }
            // E-43 (D-0310): 96 from 44.1/48 kHz takes T-138 G1a — `no_96_bundle` keeps the
            // former bytes (`e43_default_g1a_96` pins the new ones).
            if p == Preset::Normal && kbps == 96 && [44_100, 48_000].contains(&fs) {
                c.overrides.no_96_bundle = true;
            }
            c
        }
        Out::Rate(fs, r) => seg(fs).with_output_rate(r),
    }
}

fn header_rate(mp3: &[u8]) -> u32 {
    FrameIter::new(mp3).nth(1).unwrap().header.sample_rate_hz()
}

fn tag_lowpass(mp3: &[u8]) -> u8 {
    let tag = InfoTag::parse(FrameIter::new(mp3).next().unwrap().bytes).unwrap();
    tag.lame.unwrap().lowpass
}

/// The new default bytes = main + T-88 Ⓑ² given explicitly, they differ from the E-25
/// default, the stream is MPEG-1 32 kHz and the LAME tag gives the 15.1 kHz cut (153 = the
/// cut after design 14 §2.1's rounding at 32 kHz, in 100 Hz) (both builds).
#[test]
fn segment_default_is_t88_b2_bytes() {
    for ((fs, s, want), (f2, s2, old)) in B2_EXPLICIT.iter().zip(&BASE_SEG) {
        assert_eq!((fs, s), (f2, s2));
        assert_eq!(seg(*fs).stream_sample_rate(), Ok(32_000), "{fs}");
        let mp3 = enc(seg(*fs), *s).unwrap();
        assert_eq!(header_rate(&mp3), 32_000, "{fs} Hz {s:?} header");
        assert_eq!(tag_lowpass(&mp3), 153, "{fs} Hz {s:?} tag lowpass");
        assert_eq!(&md5(&mp3), want, "{fs} Hz {s:?}: default ≠ main + Ⓑ²");
        assert_ne!(want, old, "{fs} Hz {s:?}");
    }
}

/// The same with the explicit configuration encoded live (the `experiments` build).
#[cfg(feature = "experiments")]
#[test]
fn segment_default_is_t88_b2_live() {
    for (fs, s, want) in B2_EXPLICIT {
        assert_eq!(md5_of(t88_b2(fs), s), want, "{fs} Hz {s:?}");
    }
}

/// Outside the segment the default bytes do not change: mono 96 (the T-88 flags reached it,
/// the default does not), 32 kHz and LSF inputs at 96, explicit output rates at 96, 48, 64,
/// 112, 128, 160, 192, `Fast` 96; ABR and VBR answer the same as with `RateTable::Off`.
#[test]
fn out_of_segment_defaults_unchanged() {
    for (o, wide, near, cast) in BASE_OUT {
        let c = out_config(o);
        // E-33 (D-0277): stereo 128 at 44.1/48 kHz takes T-112 `128-d33pg` — its former
        // default (E-23's) is no longer reachable by any flag: the bytes move
        // (`e33_default_d33pg_128.rs` checks the new ones).
        if let Out::Cbr(Preset::Normal, 44_100 | 48_000, 2, 128) = o {
            assert_ne!(md5_of(c, WIDE), wide, "{o:?} wide: E-33");
            assert_ne!(md5_of(c, CAST), cast, "{o:?} castanets: E-33");
            continue;
        }
        assert_eq!(md5_of(c, WIDE), wide, "{o:?} wide");
        assert_eq!(md5_of(c, NEAR), near, "{o:?} near-mono");
        assert_eq!(md5_of(c, CAST), cast, "{o:?} castanets");
    }
    // E-35 (C43): V4 runs the 128 bundle now — the DEFAULT-row VBR probe is V0 (224).
    for mode in [RateMode::Abr { kbps: 96 }, RateMode::Vbr { quality: 0 }] {
        let mut c = seg(44_100);
        c.mode = mode;
        let mut off = c;
        off.overrides.rate_table = RateTable::Off;
        // VBR encodes since E-11a; E-11b keys it on `SEG_V` — V0's 224 row has no bundle
        // (the same as the table off). E-11c: ABR codes, on its segment's bundle (17 §10.1).
        assert!(enc(c, NEAR).is_ok(), "{mode:?}");
        if matches!(mode, RateMode::Vbr { .. }) {
            assert_eq!(enc(c, NEAR), enc(off, NEAR), "{mode:?}");
        } else {
            assert_ne!(enc(c, NEAR), enc(off, NEAR), "{mode:?}");
        }
    }
}

/// The experiment paths keep their bytes (no fill there).
#[cfg(feature = "experiments")]
#[test]
fn experiment_paths_unchanged() {
    use sori_mp3_enc::lab::{HullGg1, Outer, QuantSearch, Quantiser};
    for (name, wide, near, cast) in BASE_PATHS {
        let mut c = seg(48_000);
        let o = &mut c.overrides;
        match name {
            "hull" => o.quant_search = QuantSearch::Hull,
            "hull-log" => {
                o.quant_search = QuantSearch::Hull;
                o.hull_gg1 = HullGg1::Log;
            }
            "flat" => o.quantiser = Quantiser::Flat,
            "hull-normal" => {
                o.quant_search = QuantSearch::Hull;
                o.outer = Outer::Normal;
            }
            "fastv1" => o.outer = Outer::FastV1,
            _ => unreachable!(),
        }
        assert_eq!(md5_of(c, WIDE), wide, "{name} wide");
        assert_eq!(md5_of(c, NEAR), near, "{name} near-mono");
        assert_eq!(md5_of(c, CAST), cast, "{name} castanets");
    }
}

/// Explicit values keep precedence: an explicit cut (or none) and an explicit ②b step.
#[cfg(feature = "experiments")]
#[test]
fn explicit_values_take_precedence() {
    let mut cut = seg(48_000);
    cut.lowpass_hz = Some(13_000);
    let mut cut_b2 = t88_b2(48_000);
    cut_b2.lowpass_hz = Some(13_000);
    let a = enc(cut, CAST).unwrap();
    assert_eq!(a, enc(cut_b2, CAST).unwrap());
    assert_eq!(tag_lowpass(&a), 124, "13 kHz rounded to its sfb boundary");
    let mut none = seg(48_000);
    none.overrides.no_lowpass = true;
    assert_eq!(tag_lowpass(&enc(none, CAST).unwrap()), 0);
    let mut up = seg(48_000);
    up.overrides.sbg_pre_boost = 1;
    let mut up_b2 = t88_b2(48_000);
    up_b2.overrides.sbg_pre_boost = 1;
    assert_eq!(enc(up, CAST), enc(up_b2, CAST));
    assert_ne!(enc(up, CAST), enc(seg(48_000), CAST));
}

/// An explicit Ⓑ² override value is still an experiment value without the feature
/// (D-0138 ①); an explicit cut is a plain setting.
#[cfg(not(feature = "experiments"))]
#[test]
fn explicit_values_need_experiments() {
    use sori_mp3_enc::lab::Feature;
    let mut c = seg(48_000);
    c.overrides.sbg_pre_boost = -1;
    assert_eq!(
        Encoder::new(pre89(c)).err(),
        Some(EncodeError::Unsupported(Feature::Experiments))
    );
    let mut c = seg(48_000);
    c.lowpass_hz = Some(15_100);
    assert_eq!(md5_of(c, CAST), B2_EXPLICIT[9].2);
}

/// Gapless on the new default: our decoder's trimmed length is `⌈N·32000/fs⌉` and LAME tag
/// delay + `N_out` + padding = the frame count × 1152.
#[test]
fn gapless_length_on_32k() {
    for fs in [44_100u32, 48_000] {
        let c = seg(fs);
        let x = pcm(&c, CAST);
        let n = (x.len() / 2) as u64;
        let want = (n * 32_000).div_ceil(u64::from(fs));
        let mp3 = encode_to_vec(pre89(c), &x).unwrap();
        let d = decode_all(
            &mp3,
            DecoderOptions {
                trim: Trim::Gapless,
                output_channels: None,
            },
        );
        assert_eq!(d.pcm.len() as u64, want * 2, "{fs}: gapless length");
        let tag = InfoTag::parse(FrameIter::new(&mp3).next().unwrap().bytes).unwrap();
        let lame = tag.lame.unwrap();
        assert_eq!(
            u64::from(lame.enc_delay) + want + u64::from(lame.enc_padding),
            u64::from(tag.frames.unwrap()) * 1152,
            "{fs}: delay + N_out + padding"
        );
    }
}

/// Determinism (D-0012): two runs and push chunks of 1, 577 and 8195 samples give the same
/// bytes (castanets and clicks — the SHORT paths ②b and r3 act on).
#[test]
fn deterministic_across_push_chunks() {
    for fs in [44_100, 48_000] {
        for s in [CAST, CLICKS] {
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
                assert_eq!(out, whole, "{fs} {s:?}: push chunk {chunk}");
            }
        }
    }
}
