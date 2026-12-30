//! Task E-43 (D-0307 ③·D-0310): the CBR 96 default is T-138 G1a — PDG (Ⓟ+a2, C39 4, C40
//! 1 dB) plus the C40 reservoir gate `em_resv_gate 1` — on the 32 kHz stream of a 44.1/48 kHz
//! stereo input and on a mono 44.1/48 kHz input. Both builds:
//!
//! - the new default ≠ main and = [`G1A`]; with `no_96_bundle` it is main's bytes again;
//! - every other probed stream keeps main's bytes: CBR at the other rates, a native
//!   32 kHz input, a stereo explicit 44.1 kHz output, ABR 80…192 (E-42's inheritance stays on CBR 96's
//!   *former* fills; ABR 80 is the pre-E-42 path since E-46) and VBR V0–V9;
//! - with `experiments`: the default = T-138 G1a's values given explicitly.
//!
//! [`MAIN`] = main `579524b` ([`dump_main`] uses only API main has); [`G1A`] was taken with
//! this change ([`dump_g1a`]). Input: `e21_signals.rs` (2 s, wide and clicks).

#![cfg(feature = "resample")]

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;
#[path = "e21_signals.rs"]
mod sig;

use e09a::md5;
use sig::{signal, Kind};
use sori_mp3_enc::lab::{EncoderConfig, RateMode, RateSelect};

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

/// A probed stream: input rate, channels, mode, explicit output rate.
#[derive(Clone, Copy, Debug)]
struct Probe(u32, u8, RateMode, Option<u32>);

const fn cbr(fs: u32, ch: u8, kbps: u16) -> Probe {
    Probe(fs, ch, RateMode::Cbr { kbps }, None)
}

const fn abr(kbps: u16) -> Probe {
    Probe(44_100, 2, RateMode::Abr { kbps }, None)
}

const fn vbr(quality: u8) -> Probe {
    Probe(44_100, 2, RateMode::Vbr { quality }, None)
}

/// The streams G1a takes: stereo CBR 96 from 44.1/48 kHz (the 32 kHz stream) and mono CBR
/// 96 at 44.1/48 kHz.
const SEG: [Probe; 4] = [
    cbr(44_100, 2, 96),
    cbr(48_000, 2, 96),
    cbr(44_100, 1, 96),
    cbr(48_000, 1, 96),
];

/// Streams that keep main's bytes.
const OUT: [Probe; 23] = [
    cbr(44_100, 2, 64),
    cbr(44_100, 2, 80),
    cbr(44_100, 2, 112),
    cbr(44_100, 2, 128),
    cbr(44_100, 2, 160),
    cbr(44_100, 2, 192),
    cbr(32_000, 2, 96),
    Probe(44_100, 2, RateMode::Cbr { kbps: 96 }, Some(44_100)),
    abr(80),
    abr(96),
    abr(112),
    abr(128),
    abr(192),
    vbr(0),
    vbr(1),
    vbr(2),
    vbr(3),
    vbr(4),
    vbr(5),
    vbr(6),
    vbr(7),
    vbr(8),
    vbr(9),
];

fn config(Probe(fs, ch, mode, rate): Probe) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = mode;
    // Fingerprints predate E-44 (V6 mono column, L_V[6] −2209); pin the off path.
    c.overrides.no_v6_mono_column = true;
    // E-48 (C53): V7's fingerprints predate the 96 segment; pin its off path too.
    c.overrides.no_v7_seg96 = true;
    // Fingerprints predate E-47 (V4·V6 C44 default); pin the off paths (`e47_c44_default`
    // pins the new bytes).
    c.overrides.no_v4_c44 = true;
    c.overrides.no_v6_c44 = true;
    // E-50: the ABR 128 fingerprint predates T-146 `d2`; pin its off path.
    c.overrides.no_abr_d2_128_160 = true;
    // E-49 (D-0326·D-0331): mono 96 takes its key row (192 less ATH −6), not G1a — the
    // switch keeps the former bytes (`e49_mono_bundle_key` pins the new ones).
    c.overrides.no_mono_bundle_key = true;
    // E-52 (C52): V1's fingerprints predate the two-pass G10 default; pin its off path.
    c.overrides.no_vbr_v1_gk = true;
    // E-51 (D-0341): VBR fingerprints predate the T-155 rows; pin the off path
    // (`e51_vbr_t155` pins the new bytes).
    c.overrides.no_vbr_t155 = true;
    c.overrides.no_v5_t158 = true;
    match rate {
        Some(r) => c.with_output_rate(RateSelect::Fixed(r)),
        None => c,
    }
}

fn fp(c: EncoderConfig, k: Kind) -> String {
    let x = signal(k, c.sample_rate, usize::from(c.channels), SECS);
    md5(&encode_to_vec(pre89(c), &x).unwrap())
}

/// main `579524b`: [`SEG`] then [`OUT`], each × [`KINDS`] (wide, clicks).
const MAIN: [[&str; 2]; 27] = [
    [
        "2f85ff53a3c1d8d0d2072ee239bd272a",
        "77403eec580fd560cfe2cc0551f346b8",
    ], // Probe(44100, 2, Cbr { kbps: 96 }, None)
    [
        "3139478c94b1ebbfae8d4c522d3d277d",
        "a8a0a453dc4b3835ed460d5e32f2614a",
    ], // Probe(48000, 2, Cbr { kbps: 96 }, None)
    [
        "b8c744ce19b0993386f105932c0bf17e",
        "8c9fd55abbb70492af01ae4de1dafa8c",
    ], // Probe(44100, 1, Cbr { kbps: 96 }, None)
    [
        "ad442e3633348d9edc859e2257088672",
        "c22a1cb7ad69adb3d7bd805a096ad27f",
    ], // Probe(48000, 1, Cbr { kbps: 96 }, None)
    [
        "dd3d151ed0ff7636ca2e8c4508122688",
        "dc39640d311c8b4a0f7b2016fcde8213",
    ], // Probe(44100, 2, Cbr { kbps: 64 }, None)
    [
        "7f93c111769dca52e1fa83656534eebf",
        "0f913fa8eaceac873441c552c021eaed",
    ], // Probe(44100, 2, Cbr { kbps: 80 }, None)
    [
        "58defb5647d1537fe90685aa3d6cb559",
        "0af41061378b1c85574c64d340b0e024",
    ], // Probe(44100, 2, Cbr { kbps: 112 }, None)
    [
        "27e184fdbd022c03230d362dd4473007",
        "ff78773afd58653c373c8f49e6b25218",
    ], // Probe(44100, 2, Cbr { kbps: 128 }, None)
    [
        "c4303af96d0372f2e9d3749193222e84",
        "24c46cc6aeaf84e29a0636f48ac84a8b",
    ], // Probe(44100, 2, Cbr { kbps: 160 }, None)
    [
        "2d908519ae79ba9852da06de7ca8e390",
        "208c7cf697d8d5c8f12dc0330359493e",
    ], // Probe(44100, 2, Cbr { kbps: 192 }, None)
    [
        "f9ea6350e42ac159b5e0ec8211ea54c7",
        "96e8fa8b0699a5f2e5d37f44bc52572a",
    ], // Probe(32000, 2, Cbr { kbps: 96 }, None)
    [
        "5878e16849cf007c1a09a1214b678f8a",
        "a0041dcedd240ecf498dae4bde8a7cb2",
    ], // Probe(44100, 2, Cbr { kbps: 96 }, Some(44100))
    [
        "4dd34802e1f8b742bf9a4f0a6a8bed6e",
        "a390b830f83d76af17277bb4e049dc29",
    ], // Probe(44100, 2, Abr { kbps: 80 }, None)
    [
        "5f8205881cdb1f80893106e042f86b6b",
        "c826d3ddbe668e82a9d567c0a81d5add",
    ], // Probe(44100, 2, Abr { kbps: 96 }, None)
    [
        "816db03002ff07950ed2d028a5f9c72c",
        "ba627f02deea6a71b1b5558d87ae7116",
    ], // Probe(44100, 2, Abr { kbps: 112 }, None)
    [
        "94293f8bc924984a2404b7e8f526c46c",
        "0e0a6d5e589b30bddfa49e4f9a2c6012",
    ], // Probe(44100, 2, Abr { kbps: 128 }, None)
    [
        "531d0f3dfd139723d1463bd99ec58e90",
        "1a70bbcffd96bbebd81c0b8268f0862b",
    ], // Probe(44100, 2, Abr { kbps: 192 }, None)
    [
        "29b61558ed911553f23584db9bd192d6",
        "77b13626f12a258b00af1fad88f9bc09",
    ], // Probe(44100, 2, Vbr { quality: 0 }, None)
    [
        "d28be78e5dc001f41ece8a0c8f2d2478",
        "d3a07f6168be6ec03dcc7d5022fb9c32",
    ], // Probe(44100, 2, Vbr { quality: 1 }, None)
    [
        "2df7d5dcd1bc2c612be48f5948f972cd",
        "94be6165dd2e18e72fdee8e12152fcf0",
    ], // Probe(44100, 2, Vbr { quality: 2 }, None)
    [
        "d32415ae71dec5a7fb9681a7e8ff0db7",
        "ed0ebbb3ae52c11920abebffed592568",
    ], // Probe(44100, 2, Vbr { quality: 3 }, None)
    [
        "7bc00bdc72a9fb1b882fb5cfcc122811",
        "6c454da2344b6aab867a64fe42544301",
    ], // Probe(44100, 2, Vbr { quality: 4 }, None)
    [
        "e9d43a867b018b107157f00c2afe389d",
        "5f2c076e04aa386fac9b7c2e62c04295",
    ], // Probe(44100, 2, Vbr { quality: 5 }, None)
    [
        "5c9f96a1d5a1bdefc236c8b5c6e87d91",
        "290d1f87a393a9c62a72bdb863c48bcd",
    ], // Probe(44100, 2, Vbr { quality: 6 }, None)
    [
        "18ecd01d197289d84cec35ab1e4b4a32",
        "af07a997e7863a1bb0e72e5d746bcb8a",
    ], // Probe(44100, 2, Vbr { quality: 7 }, None)
    [
        "7bafdb1c914b22bb3df9c8dbca416a57",
        "b3e7922e7c7a65aa61582f1e64d3d17b",
    ], // Probe(44100, 2, Vbr { quality: 8 }, None)
    [
        "4774650d450afc4d6b0c247cea03ceb1",
        "48b931b13c2ee85546197c59433d946b",
    ], // Probe(44100, 2, Vbr { quality: 9 }, None)
];

/// This change: [`SEG`] × [`KINDS`].
const G1A: [[&str; 2]; 4] = [
    [
        "45fdd817463f7bb8bbcd2d35b3e32bc0",
        "7f7285602044122b2ed72fdc7ec76bf2",
    ],
    [
        "db5ed7c4dc68beca75bec7ba46cbfc13",
        "d6c15947239b1e9bf1fcc981ceeb98be",
    ],
    [
        "c93e00df100677b845bdc702d16bde19",
        "18b74d430b7099bf35ec6d823ccaa7ac",
    ],
    [
        "d0f0bfb4667037e87fb817c979693c88",
        "d3ed1ab6d817d5efb35238b5e0d75a05",
    ],
];

fn probes() -> impl Iterator<Item = Probe> {
    SEG.into_iter().chain(OUT)
}

#[test]
fn new_default_is_g1a() {
    for (i, p) in SEG.into_iter().enumerate() {
        for (j, k) in KINDS.into_iter().enumerate() {
            let got = fp(config(p), k);
            assert_eq!(got, G1A[i][j], "{p:?} {k:?}");
            assert_ne!(got, MAIN[i][j], "{p:?} {k:?}: not main");
        }
    }
}

#[test]
fn off_switch_is_main() {
    for (i, p) in SEG.into_iter().enumerate() {
        let mut c = config(p);
        c.overrides.no_96_bundle = true;
        for (j, k) in KINDS.into_iter().enumerate() {
            assert_eq!(fp(c, k), MAIN[i][j], "{p:?} {k:?}");
        }
    }
}

/// ABR below 96 left E-42's w4 segment (task E-46, D-0316 ②): its [`MAIN`] row is E-42's
/// w4 bytes, the default now the pre-E-42 path (inheritance and w4 off).
const fn below_w4(p: Probe) -> bool {
    matches!(p.2, RateMode::Abr { kbps } if kbps < 96)
}

#[test]
fn outside_is_main() {
    for (i, p) in OUT.into_iter().enumerate() {
        for (j, k) in KINDS.into_iter().enumerate() {
            let got = fp(config(p), k);
            if below_w4(p) {
                let mut e11c = config(p);
                e11c.overrides.no_abr_inherit = true;
                e11c.overrides.no_abr_w4 = true;
                assert_eq!(got, fp(e11c, k), "{p:?} {k:?}: pre-E-42 path (E-46)");
                assert_ne!(got, MAIN[SEG.len() + i][j], "{p:?} {k:?}: not E-42 w4");
            } else {
                assert_eq!(got, MAIN[SEG.len() + i][j], "{p:?} {k:?}");
            }
        }
    }
}

#[test]
fn deterministic() {
    let c = config(SEG[0]);
    assert_eq!(fp(c, Kind::Clicks), fp(c, Kind::Clicks));
}

/// The default = T-138 G1a's encoder values given explicitly (on top of `no_96_bundle`,
/// which keeps the fill out so only the explicit values act).
#[cfg(feature = "experiments")]
#[test]
fn default_is_explicit_g1a() {
    use sori_mp3_enc::lab::{PmCap, Tonality};
    for (i, p) in SEG.into_iter().enumerate() {
        let mut c = config(p);
        let o = &mut c.overrides;
        o.no_96_bundle = true;
        o.tonality = Some(Tonality::PredMdct);
        o.pm_cap = Some(PmCap::TbFloor(2));
        o.gg_shift = 4;
        o.energy_match = 10;
        o.em_resv_gate = 1;
        for (j, k) in KINDS.into_iter().enumerate() {
            assert_eq!(fp(c, k), G1A[i][j], "{p:?} {k:?}");
        }
    }
}

#[test]
#[ignore = "fingerprint dump (main's API only)"]
fn dump_main() {
    for p in probes() {
        let row: Vec<String> = KINDS.into_iter().map(|k| fp(config(p), k)).collect();
        println!("    [\"{}\", \"{}\"], // {p:?}", row[0], row[1]);
    }
}

#[test]
#[ignore = "fingerprint dump"]
fn dump_g1a() {
    for p in SEG {
        let row: Vec<String> = KINDS.into_iter().map(|k| fp(config(p), k)).collect();
        println!("    [\"{}\", \"{}\"], // {p:?}", row[0], row[1]);
    }
}
