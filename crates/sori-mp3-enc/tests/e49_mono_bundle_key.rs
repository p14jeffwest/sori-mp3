//! Task E-49 (C54 of R-43, D-0324 ③·D-0325 ③·D-0326·D-0328): a mono CBR stream takes the
//! stereo bundle of its key in `MONO_BUNDLE_KEY` — mono 64 → 128 (T-148 `m64-r`, Sm-128),
//! mono 80 → 160 (T-148 `m80-r`), mono 96 → 192 without ATH −6 and PDG96 (T-151 A, D-0331),
//! mono 112 → 128 (T-149 `g`) — less S2's two-channel parts.
//! `Overrides::no_mono_bundle_key` (both builds) gives main's bytes before E-49.
//!
//! Both builds: the new mono 64·80·112 fingerprints (two signals, 44.1 kHz), the off path =
//! main, other mono rates and stereo = main with the switch on or off, ABR mono 80 = main.
//! With `experiments`: the default = the off path with the T-148 flags.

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
const KINDS: [Kind; 2] = [Kind::Wide, Kind::Clicks];
/// The mono key rows (`MONO_BUNDLE_KEY`).
const KEYED: [u16; 4] = [64, 80, 96, 112];

fn pcm(k: Kind, fs: u32, nch: u8) -> Vec<f32> {
    sig::signal(k, fs, usize::from(nch), SECS)
}

fn cfg(nch: u8, mode: RateMode, off: bool) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, nch, 128);
    c.mode = mode;
    c.overrides.no_mono_bundle_key = off;
    c
}

fn cbr(nch: u8, kbps: u16, off: bool) -> EncoderConfig {
    cfg(nch, RateMode::Cbr { kbps }, off)
}

fn fp(c: EncoderConfig, k: Kind) -> String {
    md5(&encode_to_vec(pre89(c), &pcm(k, c.sample_rate, c.channels)).unwrap())
}

/// New default (this branch): mono [64, 80, 96, 112] × [`KINDS`].
const FP_NEW: [[&str; 2]; 4] = [
    [
        "d16bd5728cbcafbab47ac186f8928d22",
        "2222cffe6c4e7b65e9d446b036e37bc7",
    ],
    [
        "9321856b5e012c44f732c7e92d9209f9",
        "a912bd9e40c325ecbcc22ac77c136ec8",
    ],
    [
        "b19c356997d816324ea2300e3b0401ab",
        "45946359babb4d2ce9b503528df06208",
    ],
    [
        "84374e950945fb6855e5e9f65223dd84",
        "6d8199fe11d75ed892c3b064d0def768",
    ],
];

/// main before E-49 (`79d420b`): mono [64, 80, 96, 112] × [`KINDS`].
const MAIN_KEYED: [[&str; 2]; 4] = [
    [
        "46f7e3547feaae8b3e4175897cc07a7a",
        "7105969a624b2c46bbeb38b55ce7c8d3",
    ],
    [
        "e090302f4ead189eb82c99203087782b",
        "85d67d5d0214ae91ebf87a0f06ffc65e",
    ],
    [
        "c93e00df100677b845bdc702d16bde19",
        "18b74d430b7099bf35ec6d823ccaa7ac",
    ],
    [
        "57d9a5079ae060ee2320ed959ebec416",
        "8254af8021c0904365d5b10e7cbcb60c",
    ],
];

/// The outside rows: (channels, mode).
const OUTSIDE: [(u8, RateMode); 7] = [
    (1, RateMode::Cbr { kbps: 48 }),
    (1, RateMode::Cbr { kbps: 128 }),
    (1, RateMode::Cbr { kbps: 160 }),
    (2, RateMode::Cbr { kbps: 80 }),
    (2, RateMode::Cbr { kbps: 128 }),
    (2, RateMode::Cbr { kbps: 160 }),
    (1, RateMode::Abr { kbps: 80 }),
];

/// main before E-49 (`79d420b`): [`OUTSIDE`] × [`KINDS`].
const MAIN_OUTSIDE: [[&str; 2]; 7] = [
    [
        "6f5b9b072b3220f026c3e8a02faf5579",
        "8a738176e6457467c917379109d35b7f",
    ],
    [
        "e01fa6d15cb77a41b3708beb52d9b3b7",
        "6ac46125406f6ce44d3d0bfaff991d82",
    ],
    [
        "8cf4b7d48eeb63335cfef75120c9a28e",
        "7a53317fd2dc622c09aa3dc88a0771b0",
    ],
    [
        "7f93c111769dca52e1fa83656534eebf",
        "0f913fa8eaceac873441c552c021eaed",
    ],
    [
        "27e184fdbd022c03230d362dd4473007",
        "ff78773afd58653c373c8f49e6b25218",
    ],
    [
        "c4303af96d0372f2e9d3749193222e84",
        "24c46cc6aeaf84e29a0636f48ac84a8b",
    ],
    [
        "98e0cc2bb67e3d02a829699a70fd031b",
        "4ab571c46d0087d28fba188e0547d421",
    ],
];

/// The new mono 64·80·112 fingerprints.
#[test]
fn new_mono_keyed_fingerprints() {
    for (i, &kbps) in KEYED.iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            assert_eq!(
                fp(cbr(1, kbps, false), k),
                FP_NEW[i][j],
                "mono {kbps} {k:?}"
            );
        }
    }
}

/// The off switch gives main's mono 64·80·112 bytes, and the key changes them.
#[test]
fn off_switch_is_main() {
    for (i, &kbps) in KEYED.iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            assert_eq!(
                fp(cbr(1, kbps, true), k),
                MAIN_KEYED[i][j],
                "mono {kbps} {k:?}"
            );
            assert_ne!(FP_NEW[i][j], MAIN_KEYED[i][j], "mono {kbps} {k:?}");
        }
    }
}

/// Other mono rates, stereo and ABR mono 80 = main, the switch on or off.
#[test]
fn outside_rows_are_main() {
    for (i, &(nch, mode)) in OUTSIDE.iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            for off in [false, true] {
                assert_eq!(
                    fp(cfg(nch, mode, off), k),
                    MAIN_OUTSIDE[i][j],
                    "{nch} ch {mode:?} {k:?} off {off}"
                );
            }
        }
    }
}

/// Prints the fingerprints (`cargo test -p sori-mp3-enc --test e49_mono_bundle_key -- --ignored
/// --nocapture`): the rows of [`FP_NEW`], [`MAIN_KEYED`] (the off path) and [`MAIN_OUTSIDE`].
#[test]
#[ignore = "fingerprint dump"]
fn dump() {
    for off in [false, true] {
        for &kbps in &KEYED {
            let r: Vec<String> = KINDS.iter().map(|&k| fp(cbr(1, kbps, off), k)).collect();
            println!("keyed off={off} {kbps}: {r:?}");
        }
    }
    for &(nch, mode) in &OUTSIDE {
        let r: Vec<String> = KINDS
            .iter()
            .map(|&k| fp(cfg(nch, mode, false), k))
            .collect();
        println!("outside {nch} {mode:?}: {r:?}");
    }
}

/// With `experiments`: the new default = the off path with the T-148/T-149/T-151 flags written
/// as overrides (B4 + r3 + C29, and C39 4 + C41 `hf-cap:10` at the 160 key, PDG at the 128 key;
/// at the 96 row T-151 A: `--no-96-bundle`, B4 without ATH −6, C29, C39 4, C41 `hf-cap:10`,
/// g0, C46 `rule:6,4,0,1`).
#[cfg(feature = "experiments")]
#[test]
fn default_is_t148_flags() {
    use sori_mp3_enc::lab::{
        AthShape, HfBand, NsProfile, NsScale, PmCap, PreGateHf, SfRepr, SfSmooth, ShortDrawRule,
        ShortReservoirDraw, Tonality,
    };
    for &kbps in &KEYED {
        let mut c = cbr(1, kbps, true);
        let o = &mut c.overrides;
        o.sf_smooth = SfSmooth::Scfsi { margin_tenths: 30 };
        o.sf_repr = SfRepr::Bits;
        o.ns_profile = NsProfile::Table(NsScale::Full);
        if kbps != 96 {
            o.ath_offset_db = -6;
        }
        o.short_reservoir_draw = ShortReservoirDraw::Rule(ShortDrawRule {
            rho: if kbps == 96 { 6 } else { 4 },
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
        o.gg_shift = 4;
        if kbps == 80 {
            o.ath_shape = AthShape::HfCap(10);
        } else if kbps == 96 {
            o.no_96_bundle = true;
            o.ath_shape = AthShape::HfCap(10);
            o.hf_cap_attack_guard = Some(0);
        } else {
            o.tonality = Some(Tonality::PredMdct);
            o.pm_cap = Some(PmCap::TbFloor(2));
            o.energy_match = 10;
        }
        for &k in &KINDS {
            assert_eq!(fp(c, k), fp(cbr(1, kbps, false), k), "mono {kbps} {k:?}");
        }
    }
}
