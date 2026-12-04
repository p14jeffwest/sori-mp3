//! E-06a tests (design 12 §9.1 ①⑥⑦, §9.2 (a)(b)(c)): `ms_forward` against the decoder's
//! M/S, the decision state machine on hand-made `J` and rule sequences, the M/S branches on
//! mono-copy / antiphase / independent-noise signals through our decoder (and ffmpeg when
//! installed), the default and mono bytes, the header, determinism; plus the measurement
//! report of `## 결과` (ignored).
//!
//! ⑥ (`μ_b` table = `stereo-mld-mu.txt`) is not tested: `j1_mld` is not implemented
//! (refused with `Feature::MsJ1Mld`), so the table is not in the code yet.

#![allow(
    clippy::many_single_char_names,
    clippy::float_cmp, // (a)(b): exactly 0 by construction
    clippy::manual_assert_eq, // whole streams: no 100 kB byte dumps on failure
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::too_many_lines
)]

extern crate std;

use alloc::format;
use alloc::vec::Vec;
use std::println;

use sori_mp3_core::{ChannelMode, FrameIter, InfoTag, SideInfo};
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};

use crate::e04_tests::{ffmpeg_decode, music_with_clicks, Rng};
use crate::encoder::CODEC_DELAY;
use crate::hull::QuantSearch;
use crate::rate::{Layout, MAX_BANDS};
use crate::stereo::{ms_forward, ms_inverse, silent, GranuleStats, MsStereo, StereoState};
use crate::stream::{encode_to_vec, Encoder, EncoderConfig, StereoMode};
use crate::{EncodeError, Feature, MsThreshold};

const BRANCHES: [MsStereo; 4] = [
    MsStereo::MsAlways,
    MsStereo::MsRule,
    MsStereo::MsHull,
    MsStereo::MsHullUncapped,
];

/// Config of a branch: `MsHull` runs with the hull quantiser it needs (12 §3.3).
fn cfg(fs: u32, nch: u8, kbps: u16, ms: MsStereo) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
    c.overrides.ms_stereo = ms;
    // E-06f (D-0172): written before the α ½ default.
    c.overrides.quant_shape = crate::QuantShape::Mask;
    if matches!(ms, MsStereo::MsHull | MsStereo::MsHullUncapped) {
        c.overrides.quant_search = QuantSearch::Hull;
        // E-06a's hull branches as built (the linear start gain): under the D-0122 `Log`
        // default the L = R music at 48 kHz 128 kbps is not all M/S with `ms_mask_mono =
        // Off` (12 §9.2 (a) finding B — `Reassign` is the cure, `e05e_tests`).
        c.overrides.hull_gg1 = crate::hull::HullGg1::Linear;
    }
    c
}

/// `f32` spacing at `|x|` (`x` finite).
fn ulp(x: f32) -> f32 {
    let a = x.abs();
    f32::from_bits(a.to_bits() + 1) - a
}

/// ① `ms_forward` → the decoder's M/S (03 §5), 2·10⁵ random pairs of mixed scale: error
/// ≤ 3 ulp of `max(|l|, |r|)` (the script's 3.00).
#[test]
fn ms_round_trip_within_3_ulp() {
    let mut rng = Rng(0xe06a);
    let mut worst = 0.0f32;
    let n = 200_000usize;
    let mut l = [0.0f32; 576];
    let mut r = [0.0f32; 576];
    for chunk in 0..n.div_ceil(576) {
        for k in 0..576 {
            // Scale 2^-20 … 2^10, sign and relative level random.
            let e = (rng.next() % 31) as i32 - 20;
            let s = 2.0f32.powi(e);
            l[k] = rng.uniform() * 2.0 * s;
            r[k] = if chunk % 3 == 0 {
                l[k] * (1.0 + 0.001 * rng.uniform())
            } else {
                rng.uniform() * 2.0 * s
            };
        }
        let (m, s) = ms_forward(&l, &r);
        let (l2, r2) = ms_inverse(&m, &s);
        for k in 0..576 {
            let u = ulp(l[k].abs().max(r[k].abs()));
            if u == 0.0 || u.is_nan() {
                continue;
            }
            let e = (l2[k] - l[k]).abs().max((r2[k] - r[k]).abs()) / u;
            worst = worst.max(e);
        }
    }
    println!("E-06a ①: worst round trip {worst:.2} ulp");
    assert!(worst <= 3.0, "{worst} ulp");
}

fn stats(p: f64, rho: f64, e_m: f64, e_s: f64) -> GranuleStats {
    GranuleStats {
        p,
        rho_sq: rho * rho.abs(),
        e_m,
        e_s,
        e_lr: e_m + e_s,
    }
}

/// ⑦ The state machine on a hand-made `J` sequence (12 §3.1, §3.3): first frame without
/// margin, margin ε = 0.05 on the current mode's side, minimum hold 2 frames, ties keep
/// the mode, "no opinion" keeps the mode; and the rule table of 12 §3.2.
#[test]
fn state_machine_table() {
    // (J_LR, J_MS) → mode after the frame, ms_age, switches.
    let table: [((f64, f64), bool, u32, u64); 10] = [
        ((100.0, 99.0), true, 1, 0),  // first frame: no margin → M/S
        ((90.0, 100.0), true, 2, 0),  // L/R better by 10 % but held (age 1 < 2)
        ((90.0, 100.0), false, 1, 1), // now it switches
        ((100.0, 96.0), false, 2, 1), // 96 ≥ 0.95·100: within the margin
        ((100.0, 94.0), true, 1, 2),  // 94 < 95 → M/S
        ((100.0, 100.0), true, 2, 2), // tie keeps the mode
        ((96.0, 100.0), true, 3, 2),  // 96 ≥ 95: within the margin
        ((94.0, 100.0), false, 1, 3), // 94 < 95 → L/R
        ((100.0, 50.0), false, 2, 3), // M/S far better but held (age 1 < 2)
        ((100.0, 50.0), true, 1, 4),  // switches
    ];
    let mut st = StereoState::default();
    for (i, &((jl, jm), ms, age, sw)) in table.iter().enumerate() {
        let d = st.normal(jl, jm);
        st.commit(d);
        assert_eq!((st.ms, st.ms_age, st.switches), (ms, age, sw), "frame {i}");
    }
    // "No opinion" keeps the mode whatever the hold.
    let quiet = [GranuleStats::default(); 2];
    assert!(silent(&quiet));
    assert!(st.fast(&quiet));
    // First frame silent: L/R, and the hold then applies.
    let mut s0 = StereoState::default();
    let d = s0.fast(&quiet);
    s0.commit(d);
    assert_eq!((s0.ms, s0.ms_age), (false, 1));
    let mono = [stats(0.0, 1.0, 1.0, 0.0); 2];
    assert!(!s0.fast(&mono), "age 1: held");

    // Rule table (12 §3.2): (stats, on, off).
    let rules: [(GranuleStats, bool, bool); 9] = [
        (stats(0.7, 0.0, 1.0, 1.0), true, false),    // A
        (stats(0.69, 0.0, 1.0, 1.0), false, false),  // p in [0.6, 0.7): neither
        (stats(0.59, 0.0, 1.0, 1.0), false, true),   // off
        (stats(0.0, 0.81, 1.0, 1.0), true, false),   // C
        (stats(0.0, 0.76, 1.0, 1.0), false, false),  // ρ in (0.75, 0.8]
        (stats(0.0, -0.9, 1.0, 1.0), false, false),  // ρ < −0.75 blocks off, not C
        (stats(0.0, 0.0, 1.0, 0.25), true, false),   // B: 6 dB (0.25 < 0.2512)
        (stats(0.0, 0.0, 0.25, 1.0), true, false),   // B mirrored (antiphase)
        (stats(0.0, 0.0, 1.0, 0.3163), false, true), // 4.999 dB: off allowed
    ];
    for (i, (g, on, off)) in rules.iter().enumerate() {
        assert_eq!((g.rule_on(), g.rule_off()), (*on, *off), "rule {i}");
    }
    // Two granules AND (on), AND of the off rule (off).
    let on = stats(0.8, 0.0, 1.0, 1.0);
    let mid = stats(0.65, 0.0, 1.0, 1.0);
    let off = stats(0.1, 0.0, 1.0, 1.0);
    let lr = StereoState::default();
    assert!(lr.fast(&[on, on]));
    assert!(!lr.fast(&[on, mid]));
    let ms = StereoState {
        ms: true,
        ms_age: 5,
        ..StereoState::default()
    };
    assert!(ms.fast(&[off, mid]), "one granule not off: stays M/S");
    assert!(!ms.fast(&[off, off]));
}

/// The rule statistics on hand-made spectra: `p` counts the energy of the bands within
/// 2 dB, bands with a zero mask in neither sum; `ρ` and the M/S energies.
#[test]
fn granule_stats_by_hand() {
    let lay = Layout::long(0);
    let mut xl = [0.0f32; 576];
    let mut xr = [0.0f32; 576];
    let mut ml = [0.0f32; MAX_BANDS];
    let mut mr = [0.0f32; MAX_BANDS];
    // Band 0: masks 1 dB apart (similar), band 1: 3 dB apart, band 2: mask 0.
    for (b, (a, c)) in [(1.0f32, 1.26f32), (1.0, 2.0), (1.0, 0.0)]
        .iter()
        .enumerate()
    {
        ml[b] = *a;
        mr[b] = *c;
        for i in lay.band(b) {
            xl[i] = 1.0;
            xr[i] = 0.5;
        }
    }
    let (xm, xs) = ms_forward(&xl, &xr);
    let g = GranuleStats::new(&xl, &xr, &xm, &xs, &ml, &mr, &lay);
    let w = |b: usize| lay.band(b).len() as f64;
    assert!((g.p - w(0) / (w(0) + w(1))).abs() < 1e-12, "p {}", g.p);
    assert!((g.rho_sq - 1.0).abs() < 1e-12, "fully correlated");
    let n = (w(0) + w(1) + w(2)) as f32;
    assert!((g.e_m as f32 - n * 1.125).abs() < 1e-3 * n);
    assert!((g.e_s as f32 - n * 0.125).abs() < 1e-3 * n);
}

/// Interleave two channels.
fn interleave(l: &[f32], r: &[f32]) -> Vec<f32> {
    l.iter().zip(r).flat_map(|(&a, &b)| [a, b]).collect()
}

/// Per audio frame (Info frame skipped): mode, `mode_extension`, `part2_3_length` per
/// granule/channel.
pub(crate) fn frames(mp3: &[u8]) -> Vec<(ChannelMode, u8, Vec<[u16; 2]>)> {
    let mut v = Vec::new();
    for f in FrameIter::new(mp3) {
        if InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
            continue;
        }
        let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
        let p23 = (0..usize::from(si.granules()))
            .map(|gr| [si.gr[gr][0].part2_3_length, si.gr[gr][1].part2_3_length])
            .collect();
        v.push((f.header.mode, f.header.mode_extension, p23));
    }
    v
}

pub(crate) fn decode(mp3: &[u8]) -> Vec<f32> {
    let opts = DecoderOptions {
        trim: Trim::Gapless,
        output_channels: None,
    };
    let d = decode_all(mp3, opts);
    assert_eq!(d.junk_bytes, 0, "junk");
    d.pcm
}

/// 12 §9.2 (a)(b)(c) for every branch × 64/128 kbps × 44.1/48/32 kHz: (a) L = R → every
/// frame M/S, S `part2_3_length` 0, decoded L − R = 0 exactly; (b) L = −R → every frame
/// M/S, M `part2_3_length` 0, decoded L + R = 0 exactly; (c) independent noise → mostly
/// L/R for the rule and the uncapped hull (all M/S for `MsAlways`) — R coloured;
/// equal-spectrum noise and the capped hull are only reported. Every stream: all frames
/// `mode = 01`, `mode_extension ∈ {00, 10}`, our decoder decodes N samples (ffmpeg too
/// when installed, once per signal and rate).
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn branches_on_mono_antiphase_and_noise() {
    for fs in [44_100u32, 48_000, 32_000] {
        let n = 12 * 1152 - CODEC_DELAY + 100;
        let music = music_with_clicks(n, fs, u64::from(fs));
        let mut rng = Rng(u64::from(fs) + 7);
        let nl: Vec<f32> = (0..n).map(|_| 0.3 * rng.gauss() / 3.5).collect();
        let nr: Vec<f32> = (0..n).map(|_| 0.3 * rng.gauss() / 3.5).collect();
        // R coloured (one-pole lowpass, same power): its band masks differ from L's by more
        // than 2 dB in most bands. Equal-spectrum independent noise (`nr`) satisfies the
        // J1 condition A (p ≥ 0.7) — reported (`c=`), not asserted (D-0099 ②).
        let mut y = 0.0f32;
        let col: Vec<f32> = nr
            .iter()
            .map(|&v| {
                y = 0.95 * y + v;
                y * 0.312
            })
            .collect();
        let neg: Vec<f32> = music.iter().map(|v| -v).collect();
        let sigs = [
            ("a", interleave(&music, &music)),
            ("b", interleave(&music, &neg)),
            ("c", interleave(&nl, &col)),
            ("c=", interleave(&nl, &nr)),
        ];
        for kbps in [64u16, 128] {
            for ms in BRANCHES {
                for (name, pcm) in &sigs {
                    let mut c = cfg(fs, 2, kbps, ms);
                    // E-23 (D-0221 ④): `MsRule` is the `DEFAULT` value the S2 segment (64/128
                    // MPEG-1) fills with `MsAlways` — `Off` keeps this branch the rule.
                    if ms == MsStereo::MsRule {
                        c.overrides.rate_table = crate::RateTable::Off;
                    }
                    let mp3 = encode_to_vec(c, pcm).unwrap();
                    let fr = frames(&mp3);
                    let tag = format!("{name} {fs} {kbps} {ms:?}");
                    assert!(fr.len() >= 12, "{tag}");
                    for (mode, ext, _) in &fr {
                        assert_eq!(*mode, ChannelMode::JointStereo, "{tag}");
                        assert!(*ext == 0 || *ext == 2, "{tag}: ext {ext}");
                    }
                    let n_ms = fr.iter().filter(|f| f.1 == 2).count();
                    let y = decode(&mp3);
                    assert_eq!(y.len(), pcm.len(), "{tag}: length");
                    match *name {
                        "a" | "b" => {
                            assert_eq!(n_ms, fr.len(), "{tag}: all frames M/S");
                            // (a): S is zero; (b): M is zero.
                            let zero_ch = usize::from(*name == "a");
                            for f in &fr {
                                for g in &f.2 {
                                    assert_eq!(g[zero_ch], 0, "{tag}: part2_3_length");
                                }
                            }
                            for (i, p) in y.chunks_exact(2).enumerate() {
                                let d = if *name == "a" {
                                    p[0] - p[1]
                                } else {
                                    p[0] + p[1]
                                };
                                assert_eq!(d, 0.0, "{tag}: sample {i}");
                            }
                        }
                        "c=" => println!("E-06a {tag}: {n_ms}/{} frames M/S", fr.len()),
                        _ => {
                            if ms == MsStereo::MsAlways {
                                assert_eq!(n_ms, fr.len(), "{tag}");
                            } else if ms == MsStereo::MsHull {
                                // 12 §3.3 with the Δ filter: reported only (D-0099 ①).
                                println!("E-06a {tag}: {n_ms}/{} frames M/S", fr.len());
                            } else {
                                assert!(2 * n_ms < fr.len(), "{tag}: {n_ms}/{} M/S", fr.len());
                            }
                        }
                    }
                    if kbps == 128 && ms == MsStereo::MsHullUncapped {
                        match ffmpeg_decode(&mp3, &format!("e06a_{name}_{fs}.mp3")) {
                            Some(z) => assert_eq!(z.len(), pcm.len(), "{tag}: ffmpeg"),
                            None => println!("E-06a {tag}: ffmpeg not found, skipped"),
                        }
                    }
                }
            }
        }
    }
}

/// Default bytes: `LrOnly` (the default) is today's output; `StereoMode::LeftRight` with
/// an M/S branch set is too; mono input gives the default bytes in every branch; the Info
/// frame of an M/S stream is joint stereo with `mode_extension` 0; `J1Mld` is refused.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn default_mono_and_header() {
    let fs = 44_100;
    let n = 6 * 1152;
    let music = music_with_clicks(n, fs, 3);
    let wide: Vec<f32> = music
        .iter()
        .enumerate()
        .flat_map(|(i, &v)| [v, 0.6 * music[(i + 311) % n]])
        .collect();
    // E-06f (D-0172): `LrOnly` + α 1 (the default before D-0172).
    let base = encode_to_vec(cfg(fs, 2, 128, MsStereo::LrOnly), &wide).unwrap();
    for ms in BRANCHES {
        let mut c = cfg(fs, 2, 128, ms);
        c.overrides.quant_search = QuantSearch::Gain;
        c.stereo = StereoMode::LeftRight;
        assert!(
            encode_to_vec(c, &wide).unwrap() == base,
            "{ms:?} with LeftRight"
        );
        let mono_base = encode_to_vec(cfg(fs, 1, 64, MsStereo::LrOnly), &music).unwrap();
        let mut m = cfg(fs, 1, 64, ms);
        m.overrides.quant_search = QuantSearch::Gain;
        assert!(
            encode_to_vec(m, &music).unwrap() == mono_base,
            "{ms:?} mono"
        );
        // Info frame header.
        let mp3 = encode_to_vec(cfg(fs, 2, 128, ms), &wide).unwrap();
        let f = FrameIter::new(&mp3).next().unwrap();
        assert!(InfoTag::parse_with_header(f.bytes, &f.header).is_ok());
        assert_eq!(f.header.mode, ChannelMode::JointStereo);
        assert_eq!(f.header.mode_extension, 0);
    }
    for (mode, ext, _) in frames(&base) {
        assert_eq!((mode, ext), (ChannelMode::Stereo, 0));
    }
    let mut j = cfg(fs, 2, 128, MsStereo::MsRule);
    j.overrides.ms_threshold = MsThreshold::J1Mld;
    assert_eq!(
        Encoder::new(j).err(),
        Some(EncodeError::Unsupported(Feature::MsJ1Mld))
    );
}

/// Determinism (D-0012): the same input twice and in three push sizes → the same bytes,
/// every branch; the streaming stats count the M/S frames of the stream.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn deterministic_and_push_independent() {
    let fs = 48_000;
    let n = 8 * 1152;
    let music = music_with_clicks(n, fs, 9);
    let mut rng = Rng(77);
    let pcm: Vec<f32> = music
        .iter()
        .enumerate()
        .flat_map(|(i, &v)| {
            let w = if i < n / 2 {
                0.9 * v
            } else {
                0.2 * rng.uniform()
            };
            [v, w]
        })
        .collect();
    for ms in BRANCHES {
        let c = cfg(fs, 2, 96, ms);
        let a = encode_to_vec(c, &pcm).unwrap();
        assert!(encode_to_vec(c, &pcm).unwrap() == a, "{ms:?} twice");
        let n_ms = frames(&a).iter().filter(|f| f.1 == 2).count() as u64;
        for step in [1usize, 577, 4099] {
            let mut e = Encoder::new(c).unwrap();
            for chunk in pcm.chunks(2 * step) {
                e.push(chunk).unwrap();
            }
            e.flush().unwrap();
            let mut out = Vec::new();
            e.drain_into(&mut out);
            assert_eq!(e.stats().ms_frames, n_ms, "{ms:?} stats");
            // The streaming encoder writes no Info frame (InfoTagMode::Auto): compare audio.
            let audio: Vec<u8> = a[a.len() - out.len()..].to_vec();
            assert!(out == audio, "{ms:?} push {step}");
        }
    }
}

/// Synthetic near-mono and wide stereo items for the report.
fn report_items(n: usize, fs: u32) -> Vec<(&'static str, Vec<f32>)> {
    let a = music_with_clicks(n, fs, 1);
    let b = music_with_clicks(n, fs, 2);
    let mut rng = Rng(3);
    let near: Vec<f32> = a
        .iter()
        .flat_map(|&v| [v, 0.95 * v + 0.01 * rng.uniform()])
        .collect();
    let wide: Vec<f32> = a
        .iter()
        .zip(&b)
        .enumerate()
        .flat_map(|(i, (&x, &y))| [x, 0.5 * y + 0.3 * a[(i + 701) % n]])
        .collect();
    // Alternating: near-mono and wide every 0.5 s (switching).
    let half = fs as usize / 2;
    let alt: Vec<f32> = (0..n)
        .flat_map(|i| {
            if (i / half) % 2 == 0 {
                [near[2 * i], near[2 * i + 1]]
            } else {
                [wide[2 * i], wide[2 * i + 1]]
            }
        })
        .collect();
    std::vec![("near-mono", near), ("wide", wide), ("alternating", alt)]
}

/// The `## 결과` measurement: per branch and item, M/S frame share, switches per second,
/// the decoded-domain L/R band NMR (mean dB over bands, L/R masks) against `LrOnly` at the
/// same bits, and the real-time factor. Release:
/// `cargo test --release -p sori-mp3-enc --lib e06a_report -- --ignored --nocapture`.
#[test]
#[ignore = "measurement report"]
fn e06a_report() {
    use std::time::Instant;
    let fs = 44_100;
    let secs = 8;
    let n = secs * fs as usize;
    for kbps in [64u16, 128] {
        for (name, pcm) in report_items(n, fs) {
            for (ms, quant) in [
                (MsStereo::LrOnly, QuantSearch::Gain),
                (MsStereo::MsAlways, QuantSearch::Gain),
                (MsStereo::MsRule, QuantSearch::Gain),
                (MsStereo::LrOnly, QuantSearch::Hull),
                (MsStereo::MsAlways, QuantSearch::Hull),
                (MsStereo::MsRule, QuantSearch::Hull),
                (MsStereo::MsHull, QuantSearch::Hull),
                (MsStereo::MsHullUncapped, QuantSearch::Hull),
            ] {
                let mut c =
                    EncoderConfig::cbr(fs, 2, kbps).with_output_rate(crate::RateSelect::Input);
                c.overrides.ms_stereo = ms;
                c.overrides.quant_search = quant;
                let mut best = f64::INFINITY;
                let (mut frames_ms, mut switches, mut nmr) = (0, 0, (0.0, 0u32));
                let mut bits = 0u64;
                for rep in 0..3 {
                    let mut e = Encoder::new(c).unwrap();
                    if rep == 0 {
                        e.coder_mut().lr_nmr = Some(Vec::new());
                    }
                    let t = Instant::now();
                    e.push(&pcm).unwrap();
                    e.flush().unwrap();
                    let mut out = Vec::new();
                    e.drain_into(&mut out);
                    let dt = t.elapsed().as_secs_f64();
                    if rep == 0 {
                        bits = frames(&out)
                            .iter()
                            .flat_map(|f| f.2.iter().map(|g| u64::from(g[0]) + u64::from(g[1])))
                            .sum();
                        let v = e.coder_mut().lr_nmr.take().unwrap();
                        nmr = v.iter().fold((0.0, 0), |(s, k), &(a, b)| (s + a, k + b));
                        frames_ms = e.stats().ms_frames;
                        switches = e.stats().ms_switches;
                    } else {
                        best = best.min(dt);
                    }
                    if rep == 0 {
                        best = dt;
                    }
                }
                let frames = (n + CODEC_DELAY).div_ceil(1152);
                println!(
                    "E-06a {kbps:>3} {name:<11} {quant:?} {ms:<14?}: M/S {:5.1} %  switches {:4.2}/s  L/R NMR {:+6.2} dB  part2_3 {:6.1} kbit/s  {:5.1}x",
                    100.0 * frames_ms as f64 / frames as f64,
                    switches as f64 / secs as f64,
                    nmr.0 / f64::from(nmr.1),
                    bits as f64 / 1000.0 / secs as f64,
                    secs as f64 / best,
                );
            }
        }
    }
}
