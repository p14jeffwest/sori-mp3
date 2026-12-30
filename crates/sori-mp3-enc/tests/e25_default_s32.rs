//! Task E-25 (D-0229, D-0230): the 96 stereo default = T-82 ④ — B4 (`sf_smooth =
//! Scfsi{30}`, `sf_repr = Bits`, `ns_profile = Table(Full)`, ATH −6), a **32 kHz** stream
//! (MPEG-1, the built-in resampler) and the S2 values (`gain_ms_split = AudibleCapped`,
//! `ms_stereo = MsAlways`) on `Preset::Normal` ∧ CBR 96 ∧ two channels ∧ a 44.1/48 kHz input
//! ∧ `RateSelect::Auto` ∧ the gain search on the `Draw` outer layer — the range T-82
//! measured. Everything else keeps its bytes (mono 96, 32 kHz and LSF inputs at 96, the
//! other bitrates, `Fast`, the experiment paths, explicit output rates, ABR, VBR).
//!
//! The MD5 tables were taken on main `ff81889` (E-24 merged — the base of this task) with
//! `e21_signals.rs`/`e22_signals.rs` and the L = R input below: [`S32_EXPLICIT`] =
//! `EncoderConfig::cbr(fs, 2, 96)` with `RateSelect::Fixed(32_000)` and the six T-82 ④ values
//! set explicitly (`--features experiments`), [`BASE_SEG`], [`BASE_OUT`] and [`BASE_PATHS`]
//! = the same configurations unchanged.
//!
//! Without the `resample` feature `RateSelect::Auto` keeps the input rate and the segment is
//! never entered (`e18_default_rate.rs` `auto_table` checks that row); this file needs it.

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
    lab::{EncoderConfig, GainMsStats, InfoTagMode, Preset, RateMode, RateSelect, RateTable},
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

/// T-82 ④ given explicitly (`Fixed(32 000)` + B4 + ⑦) to stereo 96, main `ff81889`.
const S32_EXPLICIT: [(u32, Sig, &str); 10] = [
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

/// The default stereo 96 on the same inputs, main `ff81889`: E-25 changes every one.
const BASE_SEG: [(u32, Sig, &str); 10] = [
    (44_100, WIDE, "a4436333fe46b5512381bdee52a4d07b"),
    (44_100, NEAR, "3fae20376e26e3156eb6fb38fd7f80c1"),
    (44_100, LR, "0697d4d4832752b4a1b2a7d7546192e2"),
    (44_100, CLICKS, "3dee242a39abaf9990742d567a1d84c9"),
    (44_100, CAST, "8d6d7f7245f900c4b415338135e8fc3d"),
    (48_000, WIDE, "0fb3d84ff09dff188c6a1d58c2ff994a"),
    (48_000, NEAR, "52b88e251b265fdf0e96d85bb2077bd9"),
    (48_000, LR, "d2ffde843e4b441f1455e4095d3662c4"),
    (48_000, CLICKS, "00a3b0b165739d6d82f46cc8c0889ed3"),
    (48_000, CAST, "eded783771f86cf931810005949e30db"),
];

/// Outside the segment, main `ff81889`: (configuration, wide, near-mono, castanets).
#[derive(Debug, Clone, Copy)]
enum Out {
    /// `EncoderConfig::cbr(fs, ch, kbps)` with the preset.
    Cbr(Preset, u32, u8, u16),
    /// Stereo 64 from 44.1 kHz with the input rate kept (MPEG-1 64, the E-23 segment).
    Keep64,
    /// Stereo 96 from `fs` with an explicit output rate.
    Rate(u32, RateSelect),
}

const N: Preset = Preset::Normal;

/// Outside the segment: the default bytes of main `8c8cc43` (E-20 merged — its ⑧ moved the
/// stereo 64 LSF rows and 44.1 kHz 48 from the E-24 bytes first pinned here; D-0227).
const BASE_OUT: [(Out, &str, &str, &str); 20] = [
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
        Out::Keep64,
        "4065c838267208197063cfedce7650fa",
        "88ad962a88e391d1a13053873bf02b2e",
        "3d1642a5695b37b757db7afe9f1ecabf",
    ),
    (
        Out::Cbr(N, 44_100, 2, 48),
        "e036f7664cac9843fc0e1caa971794ec",
        "a0ddc1d488427b122cd52847441cc2ca",
        "5eff0cb32455ea3a9384099984ec4a6d",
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
        Out::Cbr(N, 44_100, 2, 192),
        "98dc09dd051e9d19ae636f2d88b820da",
        "f9b5eb8877cb6d1a9ca3e81a9ccfc786",
        "b02b223435501a5ad0a7eda5d90c1b81",
    ),
    // `Fast` at 96 is the former `Normal` 96 stream.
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
    // The same 32 kHz chosen explicitly: not the default rate decision T-82 measured.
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
        Out::Rate(44_100, RateSelect::Recommended),
        "a4436333fe46b5512381bdee52a4d07b",
        "3fae20376e26e3156eb6fb38fd7f80c1",
        "8d6d7f7245f900c4b415338135e8fc3d",
    ),
];

/// The experiment paths at stereo 96 from 44.1 kHz, main `ff81889`: `Hull` (its default
/// `Search` first step, and `Log`), the flat quantiser, `Hull` with the `Normal` outer layer.
#[cfg(feature = "experiments")]
const BASE_PATHS: [(&str, &str, &str, &str); 4] = [
    (
        "hull",
        "3ad394c766dee87769cc1683b47efa40",
        "5891974d9293b08d26d8c30c47113226",
        "2d48a4dc8f5d5e8ff62586dfd3ce5b16",
    ),
    (
        "hull-log",
        "7e3d0405e282079e4675a1f2f014990a",
        "5b0506cf65e172e9cdcafd6858b8848b",
        "7138a99ebd2ae8f9c57888cabef1f95e",
    ),
    (
        "flat",
        "90acdd1d19cdc7180b10dfe6bdfb0ccd",
        "0bfb8bf0f5430bdeb501555011913f4c",
        "8f9a64f03ce9e9b91f0d0f5ee726d8a9",
    ),
    (
        "hull-normal",
        "04fdf9331b8a19bf776cdfb5836bddd2",
        "312fd6b05e05b2c77176237421299167",
        "d62f2c442aacda107a913cca175bf286",
    ),
];

/// `Outer::FastV1` at stereo 96 from 44.1 kHz (near-mono), main `ff81889`.
#[cfg(feature = "experiments")]
const BASE_FASTV1: &str = "df34acd20dd138102c7629e1811fa810";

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
    // E-43 (D-0310): T-138 G1a is the 96 default since — `no_96_bundle` keeps the E-25/E-26
    // segment this file checks (`e43_default_g1a_96` pins the new bytes).
    c.overrides.no_96_bundle = true;
    c
}

fn off(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.rate_table = RateTable::Off;
    c
}

/// T-82 ④ given explicitly with the former default rules (`--resample 32000 --sf-smooth
/// scfsi:30 --sf-repr bits --ns-profile full --ath-offset -6 --gain-ms-split audible-capped
/// --ms always`).
#[cfg(feature = "experiments")]
fn t82_four(fs: u32) -> EncoderConfig {
    use sori_mp3_enc::lab::{GainMsSplit, MsStereo, NsProfile, NsScale, SfRepr, SfSmooth};
    let mut c = off(seg(fs)).with_output_rate(RateSelect::Fixed(32_000));
    let o = &mut c.overrides;
    o.sf_smooth = SfSmooth::Scfsi { margin_tenths: 30 };
    o.sf_repr = SfRepr::Bits;
    o.ns_profile = NsProfile::Table(NsScale::Full);
    o.ath_offset_db = -6;
    o.gain_ms_split = GainMsSplit::AudibleCapped;
    o.ms_stereo = MsStereo::MsAlways;
    c
}

/// T-82 ④ with E-26's T-88 Ⓑ² values given explicitly too (`--lowpass hz:15100
/// --short-reservoir-draw rule:4,4,0,1 --attack-pre-gate-hf 6k:15 --sbg-pre-boost -1`) —
/// the default of the segment since E-26.
#[cfg(feature = "experiments")]
fn t82_four_b2(fs: u32) -> EncoderConfig {
    use sori_mp3_enc::lab::{HfBand, PreGateHf, ShortDrawRule, ShortReservoirDraw};
    let mut c = t82_four(fs);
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
                c = off(c);
            }
            // E-43 (D-0310): 96 from 44.1/48 kHz takes T-138 G1a — `no_96_bundle` keeps the
            // former bytes (`e43_default_g1a_96` pins the new ones).
            if p == Preset::Normal && kbps == 96 && [44_100, 48_000].contains(&fs) {
                c.overrides.no_96_bundle = true;
            }
            c
        }
        Out::Keep64 => EncoderConfig::cbr(44_100, 2, 64).with_output_rate(RateSelect::Input),
        Out::Rate(fs, r) => seg(fs).with_output_rate(r),
    }
}

fn header_rate(mp3: &[u8]) -> u32 {
    FrameIter::new(mp3).nth(1).unwrap().header.sample_rate_hz()
}

fn run(c: EncoderConfig, s: Sig) -> (GainMsStats, u64) {
    let mut e = Encoder::new(pre89(c)).unwrap();
    e.push(&pcm(&c, s)).unwrap();
    e.flush().unwrap();
    let st = e.stats();
    (st.gain_ms, st.ms_frames)
}

/// ② The new default bytes = main + T-82 ④ given explicitly (`Fixed(32 000)` + B4 + ⑦), they
/// differ from the former default, and the stream is MPEG-1 32 kHz (both builds).
///
/// E-26 (D-0237) added T-88 Ⓑ² to this segment, so the default is no longer ④ alone: the
/// default bytes are pinned in `e26_default_c32.rs` (`B2_EXPLICIT`), here they only still
/// differ from the former default; ④ itself stays pinned by `segment_default_is_t82_four_live`.
#[test]
fn segment_default_is_t82_four_bytes() {
    for ((fs, s, want), (f2, s2, old)) in S32_EXPLICIT.iter().zip(&BASE_SEG) {
        assert_eq!((fs, s), (f2, s2));
        assert_eq!(seg(*fs).stream_sample_rate(), Ok(32_000), "{fs}");
        assert_eq!(
            Encoder::limits(&seg(*fs)).unwrap().stream_sample_rate,
            32_000,
            "{fs} limits"
        );
        let mp3 = enc(seg(*fs), *s).unwrap();
        assert_eq!(header_rate(&mp3), 32_000, "{fs} Hz {s:?} header");
        assert_ne!(&md5(&mp3), want, "{fs} Hz {s:?}: E-26 Ⓑ² on top of ④");
        assert_ne!(&md5(&mp3), old, "{fs} Hz {s:?}");
        assert_ne!(want, old, "{fs} Hz {s:?}");
    }
}

/// The same with the explicit configuration encoded live (the `experiments` build): the
/// segment's fill is exactly T-82 ④.
#[cfg(feature = "experiments")]
#[test]
fn segment_default_is_t82_four_live() {
    for (fs, s, want) in S32_EXPLICIT {
        assert_eq!(md5_of(t82_four(fs), s), want, "{fs} Hz {s:?}");
    }
}

/// D-0217 ② (가): `RateTable::Off` gives the former default back (input rate kept).
#[test]
fn rate_table_off_is_the_former_default() {
    for (fs, s, old) in BASE_SEG {
        assert_eq!(off(seg(fs)).stream_sample_rate(), Ok(fs));
        assert_eq!(md5_of(off(seg(fs)), s), old, "{fs} Hz {s:?}");
    }
}

/// ③ Outside the segment the default bytes do not change (table): mono 96, 32 kHz and LSF
/// inputs at 96, 64 (LSF half rate and MPEG-1), 48, 112, 128, 160, 192, `Fast` 96, explicit
/// output rates at 96; ABR and VBR (refused today) answer the same.
#[test]
fn out_of_segment_defaults_unchanged() {
    for (o, wide, near, cast) in BASE_OUT {
        let c = out_config(o);
        // E-33 (D-0277): stereo 128 at 44.1/48 kHz takes T-112 `128-d33pg` — its former
        // default (E-23's) is no longer reachable by any flag: the bytes move
        // (`e33_default_d33pg_128.rs` checks the new ones).
        if let Out::Cbr(N, 44_100 | 48_000, 2, 128) = o {
            assert_ne!(md5_of(c, WIDE), wide, "{o:?} wide: E-33");
            assert_ne!(md5_of(c, CAST), cast, "{o:?} castanets: E-33");
            continue;
        }
        assert_eq!(md5_of(c, WIDE), wide, "{o:?} wide");
        assert_eq!(md5_of(c, NEAR), near, "{o:?} near-mono");
        assert_eq!(md5_of(c, CAST), cast, "{o:?} castanets");
    }
    // E-11b (17 §10.2): ABR/VBR take the segment of their key — ABR 96 the 32 kHz
    // stream (codes since E-11c, with the 96 bundle), VBR V0 the 224 row (input rate).
    let mut c = seg(44_100);
    c.mode = RateMode::Abr { kbps: 96 };
    assert_eq!(c.stream_sample_rate(), Ok(32_000));
    assert!(enc(c, NEAR).is_ok());
    assert_ne!(enc(c, NEAR), enc(off(c), NEAR));
    // E-35 (C43): V4 runs the 128 bundle now — the DEFAULT-row VBR probe is V0 (224).
    let mut c = seg(44_100);
    c.mode = RateMode::Vbr { quality: 0 };
    assert_eq!(c.stream_sample_rate(), Ok(44_100));
    // VBR encodes since E-11a; V0's 224 row has no bundle (DEFAULT = the table off).
    assert!(enc(c, NEAR).is_ok());
    assert_eq!(enc(c, NEAR), enc(off(c), NEAR));
}

/// ③ The experiment paths keep their bytes and the input rate (no fill, no 32 kHz there):
/// `Hull` (+ `Log`), the flat quantiser, `Hull` + `Normal`, `FastV1`.
#[cfg(feature = "experiments")]
#[test]
fn experiment_paths_unchanged() {
    use sori_mp3_enc::lab::{HullGg1, Outer, QuantSearch, Quantiser};
    for (name, wide, near, cast) in BASE_PATHS {
        let mut c = seg(44_100);
        match name {
            "hull" => c.overrides.quant_search = QuantSearch::Hull,
            "hull-log" => {
                c.overrides.quant_search = QuantSearch::Hull;
                c.overrides.hull_gg1 = HullGg1::Log;
            }
            "flat" => c.overrides.quantiser = Quantiser::Flat,
            "hull-normal" => {
                c.overrides.quant_search = QuantSearch::Hull;
                c.overrides.outer = Outer::Normal;
            }
            _ => unreachable!(),
        }
        assert_eq!(c.stream_sample_rate(), Ok(44_100), "{name}");
        assert_eq!(md5_of(c, WIDE), wide, "{name} wide");
        assert_eq!(md5_of(c, NEAR), near, "{name} near-mono");
        assert_eq!(md5_of(c, CAST), cast, "{name} castanets");
    }
    let mut c = seg(44_100);
    c.overrides.outer = Outer::FastV1;
    assert_eq!(c.stream_sample_rate(), Ok(44_100));
    assert_eq!(md5_of(c, NEAR), BASE_FASTV1);
}

/// Explicit values keep precedence field by field (D-0217 ② (가)); the stream stays 32 kHz.
/// (E-26: the explicit side carries the Ⓑ² values the segment now fills.)
#[cfg(feature = "experiments")]
#[test]
fn explicit_values_take_precedence() {
    use sori_mp3_enc::lab::{GainMsSplit, MsStereo, SfRepr};
    let with = |f: &dyn Fn(&mut sori_mp3_enc::lab::Overrides)| {
        let mut c = seg(44_100);
        f(&mut c.overrides);
        c
    };
    let lr = with(&|o| o.ms_stereo = MsStereo::LrOnly);
    let mut lr_explicit = t82_four_b2(44_100);
    lr_explicit.overrides.ms_stereo = MsStereo::LrOnly;
    assert_eq!(enc(lr, NEAR), enc(lr_explicit, NEAR));
    assert_eq!(run(lr, NEAR).1, 0, "no M/S frame");
    let a = with(&|o| {
        o.gain_ms_split = GainMsSplit::Audible;
        o.ath_offset_db = -3;
        o.sf_repr = SfRepr::Bits;
    });
    let mut a_explicit = t82_four_b2(44_100);
    a_explicit.overrides.gain_ms_split = GainMsSplit::Audible;
    a_explicit.overrides.ath_offset_db = -3;
    assert_eq!(enc(a, NEAR), enc(a_explicit, NEAR));
    assert_ne!(enc(a, NEAR), enc(seg(44_100), NEAR));
    assert_eq!(run(a, NEAR).0.capped, 0);
}

/// An explicit ④ value is still an experiment value without the feature (D-0138 ①).
#[cfg(not(feature = "experiments"))]
#[test]
fn explicit_values_need_experiments() {
    use sori_mp3_enc::lab::{Feature, GainMsSplit, MsStereo, SfRepr};
    let exp = Some(EncodeError::Unsupported(Feature::Experiments));
    let with = |f: &dyn Fn(&mut sori_mp3_enc::lab::Overrides)| {
        let mut c = seg(48_000);
        f(&mut c.overrides);
        Encoder::new(pre89(c)).err()
    };
    assert_eq!(with(&|o| o.gain_ms_split = GainMsSplit::AudibleCapped), exp);
    assert_eq!(with(&|o| o.ms_stereo = MsStereo::MsAlways), exp);
    assert_eq!(with(&|o| o.sf_repr = SfRepr::Bits), exp);
}

/// The side metric `EncoderStats::gain_ms` in both builds: granules counted, every frame M/S
/// (`MsAlways`), some capped on the wide input; nothing with `Off`.
#[test]
fn gain_ms_side_metric() {
    for fs in [44_100, 48_000] {
        let (on, frames) = run(seg(fs), WIDE);
        assert!(on.granules > 0 && on.capped <= on.granules, "{fs}: {on:?}");
        assert_eq!(
            on.granules,
            2 * frames,
            "{fs}: two granules per MPEG-1 frame"
        );
        assert_eq!(run(off(seg(fs)), WIDE).0, GainMsStats::default(), "{fs}");
    }
}

/// Gapless on the new default (E-18 form): our decoder's trimmed length is
/// `⌈N·32000/fs⌉`, LAME tag delay + `N_out` + padding = the frame count × 1152, and
/// `Exact { total_samples: N }` gives the same audio and the same delay/padding.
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
        let mut e = c;
        e.info_tag = InfoTagMode::Exact { total_samples: n };
        let s = encode_to_vec(pre89(e), &x).unwrap();
        let tl = FrameIter::new(&s).next().unwrap().bytes.len();
        assert_eq!(s[tl..], mp3[tl..], "{fs}: Exact audio");
        let te = InfoTag::parse(&s[..tl]).unwrap().lame.unwrap();
        assert_eq!(
            (te.enc_delay, te.enc_padding),
            (lame.enc_delay, lame.enc_padding),
            "{fs}"
        );
    }
}

/// Determinism (D-0012): two runs and push chunks of 1, 577 and 8195 samples give the same
/// bytes (44.1 and 48 kHz → 32 kHz, castanets; the resampler is inside the stream).
#[test]
fn deterministic_across_push_chunks() {
    for fs in [44_100, 48_000] {
        let mut c = seg(fs);
        c.info_tag = InfoTagMode::None;
        let x = pcm(&c, CAST);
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
            assert_eq!(out, whole, "{fs}: push chunk {chunk}");
        }
    }
}
