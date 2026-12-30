//! Task E-04g (D-0126 ③): block switching is on by default again, with the (b2) pre-gate at
//! G = 15 dB. No new code path — the new default must give the bytes of an explicit
//! `block_switching = true` + `attack_pre_gate_db = Some(15)` encode of main `1f0ecaa` (the
//! base of E-04g); [`NEW_DEFAULT`] was taken there with this same file. The former default
//! (block switching off) stays reachable with `block_switching = false` alone — those bytes
//! are pinned by `e09a_default_md5.rs` (`FAST`).
//!
//! Task E-06f (D-0172): `check` sets `ms_stereo = LrOnly` + `quant_shape = Mask` first (the
//! default before D-0172), the expected values are unchanged; `default_is_blocks_on_gate15`
//! now means "with those two fields".

#![allow(
    clippy::too_many_lines,
    clippy::format_collect,
    clippy::cast_sign_loss,
    clippy::format_push_string,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names
)]

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;

use e09a::{md5, signal};
use sori_mp3_enc::lab::{EncoderConfig, MsStereo, Preset, QuantShape, RateTable};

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

/// `(preset, fs, channels, kbps, md5)` of `EncoderConfig::cbr` + preset with
/// `block_switching = true` and `attack_pre_gate_db = Some(15)` on main `1f0ecaa`.
const NEW_DEFAULT: [(Preset, u32, usize, u16, &str); 16] = [
    (
        Preset::Normal,
        44_100,
        2,
        128,
        "9584a6e02a0fd2cb967ba60d6026cd68",
    ),
    (
        Preset::Normal,
        44_100,
        2,
        64,
        "89fe6bb3acfa584f4592fa9cb23156e6",
    ),
    (
        Preset::Normal,
        44_100,
        1,
        192,
        "23f0c5d1904f2f87beb568c1c902a303",
    ),
    (
        Preset::Normal,
        48_000,
        2,
        128,
        "1cea86e33415d42282a083274ac7013b",
    ),
    (
        Preset::Normal,
        48_000,
        1,
        64,
        "56956537317e72cb8b865bd5312db67a",
    ),
    (
        Preset::Normal,
        32_000,
        2,
        64,
        "16c84b59f479c3896d0beef90998783a",
    ),
    (
        Preset::Normal,
        32_000,
        1,
        128,
        "a693a4088894f60b188557c84af6b83a",
    ),
    (
        Preset::Normal,
        22_050,
        2,
        64,
        "4a2aa193d3704ae79c73a78ab09deedf",
    ),
    (
        Preset::Normal,
        24_000,
        1,
        64,
        "28ba3ac8a5e7864a145b34d6be8420c5",
    ),
    (
        Preset::Normal,
        16_000,
        2,
        64,
        "1f3ebb4a7491615018da259b31702b96",
    ),
    (
        Preset::Fast,
        44_100,
        2,
        128,
        "578a2d3685a492dc526941ed03315bf0",
    ),
    (
        Preset::Fast,
        48_000,
        1,
        64,
        "b70e91c37986268d68e41e872f6ced15",
    ),
    (
        Preset::Fast,
        32_000,
        2,
        128,
        "862b4033959a30e50ece2674e9d7aca3",
    ),
    (
        Preset::Fast,
        22_050,
        1,
        64,
        "142ff61e704b504a75c988ccfe5c0798",
    ),
    (
        Preset::Fast,
        24_000,
        2,
        128,
        "909adc9a6576e28b57611213df99fa8e",
    ),
    (
        Preset::Fast,
        16_000,
        1,
        64,
        "e02bfb981335654e62f21d97f82a4782",
    ),
];

/// The same configurations with the former default (block switching off): main `1f0ecaa`
/// `EncoderConfig::cbr` + preset, now `block_switching = false`.
const OLD_DEFAULT: [(Preset, u32, usize, u16, &str); 16] = [
    (
        Preset::Normal,
        44_100,
        2,
        128,
        "b49421941b39c72139a5ae7ec7d6787a",
    ),
    (
        Preset::Normal,
        44_100,
        2,
        64,
        "a7d651016fab82b4657cd6cdf5be4bf2",
    ),
    (
        Preset::Normal,
        44_100,
        1,
        192,
        "ad48baf9ef1017c970ded5c2c8b07924",
    ),
    (
        Preset::Normal,
        48_000,
        2,
        128,
        "7b4243b1fc7e5986d76c6a29efd48e2c",
    ),
    (
        Preset::Normal,
        48_000,
        1,
        64,
        "681c83ed35824b23bcd3f8a123509e33",
    ),
    (
        Preset::Normal,
        32_000,
        2,
        64,
        "c4822d6574c8691c7ff76ba4167c1c97",
    ),
    (
        Preset::Normal,
        32_000,
        1,
        128,
        "2bc161125db955a5c175b8ec5acbc818",
    ),
    (
        Preset::Normal,
        22_050,
        2,
        64,
        "e653a0c040a80629d0e9bd763f495768",
    ),
    (
        Preset::Normal,
        24_000,
        1,
        64,
        "fc7bed017efb92384d6747bbb8ecd4e9",
    ),
    (
        Preset::Normal,
        16_000,
        2,
        64,
        "8006c7462d2b9785c267a7dce851e5d1",
    ),
    (
        Preset::Fast,
        44_100,
        2,
        128,
        "2eaa9c8d87ab279207ff97357d215272",
    ),
    (
        Preset::Fast,
        48_000,
        1,
        64,
        "29e98f17ac8a54ae9f43e8201dfd9831",
    ),
    (
        Preset::Fast,
        32_000,
        2,
        128,
        "0cdb2d62fdd48d3dceeac012f454d004",
    ),
    (
        Preset::Fast,
        22_050,
        1,
        64,
        "9882ad9da2d34de0687fa166594c3d71",
    ),
    (
        Preset::Fast,
        24_000,
        2,
        128,
        "1b0adc7e4b0b05e9dcbfbfe64a83b880",
    ),
    (
        Preset::Fast,
        16_000,
        1,
        64,
        "b9dc21f38ffaacf730c22f5730736688",
    ),
];

/// md5 of every [`NEW_DEFAULT`] configuration encoded with `edit` applied; panics listing
/// the mismatches (the printed block is ready to paste).
fn check(table: &[(Preset, u32, usize, u16, &str)], edit: impl Fn(&mut EncoderConfig)) {
    let mut report = String::new();
    let mut bad = Vec::new();
    for (k, &(preset, fs, nch, kbps, want)) in table.iter().enumerate() {
        let pcm = signal(fs as usize * 3 / 2, fs, nch, 11 + k as u64);
        let mut cfg = EncoderConfig::cbr(fs, nch as u8, kbps)
            .with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
        cfg.preset = preset;
        // E-06f (D-0172): these bytes predate the `MsRule` + α ½ default.
        cfg.overrides.ms_stereo = MsStereo::LrOnly;
        cfg.overrides.quant_shape = QuantShape::Mask;
        // E-21 (D-0211 ②): and the 128 segment's B4 values.
        cfg.overrides.rate_table = RateTable::Off;
        edit(&mut cfg);
        let mp3 = encode_to_vec(cfg, &pcm).unwrap();
        let got = md5(&mp3);
        report.push_str(&format!(
            "    (Preset::{preset:?}, {fs}, {nch}, {kbps}, \"{got}\"),\n"
        ));
        if got != want {
            bad.push(format!("{preset:?} {fs} {nch} {kbps}: {got} != {want}"));
        }
    }
    println!("{report}");
    assert!(bad.is_empty(), "{bad:?}");
}

/// The explicit form: block switching on + (b2) G 15.
fn explicit(c: &mut EncoderConfig) {
    c.overrides.block_switching = true;
    c.overrides.attack_pre_gate_db = Some(15);
}

/// D-0126 ③: the explicit form gives the pinned bytes.
#[test]
fn explicit_blocks_on_gate15() {
    check(&NEW_DEFAULT, explicit);
}

/// The new default is the explicit form, byte for byte; setting the two fields again
/// changes nothing.
#[test]
fn default_is_blocks_on_gate15() {
    let d = EncoderConfig::cbr(44_100, 2, 128)
        .with_output_rate(sori_mp3_enc::lab::RateSelect::Input)
        .overrides;
    assert!(d.block_switching);
    assert_eq!(d.attack_pre_gate_db, Some(15));
    check(&NEW_DEFAULT, |_| {});
}

/// `block_switching = false` alone gives the former default (block switching off) — the
/// gate field left at its new default `Some(15)` does not matter with long blocks.
#[test]
fn blocks_off_is_the_old_default() {
    check(&OLD_DEFAULT, |c| c.overrides.block_switching = false);
    check(&OLD_DEFAULT, |c| {
        c.overrides.block_switching = false;
        c.overrides.attack_pre_gate_db = None;
    });
    check(&OLD_DEFAULT, |c| c.overrides.long_blocks_only = true);
}
