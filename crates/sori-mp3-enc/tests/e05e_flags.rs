//! Task E-05e (design 09 §6.3.1, 12 §2.3.1, D-0122): `Overrides::hull_widen`,
//! `Overrides::ms_mask_mono` and `Overrides::hull_gg1`. Their defaults (`Legacy`, `Off`)
//! with `hull_gg1 = Linear` give the bytes of main `d9e4b2e` on the hull path (FNV-1a
//! fingerprints of this file's inputs, taken there); the `Log` default (D-0122 ②) has its
//! own fingerprints; with `QuantSearch::Gain` no value of any of them changes a byte. Inputs use `+ − ×` only, so
//! they are the same on every IEEE-754 target.

// D-0138 ①: the experiment-value tests (and their helpers) need `experiments`.
#![cfg_attr(not(feature = "experiments"), allow(dead_code, unused_imports))]
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names
)]

use sori_mp3_enc::lab::{
    EncoderConfig, HullGg1, HullShift, HullWiden, MsMaskMono, MsStereo, QuantSearch,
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

/// FNV-1a 64.
fn fnv(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Noise through a one-pole low-pass plus a triangle wave, interleaved; channel 1 is
/// mostly channel 0 (`R ≈ 0.9 L` plus its own noise) so the M/S branches switch.
fn signal(n: usize, nch: usize, seed: u64) -> Vec<f32> {
    let mut s = seed;
    let mut lp = 0.0f32;
    let mut out = Vec::with_capacity(n * nch);
    for i in 0..n {
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let u = ((s >> 33) % 20_001) as f32 / 10_000.0 - 1.0;
        lp = 0.7 * lp + 0.3 * u;
        let p = ((i * 3) % 200) as f32 / 100.0 - 1.0;
        let tri = if p < 0.0 { -p } else { p } - 0.5;
        let l = 0.15 * lp + 0.05 * u + 0.3 * tri;
        out.push(l);
        if nch == 2 {
            s = s
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let v = ((s >> 33) % 20_001) as f32 / 10_000.0 - 1.0;
            out.push(0.9 * l + 0.02 * v);
        }
    }
    out
}

/// One hull-path configuration: `(fs, channels, kbps, shift, stereo)`.
type Case = (u32, usize, u16, HullShift, MsStereo);

const CASES: [Case; 10] = [
    (44_100, 2, 128, HullShift::Zero, MsStereo::LrOnly),
    (44_100, 1, 64, HullShift::Zero, MsStereo::LrOnly),
    (48_000, 2, 64, HullShift::Headroom, MsStereo::LrOnly),
    (48_000, 2, 128, HullShift::SlackRerun, MsStereo::LrOnly),
    (32_000, 2, 96, HullShift::Centered, MsStereo::LrOnly),
    (44_100, 2, 128, HullShift::Zero, MsStereo::MsHull),
    (48_000, 2, 96, HullShift::Zero, MsStereo::MsHullUncapped),
    (44_100, 2, 64, HullShift::Headroom, MsStereo::MsHull),
    (48_000, 2, 128, HullShift::Zero, MsStereo::MsAlways),
    (32_000, 2, 128, HullShift::Zero, MsStereo::MsRule),
];

fn encode(case: Case, q: QuantSearch, edit: impl Fn(&mut EncoderConfig)) -> Vec<u8> {
    let (fs, nch, kbps, shift, ms) = case;
    let mut cfg = EncoderConfig::cbr(fs, nch as u8, kbps)
        .with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
    cfg.overrides.block_switching = false; // E-04g: the fingerprints predate D-0126
    cfg.overrides.quant_search = q;
    cfg.overrides.hull_shift = shift;
    cfg.overrides.ms_stereo = ms;
    edit(&mut cfg);
    encode_to_vec(
        cfg,
        &signal(fs as usize / 2, nch, u64::from(fs) + u64::from(kbps)),
    )
    .unwrap()
}

/// Fingerprints of [`CASES`] on the hull path at main `d9e4b2e` (before E-05e).
const MAIN: [u64; 10] = [
    0x3b1c_ec72_8f82_fd7d,
    0x141f_84ab_f32b_a179,
    0x9610_de50_7300_cd98,
    0xe67c_4517_afce_54e7,
    0xb4d1_e4c6_c157_1602,
    0x1d77_1038_f89e_cc0c,
    0xff00_06bd_2303_1da0,
    0x825b_6ee9_e76c_cd76,
    0x9a4f_4196_5363_5148,
    0xe2f3_0d0e_1d05_e333,
];

/// Fingerprints of [`CASES`] on the hull path with every default, `hull_gg1 = Log`
/// (D-0122 ②, taken at E-05e). Refreshed at E-05f (D-0131 ①: `R(gg0) = 0` units start at
/// the 09 §5.3 search — three M/S cases changed) and again at E-05g (D-0141 ①: a `Log`
/// start more than `LOG_TRUST_JUMP` = 24 above the model point starts at the search). All
/// ten change at E-05g: these inputs start at full level, so the first frame's units (whose
/// `init` has no masking history, gg0 ≈ 172 against R0 ≈ 3000 bits) and the flush padding
/// at the end jump far; the units in between keep their start rule.
const LOG: [u64; 10] = [
    0x01ae_2a0e_b17d_ef16,
    0x04ae_8251_94dc_6d4a,
    0x51ed_c184_9091_a89a,
    0x9d9c_4d64_5312_600b,
    0xbb20_37d5_f8a4_7117,
    0xf941_7ba3_f837_f811,
    0x0d78_0353_2958_8619,
    0xab00_eaa8_5ffd_fe38,
    0xc6c1_9191_1a88_94db,
    0x6323_491c_340c_61f5,
];

/// Print the fingerprints of [`CASES`] (to refresh [`MAIN`] on a reference commit with
/// `hull_gg1 = Linear`, [`LOG`] with the defaults).
#[test]
#[ignore = "prints fingerprints"]
fn print_fingerprints() {
    for c in CASES {
        println!(
            "{:#018x}, {:#018x}, // {c:?}",
            fnv(&encode(c, QuantSearch::Hull, |cfg| cfg
                .overrides
                .hull_gg1 =
                HullGg1::Linear)),
            fnv(&encode(c, QuantSearch::Hull, |_| {}))
        );
    }
}

/// `hull_widen = Legacy` and `ms_mask_mono = Off` (the defaults) with `hull_gg1 = Linear`
/// are main's hull bytes; `hull_gg1 = Log` (the default before D-0147 ③) is [`LOG`], and
/// the default is now `Search`.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn defaults_are_main_bytes() {
    let d = EncoderConfig::cbr(44_100, 2, 128)
        .with_output_rate(sori_mp3_enc::lab::RateSelect::Input)
        .overrides;
    assert_eq!(d.hull_gg1, HullGg1::Search);
    assert_eq!(d.hull_widen, HullWiden::Legacy);
    assert_eq!(d.ms_mask_mono, MsMaskMono::Off);
    for ((c, want), log) in CASES.into_iter().zip(MAIN).zip(LOG) {
        let got = fnv(&encode(c, QuantSearch::Hull, |cfg| {
            cfg.overrides.hull_widen = HullWiden::Legacy;
            cfg.overrides.ms_mask_mono = MsMaskMono::Off;
            cfg.overrides.hull_gg1 = HullGg1::Linear;
        }));
        assert_eq!(got, want, "{c:?}");
        let log_got = fnv(&encode(c, QuantSearch::Hull, |cfg| {
            cfg.overrides.hull_gg1 = HullGg1::Log;
        }));
        assert_eq!(log_got, log, "{c:?} Log");
        let dflt = encode(c, QuantSearch::Hull, |_| {});
        let search = encode(c, QuantSearch::Hull, |cfg| {
            cfg.overrides.hull_gg1 = HullGg1::Search;
        });
        assert_eq!(dflt, search, "{c:?} default = Search");
    }
}

/// With the gain search no flag changes a byte.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn gain_path_ignores_flags() {
    for c in CASES {
        let base = encode(c, QuantSearch::Gain, |_| {});
        for w in [HullWiden::NoWidenAtZero, HullWiden::FineAtZero] {
            for m in [MsMaskMono::Off, MsMaskMono::Reassign] {
                let got = encode(c, QuantSearch::Gain, |cfg| {
                    cfg.overrides.hull_widen = w;
                    cfg.overrides.ms_mask_mono = m;
                });
                assert_eq!(got, base, "{c:?} {w:?} {m:?}");
            }
        }
        for g in [HullGg1::Linear, HullGg1::Log, HullGg1::Search] {
            let got = encode(c, QuantSearch::Gain, |cfg| cfg.overrides.hull_gg1 = g);
            assert_eq!(got, base, "{c:?} {g:?}");
        }
    }
}

/// The new values do change the hull path somewhere (the flags are wired).
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn new_values_change_hull_bytes() {
    let mut widen = false;
    let mut mono = false;
    let mut gg1 = [false; 2];
    for c in CASES {
        let base = encode(c, QuantSearch::Hull, |cfg| {
            cfg.overrides.hull_gg1 = HullGg1::Log;
        });
        for (k, g) in [HullGg1::Linear, HullGg1::Search].into_iter().enumerate() {
            gg1[k] |= encode(c, QuantSearch::Hull, |cfg| cfg.overrides.hull_gg1 = g) != base;
        }
        for w in [HullWiden::NoWidenAtZero, HullWiden::FineAtZero] {
            widen |= encode(c, QuantSearch::Hull, |cfg| {
                cfg.overrides.hull_gg1 = HullGg1::Log;
                cfg.overrides.hull_widen = w;
            }) != base;
        }
        let got = encode(c, QuantSearch::Hull, |cfg| {
            cfg.overrides.hull_gg1 = HullGg1::Log;
            cfg.overrides.ms_mask_mono = MsMaskMono::Reassign;
        });
        if c.4 == MsStereo::LrOnly {
            // L/R only: the reassignment has nothing to act on.
            assert_eq!(got, base, "{c:?} LrOnly + Reassign");
        } else {
            mono |= got != base;
        }
    }
    assert!(widen, "hull_widen changed nothing");
    assert!(gg1 == [true; 2], "hull_gg1 Linear/Search vs Log: {gg1:?}");
    assert!(mono, "ms_mask_mono changed nothing");
}
