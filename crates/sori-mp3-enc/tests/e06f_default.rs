//! Task E-06f (D-0172): the encoder default is the T-59 branch (f) — M/S by the fast rule
//! (`ms_stereo = MsRule`, 12 §3.2) + the gain search + `quant_shape` α ½ (09 §6.10) where
//! 09 §6.10 allows it. No new code path — the new default must give the bytes of an explicit
//! `ms_stereo = MsRule` + `quant_shape = Partial { eighths: 4 }` encode of main `b60cb75`
//! (the base of E-06f; LSF rates: `MsRule` alone — α stays 1 there); [`NEW_DEFAULT`] was
//! taken there with this same file (`--features experiments`). The former default stays
//! reachable with `ms_stereo = LrOnly` + `quant_shape = Mask` — those bytes are the E-04g
//! `NEW_DEFAULT` table (`e04g_default.rs`).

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
/// `ms_stereo = MsRule` and (MPEG-1 rates) `quant_shape = Partial { eighths: 4 }` on main
/// `b60cb75` — the E-04g configurations.
const NEW_DEFAULT: [(Preset, u32, usize, u16, &str); 16] = [
    (
        Preset::Normal,
        44_100,
        2,
        128,
        "88fc0bb4fafe432e8a6063da29c09c70",
    ),
    (
        Preset::Normal,
        44_100,
        2,
        64,
        "227a9b1aef0be47ebb1d9acb2464b527",
    ),
    (
        Preset::Normal,
        44_100,
        1,
        192,
        "b3b72976ce9f87feca21f5baad880092",
    ),
    (
        Preset::Normal,
        48_000,
        2,
        128,
        "cb8130e4f3fd557ab6f7d7a6b33b85b9",
    ),
    (
        Preset::Normal,
        48_000,
        1,
        64,
        "506e9f0899d671cb3e5864ac9b68da4b",
    ),
    (
        Preset::Normal,
        32_000,
        2,
        64,
        "c352be5b8f9c19e69b6974034a02ecc9",
    ),
    (
        Preset::Normal,
        32_000,
        1,
        128,
        "ee2f6111764da20c497a3bd5c9583be4",
    ),
    (
        Preset::Normal,
        22_050,
        2,
        64,
        "18b52df0fa89b9c4b3c6474a6856bd67",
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
        "9704d8cd19f51a3777d0ba67a9da7d78",
    ),
    (
        Preset::Fast,
        44_100,
        2,
        128,
        "64b2365be211ef9b306129192ce1d5f6",
    ),
    (
        Preset::Fast,
        48_000,
        1,
        64,
        "a3adec3263276a4432560584dd2b92f8",
    ),
    (
        Preset::Fast,
        32_000,
        2,
        128,
        "530c41defdc553bdc041164a7a69ab9c",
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
        "aa657a6f544c4583f7873491711a0b27",
    ),
    (
        Preset::Fast,
        16_000,
        1,
        64,
        "e02bfb981335654e62f21d97f82a4782",
    ),
];

/// The E-04g default (`ms_stereo = LrOnly`, α 1), copied from `e04g_default.rs`.
const E04G_DEFAULT: [(Preset, u32, usize, u16, &str); 16] = [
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

/// md5 of every configuration of `table` encoded with `edit` applied; panics listing the
/// mismatches (the printed block is ready to paste).
fn check(table: &[(Preset, u32, usize, u16, &str)], edit: impl Fn(&mut EncoderConfig)) {
    let mut report = String::new();
    let mut bad = Vec::new();
    for (k, &(preset, fs, nch, kbps, want)) in table.iter().enumerate() {
        let pcm = signal(fs as usize * 3 / 2, fs, nch, 11 + k as u64);
        let mut cfg = EncoderConfig::cbr(fs, nch as u8, kbps)
            .with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
        cfg.preset = preset;
        // E-21 (D-0211 ②): these bytes predate the 128 segment's B4 values
        // (`e21_default_b4.rs` pins those).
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

/// The explicit form of T-59 (f): `MsRule` + α ½ (MPEG-1 rates; α 1 at LSF rates, where
/// 09 §6.10 refuses α).
fn explicit(c: &mut EncoderConfig) {
    c.overrides.ms_stereo = MsStereo::MsRule;
    if c.sample_rate >= 32_000 {
        c.overrides.quant_shape = QuantShape::Partial { eighths: 4 };
    }
}

/// D-0172: the explicit form gives the pinned bytes.
#[test]
fn explicit_msrule_alpha_half() {
    check(&NEW_DEFAULT, explicit);
}

/// D-0172: the new default is the explicit form, byte for byte; setting the fields again
/// changes nothing.
#[test]
fn default_is_msrule_alpha_half() {
    let d = EncoderConfig::cbr(44_100, 2, 128)
        .with_output_rate(sori_mp3_enc::lab::RateSelect::Input)
        .overrides;
    assert_eq!(d.ms_stereo, MsStereo::MsRule);
    assert_eq!(d.quant_shape, QuantShape::Auto);
    check(&NEW_DEFAULT, |_| {});
}

/// `ms_stereo = LrOnly` + `quant_shape = Mask` gives the former default — the E-04g
/// `NEW_DEFAULT` bytes (blocks on + G 15, the default before D-0172).
#[test]
fn lr_mask_is_the_old_default() {
    check(&E04G_DEFAULT, |c| {
        c.overrides.ms_stereo = MsStereo::LrOnly;
        c.overrides.quant_shape = QuantShape::Mask;
    });
}
