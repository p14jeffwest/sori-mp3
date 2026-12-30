//! Task E-07a2 (design 13 §7 S-26, §7.1) through the public interface: FNV-1a fingerprints
//! of the corrected `Outer::FastV1` (new — its lower clamp is S-26's `8·max(0, S + q −
//! ⌊0.8·Q_max⌋)` and its budget is in whole bytes, so a negative demand saves; E-07a fixed
//! no `FastV1` fingerprint) and of `ShortMask::LongFloor`. `LongFloor` without SHORT
//! granules gives the bytes of `Iso`. Inputs use `+ − ×` only, so they are the same on
//! every IEEE-754 target.

// D-0138 ①: the experiment-value tests (and their helpers) need `experiments`.
#![cfg_attr(not(feature = "experiments"), allow(dead_code, unused_imports))]
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    clippy::semicolon_if_nothing_returned
)]

use sori_mp3_enc::lab::{EncoderConfig, HullGg1, Outer, PsyModel, QuantSearch, ShortMask};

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

/// E-06f (D-0172): `EncoderConfig::cbr` with the default before `MsRule` + α ½
/// (`ms_stereo = LrOnly`, `quant_shape = Mask`) — the fingerprints here predate it.
fn cbr(fs: u32, nch: u8, kbps: u16) -> EncoderConfig {
    let mut c =
        EncoderConfig::cbr(fs, nch, kbps).with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
    c.overrides.ms_stereo = sori_mp3_enc::lab::MsStereo::LrOnly;
    c.overrides.quant_shape = sori_mp3_enc::lab::QuantShape::Mask;
    c
}

/// FNV-1a 64.
fn fnv(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// A triangle tone with decaying noise bursts every 0.2 s (attacks), interleaved; channel 1
/// is `0.8·L` plus its own noise.
fn signal(n: usize, nch: usize, fs: u32) -> Vec<f32> {
    let mut s = 0x07a2_u64 + u64::from(fs);
    let period = fs as usize / 5;
    let mut out = Vec::with_capacity(n * nch);
    for i in 0..n {
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let u = ((s >> 33) % 20_001) as f32 / 10_000.0 - 1.0;
        let p = ((i * 7) % 300) as f32 / 150.0 - 1.0;
        let tri = if p < 0.0 { -p } else { p } - 0.5;
        let k = i % period;
        let env = if k < 600 { 1.0 - k as f32 / 600.0 } else { 0.0 };
        let l = 0.2 * tri + 0.5 * env * env * u + 0.003 * u;
        out.push(l);
        if nch == 2 {
            out.push(0.8 * l + 0.01 * u);
        }
    }
    out
}

/// `(fs, channels, kbps, block switching, quant search, model)`.
type Case = (u32, u8, u16, bool, QuantSearch, PsyModel);

const CASES: [Case; 6] = [
    (44_100, 2, 128, false, QuantSearch::Gain, PsyModel::Iso),
    (44_100, 2, 64, true, QuantSearch::Hull, PsyModel::Iso),
    (48_000, 1, 96, true, QuantSearch::Gain, PsyModel::Fast),
    (32_000, 2, 128, true, QuantSearch::Gain, PsyModel::Iso),
    (44_100, 2, 192, true, QuantSearch::Hull, PsyModel::Fast),
    (48_000, 2, 64, false, QuantSearch::Hull, PsyModel::Iso),
];

fn encode(case: Case, edit: impl Fn(&mut EncoderConfig)) -> Vec<u8> {
    let (fs, nch, kbps, blocks, q, model) = case;
    let mut c = cbr(fs, nch, kbps);
    c.overrides.block_switching = blocks;
    c.overrides.quant_search = q;
    c.overrides.psy_model = model;
    // The fingerprints were taken with the `Hull` default `hull_gg1 = Log` (before D-0147 ③).
    c.overrides.hull_gg1 = HullGg1::Log;
    // E-21 (D-0211 ②): and before the 128 segment's B4 values.
    c.overrides.rate_table = sori_mp3_enc::lab::RateTable::Off;
    edit(&mut c);
    encode_to_vec(c, &signal(fs as usize / 2, usize::from(nch), fs)).unwrap()
}

/// `Outer::FastV1` after S-26 (E-07a2). The `QuantSearch::Hull` cases (1, 4, 5 — default
/// `hull_gg1 = Log`) were refreshed at E-05g (D-0141 ①: a `Log` start more than 24 above
/// the model point starts at the 09 §5.3 search; the onsets of this signal jump); the
/// `Gain` cases keep their E-07a2 bytes.
const FAST_V1: [u64; 6] = [
    0x19c0_204f_205c_e0a0,
    0x8436_83ba_2b9d_5df4,
    0xcf5e_154b_71a7_00b2,
    0x3906_0c60_a060_bec2,
    0x9262_d73b_50e7_500f,
    0xcb9a_0e58_96c3_40d3,
];

/// `ShortMask::LongFloor` (13 §7.1); cases with block switching off equal `Iso`. `Hull`
/// cases 1, 4, 5 refreshed at E-05g like [`FAST_V1`].
const LONG_FLOOR: [u64; 6] = [
    0x28d8_3012_f963_1f8f,
    0x74cf_249d_a0a3_4ff5,
    0xe498_3394_ab02_3fe2,
    0x77cd_60fa_30e6_72ed,
    0xfa4e_0e46_5b6e_dade,
    0x0e66_97a8_00bb_cb80,
];

#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn fingerprints() {
    let mut got = Vec::new();
    for (k, &case) in CASES.iter().enumerate() {
        let f = fnv(&encode(case, |c| c.overrides.outer = Outer::FastV1));
        let l = fnv(&encode(case, |c| {
            c.overrides.short_mask = ShortMask::LongFloor
        }));
        let iso = fnv(&encode(case, |_| {}));
        got.push((f, l));
        if case.3 {
            assert_ne!(l, iso, "case {k}: LongFloor changed nothing");
        } else {
            assert_eq!(l, iso, "case {k}: no SHORT granule");
        }
    }
    let fast: Vec<u64> = got.iter().map(|g| g.0).collect();
    let floor: Vec<u64> = got.iter().map(|g| g.1).collect();
    assert_eq!(
        (fast.as_slice(), floor.as_slice()),
        (&FAST_V1[..], &LONG_FLOOR[..]),
        "{fast:#x?} {floor:#x?}"
    );
}
