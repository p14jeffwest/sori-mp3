//! Task E-07a (design 13 §7, R-15 §3 ③) through the public interface: each outer-layer
//! flag value alone × CBR 64/128/192 × 44.1/48/32 kHz × mono/stereo × block switching
//! off/on decodes with our decoder to the full length without concealment, and two encodes
//! give the same bytes. At the LSF rates (a1)(a2) run the same way and `FastV1` is refused.

// D-0138 ①: the experiment-value tests (and their helpers) need `experiments`.
#![cfg_attr(not(feature = "experiments"), allow(dead_code, unused_imports))]
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    clippy::semicolon_if_nothing_returned
)]

use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};
use sori_mp3_enc::{
    lab::{
        encode_to_vec, EncoderConfig, Feature, Outer, Overrides, ShortBudgetWeight,
        ShortReservoirDraw,
    },
    EncodeError,
};

/// A decaying-burst rhythm over a two-tone bed (attacks for block switching), interleaved.
fn signal(n: usize, nch: usize, fs: u32) -> Vec<f32> {
    let mut s = 0x07a0_u64 + u64::from(fs);
    let w = 2.0 * core::f32::consts::PI / fs as f32;
    let period = fs as usize / 5;
    let mut out = Vec::with_capacity(n * nch);
    for i in 0..n {
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let u = ((s >> 33) % 20_001) as f32 / 10_000.0 - 1.0;
        let k = i % period;
        let env = if k < fs as usize / 40 {
            (-(k as f32) * 300.0 / fs as f32).exp()
        } else {
            0.0
        };
        let l = 0.05 * (w * 330.0 * i as f32).sin() + 0.4 * env * u;
        out.push(l);
        if nch == 2 {
            out.push(0.6 * l + 0.04 * (w * 550.0 * i as f32).sin());
        }
    }
    out
}

type Flag = (&'static str, fn(&mut Overrides));

const FLAGS: [Flag; 4] = [
    ("FastV1", |o| o.outer = Outer::FastV1),
    ("a1 1.5", |o| {
        o.short_budget_weight = ShortBudgetWeight::W1_5
    }),
    ("a1 2.0", |o| {
        o.short_budget_weight = ShortBudgetWeight::W2_0
    }),
    ("a2 Half", |o| {
        o.short_reservoir_draw = ShortReservoirDraw::Half
    }),
];

fn check(c: EncoderConfig, pcm: &[f32], tag: &str) {
    let mp3 = encode_to_vec(c, pcm).unwrap();
    assert_eq!(mp3, encode_to_vec(c, pcm).unwrap(), "{tag}: determinism");
    let d = decode_all(
        &mp3,
        DecoderOptions {
            trim: Trim::Gapless,
            output_channels: None,
        },
    );
    assert!(
        d.flags
            .iter()
            .all(|(_, f)| !f.concealed && !f.main_data_missing),
        "{tag}: concealed"
    );
    assert_eq!(d.junk_bytes, 0, "{tag}: junk");
    assert_eq!(d.pcm.len(), pcm.len(), "{tag}: length");
}

#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn flags_round_trip_mpeg1() {
    for fs in [44_100u32, 48_000, 32_000] {
        for nch in [1u8, 2] {
            let pcm = signal(fs as usize * 2 / 5, usize::from(nch), fs);
            for kbps in [64u16, 128, 192] {
                for blocks in [false, true] {
                    for (name, f) in &FLAGS {
                        let mut c = EncoderConfig::cbr(fs, nch, kbps)
                            .with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
                        c.overrides.block_switching = blocks;
                        f(&mut c.overrides);
                        check(
                            c,
                            &pcm,
                            &format!("{name} {fs} {nch}ch {kbps} blocks={blocks}"),
                        );
                    }
                }
            }
        }
    }
}

#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn flags_lsf() {
    for fs in [16_000u32, 22_050, 24_000] {
        for nch in [1u8, 2] {
            let pcm = signal(fs as usize * 2 / 5, usize::from(nch), fs);
            for kbps in [32u16, 64, 128] {
                for blocks in [false, true] {
                    for (name, f) in &FLAGS {
                        let mut c = EncoderConfig::cbr(fs, nch, kbps)
                            .with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
                        c.overrides.block_switching = blocks;
                        f(&mut c.overrides);
                        let tag = format!("{name} {fs} {nch}ch {kbps} blocks={blocks}");
                        if c.overrides.outer == Outer::FastV1 {
                            assert_eq!(
                                encode_to_vec(c, &pcm).err(),
                                Some(EncodeError::Unsupported(Feature::OuterLsf)),
                                "{tag}"
                            );
                        } else {
                            check(c, &pcm, &tag);
                        }
                    }
                }
            }
        }
    }
}
