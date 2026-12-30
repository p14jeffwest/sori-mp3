//! Task E-83 (D-0437, T-177 Ⓖ): VBR V4's default is one-pass G-k + the C68 high-band keep at
//! `L′` −3933 (design 17 §10.21). Both builds: the new fingerprints (mono and stereo, two
//! signals, the E-51 set), moved from the T-155 row's bytes (`no_vbr_v4_gk` = those, the
//! E-51 fingerprints), and every other step and mode ignores the switch.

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

const SECS: f32 = 2.0;
const KINDS: [Kind; 2] = [Kind::Wide, Kind::Clicks];

fn pcm(k: Kind, nch: u8) -> Vec<f32> {
    sig::signal(k, 44_100, usize::from(nch), SECS)
}

fn cfg(nch: u8, mode: RateMode, off: bool) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, nch, 128);
    c.mode = mode;
    c.overrides.no_vbr_v4_gk = off;
    // Task E-93 (D-0475): the fingerprints predate V4's C74 hold — its off path (the hold
    // goes with E-83's bundle; `e93_tests` pins the new bytes).
    c.overrides.no_hf_keep = true;
    c
}

fn fp(c: EncoderConfig, k: Kind) -> String {
    md5(&encode_to_vec(c, &pcm(k, c.channels)).unwrap())
}

/// The E-51 V4 fingerprints (`e51_vbr_t155.rs` `FP_NEW[1]`): [mono, stereo][`KINDS`].
const FP_E51: [[&str; 2]; 2] = [
    [
        "a1090e37a21fe8c3da22c74d5daa42a1",
        "26a8a8144afec83ee5538e58ec5037d5",
    ],
    [
        "c43593dafaab83ea94cb079685e99c7b",
        "802435a46c9241bbafa5cb35ce6d89ab",
    ],
];

/// E-83 V4 (G-k + C68 at `L′` −3933): [mono, stereo][`KINDS`].
const FP_E83: [[&str; 2]; 2] = [
    [
        "8fdf88be30854b2410bd355383bd8b8d",
        "03a29ef67668c2472d56217a71ffc3a9",
    ],
    [
        "51664e65a38462486a84e485837ad9ff",
        "087f468de8d37f4d1d714131c365d97c",
    ],
];

#[test]
fn e83_v4_fingerprints() {
    for (i, nch) in [1u8, 2].into_iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            let v4 = RateMode::Vbr { quality: 4 };
            let got = fp(cfg(nch, v4, false), k);
            let off = fp(cfg(nch, v4, true), k);
            assert_eq!(off, FP_E51[i][j], "{nch} ch {k:?} off path = E-51");
            assert_eq!(got, FP_E83[i][j], "{nch} ch {k:?}");
            assert_ne!(got, off, "{nch} ch {k:?} moved");
        }
    }
}

#[test]
fn e83_switch_scope() {
    // The switch touches V4 only: every other step, CBR and ABR give the same bytes.
    for nch in [1u8, 2] {
        let mut modes: Vec<RateMode> = (0..10u8)
            .filter(|&q| q != 4)
            .map(|quality| RateMode::Vbr { quality })
            .collect();
        modes.extend([RateMode::Cbr { kbps: 128 }, RateMode::Abr { kbps: 160 }]);
        for m in modes {
            let k = Kind::Wide;
            assert_eq!(
                fp(cfg(nch, m, false), k),
                fp(cfg(nch, m, true), k),
                "{nch} {m:?}"
            );
        }
    }
}
