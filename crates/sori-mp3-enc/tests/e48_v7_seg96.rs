//! Task E-48 (C53, R-43 A96, D-0321 ⑤·D-0323): the VBR V7 default moves to the 96 segment
//! (`SEG_V[7]` 64 → 96 — the 96 bundle's 32 kHz stream and ②b band in place of the 64 key's
//! LSF 24 kHz / 11.3 kHz band) with R-43 A96's noise target (D-0326 ②: `L_V[7]` −1659 and
//! the mono column `L_V_MONO[7]` −495); no C44 row at V7. `Overrides::no_v7_seg96` (both
//! builds) gives the V7 bytes before E-48 (`SEG_V7_OFF` 64, `L_V_E47[7]`, no mono column). Every other step, CBR and ABR are
//! unchanged.
//!
//! Both builds: the new V7 fingerprints (mono and stereo, two signals), the off path = main
//! V7 (`997c197`, = the E-44 `FP_MAIN` V7 column), the knob leaves V0–V6·V8·V9, CBR and ABR
//! alone, and the stream rate of V7 (32 kHz new, 22.05 kHz off, mono at the input rate).

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;
#[path = "e21_signals.rs"]
mod sig;

use e09a::md5;
use sig::Kind;
// E-51: the tables before E-51 (the off path `no_vbr_t155`; `e51_vbr_t155` checks the new ones).
use sori_mp3_enc::lab::{
    EncoderConfig, RateMode, L_V_E47, L_V_E50 as L_V, L_V_MONO_E50 as L_V_MONO, SEG_V7_OFF,
    SEG_V_E50 as SEG_V,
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

const SECS: f32 = 2.0;
const KINDS: [Kind; 2] = [Kind::Wide, Kind::Clicks];

/// `L_V[7]` of this task (D-0326 ②, R-43 A96; public-24 mean kbps = main V7).
const L7: i32 = -1659;

fn pcm(k: Kind, nch: u8) -> Vec<f32> {
    sig::signal(k, 44_100, usize::from(nch), SECS)
}

fn vbr(nch: u8, v: u8, off: bool) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, nch, 128);
    c.mode = RateMode::Vbr { quality: v };
    // E-51 (D-0341): fingerprints predate the T-155 rows of V3·V4·V7·V8·V9; pin the off
    // path (`e51_vbr_t155` pins the new bytes).
    c.overrides.no_vbr_t155 = true;
    c.overrides.no_v5_t158 = true;
    c.overrides.no_v7_seg96 = off;
    c
}

fn fp(c: EncoderConfig, k: Kind) -> String {
    md5(&encode_to_vec(c, &pcm(k, c.channels)).unwrap())
}

/// New default V7 (this branch): [mono, stereo] × [`KINDS`].
const FP_V7: [[&str; 2]; 2] = [
    [
        "97739766156e43761ff96ae07f93b410",
        "2747b579e7af4f606b7eea0c8886fe24",
    ],
    [
        "18b16c5acdf022b0e94a2226a5b0edab",
        "a138f5c6493ece15a765501d7cd12c9e",
    ],
];

/// main V7 (the off path): [mono, stereo] × [`KINDS`] — E-44's `FP_MAIN` V7 column.
const FP_MAIN_V7: [[&str; 2]; 2] = [
    [
        "e685fbfeb9132f4b01414ff315ff99fc",
        "32b2b20f566afecb1efcef8e6a971ec7",
    ],
    [
        "18ecd01d197289d84cec35ab1e4b4a32",
        "af07a997e7863a1bb0e72e5d746bcb8a",
    ],
];

#[test]
fn e48_table_cells() {
    assert_eq!(SEG_V, [224, 160, 160, 128, 128, 96, 96, 96, 56, 48]);
    assert_eq!(SEG_V7_OFF, 64);
    assert_eq!(L_V[7], L7);
    assert_eq!(L_V_E47[7], -3603);
    assert_eq!(L_V_MONO[7], -495);
    for v in (0..10).filter(|&v| v != 7) {
        assert_eq!(L_V[v], L_V_E47[v], "V{v}");
    }
}

/// The new V7 default: pinned bytes, and it moved from the off path (mono and stereo).
#[test]
fn e48_default_v7_fingerprints() {
    for (i, nch) in [1u8, 2].into_iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            let got = fp(vbr(nch, 7, false), k);
            assert_eq!(got, FP_V7[i][j], "{nch} ch V7 {k:?}");
            assert_ne!(got, FP_MAIN_V7[i][j], "{nch} ch V7 {k:?} moved");
        }
    }
}

/// The off path = main V7 (mono and stereo, both signals).
#[test]
fn e48_off_path_is_main_v7() {
    for (i, nch) in [1u8, 2].into_iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            assert_eq!(fp(vbr(nch, 7, true), k), FP_MAIN_V7[i][j], "{nch} ch {k:?}");
        }
    }
}

/// The knob leaves every other VBR step alone.
#[test]
fn e48_other_steps_ignore_the_knob() {
    for nch in [1u8, 2] {
        for v in (0..10u8).filter(|&v| v != 7) {
            let k = Kind::Wide;
            assert_eq!(
                fp(vbr(nch, v, false), k),
                fp(vbr(nch, v, true), k),
                "{nch} ch V{v}"
            );
        }
    }
}

/// CBR and ABR ignore the knob (64 and 96 — the two keys V7 moves between).
#[test]
fn e48_cbr_abr_untouched() {
    for nch in [1u8, 2] {
        for mode in [
            RateMode::Cbr { kbps: 64 },
            RateMode::Cbr { kbps: 96 },
            RateMode::Abr { kbps: 80 },
            RateMode::Abr { kbps: 96 },
        ] {
            let mut c = EncoderConfig::cbr(44_100, nch, 128);
            c.mode = mode;
            let mut d = c;
            d.overrides.no_v7_seg96 = true;
            assert_eq!(fp(c, Kind::Wide), fp(d, Kind::Wide), "{nch} ch {mode:?}");
        }
    }
}

/// The stream rate: new V7 = the 96 segment's 32 kHz (44.1 and 48 kHz stereo), off = the 64
/// key's LSF half rate; mono stays at the input rate either way; V6 and V8 are untouched.
#[test]
fn e48_stream_rates() {
    for (fs, half) in [(44_100u32, 22_050u32), (48_000, 24_000)] {
        let rate = |nch: u8, v: u8, off: bool| {
            let mut c = vbr(nch, v, off);
            c.sample_rate = fs;
            c.stream_sample_rate().unwrap()
        };
        assert_eq!(rate(2, 7, false), 32_000, "{fs}");
        assert_eq!(rate(2, 7, true), half, "{fs}");
        assert_eq!(rate(1, 7, false), fs, "{fs}");
        assert_eq!(rate(1, 7, true), fs, "{fs}");
        for off in [false, true] {
            assert_eq!(rate(2, 6, off), 32_000, "{fs} V6");
            assert_eq!(rate(2, 8, off), half, "{fs} V8");
        }
    }
}

#[test]
#[ignore = "fingerprint dump"]
fn dump_e48() {
    for nch in [1u8, 2] {
        for &k in &KINDS {
            println!("{nch} {k:?} new {}", fp(vbr(nch, 7, false), k));
            println!("{nch} {k:?} off {}", fp(vbr(nch, 7, true), k));
        }
    }
}
