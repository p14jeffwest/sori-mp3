//! Task E-10b (design 16 §1, §6) through the public interface: each new flag value alone ×
//! CBR 64/128/192 × 44.1/48/32 kHz × both models (where it applies) decodes with our
//! decoder to the full length, encodes to the same bytes twice and codes no line at or
//! above the cut (14 §7.1 ④); the sfb 21 flags change the bytes where the cut lies inside
//! sfb 21 and nothing where it does not; `ignore` keeps sfb 21 coded on the hull path
//! (16 §6.3 iv).

// D-0138 ①: the experiment-value tests (and their helpers) need `experiments`.
#![cfg_attr(not(feature = "experiments"), allow(dead_code, unused_imports))]
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::needless_range_loop,
    clippy::many_single_char_names,
    clippy::semicolon_if_nothing_returned
)]

use sori_mp3_core::tables::{sfb_table_index, ISO_BIG_VALUE_TABLES, SFB_LONG, SFB_SHORT};
use sori_mp3_core::{BlockType, FrameIter, SideInfo};
use sori_mp3_dec::granule::decode_main_data;
use sori_mp3_dec::reservoir::{Assembled, BitReservoir};
use sori_mp3_dec::spectrum::decode_granule;
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};
use sori_mp3_enc::lab::bandwidth::{table_cutoff, Cutoff};
use sori_mp3_enc::lab::{
    encode_to_vec, EncoderConfig, PsyModel, QuantSearch, Sfb21Thr, Sfb21Weight, Tonality,
    TonalityMap,
};

/// E-06f (D-0172): `EncoderConfig::cbr` with the default before `MsRule` + α ½
/// (`ms_stereo = LrOnly`, `quant_shape = Mask`) — the fingerprints here predate it.
fn cbr(fs: u32, nch: u8, kbps: u16) -> EncoderConfig {
    let mut c =
        EncoderConfig::cbr(fs, nch, kbps).with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
    c.overrides.ms_stereo = sori_mp3_enc::lab::MsStereo::LrOnly;
    c.overrides.quant_shape = sori_mp3_enc::lab::QuantShape::Mask;
    // E-33: the CBR 128 default's Ⓟ and 17 kHz band are not part of these flag checks
    // (written against the model's own tonality and the table cut).
    c.overrides.rate_table = sori_mp3_enc::lab::RateTable::Off;
    c
}

/// Quiet noise and a tone, with loud noise bursts every 0.25 s (attacks: block switching
/// turns on below), interleaved; the right channel is a scaled copy plus its own noise.
fn signal(n: usize, fs: u32, seed: u64) -> Vec<f32> {
    let mut s = seed | 1;
    let mut uni = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        ((s >> 40) as f32 / (1u64 << 24) as f32) - 0.5
    };
    let period = fs as usize / 4;
    let len = fs as usize * 3 / 1000;
    let mut out = Vec::with_capacity(2 * n);
    for i in 0..n {
        let t = i as f32 / fs as f32;
        let tone = 0.05 * (2.0 * std::f32::consts::PI * 440.0 * t).sin();
        let burst = i % period >= period / 2 && i % period < period / 2 + len;
        let a = if burst { 0.8 } else { 0.02 };
        let l = tone + a * uni();
        out.push(l);
        out.push(0.7 * l + 0.01 * uni());
    }
    out
}

/// `(lines at or above the cut that are not 0, granule/channels with a non-zero long
/// sfb 21 line, long granule/channels)`.
fn scan(mp3: &[u8], cut: Cutoff) -> (usize, usize, usize) {
    let (mut bad, mut s21, mut long) = (0, 0, 0);
    let mut res = BitReservoir::new();
    for f in FrameIter::new(mp3) {
        if f.is_info_tag() {
            continue;
        }
        let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
        let Ok(Assembled::Ready(main)) = res.push(&f.header, f.bytes, &si) else {
            panic!("main data not available");
        };
        let md = decode_main_data(&f.header, &si, &main, &ISO_BIG_VALUE_TABLES);
        let row = sfb_table_index(&f.header);
        let start21 = usize::from(SFB_LONG[row][21]);
        for gr in 0..usize::from(si.granules()) {
            let spec = decode_granule(&f.header, &si, &md, gr);
            for ch in 0..usize::from(si.channels()) {
                let g = &si.gr[gr][ch];
                let short = g.window_switching_flag && g.block_type == BlockType::Short;
                let xr = &spec.xr[ch];
                for i in 0..576 {
                    let above = if short {
                        6 * (i / 18) + i % 6 >= usize::from(cut.short)
                    } else {
                        i >= usize::from(cut.long)
                    };
                    if above && xr[i] != 0.0 {
                        bad += 1;
                    }
                }
                if !short {
                    long += 1;
                    if xr[start21..].iter().any(|&v| v != 0.0) {
                        s21 += 1;
                    }
                }
            }
        }
    }
    (bad, s21, long)
}

fn decode_len(mp3: &[u8]) -> usize {
    let d = decode_all(
        mp3,
        DecoderOptions {
            trim: Trim::Gapless,
            output_channels: None,
        },
    );
    assert_eq!(d.junk_bytes, 0);
    d.pcm.len()
}

type Set = fn(&mut EncoderConfig);

fn settings() -> Vec<(&'static str, Set)> {
    vec![
        ("sfm flatness", |c| {
            c.overrides.tonality = Some(Tonality::SfmMdct(TonalityMap::Flatness));
        }),
        ("sfm johnston", |c| {
            c.overrides.tonality = Some(Tonality::SfmMdct(TonalityMap::Johnston));
        }),
        ("pred_mdct", |c| {
            c.overrides.tonality = Some(Tonality::PredMdct)
        }),
        ("extrapolate", |c| {
            c.overrides.sfb21_thr = Sfb21Thr::Extrapolate
        }),
        ("w21 table", |c| {
            c.overrides.sfb21_weight = Sfb21Weight::Table
        }),
        ("w21 0", |c| {
            c.overrides.sfb21_weight = Sfb21Weight::Percent(0)
        }),
        ("w21 ignore", |c| {
            c.overrides.sfb21_weight = Sfb21Weight::Ignore
        }),
    ]
}

/// Each flag alone (gain search, block switching on): decode OK and full length, two
/// encodes alike, nothing coded above the cut; tonality flags change the bytes; the sfb 21
/// flags change nothing where neither long sfb 21 nor short sfb 12 has a line below the
/// cut, `extrapolate` nothing at 32 kHz (no source), `Table` nothing without long
/// `b_max = 21`, and each changes the bytes in some run with the long cut inside sfb 21.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn round_trips_each_flag() {
    let mut effect = Vec::new();
    for fs in [44_100u32, 48_000, 32_000] {
        let n = fs as usize / 2;
        let pcm = signal(n, fs, u64::from(fs));
        for kbps in [64u16, 128, 192] {
            let cut = table_cutoff(fs, 2, kbps).unwrap();
            let row = sfb_table_index_of(fs);
            // Long sfb 21 / short sfb 12 partly below the cut.
            let long_in = cut.long > SFB_LONG[row][21];
            let short_in = u16::from(cut.short) > SFB_SHORT[row][12];
            for model in [PsyModel::Iso, PsyModel::Fast] {
                let mut base = cbr(fs, 2, kbps);
                base.overrides.psy_model = model;
                base.overrides.block_switching = true;
                let b0 = encode_to_vec(base, &pcm).unwrap();
                for (name, set) in settings() {
                    if model == PsyModel::Fast && name == "sfm flatness" {
                        continue; // the fast model's own tonality
                    }
                    let mut c = base;
                    set(&mut c);
                    let x = encode_to_vec(c, &pcm).unwrap();
                    let y = encode_to_vec(c, &pcm).unwrap();
                    let tag = format!("{name} {fs} {kbps} {model:?}");
                    assert!(x == y, "{tag}: not deterministic");
                    assert_eq!(decode_len(&x), 2 * n, "{tag}");
                    assert_eq!(scan(&x, cut).0, 0, "{tag}: coded above the cut");
                    let changed = x != b0;
                    // Gain search: sfb 21 has no scalefactor, so its mask moves only `gg0`
                    // — a change shows only where sfb 21 is the coarsest band. Effect is
                    // checked over all runs here and per flag on the hull path below.
                    let expect = match name {
                        "extrapolate" if fs == 32_000 => Some(false),
                        "extrapolate" | "w21 0" | "w21 ignore" if !short_in && !long_in => {
                            Some(false)
                        }
                        "w21 table" if !long_in => Some(false),
                        "extrapolate" | "w21 0" | "w21 ignore" | "w21 table" => {
                            if long_in && changed {
                                effect.push(name);
                            }
                            None
                        }
                        _ => Some(true),
                    };
                    if let Some(e) = expect {
                        assert_eq!(changed, e, "{tag}: changed {changed}");
                    }
                }
            }
        }
    }
    for name in ["extrapolate", "w21 table", "w21 0", "w21 ignore"] {
        assert!(
            effect.contains(&name),
            "{name}: no effect in any gain-search run"
        );
    }
}

/// MPEG-1 row of the scalefactor band tables (`sample_rate_index`).
fn sfb_table_index_of(fs: u32) -> usize {
    match fs {
        44_100 => 0,
        48_000 => 1,
        _ => 2,
    }
}

/// The sfb 21 weights on the hull path (09 §6.1) at 44.1 kHz 192 kbps: they change the
/// bytes, round-trip and keep the cut; `ignore` codes sfb 21 at least as often as weight 1
/// (16 §6.3 iv; the hull unit test checks the single coded point), weight 0 never.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn hull_sfb21_weights() {
    let fs = 44_100;
    let n = fs as usize / 2;
    let pcm = signal(n, fs, 77);
    let cut = table_cutoff(fs, 2, 192).unwrap();
    let mut base = cbr(fs, 2, 192);
    base.overrides.quant_search = QuantSearch::Hull;
    let b0 = encode_to_vec(base, &pcm).unwrap();
    let (_, s21_base, long) = scan(&b0, cut);
    let mut got = Vec::new();
    for w in [
        Sfb21Weight::Table,
        Sfb21Weight::Percent(0),
        Sfb21Weight::Percent(50),
        Sfb21Weight::Ignore,
    ] {
        let mut c = base;
        c.overrides.sfb21_weight = w;
        let x = encode_to_vec(c, &pcm).unwrap();
        assert!(x == encode_to_vec(c, &pcm).unwrap(), "{w:?}");
        assert!(x != b0, "{w:?}: no effect");
        assert_eq!(decode_len(&x), 2 * n, "{w:?}");
        let (bad, s21, l) = scan(&x, cut);
        assert_eq!(bad, 0, "{w:?}");
        assert_eq!(l, long);
        println!("hull {w:?}: sfb 21 coded in {s21}/{long} (weight 1: {s21_base})");
        got.push(s21);
    }
    // `extrapolate` on the hull path (its D uses the sfb 21 mask), both models.
    for model in [PsyModel::Iso, PsyModel::Fast] {
        let mut b = base;
        b.overrides.psy_model = model;
        let b1 = encode_to_vec(b, &pcm).unwrap();
        b.overrides.sfb21_thr = Sfb21Thr::Extrapolate;
        let x = encode_to_vec(b, &pcm).unwrap();
        assert!(x != b1, "extrapolate {model:?}: no effect on the hull path");
        assert_eq!(decode_len(&x), 2 * n);
        assert_eq!(scan(&x, cut).0, 0);
    }
    // `ignore` codes sfb 21 at the gain step whenever that step leaves a line (quiet
    // passages round to 0): at least as often as weight 1; weight 0 drops it.
    assert!(
        got[3] >= s21_base,
        "ignore codes sfb 21 less often than weight 1"
    );
    assert_eq!(got[1], 0, "weight 0 keeps sfb 21");
}
