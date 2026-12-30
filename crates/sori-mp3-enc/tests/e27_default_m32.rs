//! Task E-27 (D-0238): the mono 32 default = T-87 ⓗL — half the input rate (22.05/24 kHz,
//! MPEG-2 LSF, the built-in resampler) and `lsf_quant = GainLowRate` on the segment
//! `Preset::Normal` ∧ CBR 32 ∧ one channel ∧ a 44.1/48 kHz input ∧ `RateSelect::Auto` ∧
//! `RateTable::Auto` ∧ the gain search on the `Draw` outer layer. Everything else keeps its
//! bytes (stereo 32, mono 40·48·64·96·128, 22.05/24/32 kHz inputs at mono 32, explicit output
//! rates, `Fast`, the experiment paths, ABR, VBR).
//!
//! The MD5 tables were taken on main `db029b1` (E-26 merged — the base of this task) with
//! `e27_signals.rs` (1.5 s; stereo rows L = x, R = 0.9·x): [`HL_EXPLICIT`] =
//! `EncoderConfig::cbr(fs, 1, 32)` with `RateSelect::Fixed(fs / 2)` and
//! `LsfQuant::GainLowRate` set explicitly (= T-87 ⓗL flags `--resample half --lsf-quant
//! gain-low-rate`), [`BASE_SEG`] = the same configuration unchanged (the old default, input
//! rate), [`BASE_OUT`] and [`BASE_PATHS`] = the listed configurations unchanged. Both builds
//! gave the same bytes.

#![cfg(feature = "resample")]
#![allow(clippy::cast_possible_truncation)]

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;
#[path = "e27_signals.rs"]
mod sig;

use e09a::md5;
use sig::{mono, Mono};
use sori_mp3_core::{FrameIter, InfoTag};
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};
use sori_mp3_enc::{
    lab::{EncoderConfig, InfoTagMode, LsfQuant, Preset, RateMode, RateSelect, RateTable},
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

const SINE: Mono = Mono::Sine;
const NOISE: Mono = Mono::Noise;
const CLICKS: Mono = Mono::Clicks;
const CAST: Mono = Mono::Castanets;
const PIANO: Mono = Mono::Piano;

/// T-87 ⓗL given explicitly (`Fixed(fs / 2)` + `GainLowRate`), main `db029b1`.
const HL_EXPLICIT: [(u32, Mono, &str); 10] = [
    (44_100, SINE, "edb68971b0b593baf8e546b3b64ba87b"),
    (44_100, NOISE, "96f0958826689aa49ac232f790df1e28"),
    (44_100, CLICKS, "ae59e07858334187ef491a4ebecda743"),
    (44_100, CAST, "91931a3f845094a71d296e6586a30121"),
    (44_100, PIANO, "47367cf2e1da05fe7485fe81ac339806"),
    (48_000, SINE, "d0c9a690274e8d013d95e92451904f31"),
    (48_000, NOISE, "f5ea1562c8a6d43f1498adb708969dec"),
    (48_000, CLICKS, "21dbac165d1997268d6cdefd8647202d"),
    (48_000, CAST, "765b8a72d1598cb3edcf6ea09ace4846"),
    (48_000, PIANO, "4d4b7adc3132304aa7b9dc13f45a06f2"),
];

/// The default mono 32 on the same inputs, main `db029b1` (input rate, MPEG-1): E-27 changes
/// every one.
const BASE_SEG: [(u32, Mono, &str); 10] = [
    (44_100, SINE, "479c9caaddcf0c92788cf11cff388b68"),
    (44_100, NOISE, "02f90b88a1b96ab5d6a67a4b1d2d8ee7"),
    (44_100, CLICKS, "43993dec606b781695dd64628601e608"),
    (44_100, CAST, "1981f6be4ae5a575ad673d920c025825"),
    (44_100, PIANO, "591adcdc237369f3d486f2ab57b77b82"),
    (48_000, SINE, "bee948c51adc79ab8c945a777e52bae7"),
    (48_000, NOISE, "de4e12f617913601cec587fb3a161e82"),
    (48_000, CLICKS, "56aab6a1fcfcec8b833daa1204596a13"),
    (48_000, CAST, "0cf9a549fe66ada27d836761ac6b7be4"),
    (48_000, PIANO, "7de5ef8df03ced986c2e7dd585df25ff"),
];

/// A configuration outside the segment.
#[derive(Debug, Clone, Copy)]
enum Out {
    /// `EncoderConfig::cbr(fs, ch, kbps)` with the preset.
    Cbr(Preset, u32, u8, u16),
    /// Mono 32 from `fs` with an explicit output rate.
    Rate(u32, RateSelect),
}

const N: Preset = Preset::Normal;

/// Outside the segment: (configuration, sine, noise, castanets), main `db029b1`.
const BASE_OUT: [(Out, &str, &str, &str); 18] = [
    (
        Out::Cbr(N, 44_100, 2, 32),
        "ebcc1187f1e6ccbd439527260c1b63ac",
        "fa489935d13ba668c03eb4997a1bb7fd",
        "2e022102ef0a72565dc30e10c5117b42",
    ),
    (
        Out::Cbr(N, 48_000, 2, 32),
        "9b719ef0321d6e2f9cdbccf58507c40a",
        "02975fb9824659b9aa4deefbb803174e",
        "5837ded6e793cc896db2535c3ac3cade",
    ),
    (
        Out::Cbr(N, 44_100, 1, 40),
        "373b9d1f434851e870ee660094a73c1b",
        "3cbb5013bbbf4a7edc3425eb72f7c33e",
        "0519446be5e9177dce5db1fc50276a80",
    ),
    (
        Out::Cbr(N, 44_100, 1, 48),
        "733a17fd0b8ec5da74d27902bacb610b",
        "4891f07f8e1ba6e02ee819400cdf98c0",
        "c7a633e5036940c51b7a531bbf7192dd",
    ),
    (
        Out::Cbr(N, 48_000, 1, 48),
        "49669cd0596bd968a19e829cb942a498",
        "aba0a82fba8ebf7afca8866908b12b06",
        "809e787f5de175ab8e76c1838e930829",
    ),
    (
        Out::Cbr(N, 44_100, 1, 64),
        "25d78ec71c945c8be5e497b7b77f62bd",
        "3228e2cf1c32d9d3d4c50a7261a28f9b",
        "06fdc42d76978356ce6845615bfc9629",
    ),
    (
        Out::Cbr(N, 48_000, 1, 64),
        "4acd61f66fea27781b18137227a4c1e4",
        "529f1ffd59953d0efeab0d951a8c91aa",
        "0e13671686f41e6c6fafbd7956a59a6e",
    ),
    (
        Out::Cbr(N, 48_000, 1, 96),
        "05484ed31aadca54108d32c41897482a",
        "ad6e69e7081d5acc5effb9f9463b2057",
        "ad49e94f4677ef03aa23dd16a604e1a6",
    ),
    (
        Out::Cbr(N, 44_100, 1, 128),
        "47a6a622f3f8dbaa40c01b71e85cdfa8",
        "54dc90d0c3cfffeb8c2d151da73124dc",
        "f3dca56d2257598550e74a0930275d09",
    ),
    (
        Out::Cbr(N, 22_050, 1, 32),
        "6b8ceff8f15e66aa2999ee17f0c2b242",
        "37eecf802e2bbe7407f5bd1d642d07ae",
        "41247545b5e82437e1dc7877d5176216",
    ),
    (
        Out::Cbr(N, 24_000, 1, 32),
        "404539d07cacdbcb2fa6ac51f33b6d60",
        "9089722fd2dcbba39181ec38388e4196",
        "4413ebb939152d98945bed350a186844",
    ),
    (
        Out::Cbr(N, 32_000, 1, 32),
        "c8d2dad1c3f8341987a60b2cbb132353",
        "94a8136e07f1c39505a47184339c0e4b",
        "cfaec1754b38d9bd910177e7af982413",
    ),
    // `Fast` mono 32 = the old `Normal` mono 32 bytes (BASE_SEG): mono has no M/S stage.
    (
        Out::Cbr(Preset::Fast, 44_100, 1, 32),
        "479c9caaddcf0c92788cf11cff388b68",
        "02f90b88a1b96ab5d6a67a4b1d2d8ee7",
        "1981f6be4ae5a575ad673d920c025825",
    ),
    (
        Out::Cbr(Preset::Fast, 48_000, 1, 32),
        "bee948c51adc79ab8c945a777e52bae7",
        "de4e12f617913601cec587fb3a161e82",
        "0cf9a549fe66ada27d836761ac6b7be4",
    ),
    // The same half rate chosen explicitly (T-87 ⓗ): not the default rate decision, keeps
    // the flat LSF quantiser.
    (
        Out::Rate(44_100, RateSelect::Fixed(22_050)),
        "37fb9408c851002a9fab91b516ff0048",
        "518c04e7accd6fd0ad9fdc9229b721da",
        "40a633e28615dfd9edbb2d477667e0ce",
    ),
    (
        Out::Rate(48_000, RateSelect::Fixed(24_000)),
        "366942a03397758873c800fde8036a1e",
        "e50bfdf64a6ae8eabb19e57922607730",
        "9f522e582bb7443033b0581f79a4cfdf",
    ),
    (
        Out::Rate(44_100, RateSelect::Input),
        "479c9caaddcf0c92788cf11cff388b68",
        "02f90b88a1b96ab5d6a67a4b1d2d8ee7",
        "1981f6be4ae5a575ad673d920c025825",
    ),
    (
        Out::Rate(48_000, RateSelect::Recommended),
        "366942a03397758873c800fde8036a1e",
        "e50bfdf64a6ae8eabb19e57922607730",
        "9f522e582bb7443033b0581f79a4cfdf",
    ),
];

/// The experiment paths at mono 32 from 48 kHz, main `db029b1`: `Hull` (its default
/// `Search` first step, and `Log`), the flat quantiser, `Hull` + `Normal`, `FastV1`.
#[cfg(feature = "experiments")]
const BASE_PATHS: [(&str, &str, &str, &str); 5] = [
    (
        "hull",
        "775738dfafe607b253f82d82dc13921f",
        "b1243f6c4f0926f6e2179d2a049b8e81",
        "b0eccd0917f68df8c2b77a9498a8ce6a",
    ),
    (
        "hull-log",
        "a9c579691362de1f19c829a0287c5a43",
        "7966e77cd3e9ab45d67e6cd4f51dfbdb",
        "2bcd8a776eaa7a3b21c74020e5489a17",
    ),
    (
        "flat",
        "deec5c040fb704cf64441059f7e69aea",
        "3bd0e9aee3262dbb9a814b00aec97e01",
        "9d0e63773f9eb68a2edf2628664843de",
    ),
    (
        "hull-normal",
        "a08b0c3ac1b2f4be0d66785452db4fad",
        "d78d8e3394b5fdd2e7405032cdfc57bd",
        "62ebe9ccf925bd594c8a118f13682858",
    ),
    (
        "fastv1",
        "8a0bf8d3563440159ae3b7f11e3c8227",
        "9800feb78289a737ec265d8afb4f9feb",
        "21fb0a9264b7359ac50f0ffc22f3532f",
    ),
];

fn pcm(c: &EncoderConfig, s: Mono) -> Vec<f32> {
    let m = mono(s, c.sample_rate, 1.5);
    if c.channels == 1 {
        m
    } else {
        m.iter().flat_map(|&v| [v, 0.9 * v]).collect()
    }
}

fn enc(c: EncoderConfig, s: Mono) -> Result<Vec<u8>, EncodeError> {
    encode_to_vec(c, &pcm(&c, s))
}

fn md5_of(c: EncoderConfig, s: Mono) -> String {
    md5(&enc(c, s).unwrap())
}

/// The segment: mono 32 with the default output rate.
fn seg(fs: u32) -> EncoderConfig {
    EncoderConfig::cbr(fs, 1, 32)
}

/// T-87 ⓗL given explicitly (`--resample half --lsf-quant gain-low-rate`).
fn t87_hl(fs: u32) -> EncoderConfig {
    let mut c = seg(fs).with_output_rate(RateSelect::Fixed(fs / 2));
    c.overrides.lsf_quant = LsfQuant::GainLowRate;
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
            // E-33 (D-0277): mono 128 at 44.1/48 kHz takes T-112 `128-d33pg` — its former
            // bytes are `RateTable::Off`'s.
            if p == Preset::Normal && kbps == 128 && [44_100, 48_000].contains(&fs) {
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

/// The new default bytes = main + T-87 ⓗL given explicitly (recorded and live), they differ
/// from the old default, and the stream is MPEG-2 LSF at half the input rate.
#[test]
fn segment_default_is_t87_hl_bytes() {
    for ((fs, s, want), (f2, s2, old)) in HL_EXPLICIT.iter().zip(&BASE_SEG) {
        assert_eq!((fs, s), (f2, s2));
        assert_eq!(seg(*fs).stream_sample_rate(), Ok(fs / 2), "{fs}");
        let mp3 = enc(seg(*fs), *s).unwrap();
        assert_eq!(header_rate(&mp3), fs / 2, "{fs} Hz {s:?} header");
        assert!(FrameIter::new(&mp3).nth(1).unwrap().header.version.is_lsf());
        assert_eq!(&md5(&mp3), want, "{fs} Hz {s:?}: default ≠ main + ⓗL");
        assert_eq!(&md5_of(t87_hl(*fs), *s), want, "{fs} Hz {s:?}: ⓗL live");
        assert_ne!(want, old, "{fs} Hz {s:?}");
    }
}

/// Outside the segment the default bytes do not change: stereo 32, mono 40·48·64·96·128,
/// 22.05/24/32 kHz inputs at mono 32, `Fast` mono 32, explicit output rates at mono 32; ABR and
/// VBR answer the same as with `RateTable::Off`; `RateTable::Off` gives the old default.
#[test]
fn out_of_segment_defaults_unchanged() {
    for (o, sine, noise, cast) in BASE_OUT {
        let c = out_config(o);
        assert_eq!(md5_of(c, SINE), sine, "{o:?} sine");
        assert_eq!(md5_of(c, NOISE), noise, "{o:?} noise");
        assert_eq!(md5_of(c, CAST), cast, "{o:?} castanets");
    }
    // E-35 (C43): V4 runs the 128 bundle now — the DEFAULT-row VBR probe is V0 (224).
    for mode in [RateMode::Abr { kbps: 32 }, RateMode::Vbr { quality: 0 }] {
        let mut c = seg(44_100);
        c.mode = mode;
        // Task E-93 (D-0475): V0's C74 hold rides on the rate table (`on_c7x_path`) — this
        // probe is the table's, on the hold's off path.
        c.overrides.no_hf_keep = true;
        let mut off = c;
        off.overrides.rate_table = RateTable::Off;
        // VBR encodes since E-11a; E-11b keys it on `SEG_V` — V0's 224 row has no bundle
        // (the same as the table off). E-11c: ABR codes, on its segment's bundle (17 §10.1).
        assert!(enc(c, SINE).is_ok(), "{mode:?}");
        if matches!(mode, RateMode::Vbr { .. }) {
            assert_eq!(enc(c, SINE), enc(off, SINE), "{mode:?}");
        } else {
            assert_ne!(enc(c, SINE), enc(off, SINE), "{mode:?}");
        }
    }
    for (fs, s, old) in BASE_SEG {
        let mut off = seg(fs);
        off.overrides.rate_table = RateTable::Off;
        assert_eq!(
            off.stream_sample_rate(),
            Ok(fs),
            "{fs}: Off keeps the input rate"
        );
        assert_eq!(md5_of(off, s), old, "{fs} Hz {s:?}: Off = the old default");
    }
}

/// The experiment paths keep their bytes (no half rate, no fill there).
#[cfg(feature = "experiments")]
#[test]
fn experiment_paths_unchanged() {
    use sori_mp3_enc::lab::{HullGg1, Outer, QuantSearch, Quantiser};
    for (name, sine, noise, cast) in BASE_PATHS {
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
        assert_eq!(c.stream_sample_rate(), Ok(48_000), "{name}");
        assert_eq!(md5_of(c, SINE), sine, "{name} sine");
        assert_eq!(md5_of(c, NOISE), noise, "{name} noise");
        assert_eq!(md5_of(c, CAST), cast, "{name} castanets");
    }
}

/// Explicit values keep precedence: `Gain` on the default half rate = ⓗ + `Gain` given
/// explicitly (and = the new default — `GainLowRate` is `Gain` at `R_sel = 32`, 19 §8.10); an
/// explicit hole fill (which L1 refuses) keeps the half rate with ⓗ's flat quantiser.
#[cfg(feature = "experiments")]
#[test]
fn explicit_values_take_precedence() {
    use sori_mp3_enc::lab::HfHoleFill;
    let half = |fs: u32| seg(fs).with_output_rate(RateSelect::Fixed(fs / 2));
    let mut gain = seg(48_000);
    gain.overrides.lsf_quant = LsfQuant::Gain;
    let mut h_gain = half(48_000);
    h_gain.overrides.lsf_quant = LsfQuant::Gain;
    let a = enc(gain, PIANO).unwrap();
    assert_eq!(header_rate(&a), 24_000);
    assert_eq!(a, enc(h_gain, PIANO).unwrap());
    assert_eq!(a, enc(seg(48_000), PIANO).unwrap());
    let mut hf = seg(44_100);
    hf.overrides.hf_hole_fill = HfHoleFill::On { t_db: 6 };
    let mut h_hf = half(44_100);
    h_hf.overrides.hf_hole_fill = HfHoleFill::On { t_db: 6 };
    let b = enc(hf, PIANO).unwrap();
    assert_eq!(header_rate(&b), 22_050);
    assert_eq!(b, enc(h_hf, PIANO).unwrap());
}

/// Gapless on the new default: our decoder's trimmed length is `⌈N/2⌉` and LAME tag delay +
/// `N_out` + padding = the frame count × 576 (MPEG-2 LSF granule frames).
#[test]
fn gapless_length_on_half_rate() {
    for fs in [44_100u32, 48_000] {
        for s in [PIANO, CAST] {
            let c = seg(fs);
            let x = pcm(&c, s);
            let n = x.len() as u64;
            let want = n.div_ceil(2);
            let mp3 = encode_to_vec(c, &x).unwrap();
            let d = decode_all(
                &mp3,
                DecoderOptions {
                    trim: Trim::Gapless,
                    output_channels: None,
                },
            );
            assert_eq!(d.pcm.len() as u64, want, "{fs} {s:?}: gapless length");
            let tag = InfoTag::parse(FrameIter::new(&mp3).next().unwrap().bytes).unwrap();
            let lame = tag.lame.unwrap();
            assert_eq!(
                u64::from(lame.enc_delay) + want + u64::from(lame.enc_padding),
                u64::from(tag.frames.unwrap()) * 576,
                "{fs} {s:?}: delay + N_out + padding"
            );
        }
    }
}

/// Determinism (D-0012): two runs and push chunks of 1, 577 and 8195 samples give the same
/// bytes (the resampler is inside the encoder).
#[test]
fn deterministic_across_push_chunks() {
    for fs in [44_100, 48_000] {
        for s in [CLICKS, PIANO] {
            let mut c = seg(fs);
            c.info_tag = InfoTagMode::None;
            let x = pcm(&c, s);
            let whole = sori_mp3_enc::lab::encode_to_vec(c, &x).unwrap();
            assert_eq!(
                whole,
                sori_mp3_enc::lab::encode_to_vec(c, &x).unwrap(),
                "{fs}: two runs"
            );
            for chunk in [1usize, 577, 8195] {
                let mut e = Encoder::new(c).unwrap();
                let mut out = Vec::new();
                for part in x.chunks(chunk) {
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
