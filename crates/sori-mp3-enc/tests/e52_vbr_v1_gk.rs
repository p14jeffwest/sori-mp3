//! Task E-52 (C52 `G10`, D-0336·D-0344): VBR V1 default = T-154 `G10` — in `encode_to_vec`
//! the AD first pass (17 §10.15: the 192 key + `dhgr`, `L₁` −6078) only counts its bytes, the
//! item rate `k_i` (kbps on the 0.1 grid, as the harness prints it) gives
//! `L_i = −6191 + round(1000·ln(k_i / 174.375))` (17 §10.18), and the second pass at `L_i` is
//! the output. Both builds:
//!
//! - V1 (44.1 / 48 / 32 kHz stereo, 44.1 / 48 kHz mono) = the new bytes [`NEW`], not main's;
//! - the off switch `no_vbr_v1_gk` = main's V1 bytes ([`MAIN`]);
//! - V0, V2, CBR 192 and ABR 192 = main's ([`MAIN`]), with the switch on or off;
//! - the streaming `Encoder` (it does not keep the input) codes once = the off path;
//! - the item `L` is conformance `c48b gk k 174.375 1000 −6191` (`gk_l`'s expression) on the
//!   whole 0.1 kbps grid, and the T-154 `G10` `li.tsv` pairs (public 24);
//! - the rate rounding is the harness's `{:.1}` read back.
//!
//! `experiments` adds: the new default = the T-154 `G10` steps spelled out with the S-63 /
//! E-11b flags (`vbr_seg_v1` 192, `vbr_dhgr`, `vbr_l`), and an explicit `vbr_l` codes once.
//!
//! E-60 (D-0359): the V1 default's first pass became the light N50 one; [`NEW`] (G10) is now
//! the `no_v1_light` path's (`tests/e60_vbr_v1_light.rs` holds the new default).
//!
//! [`MAIN`] was taken on main `4964b83` (a one-off dump there with the same probes). Inputs:
//! `e21_signals.rs` (2 s, wide and clicks).

#![cfg(feature = "resample")]
#![allow(clippy::cast_precision_loss)]

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;
#[path = "e21_signals.rs"]
mod sig;

use e09a::md5;
use sig::{signal, Kind};
use sori_mp3_enc::{
    lab::{
        gk_v1_item_l, item_kbps_tenth, round_tenth, EncoderConfig, InfoTagMode, RateMode,
        GK_V1_BETA, GK_V1_KBAR, GK_V1_L1, GK_V1_L_PRIME,
    },
    Encoder,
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

const SECS: f32 = 2.0;
const KINDS: [Kind; 2] = [Kind::Wide, Kind::Clicks];

/// Input rate, channels, mode.
#[derive(Clone, Copy, Debug)]
struct Probe(u32, u8, RateMode);

const V1: RateMode = RateMode::Vbr { quality: 1 };

/// The V1 streams (MPEG-1 rates).
const SEG: [Probe; 5] = [
    Probe(44_100, 2, V1),
    Probe(48_000, 2, V1),
    Probe(44_100, 1, V1),
    Probe(32_000, 2, V1),
    Probe(48_000, 1, V1),
];

/// Streams that keep main's default bytes.
const KEEP: [Probe; 4] = [
    Probe(44_100, 2, RateMode::Vbr { quality: 0 }),
    Probe(44_100, 2, RateMode::Vbr { quality: 2 }),
    Probe(44_100, 2, RateMode::Cbr { kbps: 192 }),
    Probe(44_100, 2, RateMode::Abr { kbps: 192 }),
];

fn config(Probe(fs, ch, mode): Probe) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = mode;
    c
}

/// E-60: the G10 first pass over the whole item (the light N50 default's off switch
/// `no_v1_light`) — the bytes this file's [`NEW`] holds.
fn g10(p: Probe) -> EncoderConfig {
    let mut c = config(p);
    c.overrides.no_v1_light = true;
    c
}

fn off(p: Probe) -> EncoderConfig {
    let mut c = config(p);
    c.overrides.no_vbr_v1_gk = true;
    c
}

fn pcm(c: &EncoderConfig, k: Kind) -> Vec<f32> {
    signal(k, c.sample_rate, usize::from(c.channels), SECS)
}

fn fp(c: EncoderConfig, k: Kind) -> String {
    md5(&encode_to_vec(pre89(c), &pcm(&c, k)).unwrap())
}

/// The new default of [`SEG`] × [`KINDS`] (wide, clicks).
const NEW: [[&str; 2]; 5] = [
    [
        "65a44aca70b717ae6606569cfa119acc",
        "8107565343b058f22b961f3c31d53d4c",
    ], // V1 44.1 st
    [
        "0577f0829b36831e4cd1f664587c6ae4",
        "da01e2096a20990128149f9af70639d1",
    ], // V1 48 st
    [
        "96a34dc0c8e5cc5842a67acd9067d435",
        "54290cab55add5f7179e906fad017efd",
    ], // V1 44.1 mono
    [
        "5ec0857e307df6f5b8a6f335edbe34cd",
        "346d90761439df847611d598ed8d9d4c",
    ], // V1 32 st
    [
        "7a99dc3f8ecc6a57b9b15666dd2f3c31",
        "e91654c9978333af1647d7d68650b60e",
    ], // V1 48 mono
];

/// main's default: [`SEG`] then [`KEEP`], each × [`KINDS`].
const MAIN: [[&str; 2]; 9] = [
    [
        "d28be78e5dc001f41ece8a0c8f2d2478",
        "d3a07f6168be6ec03dcc7d5022fb9c32",
    ], // V1 44.1 st
    [
        "587113b54d72056b910f28e3b93b8de8",
        "d9b86f07ac4434d4722b05853ede388f",
    ], // V1 48 st
    [
        "baf386e0a2020acf107ef3b2090bf250",
        "ba851ebba7df9147b6eb758e685e4a3a",
    ], // V1 44.1 mono
    [
        "c4293eade87872ba35ad23b0012886fc",
        "e7b3d5f05b856cbc5a0c94f55d296116",
    ], // V1 32 st
    [
        "42334b29b98805464ddbca62d9bb5f39",
        "aa108f2f976b06e251ebc7d9413089d3",
    ], // V1 48 mono
    [
        "29b61558ed911553f23584db9bd192d6",
        "77b13626f12a258b00af1fad88f9bc09",
    ], // V0 st
    [
        "2df7d5dcd1bc2c612be48f5948f972cd",
        "94be6165dd2e18e72fdee8e12152fcf0",
    ], // V2 st
    [
        "2d908519ae79ba9852da06de7ca8e390",
        "208c7cf697d8d5c8f12dc0330359493e",
    ], // CBR 192 st
    [
        "531d0f3dfd139723d1463bd99ec58e90",
        "1a70bbcffd96bbebd81c0b8268f0862b",
    ], // ABR 192 st
];

#[test]
fn e52_v1_default_is_g10() {
    for (i, &p) in SEG.iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            let got = fp(g10(p), k);
            assert_eq!(got, NEW[i][j], "{p:?} {k:?}");
            assert_ne!(got, MAIN[i][j], "{p:?} {k:?}: still main's bytes");
        }
    }
}

#[test]
fn e52_off_switch_is_main() {
    for (i, &p) in SEG.iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            assert_eq!(fp(off(p), k), MAIN[i][j], "{p:?} {k:?}");
        }
    }
}

#[test]
fn e52_other_modes_keep_main() {
    for (i, &p) in KEEP.iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            assert_eq!(fp(config(p), k), MAIN[SEG.len() + i][j], "{p:?} {k:?}");
            // The off switch touches only V1.
            assert_eq!(fp(off(p), k), MAIN[SEG.len() + i][j], "{p:?} {k:?} off");
        }
    }
}

/// The streaming `Encoder` keeps no input, so V1 there codes once: the off path's bytes
/// (with the same placeholder tag written over the first frame as `encode_to_vec`).
#[test]
fn e52_streaming_codes_once_as_the_off_path() {
    for (i, &p) in SEG.iter().enumerate().take(3) {
        for (j, &k) in KINDS.iter().enumerate() {
            let mut c = config(p);
            let x = pcm(&c, k);
            c.info_tag = InfoTagMode::Placeholder;
            let mut enc = Encoder::new(pre89(c)).unwrap();
            let mut out = Vec::new();
            for piece in x.chunks(4410) {
                enc.push(piece).unwrap();
                enc.drain_into(&mut out);
            }
            enc.flush().unwrap();
            enc.drain_into(&mut out);
            let tag = enc.info_frame().unwrap();
            out[..tag.len()].copy_from_slice(tag);
            assert_eq!(md5(&out), MAIN[i][j], "{p:?} {k:?}");
        }
    }
}

/// conformance `c48b::gk_l` (17 §10.18): `L′ + (β·(k/k̄).ln()).round() as i32`.
#[allow(clippy::cast_possible_truncation)]
fn c48b_gk_l(k: f64) -> i32 {
    GK_V1_L_PRIME + (GK_V1_BETA * (k / GK_V1_KBAR).ln()).round() as i32
}

/// The item `L` is the `c48b gk` value at every rate the harness can print (0.1 … 1000 kbps).
#[test]
fn e52_gk_l_matches_std_ln_on_the_grid() {
    assert_eq!(
        (GK_V1_BETA, GK_V1_KBAR, GK_V1_L_PRIME, GK_V1_L1),
        (1000.0, 174.375, -6191, -6078)
    );
    for c in 1..=10_000u32 {
        let k = f64::from(c) / 10.0;
        assert_eq!(gk_v1_item_l(k), c48b_gk_l(k), "k = {k}");
    }
    assert_eq!(gk_v1_item_l(GK_V1_KBAR), GK_V1_L_PRIME);
    assert_eq!(gk_v1_item_l(0.0), GK_V1_L_PRIME);
}

/// T-154 `G10` `pub/G10/li.tsv`: `(k_i, L_i)` of the public 24.
const T154_LI: [(f64, i32); 24] = [
    (166.9, -6235), // acoustic-guitar
    (208.4, -6013), // attack-castanets
    (123.7, -6534), // attack-clapping
    (169.4, -6220), // attack-claves
    (117.2, -6588), // brass-trumpet
    (269.1, -5757), // classical-violin
    (171.7, -6206), // electronic-synth-dialogue
    (206.5, -6022), // jazz-ensemble
    (169.5, -6219), // preecho-glockenspiel
    (240.9, -5868), // speech-applause
    (235.9, -5889), // vocal-choral
    (255.9, -5807), // electronic-retrowave
    (161.0, -6271), // electronic-slipstream
    (91.3, -6838),  // piano-regret
    (268.1, -5761), // piano-vampire
    (305.3, -5631), // rock-fight-them
    (319.9, -5584), // rock-metal-better-future
    (319.0, -5587), // rock-metal-boss-battle
    (270.6, -5752), // rock-theme-song
    (180.2, -6158), // strings-violin-solo
    (90.5, -6847),  // vocal-solo-english
    (95.2, -6796),  // vocal-solo-tagalog-a
    (79.9, -6971),  // vocal-solo-tagalog-b
    (67.2, -7145),  // vocal-solo-vocalise
];

#[test]
fn e52_gk_l_is_t154_g10() {
    for (k, l) in T154_LI {
        assert_eq!(gk_v1_item_l(k), l, "k = {k}");
    }
}

/// `round_tenth` = the harness's `format!("{:.1}")` read back, ties included (`n/4`), and the
/// rate formula on byte counts of 2 s … 4 min items (44.1 and 48 kHz).
#[test]
fn e52_rate_rounding_is_the_harness_print() {
    let harness = |x: f64| -> f64 { format!("{x:.1}").parse().unwrap() };
    for n in 1..=4000u32 {
        let x = f64::from(n) / 4.0;
        assert_eq!(round_tenth(x).to_bits(), harness(x).to_bits(), "{x}");
        let y = f64::from(n) * 0.0731 + 0.05;
        assert_eq!(round_tenth(y).to_bits(), harness(y).to_bits(), "{y}");
    }
    for (rate, frames) in [
        (44_100u32, 88_200u64),
        (48_000, 11_520_000),
        (44_100, 9_261_000),
    ] {
        for bytes in (1_000..2_000_000u64).step_by(997) {
            let dur = frames as f64 / f64::from(rate);
            let x = bytes as f64 * 8.0 / dur.max(1e-9) / 1000.0;
            assert_eq!(
                item_kbps_tenth(bytes, frames, rate).to_bits(),
                harness(x).to_bits()
            );
        }
    }
}

/// The T-154 `G10` steps spelled out with the experiment flags: the AD first pass
/// (`vbr_seg_v1` 192, `vbr_dhgr`, `vbr_l` −6078) → `k_i` → the AD second pass at `L_i`.
#[cfg(feature = "experiments")]
#[test]
fn e52_default_is_t154_g10_spelled_out() {
    for &p in &SEG {
        for &k in &KINDS {
            let mut ad = off(p);
            ad.overrides.vbr_seg_v1 = 192;
            ad.overrides.vbr_dhgr = true;
            ad.overrides.vbr_l = Some(GK_V1_L1);
            let x = pcm(&ad, k);
            let first = encode_to_vec(pre89(ad), &x).unwrap();
            let frames = (x.len() / usize::from(ad.channels)) as u64;
            let ki = item_kbps_tenth(first.len() as u64, frames, ad.sample_rate);
            ad.overrides.vbr_l = Some(gk_v1_item_l(ki));
            // An explicit `vbr_l` codes once (the calibration knob), with or without the switch.
            let second = encode_to_vec(pre89(ad), &x).unwrap();
            ad.overrides.no_vbr_v1_gk = false;
            assert_eq!(
                encode_to_vec(pre89(ad), &x).unwrap(),
                second,
                "{p:?} {k:?} explicit L"
            );
            assert_eq!(md5(&second), fp(g10(p), k), "{p:?} {k:?}");
        }
    }
}
