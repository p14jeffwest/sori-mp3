//! Task E-21 (D-0211 ②, D-0212 ⑤): the default of the measured 128 segment is the T-75 B4
//! bundle — `sf_smooth = Scfsi { 30 }`, `sf_repr = Bits`, `ns_profile = Table(Full)`,
//! `ath_offset_db = −6` — at `Preset::Normal`, CBR 128, a 44.1/48 kHz stream rate and two
//! channels ([`RateTable::Auto`]); everything else keeps the former default.
//!
//! The MD5 tables were taken on main `fb2bf36` (the base of E-21) with `e21_signals.rs` and
//! the old API: [`B4_EXPLICIT`] = `EncoderConfig::cbr` with the four T-75 `b4` flags set
//! explicitly (`--features experiments`), [`MAIN_DEFAULT_128`] and [`MAIN_DEFAULT_OUT`] =
//! `EncoderConfig::cbr` unchanged. Stereo 64 at 44.1/48 kHz is checked as `Auto` = `Off`
//! only: its default stream rate is E-18's (D-0204), not this task's.

#![allow(clippy::cast_possible_truncation)]

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;
#[path = "e21_signals.rs"]
mod sig;

use e09a::md5;
use sig::{signal, Kind};
use sori_mp3_enc::{
    lab::{
        EncoderConfig, NsProfile, NsScale, Overrides, Preset, RateMode, RateTable, SfRepr,
        SfSmooth, StereoMode,
    },
    EncodeError,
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

/// T-75 B4 flags given explicitly to the former default, main `fb2bf36`.
const B4_EXPLICIT: [(u32, Kind, &str); 6] = [
    (44_100, Kind::Wide, "2450ed9119b5526231e7ca8cf83bfa85"),
    (44_100, Kind::NearMono, "e7df9c0dd04460aedd73f24981deed2c"),
    (44_100, Kind::Clicks, "4ad5343b7269fdfc7a48efacd291efd6"),
    (48_000, Kind::Wide, "9e8ba5b0734266901ad372b049f059f2"),
    (48_000, Kind::NearMono, "a02df8aa8aff387eeff7be961ca6baba"),
    (48_000, Kind::Clicks, "955d579329b85ae873f5ee9723d9d6bd"),
];

/// The same with `stereo = LeftRight` (44.1 kHz, wide) — still the segment.
const B4_EXPLICIT_LR: &str = "5ca2b73bd1f3a9e56127d7a266cc7b5a";

/// The former default at 128 stereo, main `fb2bf36` (= [`RateTable::Off`] now).
const MAIN_DEFAULT_128: [(u32, Kind, &str); 6] = [
    (44_100, Kind::Wide, "95e476dea0f06ecb0bbf89fca1de1ad9"),
    (44_100, Kind::NearMono, "7cbd7eeaede16694f64a51725c095bd0"),
    (44_100, Kind::Clicks, "e44bfcccdebd8d3d7ea61ae2ada6a0ea"),
    (48_000, Kind::Wide, "9d687a8df9876376fb88c4d28ac19ed5"),
    (48_000, Kind::NearMono, "036be90ff540c29f028a7b458296d8be"),
    (48_000, Kind::Clicks, "de01288ba66535373b9d214f20bf328e"),
];

/// Defaults outside the segment (wide signal), main `fb2bf36`: unchanged by E-21.
const MAIN_DEFAULT_OUT: [(Preset, u32, u8, u16, &str); 11] = [
    (
        Preset::Normal,
        44_100,
        1,
        128,
        "7af740707c6eb8e7d03592eae477ccd3",
    ),
    (
        Preset::Normal,
        48_000,
        1,
        128,
        "1b98f423e6f42f38b64f2cc14f8d1a0a",
    ),
    (
        Preset::Normal,
        44_100,
        2,
        112,
        "2a17a18b810d96fb44e9d1c3629f64a6",
    ),
    (
        Preset::Normal,
        48_000,
        2,
        112,
        "c8c1bfd4af83fc5f4ebd962940bd958b",
    ),
    (
        Preset::Normal,
        44_100,
        2,
        160,
        "d108c861d9cdfc87dcb1181f506a7da4",
    ),
    (
        Preset::Normal,
        44_100,
        2,
        192,
        "98dc09dd051e9d19ae636f2d88b820da",
    ),
    (
        Preset::Normal,
        44_100,
        2,
        96,
        "a4436333fe46b5512381bdee52a4d07b",
    ),
    (
        Preset::Normal,
        32_000,
        2,
        128,
        "6a79a7ecb1053a47eef4f823ff8e8dc4",
    ),
    (
        Preset::Normal,
        22_050,
        2,
        64,
        "4214924b7c597d6943b91544276a672b",
    ),
    (
        Preset::Normal,
        24_000,
        1,
        64,
        "ddd37cf72e0d3e15b90c7b71b5c99890",
    ),
    (
        Preset::Fast,
        44_100,
        2,
        128,
        "95e476dea0f06ecb0bbf89fca1de1ad9",
    ),
];

/// Precedence, main `fb2bf36`: B4 with `ath_offset_db = −3`, and B4 with `ns_profile =
/// Table(Half)` (44.1 kHz, wide).
#[cfg_attr(not(feature = "experiments"), allow(dead_code))] // E-23: `b4_pinned` only
const B4_ATH_M3: &str = "5ace44603b2fd16b9d5d49519d222557";
const B4_NS_HALF: &str = "68b2cc61bf260600825d7c81549088c5";

fn pcm(c: &EncoderConfig, k: Kind) -> Vec<f32> {
    signal(k, c.sample_rate, usize::from(c.channels), 1.0)
}

fn enc(c: EncoderConfig, k: Kind) -> Result<Vec<u8>, EncodeError> {
    encode_to_vec(pre89(c), &pcm(&c, k))
}

fn md5_of(c: EncoderConfig, k: Kind) -> String {
    md5(&enc(c, k).unwrap())
}

fn off(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.rate_table = RateTable::Off;
    c
}

#[test]
fn default_overrides_hold_the_former_values_and_auto() {
    let d = Overrides::DEFAULT;
    assert_eq!(d.rate_table, RateTable::Auto);
    assert_eq!(RateTable::default(), RateTable::Auto);
    assert_eq!(
        (d.sf_smooth, d.sf_repr, d.ns_profile, d.ath_offset_db),
        (SfSmooth::Off, SfRepr::Rule, NsProfile::Off, 0),
        "the four fields keep their former DEFAULT values (filled in by the rate table)"
    );
    assert_eq!(EncoderConfig::cbr(44_100, 2, 128).overrides, d);
}

/// ② The new default bytes = the T-75 B4 branch flags on the former default. Since E-22 the
/// segment also takes C27 r3 + C29: the wide and near-mono inputs have no SHORT granule and
/// no high-band attack, so their bytes stay B4's; the clicks rows are E-22's
/// (`e22_default_r3_c29.rs`, = these B4 bytes + the T-77 ② flags).
#[test]
fn segment_default_is_t75_b4_bytes() {
    // E-23 (D-0221 ④) adds the S2 values on top of B4 at 128, which no explicit value can
    // take back inside the segment: the E-21 bytes are `Off` + B4 explicit (`experiments`).
    // E-23's own test chains the new default to these.
    #[cfg(feature = "experiments")]
    for (fs, k, want) in B4_EXPLICIT {
        if k == Kind::Clicks {
            continue;
        }
        let got = md5_of(b4_pinned(fs), k);
        assert_eq!(got, want, "{fs} Hz {k:?}: Off + B4 ≠ T-75 B4 flags");
    }
    // E-33 (D-0277): `LeftRight` is in T-112 `128-d33pg`'s segment too, so its E-21 bytes
    // move (`e33_default_d33pg_128.rs` pins the new ones).
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    c.stereo = StereoMode::LeftRight;
    assert_ne!(
        md5_of(c, Kind::Wide),
        B4_EXPLICIT_LR,
        "LeftRight is in the E-33 segment"
    );
}

/// The E-21 default before E-23 (D-0221 ④): `Off` + the four B4 values explicit — the bytes
/// of [`B4_EXPLICIT`] on the inputs without SHORT granules (wide, near-mono; E-22's r3 and
/// C29 do nothing there). Experiment values, so `experiments` only.
#[cfg(feature = "experiments")]
fn b4_pinned(fs: u32) -> EncoderConfig {
    let mut c = off(EncoderConfig::cbr(fs, 2, 128));
    c.overrides.sf_smooth = SfSmooth::Scfsi { margin_tenths: 30 };
    c.overrides.sf_repr = SfRepr::Bits;
    c.overrides.ns_profile = NsProfile::Table(NsScale::Full);
    c.overrides.ath_offset_db = -6;
    c
}

/// `RateTable::Off` is the former default (the route to the old values inside the segment).
#[test]
fn rate_table_off_is_former_default() {
    for (fs, k, want) in MAIN_DEFAULT_128 {
        let got = md5_of(off(EncoderConfig::cbr(fs, 2, 128)), k);
        assert_eq!(got, want, "{fs} Hz {k:?}: Off ≠ main default");
    }
}

/// ③ Outside the segment the default bytes do not change (table) and `Auto` = `Off`.
#[test]
fn out_of_segment_defaults_unchanged() {
    for (p, fs, ch, kbps, want) in MAIN_DEFAULT_OUT {
        let mut c = EncoderConfig::cbr(fs, ch, kbps);
        c.preset = p;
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
        assert_eq!(md5_of(c, Kind::Wide), want, "{p:?} {fs} Hz {ch} ch {kbps}");
        assert_eq!(enc(c, Kind::Wide), enc(off(c), Kind::Wide));
    }
    // Stereo 48 with the input rate kept: the table never applies there (stereo 64 on the
    // half rate is E-24's S2 segment since D-0226, stereo 48 on it E-20's ⑧ since D-0227).
    for fs in [44_100, 48_000] {
        let c =
            EncoderConfig::cbr(fs, 2, 48).with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
        assert_eq!(enc(c, Kind::Wide), enc(off(c), Kind::Wide), "{fs} Hz 48");
    }
    // ABR / VBR: the same answer (refused today) with and without the table.
    // E-35 (C43): V4 runs the 128 bundle now — the DEFAULT-row VBR probe is V0 (224).
    for mode in [RateMode::Abr { kbps: 128 }, RateMode::Vbr { quality: 0 }] {
        let mut c = EncoderConfig::cbr(44_100, 2, 128);
        c.mode = mode;
        // VBR encodes since E-11a; E-11b keys it on `SEG_V` — V0's 224 row has no bundle
        // (the same as the table off). E-11c: ABR codes, on its segment's bundle (17 §10.1).
        assert!(enc(c, Kind::Wide).is_ok(), "{mode:?}");
        if matches!(mode, RateMode::Vbr { .. }) {
            assert_eq!(enc(c, Kind::Wide), enc(off(c), Kind::Wide), "{mode:?}");
        } else {
            assert_ne!(enc(c, Kind::Wide), enc(off(c), Kind::Wide), "{mode:?}");
        }
    }
}

/// ① An explicit value other than the former default wins inside the segment; the other
/// three fields are still filled in.
#[test]
fn explicit_value_wins() {
    // E-23: the fixed bytes are the E-21 default's, so on `b4_pinned` (`experiments`); the
    // new default with ath −3 differs from the new default.
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    c.overrides.ath_offset_db = -3;
    assert_ne!(
        enc(c, Kind::Wide),
        enc(EncoderConfig::cbr(44_100, 2, 128), Kind::Wide),
        "explicit ath −3"
    );
    #[cfg(feature = "experiments")]
    {
        let mut c = b4_pinned(44_100);
        c.overrides.ath_offset_db = -3;
        assert_eq!(md5_of(c, Kind::Wide), B4_ATH_M3, "explicit ath −3");
        let mut c = b4_pinned(44_100);
        c.overrides.ns_profile = NsProfile::Table(NsScale::Half);
        assert_eq!(
            md5_of(c, Kind::Wide),
            B4_NS_HALF,
            "explicit ns_profile Half"
        );
        // Explicit B4 values = the default (the T-75 flags on top of the new default).
        let mut c = EncoderConfig::cbr(48_000, 2, 128);
        c.overrides.sf_smooth = SfSmooth::Scfsi { margin_tenths: 30 };
        c.overrides.sf_repr = SfRepr::Bits;
        c.overrides.ns_profile = NsProfile::Table(NsScale::Full);
        c.overrides.ath_offset_db = -6;
        assert_eq!(
            enc(c, Kind::Clicks),
            enc(EncoderConfig::cbr(48_000, 2, 128), Kind::Clicks)
        );
        // `Off` + explicit B4 (+ E-22's C27 r3 and C29, which the segment also fills in) = the
        // default too.
        let mut c = off(c);
        c.overrides.short_reservoir_draw =
            sori_mp3_enc::lab::ShortReservoirDraw::Rule(sori_mp3_enc::lab::ShortDrawRule {
                rho: 4,
                cap: 4,
                stop: 0,
                repay: 1,
                keep: 0,
                target: true,
            });
        c.overrides.attack_pre_gate_hf = Some(sori_mp3_enc::lab::PreGateHf {
            band: sori_mp3_enc::lab::HfBand::Above6k,
            db: 15,
        });
        // … and E-23's S2 values.
        c.overrides.gain_ms_split = sori_mp3_enc::lab::GainMsSplit::AudibleCapped;
        c.overrides.ms_stereo = sori_mp3_enc::lab::MsStereo::MsAlways;
        // E-33 (D-0277): and T-112 `128-d33pg`'s five values.
        c.lowpass_hz = Some(17_000);
        c.overrides.gg_shift = 4;
        c.overrides.tonality = Some(sori_mp3_enc::lab::Tonality::PredMdct);
        c.overrides.pm_cap = Some(sori_mp3_enc::lab::PmCap::TbFloor(2));
        c.overrides.energy_match = 10;
        assert_eq!(
            enc(c, Kind::Clicks),
            enc(EncoderConfig::cbr(48_000, 2, 128), Kind::Clicks)
        );
    }
    #[cfg(not(feature = "experiments"))]
    {
        // Without the feature an explicit experiment value is still refused (D-0138 ①):
        // only the table fills them in.
        let _ = (B4_NS_HALF, NsScale::Full);
        let mut c = EncoderConfig::cbr(44_100, 2, 128);
        c.overrides.sf_repr = SfRepr::Bits;
        assert_eq!(
            enc(c, Kind::Wide),
            Err(EncodeError::Unsupported(
                sori_mp3_enc::lab::Feature::Experiments
            ))
        );
    }
}

/// The segment changes the bytes of every T-75 signal (the table is not a no-op).
#[test]
fn segment_differs_from_former_default() {
    for ((fs, k, b4), (_, _, old)) in B4_EXPLICIT.iter().zip(MAIN_DEFAULT_128) {
        assert_ne!(*b4, old, "{fs} Hz {k:?}");
    }
}

/// Speed condition: real-time factor at 128 stereo 44.1 kHz, the new default vs
/// `RateTable::Off` (the former default), best of 11 alternating runs of 10 s per signal
/// (alternating so load changes hit both). Prints only.
#[test]
#[ignore = "timing report"]
fn e21_speed_report() {
    use std::time::Instant;
    let secs = 10.0_f64;
    let (mut tn, mut to) = (0.0, 0.0);
    for k in [Kind::Wide, Kind::NearMono, Kind::Clicks] {
        let c = EncoderConfig::cbr(44_100, 2, 128);
        let x = signal(k, 44_100, 2, secs as f32);
        let time = |c: EncoderConfig| {
            let t = Instant::now();
            let b = encode_to_vec(pre89(c), &x).unwrap();
            assert!(!b.is_empty());
            t.elapsed().as_secs_f64()
        };
        let (mut new, mut old) = (f64::INFINITY, f64::INFINITY);
        for _ in 0..11 {
            new = new.min(time(c));
            old = old.min(time(off(c)));
        }
        tn += new;
        to += old;
        println!(
            "{k:?}: new {:.1}x, old {:.1}x, change {:+.1} %",
            secs / new,
            secs / old,
            100.0 * (old / new - 1.0)
        );
    }
    println!(
        "all: new {:.1}x, old {:.1}x, change {:+.1} %",
        3.0 * secs / tn,
        3.0 * secs / to,
        100.0 * (to / tn - 1.0)
    );
}
