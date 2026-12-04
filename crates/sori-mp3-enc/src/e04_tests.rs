//! E-04 tests (design 11 §8): attack detector ①–③, state machine ④, forced block sequences
//! ⑤, short quantisation ⑥, determinism ⑧ and the pre-echo report ⑦.

#![allow(
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::similar_names
)]

extern crate std;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use std::println;

use sori_mp3_core::BlockType;

use crate::analysis::Analysis;
use crate::attack::{AttackInfo, Detector, LOOK};
use crate::blocks::GreedyDecider;
use crate::hybrid::GranuleSubbands;

pub(crate) struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// Uniform in [−0.5, 0.5).
    pub fn uniform(&mut self) -> f32 {
        ((self.next() >> 40) as f32 / (1u64 << 24) as f32) - 0.5
    }
    /// Approximately normal, unit variance (Irwin–Hall, 12 uniforms).
    pub fn gauss(&mut self) -> f32 {
        (0..12).map(|_| self.uniform()).sum()
    }
}

pub(crate) const RATES: [u32; 6] = [44_100, 48_000, 32_000, 22_050, 24_000, 16_000];

/// The click of the design script: 32 samples, `amp·e^(−k/6)` with alternating sign.
pub(crate) fn click(x: &mut [f32], n: usize, amp: f32) {
    for k in 0..32 {
        if let Some(v) = x.get_mut(n + k) {
            let s = if k % 2 == 0 { 1.0 } else { -1.0 };
            *v += amp * (-(k as f32) / 6.0).exp() * s;
        }
    }
}

/// A ≈ 1 ms decaying burst (11 §8 ①): `amp·e^(−k/τ)`, `τ` = 0.5 ms, 1 ms long, alternating
/// sign (broadband, energy at the top).
pub(crate) fn burst(x: &mut [f32], n: usize, amp: f32, fs: u32) {
    let len = (fs / 1000) as usize;
    let tau = len as f32 / 2.0;
    for k in 0..len {
        if let Some(v) = x.get_mut(n + k) {
            let s = if k % 2 == 0 { 1.0 } else { -1.0 };
            *v += amp * (-(k as f32) / tau).exp() * s;
        }
    }
}

/// Analysis subband samples of a mono signal, granule by granule (whole granules only).
pub(crate) fn subbands(x: &[f32]) -> Vec<GranuleSubbands> {
    let mut a = Analysis::new();
    x.chunks_exact(576)
        .map(|g| {
            let mut sub: GranuleSubbands = [[0.0; 32]; 18];
            for (t, s) in sub.iter_mut().enumerate() {
                let slot: [f32; 32] = core::array::from_fn(|j| g[32 * t + j]);
                *s = a.slot(&slot);
            }
            sub
        })
        .collect()
}

/// Detector over a mono signal: per-granule [`AttackInfo`] (granule `a` at index `a`, the
/// last granule's is not final and is dropped), the global onset slots, and the detector.
fn detect(x: &[f32]) -> (Vec<AttackInfo>, Vec<u64>, Detector) {
    let mut d = Detector::new();
    let mut infos = Vec::new();
    for sub in subbands(x) {
        if let Some(a) = d.granule(&sub) {
            infos.push(a);
        }
    }
    let onsets = infos
        .iter()
        .enumerate()
        .filter_map(|(a, i)| i.onset.map(|j| 18 * a as u64 + u64::from(j)))
        .collect();
    (infos, onsets, d)
}

/// Refined onsets of a mono signal by both rules of 11 §8 ①: the flux maximum in
/// `[j0, j0 + LOOK]` (the encoder's) and the alternative "first slot whose flux reaches half
/// that maximum".
fn onsets_both_rules(x: &[f32]) -> Vec<(u64, u64)> {
    let mut d = Detector::new();
    let m: Vec<_> = subbands(x).iter().flatten().map(|s| d.slot(s).0).collect();
    let mut out = Vec::new();
    let mut t = 0;
    while t < m.len() {
        if m[t].candidate {
            let end = (t + LOOK as usize + 1).min(m.len());
            let mut best = t;
            for k in t..end {
                if m[k].f > m[best].f {
                    best = k;
                }
            }
            let half = (t..end)
                .find(|&k| m[k].f >= 0.5 * m[best].f)
                .unwrap_or(best);
            out.push((best as u64, half as u64));
            t = end;
        } else {
            t += 1;
        }
    }
    out
}

/// Background signals of design 11 §8 ①.
fn background(kind: usize, n: usize, fs: u32, rng: &mut Rng) -> Vec<f32> {
    (0..n)
        .map(|i| match kind {
            0 => 0.0,
            1 => 0.01 * rng.gauss(),
            2 => 0.1 * rng.gauss(),
            _ => {
                let t = i as f32 / fs as f32;
                0.03 * (2.0 * core::f32::consts::PI * 1000.0 * t).sin() + 0.01 * rng.gauss()
            }
        })
        .collect()
}

const BG_NAMES: [&str; 4] = ["silence", "noise -40", "noise -20", "tone -30"];

/// 11 §8 ①: a click at every slot of a granule × 4 backgrounds × 6 rates — the refined
/// onset (through the per-granule `AttackInfo`) is within 1 slot of `(n + 225)/32`.
/// Pitched attacks (decaying 440 Hz and a 3-harmonic "piano") are reported only.
#[test]
fn onset_position_clicks_and_pitched() {
    let mut rng = Rng(0x0e04_0001);
    let g0 = 10usize; // granule of the click: 180 slots, past the 60-slot start-up
    let len = 576 * (g0 + 4);
    let mut worst = [0.0f64; 4];
    let mut count = 0;
    for &fs in &RATES {
        for (bg, worst_bg) in worst.iter_mut().enumerate() {
            for j in 0..18 {
                let off = (rng.next() % 32) as usize;
                let n = 32 * (18 * g0 + j) + off - 225;
                let mut x = background(bg, len, fs, &mut rng);
                // α = +10 dB: on −20 dBFS noise the click must be louder to be an attack.
                click(&mut x, n, if bg == 2 { 2.5 } else { 0.8 });
                let truth = (n as f64 + 225.0) / 32.0;
                let (_, on, _) = detect(&x);
                let near: Vec<f64> = on
                    .iter()
                    .map(|&o| o as f64 - truth)
                    .filter(|e| e.abs() <= LOOK as f64)
                    .collect();
                assert!(
                    !near.is_empty(),
                    "{fs} {} slot {j}: click missed (onsets {on:?}, truth {truth:.2})",
                    BG_NAMES[bg]
                );
                let e = near[0];
                assert!(
                    e.abs() <= 1.0,
                    "{fs} {} slot {j}: onset error {e:.2}",
                    BG_NAMES[bg]
                );
                *worst_bg = worst_bg.max(e.abs());
                // Nothing else on a steady background after the 60-slot start-up.
                let late = on.iter().filter(|&&o| o >= 60).count();
                assert_eq!(late, 1, "{fs} {} slot {j}: {on:?}", BG_NAMES[bg]);
                count += 1;
            }
        }
    }
    println!("E-04 ① clicks: {count} cases, worst |error| per background {worst:.2?} slot");

    // Pitched attacks: distribution of (onset − truth), reported.
    let mut hist: Vec<(String, [u32; 7], u32)> = Vec::new();
    let bin = |e: f64| match e {
        e if e <= -1.0 => 0,
        e if e <= 0.0 => 1,
        e if e <= 1.0 => 2,
        e if e <= 2.0 => 3,
        e if e <= 3.0 => 4,
        e if e <= 4.5 => 5,
        _ => 6,
    };
    for (name, harmonics) in [("decaying 440 Hz", 1usize), ("piano-like 3 harm.", 3)] {
        let mut bins = [0u32; 7]; // ≤−1, (−1,0], (0,1], (1,2], (2,3], (3,4.5], >4.5
        let mut alt = [0u32; 7];
        let mut missed = 0;
        for &fs in &RATES {
            for j in 0..18 {
                let off = (rng.next() % 32) as usize;
                let n = 32 * (18 * g0 + j) + off - 225;
                let mut x = background(1, len, fs, &mut rng);
                for (i, v) in x.iter_mut().enumerate().skip(n) {
                    let t = (i - n) as f32 / fs as f32;
                    let mut s = 0.0;
                    for h in 1..=harmonics {
                        s += (2.0 * core::f32::consts::PI * 440.0 * h as f32 * t).sin() / h as f32;
                    }
                    *v += 0.5 * (-t / 0.2).exp() * s;
                }
                let truth = (n as f64 + 225.0) / 32.0;
                let (_, on, _) = detect(&x);
                let Some(e) = on
                    .iter()
                    .map(|&o| o as f64 - truth)
                    .find(|e| e.abs() <= LOOK as f64)
                else {
                    missed += 1;
                    continue;
                };
                bins[bin(e)] += 1;
                let both = onsets_both_rules(&x);
                if let Some(&(mx, half)) = both
                    .iter()
                    .find(|(o, _)| (*o as f64 - truth).abs() <= LOOK as f64)
                {
                    assert_eq!(mx as f64 - truth, e, "both paths agree");
                    alt[bin(half as f64 - truth)] += 1;
                }
            }
        }
        hist.push((String::from(name), bins, missed));
        hist.push((format!("{name}, half-max rule"), alt, missed));
    }
    for (name, bins, missed) in &hist {
        println!(
            "E-04 ① {name}: onset − truth ≤−1 {} | (−1,0] {} | (0,1] {} | (1,2] {} | (2,3] {} | (3,4.5] {} | >4.5 {} | missed {missed}",
            bins[0], bins[1], bins[2], bins[3], bins[4], bins[5], bins[6]
        );
    }
}

/// Sustained test signals of 11 §8 ②: sine, stationary noise, a synthetic string (sawtooth
/// partials with vibrato) and an organ (steady harmonic stack).
fn sustained(kind: usize, n: usize, fs: u32, rng: &mut Rng) -> Vec<f32> {
    let pi2 = 2.0 * core::f32::consts::PI;
    let mut ph = 0.0f32;
    (0..n)
        .map(|i| {
            let t = i as f32 / fs as f32;
            match kind {
                0 => 0.5 * (pi2 * 997.0 * t).sin(),
                1 => 0.1 * rng.gauss(),
                2 => {
                    let f = 196.0 * (1.0 + 0.006 * (pi2 * 5.5 * t).sin());
                    ph += pi2 * f / fs as f32;
                    if ph > pi2 * 1000.0 {
                        ph -= pi2 * 1000.0;
                    }
                    (1..12)
                        .map(|h| 0.25 / h as f32 * (ph * h as f32).sin())
                        .sum::<f32>()
                        + 0.002 * rng.gauss()
                }
                _ => [130.81f32, 261.63, 392.0, 523.25, 784.0, 1046.5]
                    .iter()
                    .enumerate()
                    .map(|(k, &f)| 0.12 / (k + 1) as f32 * (pi2 * f * t).sin())
                    .sum(),
            }
        })
        .collect()
}

/// 11 §8 ②: no candidate after the 60-slot start-up on sustained signals. Release builds run
/// 2.5 min of each of the four signals (10 min in all, rates rotating); debug builds 15 s.
#[test]
fn no_false_positives_on_sustained_signals() {
    let secs = if cfg!(debug_assertions) { 15 } else { 150 };
    let mut rng = Rng(0x0e04_0002);
    let names = ["sine", "noise", "string", "organ"];
    let mut total_s = 0.0;
    for kind in 0..4 {
        let fs = RATES[kind % RATES.len()];
        // Generated and analysed in 10 s pieces would restart the detector; one piece.
        let n = (secs * fs as usize) / 576 * 576;
        let x = sustained(kind, n, fs, &mut rng);
        let mut d = Detector::new();
        let mut a = Analysis::new();
        let mut late = 0u64;
        for (t, s) in x.chunks_exact(32).enumerate() {
            let slot: [f32; 32] = core::array::from_fn(|j| s[j]);
            let (m, _) = d.slot(&a.slot(&slot));
            if m.candidate && t >= 60 {
                late += 1;
            }
        }
        println!(
            "E-04 ② {} {fs} Hz {secs} s: candidates after start-up {late} (all {})",
            names[kind], d.candidates
        );
        assert_eq!(late, 0, "{}", names[kind]);
        total_s += n as f64 / f64::from(fs);
    }
    println!("E-04 ② total {total_s:.0} s");
}

/// 11 §8 ③: drum rolls with gaps of 6–20 slots — every click raises a candidate (in the
/// `LOOK` slots before its onset or the slot after; asserted for gaps 7–20, the gap-6
/// count is reported, D-0084 ①) and every click's block is SHORT (asserted for all gaps
/// 6–20 — D-0084 reads "detected" as the block decision); how many clicks get their own refined onset
/// is reported (close clicks share one refinement window, 11 §2.3); a +30 dB level step
/// gives at most 8 candidate slots.
#[test]
fn drum_rolls_and_level_step() {
    use crate::blocks::BlockDecider;
    let mut rng = Rng(0x0e04_0003);
    let fs = 44_100;
    let mut report = Vec::new();
    for gap in 6..=20usize {
        let len = 576 * 40;
        let mut x = background(1, len, fs, &mut rng);
        let ns: Vec<usize> = (0..10)
            .map(|i| 32 * (80 + gap * i) + (rng.next() % 32) as usize)
            .collect();
        for &n in &ns {
            click(&mut x, n, 0.5);
        }
        let subs = subbands(&x);
        let mut d = Detector::new();
        let mut cands = Vec::new();
        for (t, s) in subs.iter().flatten().enumerate() {
            if d.slot(s).0.candidate {
                cands.push(t);
            }
        }
        let mut d = Detector::new();
        let infos: Vec<AttackInfo> = subs.iter().filter_map(|sub| d.granule(sub)).collect();
        let on: Vec<u64> = infos
            .iter()
            .enumerate()
            .filter_map(|(a, i)| i.onset.map(|j| 18 * a as u64 + u64::from(j)))
            .collect();
        let mut g = GreedyDecider::new(1);
        for a in &infos {
            g.push(&[*a, AttackInfo::NONE], [0.0; 2]);
        }
        g.finish();
        let blocks: Vec<BlockType> = core::iter::from_fn(|| g.pop()).collect();
        valid_sequence(&blocks).unwrap();
        let (mut c_ok, mut b_ok, mut o_ok) = (0, 0, 0);
        for &n in &ns {
            let truth = (n as f64 + 225.0) / 32.0;
            c_ok += u32::from(
                cands
                    .iter()
                    .any(|&c| c as f64 >= truth - LOOK as f64 - 1.0 && c as f64 <= truth + 1.0),
            );
            b_ok += u32::from(blocks[truth as usize / 18] == BlockType::Short);
            o_ok += u32::from(on.iter().any(|&o| (o as f64 - truth).abs() <= 1.0));
        }
        println!(
            "E-04 ③ gap {gap}: candidate {c_ok}/10, short block {b_ok}/10, own onset {o_ok}/10"
        );
        report.push((gap, c_ok, b_ok, o_ok));
    }
    // D-0084 ①: with re-freeze at `t - last_freeze >= 2H` every click's block is SHORT
    // for every gap 6–20; candidate coverage is asserted from gap 7 (gap 6 reported).
    for &(gap, c_ok, b_ok, _) in &report {
        assert_eq!(b_ok, 10, "gap {gap}: short blocks");
        if gap >= 7 {
            assert_eq!(c_ok, 10, "gap {gap}: candidates");
        }
    }
    let len = 576 * 30;
    let mut x = background(1, len, fs, &mut rng);
    for v in x.iter_mut().skip(32 * 100) {
        *v += 0.3 * rng.gauss();
    }
    let mut d = Detector::new();
    let mut a = Analysis::new();
    let mut cands = Vec::new();
    for (t, s) in x.chunks_exact(32).enumerate() {
        let slot: [f32; 32] = core::array::from_fn(|j| s[j]);
        if d.slot(&a.slot(&slot)).0.candidate && t >= 60 {
            cands.push(t);
        }
    }
    println!("E-04 ③ +30 dB step: candidate slots {cands:?}");
    assert!(!cands.is_empty() && cands.len() <= 8, "{cands:?}");
    assert!(cands[cands.len() - 1] - cands[0] <= 8, "{cands:?}");
}

/// Whether a block sequence is valid (11 §4.1, 06 E10): no NORM/STOP → SHORT directly, START
/// is followed by SHORT, SHORT by SHORT or STOP, STOP is preceded by SHORT, START by NORM or
/// STOP; block 0 may be SHORT; the last block may be SHORT.
pub(crate) fn valid_sequence(s: &[BlockType]) -> Result<(), String> {
    use BlockType::{Normal, Short, Start, Stop};
    for (i, w) in s.windows(2).enumerate() {
        let ok = !matches!(
            (w[0], w[1]),
            (Normal | Stop, Short | Stop)
                | (Start, Normal | Start | Stop)
                | (Short, Normal | Start)
        );
        if !ok {
            return Err(format!("{:?} → {:?} at {i}", w[0], w[1]));
        }
    }
    if s.first() == Some(&Stop) {
        return Err(String::from("STOP first"));
    }
    if s.last() == Some(&Start) {
        return Err(String::from("START last"));
    }
    Ok(())
}

/// 11 §8 ④: 10⁶ random `need` values through the greedy machine — the output is always
/// valid, every `need[b]` block is SHORT, and block 0 may be SHORT.
#[test]
fn greedy_state_machine_random_needs() {
    use crate::blocks::BlockDecider;
    let mut rng = Rng(0x0e04_0004);
    let mut d = GreedyDecider::new(1);
    let mut needs = Vec::with_capacity(1_000_000);
    for k in 0..1_000_000u32 {
        // Runs of different densities.
        let p = [2u64, 8, 50, 90][(k / 997 % 4) as usize];
        let need = rng.next() % 100 < p;
        needs.push(need);
        d.push_need(need);
    }
    d.finish();
    let mut out = Vec::with_capacity(needs.len());
    while let Some(b) = d.pop() {
        out.push(b);
    }
    assert_eq!(out.len(), needs.len());
    valid_sequence(&out).unwrap();
    for (b, (&need, &t)) in needs.iter().zip(out.iter()).enumerate() {
        if need {
            assert_eq!(t, BlockType::Short, "block {b}");
        }
    }
    let counts = [
        BlockType::Normal,
        BlockType::Start,
        BlockType::Short,
        BlockType::Stop,
    ]
    .map(|t| out.iter().filter(|&&b| b == t).count());
    println!("E-04 ④ 10^6 blocks: NORM/START/SHORT/STOP {counts:?}");
    // Block 0 SHORT at once.
    let mut d = GreedyDecider::new(1);
    d.push_need(true);
    d.push_need(false);
    d.push_need(false);
    d.finish();
    let v: Vec<_> = core::iter::from_fn(|| d.pop()).collect();
    assert_eq!(
        v,
        vec![BlockType::Short, BlockType::Stop, BlockType::Normal]
    );
}

// ---------------------------------------------------------------------------------------
// ⑤ forced block sequences

use sori_mp3_core::{FrameIter, GranuleChannel, SideInfo};
use sori_mp3_dec::hybrid::{HybridBlock, HybridState};
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};
use sori_mp3_dec::synth::SynthState;

use crate::encoder::{BlockMode, CODEC_DELAY};
use crate::hybrid::Hybrid;
use crate::stream::Encoder;
use crate::{EncoderConfig, InfoTagMode};

use BlockType::{Normal as N, Short as S, Start as A, Stop as P};

/// 40 blocks: SHORT first (block 0), every transition (N→N, N→A, A→S, S→S, S→P, P→N,
/// P→A), runs of SHORT, and SHORT last.
pub(crate) static FORCED: [BlockType; 40] = [
    S, S, P, N, N, A, S, P, A, S, S, S, P, N, A, S, P, N, N, N, //
    A, S, S, P, A, S, P, N, A, S, S, S, S, P, N, N, A, S, S, S,
];

fn side_block(bt: BlockType) -> HybridBlock {
    let gc = GranuleChannel {
        window_switching_flag: bt != N,
        block_type: bt,
        ..GranuleChannel::default()
    };
    HybridBlock::of(&gc)
}

/// Music-like test signal with clicks (mono).
pub(crate) fn music_with_clicks(n: usize, fs: u32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let pi2 = 2.0 * core::f32::consts::PI;
    let mut x: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f32 / fs as f32;
            [220.0f32, 277.18, 329.63, 440.0]
                .iter()
                .map(|&f| 0.08 * (pi2 * f * t).sin() + 0.03 * (pi2 * 2.0 * f * t).sin())
                .sum::<f32>()
                + 0.01 * rng.gauss()
        })
        .collect();
    let mut at = fs as usize / 7;
    while at + 64 < n {
        click(&mut x, at, 0.7);
        at += fs as usize / 5 + (rng.next() % 2000) as usize;
    }
    x
}

/// 11 §8 ⑤ (front end): the forced sequence through the encoder's hybrid filterbank and the
/// decoder's real IMDCT/overlap/synthesis without quantisation — delay 1057, SNR ≥ 80 dB
/// (08 §8 ② for block sequences).
#[test]
fn forced_sequence_front_end_round_trip() {
    let x = music_with_clicks(576 * FORCED.len(), 44_100, 7);
    let subs = subbands(&x);
    let mut hyb = Hybrid::new();
    let mut dh = HybridState::new();
    let mut ds = SynthState::new();
    let mut y = Vec::with_capacity(x.len());
    for (sub, &bt) in subs.iter().zip(FORCED.iter()) {
        let mut xr = hyb.granule(sub, bt);
        let sbs = dh.granule(0, &mut xr, side_block(bt));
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
    let snr = 10.0 * (s / e).log10();
    println!("E-04 ⑤ front end, forced sequence: SNR {snr:.1} dB");
    assert!(snr >= 80.0, "{snr:.1} dB");
}

pub(crate) fn ffmpeg_decode(mp3: &[u8], name: &str) -> Option<Vec<f32>> {
    use std::process::Command;
    let ok = Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !ok {
        return None;
    }
    let path = std::env::temp_dir().join(name);
    std::fs::write(&path, mp3).unwrap();
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(&path)
        .args(["-f", "f32le", "-acodec", "pcm_f32le", "-"])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && err.trim().is_empty(),
        "ffmpeg {name}: {err}"
    );
    Some(
        out.stdout
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect(),
    )
}

pub(crate) fn snr_db(x: &[f32], y: &[f32]) -> f64 {
    let (mut s, mut e) = (0.0f64, 0.0f64);
    for (&a, &b) in x.iter().zip(y.iter()) {
        s += f64::from(a) * f64::from(a);
        e += (f64::from(b) - f64::from(a)).powi(2);
    }
    10.0 * (s / e.max(1e-300)).log10()
}

/// Encode `pcm` with block mode `blocks` and a complete Info tag.
pub(crate) fn encode_blocks(cfg: EncoderConfig, blocks: BlockMode, pcm: &[f32]) -> Vec<u8> {
    let mut cfg = cfg;
    cfg.info_tag = InfoTagMode::Placeholder;
    let mut enc = Encoder::with_blocks(cfg, blocks).unwrap();
    enc.push(pcm).unwrap();
    enc.flush().unwrap();
    let mut out = Vec::new();
    enc.drain_into(&mut out);
    let tag = enc.info_frame().unwrap();
    out[..tag.len()].copy_from_slice(tag);
    out
}

/// Block types of every granule/channel in the side info (both channels must agree).
pub(crate) fn coded_blocks(mp3: &[u8]) -> Vec<BlockType> {
    let mut v = Vec::new();
    for f in FrameIter::new(mp3).skip(1) {
        let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
        for gr in 0..usize::from(si.granules()) {
            let g0 = si.gr[gr][0];
            for ch in 0..usize::from(si.channels()) {
                let g = si.gr[gr][ch];
                assert!(!g.mixed_block_flag);
                assert_eq!(g.block_type, g0.block_type);
                assert_eq!(g.window_switching_flag, g.block_type != N);
                if g.block_type == S {
                    assert!(!g.preflag);
                } else {
                    assert_eq!(g.subblock_gain, [0; 3]);
                }
            }
            v.push(if g0.window_switching_flag {
                g0.block_type
            } else {
                N
            });
        }
    }
    v
}

/// 11 §8 ⑤: forced sequences (every transition, SHORT runs, block 0 and the last block
/// SHORT) at MPEG-1 and LSF rates, mono and stereo — the side info carries exactly the
/// intended block types, our decoder and ffmpeg decode N samples (gapless), and the
/// 320/160 kbps SNR stays close to the all-long encode of the same signal.
#[test]
fn forced_sequence_round_trip() {
    for (fs, nch, kbps) in [
        (44_100u32, 1u8, 320u16),
        (48_000, 2, 320),
        (32_000, 1, 256),
        (22_050, 1, 160),
        (24_000, 2, 160),
        (16_000, 1, 128),
    ] {
        let spf = if fs >= 32_000 { 1152 } else { 576 };
        let ngr = spf / 576;
        let frames = FORCED.len() / ngr;
        let n = frames * spf - CODEC_DELAY - 37; // F = frames exactly
        let mono = music_with_clicks(n, fs, u64::from(fs));
        let pcm: Vec<f32> = if nch == 1 {
            mono.clone()
        } else {
            mono.iter()
                .enumerate()
                .flat_map(|(i, &v)| [v, 0.7 * mono[(i + 101) % n]])
                .collect()
        };
        let cfg = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
        let mp3 = encode_blocks(cfg, BlockMode::Forced(&FORCED), &pcm);
        let blocks = coded_blocks(&mp3);
        assert_eq!(blocks, FORCED, "{fs} {nch}: block types in the side info");
        let long = encode_blocks(cfg, BlockMode::Long, &pcm);
        let opts = DecoderOptions {
            trim: Trim::Gapless,
            output_channels: None,
        };
        let d = decode_all(&mp3, opts);
        assert_eq!(
            d.pcm.len(),
            n * usize::from(nch),
            "{fs} {nch}: gapless length"
        );
        let dl = decode_all(&long, opts);
        let (snr, snr_long) = (snr_db(&pcm, &d.pcm), snr_db(&pcm, &dl.pcm));
        let ff = ffmpeg_decode(&mp3, &format!("e04_forced_{fs}_{nch}.mp3"));
        let snr_ff = ff.as_ref().map(|y| {
            assert_eq!(
                y.len(),
                n * usize::from(nch),
                "{fs} {nch}: ffmpeg gapless length"
            );
            snr_db(&pcm, y)
        });
        println!(
            "E-04 ⑤ {fs} Hz {nch} ch {kbps} kbps: SNR forced {snr:.1} dB (ffmpeg {}), all long {snr_long:.1} dB",
            snr_ff.map_or_else(|| String::from("skipped"), |v| format!("{v:.1}"))
        );
        assert!(
            snr >= snr_long - 6.0 && snr >= 15.0,
            "{fs} {nch}: {snr:.1} vs {snr_long:.1}"
        );
        if let Some(v) = snr_ff {
            assert!(
                (v - snr).abs() < 0.5,
                "{fs} {nch}: ffmpeg {v:.1} vs ours {snr:.1}"
            );
        }
    }
}

// ---------------------------------------------------------------------------------------
// ⑥ short quantisation

use crate::huffman;
use crate::rate::{self, reorder_short, subblock_gains, Analysed, Layout};
use sori_mp3_core::tables::SFB_SHORT;
use sori_mp3_core::BitWriter;

/// A short spectrum (subband order) whose window `w` holds one line of energy `e[w]`.
fn windows_with_energy(e: [f32; 3]) -> [f32; 576] {
    let mut xr = [0.0f32; 576];
    for (w, &ew) in e.iter().enumerate() {
        xr[18 * 3 + 6 * w + 2] = ew.sqrt();
    }
    xr
}

/// 11 §8 ⑥: the `subblock_gain` heuristic at its boundaries — `E_w·16^k = E_max` exactly
/// gives `k`, a hair more gives `k − 1`, silence 0, more than 84 dB down saturates at 7.
#[test]
fn subblock_gain_boundaries() {
    for k in 0..=7u8 {
        let e = 1.0 / 16f32.powi(i32::from(k)); // exact power of two
        assert_eq!(
            subblock_gains(&windows_with_energy([1.0, e, 1.0])),
            [0, k, 0],
            "k {k}"
        );
        let up = f32::from_bits(e.to_bits() + 1);
        let want = k.saturating_sub(1);
        // The square root of the next float may round back; build the energy directly.
        let mut xr = [0.0f32; 576];
        xr[18 * 3 + 2] = 1.0;
        xr[18 * 3 + 6 + 2] = up.sqrt();
        xr[18 * 3 + 12 + 2] = 1.0;
        let got = subblock_gains(&xr)[1];
        let ew = xr[18 * 3 + 6 + 2] * xr[18 * 3 + 6 + 2];
        let expect = if ew > e { want } else { k };
        assert_eq!(got, expect, "k {k}: energy {ew:e} vs boundary {e:e}");
    }
    assert_eq!(
        subblock_gains(&windows_with_energy([1.0, 0.0, 0.25])),
        [0, 0, 0]
    );
    assert_eq!(
        subblock_gains(&windows_with_energy([1e-12, 1.0, 1.0])),
        [7, 0, 0],
        "saturates at 7"
    );
    assert_eq!(subblock_gains(&[0.0; 576]), [0, 0, 0]);
    // Largest window is 0, ties are 0.
    assert_eq!(
        subblock_gains(&windows_with_energy([0.5, 0.5, 0.5])),
        [0, 0, 0]
    );
}

/// The reorder puts window `w` of sfb `b` at `[3·Sh[b] + w·n_b, …)`, every line once.
#[test]
#[allow(clippy::needless_range_loop)]
fn reorder_is_a_permutation_in_band_order() {
    for row in 0..6 {
        let xr: [f32; 576] = core::array::from_fn(|i| i as f32);
        let h = reorder_short(&xr, row);
        let mut seen = [false; 576];
        for &v in &h {
            assert!(!seen[v as usize]);
            seen[v as usize] = true;
        }
        let lay = Layout::new(row, S, [0; 3]);
        let sh = &SFB_SHORT[row];
        for b in 0..13 {
            for w in 0..3 {
                let r = lay.band(3 * b + w);
                for (k, i) in r.enumerate() {
                    let f = usize::from(sh[b]) + k;
                    assert_eq!(h[i] as usize, 18 * (f / 6) + 6 * w + f % 6);
                }
            }
        }
    }
}

/// 11 §8 ⑥: random short and start/stop spectra through the E-02 path — the bits counted
/// for part 2 and part 3 are exactly the bits written, region 0 of a short block ends at
/// line 36 (`3·Sh[3]`) and of start/stop at `SFB_LONG[8]`, and the step of every band is
/// what the decoder computes from the side info.
#[test]
fn short_and_switch_blocks_count_equals_write() {
    let mut rng = Rng(0x0e04_0006);
    let mut cases = [0u32; 3];
    for k in 0..1500u64 {
        let row = (k % 3) as usize;
        let bt = [S, A, P][(k % 3) as usize];
        let level = [1e-3f32, 0.03, 0.3, 3.0][(k / 3 % 4) as usize];
        let quiet = (k / 12 % 3) as usize; // one quieter window (short)
        let xr: [f32; 576] = core::array::from_fn(|i| {
            let w = (i % 18) / 6;
            let att = if w == quiet && k % 2 == 0 { 0.01 } else { 1.0 };
            level * att * rng.gauss() * (-(i as f32) / 200.0).exp()
        });
        let sbg = if bt == S { subblock_gains(&xr) } else { [0; 3] };
        let xh = if bt == S { reorder_short(&xr, row) } else { xr };
        let lay = Layout::new(row, bt, sbg);
        let an = Analysed::with_layout(&xh, lay);
        let mask = an.flat_mask();
        let init = rate::init(&an, &mask, row);
        let sfc = if bt == S {
            rate::represent_short(&init.sf, init.scale, sbg)
        } else {
            rate::represent(&init.sf, init.scale)
        };
        let budget = [300u32, 900, 2000, 4095][(k / 7 % 4) as usize];
        let f = rate::search_gg(&an, &sfc, init.gg0, budget, None, row);
        if f.fallback {
            continue;
        }
        cases[(k % 3) as usize] += 1;
        let used = f.sfc.part2 + f.plan.bits;
        assert!(used <= budget);
        let mut w = BitWriter::new();
        rate::write_part2(&mut w, &f.sfc);
        assert_eq!(w.bit_len() as u32, f.sfc.part2, "case {k}: part 2");
        huffman::write(&mut w, &f.ix, &f.plan, row);
        assert_eq!(w.bit_len() as u32, used, "case {k}: part 2 + 3");
        // Side info as the decoder sees it.
        let mut gc = GranuleChannel::default();
        f.plan.apply(&mut gc);
        gc.global_gain = f.gg;
        gc.scalefac_compress = f.sfc.compress;
        gc.scalefac_scale = f.sfc.scale;
        gc.preflag = f.sfc.preflag;
        gc.subblock_gain = f.sfc.sbg;
        assert_eq!(gc.block_type, bt);
        let rb = sori_mp3_core::huffman::region_bounds(&gc, row);
        let r0 = if bt == S {
            3 * SFB_SHORT[row][3]
        } else {
            sori_mp3_core::tables::SFB_LONG[row][8]
        };
        assert_eq!(rb.r1, r0.min(rb.end), "case {k}: region 0");
        assert_eq!(rb.r2, rb.end, "case {k}: no region 2");
        assert_eq!(gc.table_select[2], 0);
        // The decoder's requantisation (Huffman order) gives back exactly our steps:
        // |x̂_i| = POW43[|ix_i|]·GAIN[e_band], compared bit for bit.
        let header = sori_mp3_core::FrameHeader {
            version: sori_mp3_core::Version::Mpeg1,
            crc_protected: false,
            bitrate_index: 9,
            sample_rate_index: row as u8,
            padding: false,
            private: false,
            mode: sori_mp3_core::ChannelMode::Mono,
            mode_extension: 0,
            copyright: false,
            original: true,
            emphasis: sori_mp3_core::Emphasis::None,
        };
        let mut sf = sori_mp3_core::scalefac::Scalefactors {
            preflag: f.sfc.preflag,
            ..Default::default()
        };
        if bt == S {
            for b in 0..12 {
                for w in 0..3 {
                    sf.s[b][w] = f.sfc.sf[3 * b + w];
                }
            }
        } else {
            sf.l.copy_from_slice(&f.sfc.sf[..22]);
        }
        let is: [i16; 576] = core::array::from_fn(|i| f.ix[i] as i16);
        let mut back = [0.0f32; 576];
        sori_mp3_core::requant::requantize(&is, &sf, &gc, &header, &mut back);
        for b in 0..lay.bands() {
            let e = f.sfc.exponent(i32::from(f.gg), b);
            let g = sori_mp3_core::pow::gain(e);
            for i in lay.band(b) {
                let mag = sori_mp3_core::pow::pow43(f.ix[i].unsigned_abs() as u16) * g;
                let want = if f.ix[i] < 0 { -mag } else { mag };
                assert_eq!(
                    back[i].to_bits(),
                    want.to_bits(),
                    "case {k} band {b} line {i}"
                );
            }
        }
        if bt == S {
            assert!(!f.sfc.preflag);
            // e_{b,w} = gg − 210 − 8·sbg_w − g·sf_{b,w}.
            let g = if f.sfc.scale { 4 } else { 2 };
            for b in 0..36 {
                let e = i32::from(f.gg)
                    - 210
                    - 8 * i32::from(f.sfc.sbg[b % 3])
                    - g * i32::from(f.sfc.sf[b]);
                assert_eq!(f.sfc.exponent(i32::from(f.gg), b), e);
            }
        }
    }
    println!("E-04 ⑥ cases (short/start/stop): {cases:?}");
    assert!(cases.iter().all(|&c| c > 300), "{cases:?}");
}

// ---------------------------------------------------------------------------------------
// ⑧ determinism

/// 11 §8 ⑧: an input with attacks (SHORT blocks in use) gives the same bytes on every run
/// and for every way of splitting the pushes (10 §9 ⑧ with block switching); the md5 of the
/// stream is printed (native) when `md5sum` exists.
#[test]
fn deterministic_with_attacks_and_any_pieces() {
    for (fs, nch, kbps) in [(44_100u32, 2u8, 128u16), (22_050, 1, 48)] {
        let n = fs as usize * 2;
        let mut mono = music_with_clicks(n, fs, 99);
        // Extra castanet-like bursts so every rate has attacks.
        for k in 0..12 {
            burst(&mut mono, fs as usize / 10 + k * fs as usize / 7, 0.9, fs);
        }
        let pcm: Vec<f32> = if nch == 1 {
            mono.clone()
        } else {
            mono.iter()
                .enumerate()
                .flat_map(|(i, &v)| [v, 0.6 * mono[(i + 333) % n]])
                .collect()
        };
        let mut cfg = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
        cfg.overrides.block_switching = true;
        cfg.overrides.attack_pre_gate_db = None; // E-04g: the gate predating D-0126
        let a = crate::encode_to_vec(cfg, &pcm).unwrap();
        let b = crate::encode_to_vec(cfg, &pcm).unwrap();
        assert_eq!(a, b);
        let blocks = coded_blocks(&a);
        let shorts = blocks.iter().filter(|&&t| t == S).count();
        valid_sequence(&blocks).unwrap();
        assert!(shorts >= 8, "{fs}: attacks give SHORT blocks ({shorts})");
        let mut rng = Rng(0x0e04_0008 + u64::from(fs));
        for round in 0..6 {
            let mut c = cfg;
            c.info_tag = InfoTagMode::Placeholder;
            let mut enc = Encoder::new(c).unwrap();
            let mut out = Vec::new();
            let mut at = 0;
            while at < pcm.len() {
                let k = match round {
                    0 => 1,
                    1 => 7,
                    2 => 576 * usize::from(nch),
                    _ => 1 + (rng.next() % 5000) as usize,
                }
                .min(pcm.len() - at);
                enc.push(&pcm[at..at + k]).unwrap();
                enc.drain_into(&mut out);
                at += k;
            }
            enc.flush().unwrap();
            enc.drain_into(&mut out);
            let tag = enc.info_frame().unwrap();
            out[..tag.len()].copy_from_slice(tag);
            assert_eq!(out, a, "{fs}: round {round}");
        }
        let path = std::env::temp_dir().join(format!("e04_det_{fs}.mp3"));
        std::fs::write(&path, &a).unwrap();
        if let Ok(o) = std::process::Command::new("md5sum").arg(&path).output() {
            let text = String::from_utf8_lossy(&o.stdout);
            println!(
                "E-04 ⑧ {fs} Hz {nch} ch {kbps} kbps, {} SHORT of {} blocks: md5 {}",
                shorts,
                blocks.len(),
                text.split_whitespace().next().unwrap_or("?")
            );
        }
        let _ = std::fs::remove_file(&path);
    }
}

// ---------------------------------------------------------------------------------------
// ⑦ pre-echo report (does not gate; 2f is the test role's measurement)

/// Synthetic attack items of 11 §8 ⑦ (mono, `fs`), with their onset sample positions.
pub(crate) fn attack_item(kind: usize, n: usize, fs: u32, rng: &mut Rng) -> (Vec<f32>, Vec<usize>) {
    let pi2 = 2.0 * core::f32::consts::PI;
    let f = fs as f32;
    let mut x: Vec<f32> = (0..n).map(|_| 0.002 * rng.gauss()).collect();
    let mut onsets = Vec::new();
    let period = match kind {
        0 => fs as usize / 6,     // castanets
        1 | 3 => fs as usize / 4, // harpsichord, drum
        _ => fs as usize / 3,     // claps, glockenspiel
    };
    let mut at = fs as usize / 5;
    let mut note = 0usize;
    while at + fs as usize / 5 < n {
        onsets.push(at);
        let len = (fs as usize / 5).min(n - at);
        for k in 0..len {
            let t = k as f32 / f;
            let v = match kind {
                0 => 0.6 * rng.gauss() * (-t / 0.004).exp() * (pi2 * 2500.0 * t).sin().abs(),
                1 => {
                    let f0 = [196.0f32, 247.0, 294.0, 392.0][note % 4];
                    (1..10)
                        .map(|h| {
                            0.25 / h as f32
                                * (pi2 * f0 * h as f32 * t).sin()
                                * (-t * (3.0 + h as f32)).exp()
                        })
                        .sum::<f32>()
                }
                2 => 0.5 * rng.gauss() * (-t / 0.012).exp(),
                3 => {
                    0.8 * (pi2 * (60.0 + 90.0 * (-t / 0.03).exp()) * t).sin() * (-t / 0.15).exp()
                        + 0.2 * rng.gauss() * (-t / 0.01).exp()
                }
                _ => {
                    let f0 = [1568.0f32, 2093.0, 2637.0][note % 3];
                    0.4 * ((pi2 * f0 * t).sin() + 0.4 * (pi2 * f0 * 2.76 * t).sin())
                        * (-t / 0.4).exp()
                }
            };
            x[at + k] += v;
        }
        note += 1;
        at += period + (rng.next() % 500) as usize;
    }
    (x, onsets)
}

/// Pre-echo: `10·log10(Σ noise² / Σ x²)` over the 10 ms before every onset (noise =
/// decoded − source), averaged in dB over the onsets.
fn pre_echo_db(x: &[f32], y: &[f32], onsets: &[usize], fs: u32) -> f64 {
    let w = fs as usize / 100;
    let mut sum = 0.0;
    for &o in onsets {
        let (mut s, mut e) = (0.0f64, 0.0f64);
        for i in o.saturating_sub(w)..o {
            s += f64::from(x[i]).powi(2);
            e += (f64::from(y[i]) - f64::from(x[i])).powi(2);
        }
        sum += 10.0 * (e / s.max(1e-30)).log10();
    }
    sum / onsets.len() as f64
}

/// 11 §8 ⑦ (report): block switching off vs on over the E-03b model — pre-onset noise in
/// the 10 ms before each onset, SHORT block share, whole-item SNR.
#[test]
fn pre_echo_report_switching_off_vs_on() {
    let names = ["castanets", "harpsichord", "claps", "drum", "glockenspiel"];
    let fs = 44_100u32;
    let n = fs as usize * 3;
    let mut rng = Rng(0x0e04_0007);
    for kbps in [96u16, 128] {
        for (kind, name) in names.iter().enumerate() {
            let (mono, onsets) = attack_item(kind, n, fs, &mut rng);
            let pcm: Vec<f32> = mono.iter().flat_map(|&v| [v, 0.8 * v]).collect();
            let cfg = EncoderConfig::cbr(fs, 2, kbps).with_output_rate(crate::RateSelect::Input);
            let mut row = Vec::new();
            for mode in [BlockMode::Long, BlockMode::Auto] {
                let mp3 = encode_blocks(cfg, mode, &pcm);
                let blocks = coded_blocks(&mp3);
                valid_sequence(&blocks).unwrap();
                let short = blocks.iter().filter(|&&b| b == S).count() as f64 / blocks.len() as f64;
                let d = decode_all(
                    &mp3,
                    DecoderOptions {
                        trim: Trim::Gapless,
                        output_channels: None,
                    },
                );
                let y: Vec<f32> = d.pcm.iter().step_by(2).copied().collect();
                row.push((
                    pre_echo_db(&mono, &y, &onsets, fs),
                    short,
                    snr_db(&mono, &y),
                ));
            }
            println!(
                "E-04 ⑦ {name:12} {kbps} kbps: pre-onset 10 ms N/S off {:+.1} dB / on {:+.1} dB (Δ {:+.1}), SHORT {:.0} % / {:.0} %, SNR {:.1} / {:.1} dB",
                row[0].0,
                row[1].0,
                row[1].0 - row[0].0,
                100.0 * row[0].1,
                100.0 * row[1].1,
                row[0].2,
                row[1].2
            );
        }
    }
}
