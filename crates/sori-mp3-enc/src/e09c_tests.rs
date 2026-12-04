//! Task E-09c tests: fast analysis filterbank and fast MDCT (design 08 §2.3·§3.4, D-0096 ②)
//! against the f64 reference and the slow f32 path — the tolerance forms of 08 §2.3 and
//! 04 §8.3, the hybrid round trip (08 §4), band NMR at the same bitrate, determinism.
//! Report: `cargo test --release -p sori-mp3-enc --lib e09c_report -- --ignored --nocapture`.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::too_many_lines
)]

extern crate std;

use alloc::vec::Vec;
use std::println;

use sori_mp3_core::{BlockType, GranuleChannel};
use sori_mp3_dec::hybrid::{HybridBlock, HybridState};
use sori_mp3_dec::synth::SynthState;

use crate::analysis::{matrix_reference, Analysis};
use crate::e02_tests::Rng;
use crate::e04_tests::FORCED;
use crate::e05a_tests::{items, mono_or_stereo};
use crate::encoder::{GranuleLog, CODEC_DELAY};
use crate::hybrid::{mdct12, mdct36, GranuleSubbands, Hybrid};
use crate::psy::fast::PsyModel;
use crate::rate::{FastGg, GgSearch};
use crate::stream::{encode_to_vec, Encoder, EncoderConfig, Overrides};
use crate::window::{ENC_WIN_LONG, ENC_WIN_SHORT};
use crate::xform::{dct3_32, fold_y, mdct12_fast, mdct36_fast, Transform, TABLE_BYTES};

const PI: f64 = core::f64::consts::PI;
/// 2⁻¹⁹ and 2⁻¹⁸ (08 §2.3, 04 §8.3).
const TOL19: f64 = 1.0 / 524_288.0;
const TOL18: f64 = 1.0 / 262_144.0;

/// Worst `|Δ| / Σ|in|` and `Σ Δ²`, `Σ ref²` of one comparison.
#[derive(Default, Clone, Copy)]
struct Err {
    worst: f64,
    d2: f64,
    r2: f64,
    n: u64,
}

impl Err {
    fn add(&mut self, got: f32, want: f64, sum_abs: f64) {
        let d = f64::from(got) - want;
        if sum_abs > 0.0 {
            self.worst = self.worst.max(d.abs() / sum_abs);
        }
        self.d2 += d * d;
        self.r2 += want * want;
        self.n += 1;
    }
    fn rms_ratio(&self) -> f64 {
        (self.d2 / self.r2.max(1e-300)).sqrt()
    }
}

/// Test signals for the transforms: white noise, the E-02 music-like items and quiet noise
/// (level 1e−4), back to back.
fn transform_input(slots: usize) -> Vec<f32> {
    let n = 32 * slots;
    let mut rng = Rng(0x0e09_c0de_1234_5678);
    let mut x: Vec<f32> = (0..n / 3).map(|_| rng.uniform()).collect();
    for (_, s) in items(n / 3, 44_100) {
        x.extend_from_slice(&s[..(n / 3 / 6).min(s.len())]);
    }
    while x.len() < n {
        x.push(1e-4 * rng.uniform());
    }
    x.truncate(n);
    x
}

// ---------------------------------------------------------------------------------------
// ① Analysis filterbank (08 §2.3)

/// Per slot `|ΔS[i]| ≤ 2⁻¹⁹ Σ_k |Y[k]|` for the fast and the slow matrix step against the
/// f64 matrix of the same `Y`; over ≥ 1e4 slots the RMS ratio of the whole slot (window +
/// matrix) against an all-f64 analysis is ≤ 1e−6 for both.
#[test]
fn analysis_tolerance() {
    let slots = 12_000;
    let x = transform_input(slots);
    let mut a = Analysis::with(Transform::Fast);
    // All-f64 reference state, newest first.
    let mut x64 = [0.0f64; 512];
    let (mut fast_m, mut slow_m, mut fast_all, mut slow_all) = (
        Err::default(),
        Err::default(),
        Err::default(),
        Err::default(),
    );
    for t in 0..slots {
        let pcm: [f32; 32] = core::array::from_fn(|j| x[32 * t + j]);
        let y = a.window(&pcm);
        let sf = dct3_32(&fold_y(&y));
        let ss = matrix_reference(&y);
        x64.copy_within(0..480, 32);
        for i in 0..32 {
            x64[i] = f64::from(pcm[31 - i]);
        }
        let y64: [f64; 64] = core::array::from_fn(|i| {
            (0..8)
                .map(|j| f64::from(sori_mp3_core::synth::D[i + 64 * j]) / 32.0 * x64[i + 64 * j])
                .sum()
        });
        let sum_y: f64 = y.iter().map(|&v| f64::from(v).abs()).sum();
        for i in 0..32 {
            let m = |k: usize| (((2 * i + 1) as f64) * (k as f64 - 16.0) * PI / 64.0).cos();
            let s_same: f64 = (0..64).map(|k| m(k) * f64::from(y[k])).sum();
            let s_all: f64 = (0..64).map(|k| m(k) * y64[k]).sum();
            fast_m.add(sf[i], s_same, sum_y);
            slow_m.add(ss[i], s_same, sum_y);
            fast_all.add(sf[i], s_all, sum_y);
            slow_all.add(ss[i], s_all, sum_y);
        }
    }
    println!(
        "E-09c analysis ({slots} slots): matrix step worst |ΔS|/Σ|Y| fast {:.2e} slow {:.2e} \
         (bound {TOL19:.2e}); whole slot RMS ratio fast {:.2e} slow {:.2e} (bound 1e-6)",
        fast_m.worst,
        slow_m.worst,
        fast_all.rms_ratio(),
        slow_all.rms_ratio()
    );
    assert!(fast_m.worst <= TOL19, "fast {:.3e}", fast_m.worst);
    assert!(slow_m.worst <= TOL19, "slow {:.3e}", slow_m.worst);
    assert!(fast_all.rms_ratio() <= 1e-6, "{:.3e}", fast_all.rms_ratio());
    assert!(slow_all.rms_ratio() <= 1e-6, "{:.3e}", slow_all.rms_ratio());
    assert!(fast_m.n >= 320_000);
}

// ---------------------------------------------------------------------------------------
// ② MDCT 36·12 (04 §8.3 form), all four block types

/// For each window (normal, start, stop, short) 1e4 random blocks: fast and slow against
/// the f64 MDCT of the same windowed `z`, per output `|Δ| ≤ 2⁻¹⁹ Σ|z|` and RMS ratio
/// ≤ 1e−6; fast against slow `|Δ| ≤ 2⁻¹⁸ Σ|z|`.
#[test]
fn mdct_tolerance() {
    let blocks = 10_000;
    let mut rng = Rng(0x00e0_9c36);
    for (name, row) in [("normal", 0usize), ("start", 1), ("stop", 2), ("short", 3)] {
        let (mut fe, mut se, mut fs) = (Err::default(), Err::default(), Err::default());
        for b in 0..blocks {
            // Every tenth block quiet, to cover the small-magnitude end.
            let level = if b % 10 == 9 { 1e-4 } else { 1.0 };
            if row < 3 {
                let z: [f32; 36] =
                    core::array::from_fn(|k| level * rng.uniform() * ENC_WIN_LONG[row][k]);
                let sum: f64 = z.iter().map(|&v| f64::from(v).abs()).sum();
                let (f, s) = (mdct36_fast(&z), mdct36(&z));
                for i in 0..18 {
                    let want: f64 = (0..36)
                        .map(|k| {
                            f64::from(z[k])
                                * (PI / 72.0 * ((2 * k + 19) * (2 * i + 1)) as f64).cos()
                        })
                        .sum();
                    fe.add(f[i], want, sum);
                    se.add(s[i], want, sum);
                    fs.add(f[i], f64::from(s[i]), sum);
                }
            } else {
                let z: [f32; 12] =
                    core::array::from_fn(|k| level * rng.uniform() * ENC_WIN_SHORT[k]);
                let sum: f64 = z.iter().map(|&v| f64::from(v).abs()).sum();
                let (f, s) = (mdct12_fast(&z), mdct12(&z));
                for i in 0..6 {
                    let want: f64 = (0..12)
                        .map(|k| {
                            f64::from(z[k]) * (PI / 24.0 * ((2 * k + 7) * (2 * i + 1)) as f64).cos()
                        })
                        .sum();
                    fe.add(f[i], want, sum);
                    se.add(s[i], want, sum);
                    fs.add(f[i], f64::from(s[i]), sum);
                }
            }
        }
        println!(
            "E-09c MDCT {name}: worst |Δ|/Σ|z| fast {:.2e} slow {:.2e} fast−slow {:.2e}; \
             RMS ratio fast {:.2e} slow {:.2e}",
            fe.worst,
            se.worst,
            fs.worst,
            fe.rms_ratio(),
            se.rms_ratio()
        );
        assert!(fe.worst <= TOL19 && se.worst <= TOL19, "{name}");
        assert!(fs.worst <= TOL18, "{name}");
        assert!(fe.rms_ratio() <= 1e-6 && se.rms_ratio() <= 1e-6, "{name}");
    }
}

// ---------------------------------------------------------------------------------------
// ③ Hybrid round trip (08 §4: delay 1057), long and the forced block sequence

fn side_block(bt: BlockType) -> HybridBlock {
    let gc = GranuleChannel {
        window_switching_flag: bt != BlockType::Normal,
        block_type: bt,
        ..GranuleChannel::default()
    };
    HybridBlock::of(&gc)
}

/// Front end with `tf` + the decoder's hybrid and synthesis, block types `bt(g)`.
fn front_end(x: &[f32], tf: Transform, bt: impl Fn(usize) -> BlockType) -> f64 {
    let mut a = Analysis::with(tf);
    let mut h = Hybrid::with(tf);
    let mut dh = HybridState::new();
    let mut ds = SynthState::new();
    let mut y = Vec::with_capacity(x.len());
    for (g, chunk) in x.chunks_exact(576).enumerate() {
        let mut sub: GranuleSubbands = [[0.0; 32]; 18];
        for (t, s) in sub.iter_mut().enumerate() {
            *s = a.slot(&core::array::from_fn(|j| chunk[32 * t + j]));
        }
        let b = bt(g);
        let mut xr = h.granule(&sub, b);
        let sbs = dh.granule(0, &mut xr, side_block(b));
        y.extend_from_slice(&ds.granule(0, &sbs));
    }
    let (lo, hi) = (1200, x.len() - CODEC_DELAY - 600);
    let (mut s, mut e) = (0.0f64, 0.0f64);
    for i in lo..hi {
        let a = f64::from(x[i]);
        let d = f64::from(y[i + CODEC_DELAY]) - a;
        s += a * a;
        e += d * d;
    }
    10.0 * (s / e.max(1e-300)).log10()
}

#[test]
fn hybrid_round_trip_fast_vs_reference() {
    let n = 576 * FORCED.len();
    let mut rng = Rng(77);
    let noise: Vec<f32> = (0..n).map(|_| rng.uniform()).collect();
    let mut inputs: Vec<(&str, Vec<f32>)> = items(n, 44_100);
    inputs.push(("noise", noise));
    for (name, x) in &inputs {
        for (seq, forced) in [("long", false), ("forced", true)] {
            let bt = |g: usize| if forced { FORCED[g] } else { BlockType::Normal };
            let r = front_end(x, Transform::Reference, bt);
            let f = front_end(x, Transform::Fast, bt);
            println!("E-09c round trip {name} {seq}: reference {r:.2} dB, fast {f:.2} dB");
            assert!(f >= r - 0.1, "{name} {seq}: {f:.2} < {r:.2} − 0.1");
            assert!(f >= 80.0, "{name} {seq}: {f:.2}");
        }
    }
}

// ---------------------------------------------------------------------------------------
// ④ Band NMR at the same bitrate, ⑤ determinism

fn cfg_with(fs: u32, nch: u8, kbps: u16, tf: Transform, blocks: bool) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
    c.overrides = Overrides {
        transform: tf,
        block_switching: blocks,
        ..Overrides::default()
    };
    c
}

fn logs(cfg: EncoderConfig, pcm: &[f32]) -> Vec<GranuleLog> {
    let mut enc = Encoder::new(cfg).unwrap();
    enc.push(pcm).unwrap();
    enc.flush().unwrap();
    let mut out = Vec::new();
    enc.drain_into(&mut out);
    core::mem::take(&mut enc.coder_mut().log)
}

/// Mean band NMR (dB, model mask) and mean bits of a run.
fn nmr_bits(log: &[GranuleLog]) -> (f64, f64, f64) {
    let (mut n, mut s, mut bits) = (0u64, 0.0f64, 0u64);
    for g in log {
        n += u64::from(g.nmr_mask.0);
        s += g.nmr_mask.1;
        bits += u64::from(g.used);
    }
    (s, n as f64, bits as f64 / log.len().max(1) as f64)
}

/// Same CBR rate: the new default and the reference transform give band NMR means within
/// 0.05 dB (synthetic + E-02 music-like items, mono/stereo, 64/128 kbps, blocks off/on).
#[test]
fn band_nmr_fast_vs_reference() {
    let fs = 44_100u32;
    let all = items(fs as usize * 3 / 2, fs);
    let (mut sr, mut nr, mut sf, mut nf) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for (name, x) in &all {
        for nch in [1u8, 2] {
            let pcm = mono_or_stereo(x, nch);
            for kbps in [64u16, 128] {
                for blocks in [false, true] {
                    let (s1, n1, b1) = nmr_bits(&logs(
                        cfg_with(fs, nch, kbps, Transform::Reference, blocks),
                        &pcm,
                    ));
                    let (s2, n2, b2) = nmr_bits(&logs(
                        cfg_with(fs, nch, kbps, Transform::Fast, blocks),
                        &pcm,
                    ));
                    println!(
                        "E-09c NMR {name} {nch}ch {kbps} blocks {blocks}: reference {:+.3} dB \
                         fast {:+.3} dB (bits/unit {b1:.0} / {b2:.0})",
                        s1 / n1.max(1.0),
                        s2 / n2.max(1.0)
                    );
                    sr += s1;
                    nr += n1;
                    sf += s2;
                    nf += n2;
                }
            }
        }
    }
    let d = sf / nf - sr / nr;
    println!(
        "E-09c NMR all: reference {:+.4} dB, fast {:+.4} dB, Δ {d:+.4} dB",
        sr / nr,
        sf / nf
    );
    assert!(d.abs() <= 0.05, "Δ {d:+.4} dB");
}

/// D-0012: the fast default gives the same bytes twice and for any push split; also with
/// block switching and the fast model (whose analysis MDCT is the fast one too).
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn fast_default_is_deterministic() {
    let fs = 44_100u32;
    let x = &items(fs as usize, fs)[1].1;
    let pcm = mono_or_stereo(x, 2);
    for (blocks, model) in [
        (false, PsyModel::Iso),
        (true, PsyModel::Iso),
        (true, PsyModel::Fast),
    ] {
        let mut cfg = cfg_with(fs, 2, 128, Transform::Fast, blocks);
        cfg.overrides.psy_model = model;
        let a = encode_to_vec(cfg, &pcm).unwrap();
        assert_eq!(a, encode_to_vec(cfg, &pcm).unwrap());
        for chunk in [2usize, 1154, 8198] {
            let mut enc = Encoder::new(cfg).unwrap();
            for c in pcm.chunks(chunk) {
                enc.push(c).unwrap();
            }
            enc.flush().unwrap();
            let mut out = Vec::new();
            enc.drain_into(&mut out);
            // `encode_to_vec` writes the complete Info tag; compare the audio frames.
            let skip = |v: &[u8]| v.len() - out.len().min(v.len());
            assert_eq!(
                &a[skip(&a)..],
                &out[..],
                "blocks {blocks} {model:?} chunk {chunk}"
            );
        }
        // The reference transform is a different implementation: other bytes are allowed,
        // but it is deterministic too.
        let mut r = cfg;
        r.overrides.transform = Transform::Reference;
        assert_eq!(
            encode_to_vec(r, &pcm).unwrap(),
            encode_to_vec(r, &pcm).unwrap()
        );
    }
    println!("E-09c const tables: {TABLE_BYTES} B");
}

// ---------------------------------------------------------------------------------------
// Report: real-time factors (task `## 결과`)

#[test]
#[ignore = "report"]
fn e09c_report() {
    let fs = 44_100u32;
    let secs = 10usize;
    let all = items(fs as usize * 2, fs);
    let mut long = Vec::new();
    while long.len() < fs as usize * secs {
        for (_, x) in &all {
            long.extend_from_slice(x);
        }
    }
    long.truncate(fs as usize * secs);
    let pcm = mono_or_stereo(&long, 2);
    println!("| preset | kbps | reference × | fast × | speed-up |");
    println!("|---|---|---|---|---|");
    for (label, fast_preset) in [("default", false), ("fast candidate", true)] {
        for kbps in [64u16, 128] {
            let mut rt = [0.0f64; 2];
            for (k, tf) in [Transform::Reference, Transform::Fast]
                .into_iter()
                .enumerate()
            {
                let mut cfg = cfg_with(fs, 2, kbps, tf, false);
                if fast_preset {
                    cfg.overrides.gg_search = GgSearch::Fast(FastGg::default());
                    cfg.overrides.psy_model = PsyModel::Fast;
                }
                let mut t = [0.0f64; 3];
                for v in &mut t {
                    let s = std::time::Instant::now();
                    let out = encode_to_vec(cfg, &pcm).unwrap();
                    *v = s.elapsed().as_secs_f64();
                    assert!(!out.is_empty());
                }
                t.sort_by(f64::total_cmp);
                rt[k] = secs as f64 / t[1];
            }
            println!(
                "| {label} | {kbps} | {:.1} | {:.1} | {:.2} |",
                rt[0],
                rt[1],
                rt[1] / rt[0]
            );
        }
    }
    // Transform-only timing: 1e5 slots / long MDCTs.
    let x = transform_input(100_000);
    for tf in [Transform::Reference, Transform::Fast] {
        let mut a = Analysis::with(tf);
        let s = std::time::Instant::now();
        let mut acc = 0.0f32;
        for t in 0..100_000 {
            acc += a.slot(&core::array::from_fn(|j| x[32 * t + j]))[3];
        }
        let ta = s.elapsed().as_secs_f64();
        let z: [f32; 36] = core::array::from_fn(|k| x[k] * ENC_WIN_LONG[0][k]);
        let s = std::time::Instant::now();
        for i in 0..100_000 {
            let mut zz = z;
            zz[i % 36] += 1e-3;
            acc += match tf {
                Transform::Fast => mdct36_fast(&zz)[5],
                Transform::Reference => mdct36(&zz)[5],
            };
        }
        let tm = s.elapsed().as_secs_f64();
        println!(
            "{tf:?}: analysis slot {:.0} ns, MDCT36 {:.0} ns ({acc:.1})",
            ta * 1e4,
            tm * 1e4
        );
    }
}
