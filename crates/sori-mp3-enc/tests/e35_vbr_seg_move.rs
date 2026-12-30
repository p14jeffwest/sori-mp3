//! Task E-35 (C43 — R-34 §5.1, design 17 §10.2 (i), D-0282 ③·D-0289): VBR V4 runs the 128
//! segment (`SEG_V[4]` = 128) and V6 the 96 one (`SEG_V[6]` = 96: 32 kHz stream, 15.1 kHz,
//! ②b), each with a recalibrated `L_v`. Only V4·V6 change bytes; the other steps, every
//! CBR rate and ABR keep theirs (the earlier fingerprint tests, unchanged). Here: the new
//! V4·V6 fingerprints, and — with `experiments` — that V4/V6's audio frames are V3/V5's
//! with the `L` replaced (the move is the segment key plus `L_v`, nothing else).

#![allow(clippy::cast_precision_loss)]

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;
#[path = "e21_signals.rs"]
mod sig;
#[path = "e22_signals.rs"]
mod sig22;

use e09a::md5;
use sig::Kind;
use sig22::Attack;
// E-51: the tables before E-51 (the off path `no_vbr_t155`; `e51_vbr_t155` checks the new ones).
use sori_mp3_enc::lab::{EncoderConfig, RateMode, L_V_E43, SEG_V_E50 as SEG_V};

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

const SECS: f32 = 3.0;

/// The signals of `e11c_abr.rs`'s VBR fingerprints: wide band, castanets, near-mono.
fn pcm(kind: u8, fs: u32, nch: usize) -> Vec<f32> {
    match kind {
        0 => sig::signal(Kind::Wide, fs, nch, SECS),
        1 => sig22::attack(Attack::Castanets, fs, nch, SECS),
        _ => sig::signal(Kind::NearMono, fs, nch, SECS),
    }
}

const SIGNALS: [u8; 3] = [0, 1, 3];

fn vbr(fs: u32, nch: u8, v: u8) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, 128);
    c.mode = RateMode::Vbr { quality: v };
    // E-51 (D-0341): fingerprints predate the T-155 rows of V3·V4·V7·V8·V9; pin the off
    // path (`e51_vbr_t155` pins the new bytes).
    c.overrides.no_vbr_t155 = true;
    c.overrides.no_v5_t158 = true;
    // Fingerprints predate E-44 (V6 mono column, L_V[6] −2209); pin the off path.
    c.overrides.no_v6_mono_column = true;
    // Fingerprints predate E-47 (V4·V6 C44 default); pin the off paths (`e47_c44_default`
    // pins the new bytes).
    c.overrides.no_v4_c44 = true;
    c.overrides.no_v6_c44 = true;
    // Fingerprints predate E-93 (V4 C74 hold, D-0475); pin the off path (`e93_tests`).
    c.overrides.no_hf_keep = true;
    c
}

/// V4 and V6 at 44.1 kHz stereo on [`SIGNALS`] (default output rate and tools).
const FP: [(u8, [&str; 3]); 2] = [
    (
        4,
        [
            "5ecf15bead33cf6e63acde56c2a092f9",
            "963cf69122d72e2a40a905622386d691",
            "2f149f8ac9b25f3a68962b3468e397a4",
        ],
    ),
    (
        6,
        [
            "dc2ec69b9ead6b8ee0b11986377790b6",
            "6efea6de694e6a238f5c66270987783f",
            "3109612f9fc01e5f2225c6fb3547342c",
        ],
    ),
];

#[test]
fn e35_table_cells() {
    assert_eq!(SEG_V[4], 128);
    assert_eq!(SEG_V[6], 96);
    assert_eq!((L_V_E43[4], L_V_E43[6]), (-3907, -2219));
}

#[test]
fn e35_v4_v6_fingerprints() {
    for (v, row) in FP {
        for (j, &k) in SIGNALS.iter().enumerate() {
            let mp3 = encode_to_vec(vbr(44_100, 2, v), &pcm(k, 44_100, 2)).unwrap();
            assert_eq!(md5(&mp3), row[j], "V{v} signal {k}");
        }
    }
}

#[test]
#[ignore = "fingerprint dump"]
fn dump_e35() {
    for (v, _) in FP {
        let row: Vec<String> = SIGNALS
            .iter()
            .map(|&k| md5(&encode_to_vec(vbr(44_100, 2, v), &pcm(k, 44_100, 2)).unwrap()))
            .collect();
        println!("V{v} {row:?}");
    }
}

/// Offset of the first audio frame (after the Xing/LAME tag frame).
#[cfg(feature = "experiments")]
fn audio_start(mp3: &[u8]) -> usize {
    sori_mp3_core::sync::FrameIter::new(mp3)
        .find(|f| !f.is_info_tag())
        .expect("audio frame")
        .offset
}

/// The move changes the segment key and `L_v` only: V4's audio frames = V3's with
/// `L` = `L_V[4]`, V6's = V5's with `L` = `L_V[6]` (the tag differs in its quality field),
/// at 44.1 and 48 kHz, stereo and mono.
#[cfg(feature = "experiments")]
#[test]
fn e35_moved_step_is_neighbour_with_its_l() {
    for (v, n) in [(4u8, 3u8), (6, 5)] {
        for fs in [44_100u32, 48_000] {
            for nch in [2u8, 1] {
                for &k in &SIGNALS {
                    let x = pcm(k, fs, usize::from(nch));
                    let got = encode_to_vec(vbr(fs, nch, v), &x).unwrap();
                    let mut c = vbr(fs, nch, n);
                    c.overrides.vbr_l = Some(L_V_E43[usize::from(v)]);
                    let want = encode_to_vec(c, &x).unwrap();
                    let (a, b) = (audio_start(&got), audio_start(&want));
                    assert_eq!(a, b, "V{v} {fs} {nch} ch signal {k}: tag size");
                    assert_eq!(got[a..], want[b..], "V{v} {fs} {nch} ch signal {k}");
                    assert_ne!(got[..a], want[..b], "V{v}: the tag carries the quality");
                }
            }
        }
    }
}
