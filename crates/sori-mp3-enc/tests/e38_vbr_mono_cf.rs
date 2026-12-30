//! Task E-38 (counterfactual of C43, D-0294 ③): two mono-only VBR knobs behind
//! `experiments` — `Overrides::vbr_l_mono` (`ΔL_mono`, added to the step's `L` of a mono
//! stream) and `Overrides::vbr_mono_seg_old` (a mono stream keys on the table before E-35,
//! V4 → 112, V6 → 80). Both builds: the default VBR bytes V0–V9 (mono and stereo) are main's.
//! With `experiments`: stereo ignores both knobs, `ΔL_mono` is `vbr_l = L_v + ΔL`, the old
//! key plus `ΔL = L_v(E-34) − L_v` gives the pre-E-35 mono bytes (`7e23a01`), and the knobs
//! are refused outside VBR.

#![allow(clippy::cast_precision_loss)]

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;
#[path = "e21_signals.rs"]
mod sig;

use e09a::md5;
use sig::Kind;
use sori_mp3_enc::lab::{EncoderConfig, RateMode};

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

fn pcm(nch: usize) -> Vec<f32> {
    sig::signal(Kind::Wide, 44_100, nch, SECS)
}

fn vbr(nch: u8, v: u8) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, nch, 128);
    c.mode = RateMode::Vbr { quality: v };
    // E-51 (D-0341): fingerprints predate the T-155 rows of V3·V4·V7·V8·V9; pin the off
    // path (`e51_vbr_t155` pins the new bytes).
    c.overrides.no_vbr_t155 = true;
    c.overrides.no_v5_t158 = true;
    // Fingerprints predate E-44 (V6 mono column, L_V[6] −2209); pin the off path.
    c.overrides.no_v6_mono_column = true;
    // E-48 (C53): V7's fingerprints predate the 96 segment; pin its off path too.
    c.overrides.no_v7_seg96 = true;
    // Fingerprints predate E-47 (V4·V6 C44 default); pin the off paths (`e47_c44_default`
    // pins the new bytes).
    c.overrides.no_v4_c44 = true;
    c.overrides.no_v6_c44 = true;
    // E-52 (C52): V1's fingerprints predate the two-pass G10 default; pin its off path.
    c.overrides.no_vbr_v1_gk = true;
    c
}

/// main `e69b0d1` default VBR V0…V9 at 44.1 kHz on the wide signal: mono, stereo.
const FP_MAIN: [[&str; 10]; 2] = [
    [
        "fafae2add9feca37c24e08eba756976f",
        "baf386e0a2020acf107ef3b2090bf250",
        "f5d9a2f07715dfa8d650a61acf685016",
        "fb05a1330052a4857b8d8a86ecbed93f",
        "a7c24a5b583b353dd0dfa59ac7fbac17",
        "97f4c373685d0826a4ab71116f3a4f1c",
        "fa7c768f34399fcb49c251740fe4b96b",
        "e685fbfeb9132f4b01414ff315ff99fc",
        "117a3880150827929e4649763efe732e",
        "2f6848229a7f8231dac461ab7bcaad96",
    ],
    [
        "29b61558ed911553f23584db9bd192d6",
        "d28be78e5dc001f41ece8a0c8f2d2478",
        "2df7d5dcd1bc2c612be48f5948f972cd",
        "d32415ae71dec5a7fb9681a7e8ff0db7",
        "7bc00bdc72a9fb1b882fb5cfcc122811",
        "e9d43a867b018b107157f00c2afe389d",
        "5c9f96a1d5a1bdefc236c8b5c6e87d91",
        "18ecd01d197289d84cec35ab1e4b4a32",
        "7bafdb1c914b22bb3df9c8dbca416a57",
        "4774650d450afc4d6b0c247cea03ceb1",
    ],
];

#[test]
fn e38_default_vbr_is_main() {
    for (i, nch) in [1u8, 2].into_iter().enumerate() {
        let x = pcm(usize::from(nch));
        for v in 0..10u8 {
            let got = md5(&encode_to_vec(pre89(vbr(nch, v)), &x).unwrap());
            assert_eq!(got, FP_MAIN[i][usize::from(v)], "{nch} ch V{v}");
        }
    }
}

#[test]
#[ignore = "fingerprint dump"]
fn dump_e38() {
    for nch in [1u8, 2] {
        let x = pcm(usize::from(nch));
        let row: Vec<String> = (0..10u8)
            .map(|v| md5(&encode_to_vec(pre89(vbr(nch, v)), &x).unwrap()))
            .collect();
        println!("{nch} ch {row:?}");
    }
}

#[cfg(feature = "experiments")]
mod knobs {
    use super::*;
    use sori_mp3_enc::{
        lab::{Feature, L_V_E43 as L_V},
        EncodeError,
    };

    /// `7e23a01` (the parent of E-35's merge): mono V4, V6 default VBR on the wide signal.
    const FP_E34_MONO: [(u8, &str); 2] = [
        (4, "5feb36dbd764868593b01a236786c748"),
        (6, "5928bfc6c5a750922104b47427cfa573"),
    ];

    /// `L_V[4]`, `L_V[6]` before E-35 (T-129 ⓞ).
    const L_E34: [(u8, i32); 2] = [(4, -4643), (6, -2714)];

    fn with(mut c: EncoderConfig, dl: i32, old: bool) -> EncoderConfig {
        c.overrides.vbr_l_mono = dl;
        c.overrides.vbr_mono_seg_old = old;
        c
    }

    /// Stereo streams ignore both knobs (V0…V9).
    #[test]
    fn e38_stereo_unchanged() {
        let x = pcm(2);
        for v in 0..10u8 {
            let want = encode_to_vec(pre89(vbr(2, v)), &x).unwrap();
            let got = encode_to_vec(pre89(with(vbr(2, v), -736, true)), &x).unwrap();
            assert_eq!(got, want, "V{v}");
        }
    }

    /// `ΔL_mono` = the calibration knob at `L_v + ΔL` (mono), and it moves the bytes.
    #[test]
    fn e38_dl_mono_is_shifted_l() {
        let x = pcm(1);
        for v in [4u8, 6] {
            let got = encode_to_vec(pre89(with(vbr(1, v), -500, false)), &x).unwrap();
            let mut c = vbr(1, v);
            c.overrides.vbr_l = Some(L_V[usize::from(v)] - 500);
            assert_eq!(got, encode_to_vec(pre89(c), &x).unwrap(), "V{v}");
            assert_ne!(
                got,
                encode_to_vec(pre89(vbr(1, v)), &x).unwrap(),
                "V{v} moved"
            );
            // On top of an explicit `vbr_l`.
            let mut c = with(vbr(1, v), 300, false);
            c.overrides.vbr_l = Some(-4000);
            let mut d = vbr(1, v);
            d.overrides.vbr_l = Some(-3700);
            assert_eq!(
                encode_to_vec(pre89(c), &x).unwrap(),
                encode_to_vec(pre89(d), &x).unwrap()
            );
        }
    }

    /// The old key plus the old `L` gives the pre-E-35 mono stream (`7e23a01`).
    #[test]
    fn e38_old_key_and_l_is_e34_mono() {
        let x = pcm(1);
        for ((v, fp), (_, l_old)) in FP_E34_MONO.into_iter().zip(L_E34) {
            let dl = l_old - L_V[usize::from(v)];
            let got = encode_to_vec(pre89(with(vbr(1, v), dl, true)), &x).unwrap();
            assert_eq!(md5(&got), fp, "V{v}");
        }
    }

    /// The knobs are VBR only; `|ΔL| ≤ 4096`.
    #[test]
    fn e38_knobs_refused_outside_vbr() {
        let x = pcm(1);
        let bad = Err(EncodeError::Unsupported(Feature::VbrRef));
        let cbr = EncoderConfig::cbr(44_100, 1, 128);
        assert_eq!(
            encode_to_vec(pre89(with(cbr, -100, false)), &x).map(|_| ()),
            bad
        );
        assert_eq!(
            encode_to_vec(pre89(with(cbr, 0, true)), &x).map(|_| ()),
            bad
        );
        let mut abr = cbr;
        abr.mode = RateMode::Abr { kbps: 128 };
        assert_eq!(
            encode_to_vec(pre89(with(abr, -100, false)), &x).map(|_| ()),
            bad
        );
        assert_eq!(
            encode_to_vec(pre89(with(vbr(1, 4), 5000, false)), &x).map(|_| ()),
            bad
        );
        assert!(encode_to_vec(pre89(with(vbr(1, 4), 4096, false)), &x).is_ok());
    }
}

/// Mono V4: the 112 and 128 keys are one bundle (the old key alone changes no byte — only
/// `L` moved); mono V6: 80 and 96 are not (the old key alone moves the bytes).
#[cfg(feature = "experiments")]
#[test]
fn e38_old_key_alone_mono() {
    let x = pcm(1);
    for (v, same) in [(4u8, true), (6, false)] {
        let mut c = vbr(1, v);
        c.overrides.vbr_mono_seg_old = true;
        let a = encode_to_vec(pre89(c), &x).unwrap();
        let b = encode_to_vec(pre89(vbr(1, v)), &x).unwrap();
        assert_eq!(a == b, same, "V{v}");
    }
}
