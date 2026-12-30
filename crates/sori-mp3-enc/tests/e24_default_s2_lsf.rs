//! Task E-24 (D-0226): the S2 segment's T-73 ⑦ "R1 v2" default (`gain_ms_split =
//! AudibleCapped`, `ms_stereo = MsAlways`, task E-23) also on the stereo 64 kbit/s default
//! path — `Preset::Normal` ∧ CBR 64 ∧ two channels ∧ a 44.1/48 kHz input that
//! `RateSelect::Auto` halves to 22.05/24 kHz (MPEG-2 LSF) ∧ the gain search on the `Draw`
//! outer layer ∧ the default (flat) `LsfQuant` — the range T-79 measured. Everything else
//! keeps its bytes (48 kbit/s, mono, explicit output rates, the experiment paths).
//!
//! The MD5 tables were taken on main `de9fad9` (E-23 and T-79 merged — the base of this
//! task) with `e21_signals.rs`/`e22_signals.rs` and the L = R input below: [`R1V2_EXPLICIT`]
//! = `EncoderConfig::cbr(fs, 2, 64)` with the two ⑦ values set explicitly (`--features
//! experiments`), [`BASE_SEG`] and [`BASE_OUT`] = the same configurations unchanged.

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

/// The ⑦ values given explicitly to the default 64 stereo (LSF half rate), main `de9fad9`.
const R1V2_EXPLICIT: [(u32, Sig, &str); 10] = [
    (44_100, WIDE, "84c00ff238a850a0a9738f9f7326dce0"),
    (44_100, NEAR, "13fe6a5ce09651903c8691917f62956a"),
    (44_100, LR, "4bc1f09d06048c6fa889e2165c2a53e1"),
    (44_100, CLICKS, "8644ca11e195d8a7a85f2b3a696ffd9b"),
    (44_100, CAST, "cd997620cd97ed9f6d33b2a0f259664c"),
    (48_000, WIDE, "cda6889f6926e4d6163bff8ee2ab6472"),
    (48_000, NEAR, "23dfb98bb2c7adaca68783d844bf795d"),
    (48_000, LR, "23b1251af7ee2b5fb34b6d2ee46a555f"),
    (48_000, CLICKS, "34ea19b88d3b5b1f88509a9595a8d8c2"),
    (48_000, CAST, "b3c07d997df1eb93242b5e039970299a"),
];

/// The default 64 stereo on the same inputs, main `de9fad9`: E-24 changes every one.
const BASE_SEG: [(u32, Sig, &str); 10] = [
    (44_100, WIDE, "b2741776a35db6c5c8c107de29c1b2c0"),
    (44_100, NEAR, "268ab11c0eb2145cd4200d80a98b8cd3"),
    (44_100, LR, "dabcf8fa7a5c35dfba1a7fae1e222cf9"),
    (44_100, CLICKS, "cb19bbd3dd6147ba7c7cac851746e4d5"),
    (44_100, CAST, "e8b26ae9b863eec473685f1b4da6ee73"),
    (48_000, WIDE, "80494aed8d2a431d1916a612f5ae8897"),
    (48_000, NEAR, "08d7708a07f502e606b29358550484fc"),
    (48_000, LR, "3a9cc49441f3481ceb9d60347bb71ee9"),
    (48_000, CLICKS, "ca4241a196311419b9bcbfba304d4940"),
    (48_000, CAST, "8bd44b30df04bbd555afc97f3a782e05"),
];

/// Outside the segment, main `de9fad9`: (configuration, wide, near-mono, castanets).
#[derive(Debug, Clone, Copy)]
enum Out {
    /// `EncoderConfig::cbr(fs, ch, kbps)` with the preset.
    Cbr(Preset, u32, u8, u16),
    /// Stereo 64 from 44.1 kHz with an explicit output rate.
    Rate(RateSelect),
    /// Stereo 64 from 44.1 kHz with `stereo = LeftRight`.
    LeftRight,
}

const BASE_OUT: [(Out, &str, &str, &str); 18] = [
    (
        Out::Cbr(Preset::Normal, 44_100, 2, 48),
        "988cf43779c3573ff5e83f7e5a77068a",
        "e0ef5734ef9bc536c094369ab75f8119",
        "31d6760ff4342043729be20f2f8240a5",
    ),
    (
        Out::Cbr(Preset::Normal, 48_000, 2, 48),
        "9db9106e883e671b8f4d0d891a37cd1d",
        "763034f639b41e347820773aded1414f",
        "4801065cd07085aa0c6392cd0af6c022",
    ),
    (
        Out::Cbr(Preset::Normal, 44_100, 1, 64),
        "9d959585046691a43179f12bdf181280",
        "3b83f04ab0c3e7aad5d8c2b1ec331a29",
        "a41aab423384110f828fbb1369733a03",
    ),
    (
        Out::Cbr(Preset::Normal, 48_000, 1, 64),
        "815f46a0f1e7b8b521bd71946623b7b3",
        "253a130744f9d58bed1054d1ab5acf5a",
        "9739cd3b78d617e1548d8eab36971c8c",
    ),
    (
        Out::Cbr(Preset::Normal, 44_100, 1, 48),
        "e25100a1035ff76b6a57acb566310bb8",
        "b5a2e80dcc2220d3a64515de15b22525",
        "2f352a7208f5e594414e63b8b7926cfc",
    ),
    (
        Out::Cbr(Preset::Normal, 32_000, 2, 64),
        "f49a011d1e5365e9cbe9b19787552d7e",
        "a1cc96519343535fbc3ac68efdd2bf6e",
        "b36603e57924030fe80a947dc573d939",
    ),
    (
        Out::Cbr(Preset::Normal, 22_050, 2, 64),
        "4214924b7c597d6943b91544276a672b",
        "9ab12170b68ac9b8da9213ec01268f5a",
        "676255b1212446ef9a75fcb8826a0985",
    ),
    (
        Out::Cbr(Preset::Normal, 24_000, 2, 64),
        "23be340f4e2b324b25d451778cd2f583",
        "7b6aeb0cb1cce91f08745dc49fe1b7f6",
        "66ae87237934905c9d4f8112cf58b4a3",
    ),
    (
        Out::Cbr(Preset::Normal, 44_100, 2, 96),
        "a4436333fe46b5512381bdee52a4d07b",
        "3fae20376e26e3156eb6fb38fd7f80c1",
        "8d6d7f7245f900c4b415338135e8fc3d",
    ),
    (
        Out::Cbr(Preset::Normal, 48_000, 2, 96),
        "0fb3d84ff09dff188c6a1d58c2ff994a",
        "52b88e251b265fdf0e96d85bb2077bd9",
        "eded783771f86cf931810005949e30db",
    ),
    (
        Out::Cbr(Preset::Normal, 44_100, 2, 112),
        "2a17a18b810d96fb44e9d1c3629f64a6",
        "472dad50e12a1ec2cece15d6dfb8bf61",
        "ce5ce84bbb4402027f1f9d943d1837fb",
    ),
    (
        Out::Cbr(Preset::Normal, 44_100, 2, 160),
        "d108c861d9cdfc87dcb1181f506a7da4",
        "0e1590f9594d8b5690ae5f62ad1d744c",
        "626667c022ac2875df72b6b2398cf4cf",
    ),
    (
        Out::Cbr(Preset::Normal, 44_100, 2, 192),
        "98dc09dd051e9d19ae636f2d88b820da",
        "f9b5eb8877cb6d1a9ca3e81a9ccfc786",
        "b02b223435501a5ad0a7eda5d90c1b81",
    ),
    // `Fast` at 64 is the former `Normal` 64 stream (the presets differ above the LSF rates).
    (
        Out::Cbr(Preset::Fast, 44_100, 2, 64),
        "b2741776a35db6c5c8c107de29c1b2c0",
        "268ab11c0eb2145cd4200d80a98b8cd3",
        "e8b26ae9b863eec473685f1b4da6ee73",
    ),
    (
        Out::Cbr(Preset::Fast, 48_000, 2, 64),
        "80494aed8d2a431d1916a612f5ae8897",
        "08d7708a07f502e606b29358550484fc",
        "8bd44b30df04bbd555afc97f3a782e05",
    ),
    // The same half rate chosen explicitly: not the default rate decision T-79 measured.
    (
        Out::Rate(RateSelect::Fixed(22_050)),
        "b2741776a35db6c5c8c107de29c1b2c0",
        "268ab11c0eb2145cd4200d80a98b8cd3",
        "e8b26ae9b863eec473685f1b4da6ee73",
    ),
    (
        Out::Rate(RateSelect::Recommended),
        "b2741776a35db6c5c8c107de29c1b2c0",
        "268ab11c0eb2145cd4200d80a98b8cd3",
        "e8b26ae9b863eec473685f1b4da6ee73",
    ),
    // No M/S frame with `LeftRight`.
    (
        Out::LeftRight,
        "5d90ae9a9518690fcfbd9a1ec884f244",
        "0fd361a4a0d98f30891684a7b7303a25",
        "405a4c0fd9c56e0028afb2b755281801",
    ),
];

/// The experiment paths at 64 stereo (44.1 kHz; `lsf-low` from 48 kHz), main `de9fad9`:
/// `Hull` (with its `Search` and `Log` first step), the flat quantiser (all three are the
/// LSF default stream — no `Hull` on LSF), `LsfQuant::Gain`/`GainLowRate` given explicitly.
#[cfg(feature = "experiments")]
const BASE_PATHS: [(&str, &str, &str, &str); 5] = [
    (
        "hull",
        "b2741776a35db6c5c8c107de29c1b2c0",
        "268ab11c0eb2145cd4200d80a98b8cd3",
        "e8b26ae9b863eec473685f1b4da6ee73",
    ),
    (
        "hull-log",
        "b2741776a35db6c5c8c107de29c1b2c0",
        "268ab11c0eb2145cd4200d80a98b8cd3",
        "e8b26ae9b863eec473685f1b4da6ee73",
    ),
    (
        "flat",
        "b2741776a35db6c5c8c107de29c1b2c0",
        "268ab11c0eb2145cd4200d80a98b8cd3",
        "e8b26ae9b863eec473685f1b4da6ee73",
    ),
    (
        "lsf-gain",
        "9819ae673a420b4af693154a2bcb758c",
        "e83464f731a9cf518b8ec2969bdfc5fa",
        "e34ab82291019e938b5c961e873e9fb6",
    ),
    (
        "lsf-low",
        "3642e1665fa0395858bc950401b5b2ff",
        "f64d02bf5a38eb064f70814b911e9f26",
        "78755096e704ad48e0e0f95e6397b8ca",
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

/// The segment: stereo 64 with the default output rate (44.1/48 kHz → LSF half rate).
fn seg(fs: u32) -> EncoderConfig {
    EncoderConfig::cbr(fs, 2, 64)
}

fn off(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.rate_table = RateTable::Off;
    c
}

fn out_config(o: Out) -> EncoderConfig {
    match o {
        Out::Cbr(p, fs, ch, kbps) => {
            let mut c = EncoderConfig::cbr(fs, ch, kbps);
            c.preset = p;
            // E-49 (D-0326): mono 64·80·112 take their key's stereo bundle — the switch
            // keeps the former bytes (`e49_mono_bundle_key` pins the new ones).
            c.overrides.no_mono_bundle_key = true;
            // Stereo 48 on the half rate is E-20's ⑧ segment since D-0227: its former bytes
            // with `RateTable::Off`.
            if p == Preset::Normal && ch == 2 && kbps == 48 {
                c = off(c);
            }
            c
        }
        Out::Rate(r) => seg(44_100).with_output_rate(r),
        Out::LeftRight => {
            let mut c = seg(44_100);
            c.stereo = StereoMode::LeftRight;
            c
        }
    }
}

fn run(c: EncoderConfig, s: Sig) -> (GainMsStats, u64) {
    let mut e = Encoder::new(pre89(c)).unwrap();
    e.push(&pcm(&c, s)).unwrap();
    e.flush().unwrap();
    let st = e.stats();
    (st.gain_ms, st.ms_frames)
}

/// ② The E-24 default bytes = the former default + the ⑦ values given explicitly, and they
/// differ from the former default; the stream is LSF (22.05/24 kHz). Since E-20 (D-0227) the
/// default there is ⑧ (`e20_lsf_v2_default.rs`): the ⑦ bytes are checked with the two values
/// given explicitly and `RateTable::Off` (feature build); without it, that the default moved.
#[test]
fn segment_default_is_r1_v2_bytes() {
    for ((fs, s, want), (f2, s2, old)) in R1V2_EXPLICIT.iter().zip(&BASE_SEG) {
        assert_eq!((fs, s), (f2, s2));
        assert_eq!(seg(*fs).stream_sample_rate(), Ok(fs / 2));
        #[cfg(feature = "experiments")]
        {
            let mut c = off(seg(*fs));
            c.overrides.ms_stereo = sori_mp3_enc::lab::MsStereo::MsAlways;
            c.overrides.gain_ms_split = sori_mp3_enc::lab::GainMsSplit::AudibleCapped;
            let got = md5_of(c, *s);
            assert_eq!(&got, want, "{fs} Hz {s:?}: ⑦ explicit ≠ main + ⑦ explicit");
        }
        assert_ne!(&md5_of(seg(*fs), *s), want, "{fs} Hz {s:?}: E-20 default");
        assert_ne!(want, old, "{fs} Hz {s:?}");
    }
}

/// D-0217 ② (가): `RateTable::Off` gives the former default back.
#[test]
fn rate_table_off_is_the_former_default() {
    for (fs, s, old) in BASE_SEG {
        assert_eq!(md5_of(off(seg(fs)), s), old, "{fs} Hz {s:?}");
    }
}

/// ③ Outside the segment the default bytes do not change (table): 48 stereo on the LSF half
/// rate, mono 64 and 48, 32 kHz and LSF-rate inputs at 64, 96, 112, 160, 192, `Fast`, the
/// half rate chosen explicitly, `LeftRight`; ABR and VBR (refused today) answer the same.
#[test]
fn out_of_segment_defaults_unchanged() {
    for (o, wide, near, cast) in BASE_OUT {
        let mut c = out_config(o);
        // E-25 (D-0229): stereo 96 from 44.1/48 kHz takes T-82 ④ (32 kHz + B4 + S2) — its
        // former bytes are `RateTable::Off`'s.
        // E-28 (D-0243): and stereo 160·192 (the 128 row, T-91 Ⓒ).
        if let Out::Cbr(Preset::Normal, 44_100 | 48_000, 2, 96 | 160 | 192) = o {
            c = off(c);
        }
        assert_eq!(md5_of(c, WIDE), wide, "{o:?} wide");
        assert_eq!(md5_of(c, NEAR), near, "{o:?} near-mono");
        assert_eq!(md5_of(c, CAST), cast, "{o:?} castanets");
    }
    // E-35 (C43): V4 runs the 128 bundle now — the DEFAULT-row VBR probe is V0 (224).
    for mode in [RateMode::Abr { kbps: 64 }, RateMode::Vbr { quality: 0 }] {
        let mut c = seg(44_100);
        c.mode = mode;
        // VBR encodes since E-11a; E-11b keys it on `SEG_V` — V0's 224 row has no bundle
        // (the same as the table off). E-11c: ABR codes, on its segment's bundle (17 §10.1
        // — the 64 one; with S2's split off in ABR and D-0253 ①'s gain quantiser on the
        // table-off stream, the same bytes on this signal; the bundle itself is checked on
        // the configuration in `src/e11c_tests.rs`).
        assert!(enc(c, NEAR).is_ok(), "{mode:?}");
        assert_eq!(enc(c, NEAR), enc(off(c), NEAR), "{mode:?}");
    }
}

/// ③ The experiment paths keep their bytes (no fill there): `Hull`, `Hull + Log`, the flat
/// quantiser, an explicit `LsfQuant::Gain`/`GainLowRate`; `FastV1` is still refused on LSF.
#[cfg(feature = "experiments")]
#[test]
fn experiment_paths_unchanged() {
    use sori_mp3_enc::lab::{HullGg1, LsfQuant, Outer, QuantSearch, Quantiser};
    for (name, wide, near, cast) in BASE_PATHS {
        let mut c = seg(44_100);
        match name {
            "hull" => c.overrides.quant_search = QuantSearch::Hull,
            "hull-log" => {
                c.overrides.quant_search = QuantSearch::Hull;
                c.overrides.hull_gg1 = HullGg1::Log;
            }
            "flat" => c.overrides.quantiser = Quantiser::Flat,
            "lsf-gain" => c.overrides.lsf_quant = LsfQuant::Gain,
            // E-20 (D-0227): `GainLowRate` is ⑧'s quantiser, so the segment fills ⑦ to it;
            // the E-24 bytes (no fill) with `RateTable::Off`.
            "lsf-low" => {
                c = off(seg(48_000));
                c.overrides.lsf_quant = LsfQuant::GainLowRate;
            }
            _ => unreachable!(),
        }
        assert_eq!(md5_of(c, WIDE), wide, "{name} wide");
        assert_eq!(md5_of(c, NEAR), near, "{name} near-mono");
        assert_eq!(md5_of(c, CAST), cast, "{name} castanets");
    }
    let mut c = seg(44_100);
    c.overrides.outer = Outer::FastV1;
    assert_eq!(enc(c, NEAR), enc(off(c), NEAR));
    assert!(enc(c, NEAR).is_err());
}

/// Explicit values keep precedence field by field (D-0217 ② (가)).
#[cfg(feature = "experiments")]
#[test]
fn explicit_values_take_precedence() {
    use sori_mp3_enc::lab::{GainMsSplit, MsStereo};
    let with = |f: &dyn Fn(&mut sori_mp3_enc::lab::Overrides)| {
        let mut c = seg(44_100);
        f(&mut c.overrides);
        c
    };
    // E-20 (D-0227): the segment also fills ⑧'s `GainLowRate`; compare with it explicit.
    let lr = with(&|o| o.ms_stereo = MsStereo::LrOnly);
    let mut lr_off = off(lr);
    lr_off.overrides.lsf_quant = sori_mp3_enc::lab::LsfQuant::GainLowRate;
    assert_eq!(enc(lr, NEAR), enc(lr_off, NEAR));
    assert_eq!(run(lr, NEAR).0, GainMsStats::default());
    let a = with(&|o| o.gain_ms_split = GainMsSplit::Audible);
    let a_explicit = with(&|o| {
        o.gain_ms_split = GainMsSplit::Audible;
        o.ms_stereo = MsStereo::MsAlways;
        o.lsf_quant = sori_mp3_enc::lab::LsfQuant::GainLowRate;
        o.rate_table = RateTable::Off;
    });
    assert_eq!(enc(a, NEAR), enc(a_explicit, NEAR));
    assert_eq!(run(a, NEAR).0.capped, 0);
}

/// An explicit ⑦ value is still an experiment value without the feature (D-0138 ①).
#[cfg(not(feature = "experiments"))]
#[test]
fn explicit_values_need_experiments() {
    use sori_mp3_enc::lab::{Feature, GainMsSplit, MsStereo};
    let exp = Some(EncodeError::Unsupported(Feature::Experiments));
    let with = |f: &dyn Fn(&mut sori_mp3_enc::lab::Overrides)| {
        let mut c = seg(48_000);
        f(&mut c.overrides);
        Encoder::new(pre89(c)).err()
    };
    assert_eq!(with(&|o| o.gain_ms_split = GainMsSplit::AudibleCapped), exp);
    assert_eq!(with(&|o| o.ms_stereo = MsStereo::MsAlways), exp);
}

/// The side metric `EncoderStats::gain_ms` in both builds: one granule per LSF frame, all
/// of them M/S (`MsAlways`), some capped on the wide input; 0 with `Off`.
#[test]
fn gain_ms_side_metric() {
    for fs in [44_100, 48_000] {
        let (on, frames) = run(seg(fs), WIDE);
        assert!(on.granules > 0 && on.capped <= on.granules, "{fs}: {on:?}");
        assert_eq!(on.granules, frames, "{fs}: one granule per LSF frame");
        assert_eq!(run(off(seg(fs)), WIDE).0, GainMsStats::default(), "{fs}");
    }
}

/// Determinism (D-0012): two runs and push chunks of 1, 577 and 8195 samples give the same
/// bytes (48 kHz → 24 kHz, near-mono; the resampler is inside the stream).
#[test]
fn deterministic_across_push_chunks() {
    let mut c = seg(48_000);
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
