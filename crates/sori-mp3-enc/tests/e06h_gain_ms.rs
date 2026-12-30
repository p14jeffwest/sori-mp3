//! Task E-06h (12 §3.2.1, §9.1 ⑪): the three `Gain`-path M/S fields leave the bytes alone
//! where they must. The pins below were taken on main `273976c` (the base of E-06h, before
//! the fields existed) with this same file — `--features experiments`:
//! - [`HULL`]: the (d′) bundle `MsHull + Hull + FineAtZero + ReassignGated{30}` (12 §3.2.1:
//!   the hull path does not read the new fields);
//! - [`GAIN_GATED`]: the default (`MsRule + Gain + α½`) with `ms_mask_mono =
//!   ReassignGated{30}` — ignored by `Gain` before E-06h, so `gain_ms_mask = Ignore` (the
//!   default) must keep it.
#![cfg(feature = "experiments")]
#![allow(clippy::cast_possible_truncation, clippy::format_push_string)]

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;

use e09a::{md5, signal};
use sori_mp3_enc::lab::{EncoderConfig, HullWiden, MsMaskMono, MsStereo, QuantSearch};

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

/// `(fs, kbps, md5)`; stereo, 1.5 s of `signal(.., 21 + k)`.
const HULL: [(u32, u16, &str); 4] = [
    (44_100, 64, "c5a6f194b9f72c15585473f6bc97e2e6"),
    (44_100, 128, "838dd5ddedc6b800e61e7003039b1453"),
    (48_000, 64, "ade588a007140f00f0900288b7c00fea"),
    (48_000, 128, "cf1a0930114e09d5b78ae7d5c6f1f645"),
];
const GAIN_GATED: [(u32, u16, &str); 4] = [
    (44_100, 64, "64dfa26f2eb7559aa34b1f12683b549d"),
    (44_100, 128, "4c78d7b4912497d6543a91829200a96d"),
    (48_000, 64, "cdcad351288d4b88cfe7bb6e7ad5d888"),
    (48_000, 128, "4e59e44edca16f2e827b41799c3648fd"),
];

fn hull(c: &mut EncoderConfig) {
    c.overrides.ms_stereo = MsStereo::MsHull;
    c.overrides.quant_search = QuantSearch::Hull;
    c.overrides.hull_widen = HullWiden::FineAtZero;
    c.overrides.ms_mask_mono = MsMaskMono::ReassignGated { tau_db: 30 };
}

fn gated(c: &mut EncoderConfig) {
    c.overrides.ms_mask_mono = MsMaskMono::ReassignGated { tau_db: 30 };
}

fn check(table: &[(u32, u16, &str)], edit: impl Fn(&mut EncoderConfig)) {
    let mut report = String::new();
    let mut bad = Vec::new();
    for (k, &(fs, kbps, want)) in table.iter().enumerate() {
        let pcm = signal(fs as usize * 3 / 2, fs, 2, 21 + k as u64);
        let mut cfg =
            EncoderConfig::cbr(fs, 2, kbps).with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
        // E-21 (D-0211 ②): the tables predate the 128 segment's B4 values.
        cfg.overrides.rate_table = sori_mp3_enc::lab::RateTable::Off;
        edit(&mut cfg);
        let got = md5(&encode_to_vec(cfg, &pcm).unwrap());
        report.push_str(&format!("    ({fs}, {kbps}, \"{got}\"),\n"));
        if got != want {
            bad.push(format!("{fs} {kbps}: {got} != {want}"));
        }
    }
    println!("{report}");
    assert!(bad.is_empty(), "{bad:?}");
}

/// ⑪: the hull path's (d′) bytes.
#[test]
fn hull_bundle_bytes_unchanged() {
    check(&HULL, hull);
}

/// ⑪: `Gain` + `ReassignGated{30}` with the new fields at their defaults.
#[test]
fn gain_gated_ignore_bytes_unchanged() {
    check(&GAIN_GATED, gated);
}
