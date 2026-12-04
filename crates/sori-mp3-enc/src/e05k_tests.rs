//! Task E-05k (design 10 §4.7, S-31): the file-start reservoir policy `start_reservoir` —
//! hand examples of `verify_file_start_reservoir.py`, the enc test plan table (default
//! bytes, first-frame reservoir trajectory, E-05f criterion, budget and syntax, refusals,
//! determinism) and the enc measurement report.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    clippy::doc_markdown,
    clippy::uninlined_format_args,
    clippy::many_single_char_names,
    clippy::format_push_string,
    clippy::similar_names,
    clippy::needless_range_loop
)]

extern crate std;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use std::println;

use sori_mp3_core::{FrameIter, InfoTag, SideInfo};

use crate::e04_tests::{ffmpeg_decode, Rng};
use crate::e05f_tests::{clap_signal, zeros_and_fill};
use crate::e07a_tests::{check_invariants, decode, run};
use crate::start::{ramp_frames, StartReservoir, StartState, StartStep};
use crate::stream::FrameRec;
use crate::{
    encode_to_vec, EncodeError, Encoder, EncoderConfig, Feature, HullGg1, InfoTagMode, Outer,
    QuantSearch, RateMode,
};

// ---------------------------------------------------------------------------------------
// hand examples (verify_file_start_reservoir.py, checks 1–3)

const Q_MAX: u32 = 511;
const Q_STAR: u32 = 408;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Floor,
    Music,
    Zero,
}

/// The script's `slots(kbps, fs, nch)`: `⌊144·kbps·1000/fs⌋ − 4 − side info`.
fn slots(kbps: u32, fs: u32, nch: usize) -> u32 {
    144 * kbps * 1000 / fs - 4 - if nch == 2 { 32 } else { 17 }
}

/// The script's `run` with [`StartState`] deciding each frame's budget (10 §4.2 `Draw` as
/// the outer budget). `sigma_pct`: music slack in percent. Returns `(q_f, B_f bytes)` per
/// frame and every step.
fn simulate(
    kinds: &[Vec<Kind>],
    s: u32,
    mode: StartReservoir,
    fs: u32,
    sigma_pct: u32,
) -> (Vec<(u32, u32)>, Vec<StartStep>, u32, u32) {
    let mut st = StartState::new(mode, fs, 1152);
    let mut q = 0u32;
    let mut tr = Vec::new();
    let mut steps = Vec::new();
    let (mut zero, mut used_total) = (0u32, 0u64);
    for units in kinds {
        let content = units.contains(&Kind::Music);
        let outer = 8 * (s + q.saturating_sub(Q_STAR));
        let step = st.step(content, q, s, Q_MAX, outer);
        let budget = step.budget;
        let mut remaining = budget;
        let mut left = units.len() as u32;
        let mut used = 0u32;
        for &k in units {
            let bk = remaining / left;
            let u = match k {
                Kind::Floor => bk,
                Kind::Zero => 0,
                Kind::Music => bk * (100 - sigma_pct) / 100,
            };
            zero += u32::from(u == 0);
            used += u;
            remaining -= u;
            left -= 1;
        }
        assert!(used <= budget && budget <= 8 * (q + s));
        tr.push((q, budget / 8));
        steps.push(step);
        q = (q + s - used.div_ceil(8)).min(Q_MAX);
        used_total += u64::from(used);
    }
    let usage = (used_total * 1000 / (8 * u64::from(s) * kinds.len() as u64)) as u32;
    (tr, steps, zero, usage)
}

fn col(tr: &[(u32, u32)], i: usize) -> Vec<u32> {
    tr.iter()
        .take(10)
        .map(|r| if i == 0 { r.0 } else { r.1 })
        .collect()
}

/// 10 §4.7 손계산 예 (script checks 1 and 2): 96 kbps 44.1 kHz stereo, `S` = 277 B,
/// `Q*` = 408 — the first ten frames' `q` and `B` of every row of the table.
#[test]
fn e05k_hand_examples() {
    let fs = 44_100;
    let s = slots(96, fs, 2);
    assert_eq!(s, 277);
    assert_eq!(ramp_frames(2, fs, 1152), 39);
    let one = StartReservoir::Both { half_secs: 2 };
    // Example V: frames 0–5 floor, then a voice (σ = 1 %).
    let mut lead: Vec<Vec<Kind>> = vec![vec![Kind::Floor; 4]; 6];
    lead.extend(vec![vec![Kind::Music; 4]; 40]);
    let mut zero: Vec<Vec<Kind>> = vec![vec![Kind::Zero; 4]; 6];
    zero.extend(vec![vec![Kind::Music; 4]; 40]);
    let (off, ..) = simulate(&lead, s, StartReservoir::Off, fs, 1);
    let (fd, fd_steps, ..) = simulate(&lead, s, StartReservoir::FloorDefer, fs, 1);
    let (ramp, ..) = simulate(&lead, s, StartReservoir::DrawRamp { half_secs: 2 }, fs, 1);
    let (both, ..) = simulate(&lead, s, one, fs, 1);
    let (z, ..) = simulate(&zero, s, StartReservoir::Off, fs, 1);
    assert_eq!(col(&off, 0), vec![0; 10]);
    assert_eq!(col(&off, 1), vec![277; 10]);
    assert_eq!(
        col(&fd, 0),
        vec![0, 277, 511, 511, 511, 511, 511, 409, 408, 408]
    );
    assert_eq!(
        col(&fd, 1),
        vec![0, 0, 277, 277, 277, 277, 380, 278, 277, 277]
    );
    // The table writes the deferred frames' B as 277 (the slot count): the frame has no
    // main data, its slots go to the reservoir — B_f = 0 bits here.
    assert!(fd_steps[..2].iter().all(|t| t.lead && t.defer));
    assert!(fd_steps[2..6].iter().all(|t| t.lead && !t.defer));
    assert!(!fd_steps[6].lead);
    assert_eq!(col(&ramp, 0), vec![0; 10]);
    assert_eq!(col(&ramp, 1), vec![277; 10]);
    assert_eq!(
        col(&both, 0),
        vec![0, 277, 511, 511, 511, 511, 511, 2, 2, 2]
    );
    assert_eq!(
        col(&both, 1),
        vec![0, 0, 277, 277, 277, 277, 788, 277, 277, 277]
    );
    assert_eq!(
        col(&z, 0),
        vec![0, 277, 511, 511, 511, 511, 511, 409, 408, 408]
    );
    assert_eq!(
        col(&z, 1),
        vec![277, 277, 380, 380, 380, 380, 380, 278, 277, 277]
    );
    // FloorDefer = digital-zero lead-in from the onset on.
    assert_eq!(fd[6..], z[6..]);
    // Example L: loud start, σ = 20 %.
    let loud: Vec<Vec<Kind>> = vec![vec![Kind::Music; 4]; 80];
    let (off, ..) = simulate(&loud, s, StartReservoir::Off, fs, 20);
    let (fd, ..) = simulate(&loud, s, StartReservoir::FloorDefer, fs, 20);
    let (r05, ..) = simulate(&loud, s, StartReservoir::DrawRamp { half_secs: 1 }, fs, 20);
    let (r1, ..) = simulate(&loud, s, StartReservoir::DrawRamp { half_secs: 2 }, fs, 20);
    assert_eq!(
        col(&off, 0),
        vec![0, 19, 38, 57, 76, 95, 114, 133, 152, 171]
    );
    assert_eq!(col(&off, 1), vec![277; 10]);
    assert_eq!(
        off.iter().position(|r| r.1 > s),
        Some(22),
        "Off: first draw"
    );
    assert_eq!(fd, off);
    assert_eq!(r05, off);
    assert_eq!(&col(&r1, 0)[..5], &[0, 19, 30, 40, 51]);
    assert_eq!(&col(&r1, 1)[..4], &[277, 286, 287, 286]);
    assert!(r1[1..10].iter().all(|r| r.1 > s));
    for (name, tr) in [("Off", &off), ("ramp 1 s", &r1)] {
        let mean: f64 = tr[..39].iter().map(|r| f64::from(r.1)).sum::<f64>() / 39.0;
        println!("E-05k example L {name}: mean B first 1 s {mean:.1}");
    }
}

/// Script check 3 on 4000 random streams: `q ≤ Q_max`, budget ≤ `8(q + S)`; the latch
/// defers only lead frames while `q < Q_max`, draws nothing there, closes at the first
/// content frame for good; the ramp is monotone and `Q*` after `N`; then `Off`'s rule.
#[test]
fn e05k_random_streams() {
    let mut rng = Rng(0x05_c0de);
    for _ in 0..4000 {
        let kb = [64u32, 96, 128][(rng.next() % 3) as usize];
        let fs = [44_100u32, 48_000, 32_000][(rng.next() % 3) as usize];
        let ch = 1 + (rng.next() % 2) as usize;
        let s = slots(kb, fs, ch);
        let n_fr = 5 + (rng.next() % 116) as usize;
        let p_floor = rng.uniform();
        let lead_n = (rng.next() % 21) as usize;
        let kinds: Vec<Vec<Kind>> = (0..n_fr)
            .map(|f| {
                (0..2 * ch)
                    .map(|_| {
                        if f < lead_n {
                            if rng.next() % 3 == 0 {
                                Kind::Zero
                            } else {
                                Kind::Floor
                            }
                        } else if rng.uniform() < p_floor * 0.3 {
                            Kind::Floor
                        } else {
                            Kind::Music
                        }
                    })
                    .collect()
            })
            .collect();
        let sigma = [1u32, 20, 50][(rng.next() % 3) as usize];
        let h = 1 + (rng.next() % 2) as u8;
        let n = ramp_frames(h, fs, 1152);
        for mode in [
            StartReservoir::Off,
            StartReservoir::FloorDefer,
            StartReservoir::DrawRamp { half_secs: h },
            StartReservoir::Both { half_secs: h },
        ] {
            let (tr, steps, ..) = simulate(&kinds, s, mode, fs, sigma);
            let mut was_open = true;
            let mut f_close = 0u32;
            let mut prev_t = 0u32;
            for (f, (st, &(q, b))) in steps.iter().zip(&tr).enumerate() {
                assert!(q <= Q_MAX && b <= q + s);
                let content = kinds[f].contains(&Kind::Music);
                if mode.defers() {
                    assert!(!st.lead || was_open, "reopened");
                    assert!(!st.lead || !content, "open at content");
                    assert_eq!(st.defer, st.lead && q < Q_MAX);
                    if st.lead {
                        assert_eq!(st.budget, if st.defer { 0 } else { 8 * s });
                    }
                    if was_open && !st.lead {
                        f_close = f as u32;
                    }
                    was_open = st.lead;
                } else {
                    assert!(!st.lead && !st.defer);
                }
                if st.lead {
                    continue;
                }
                if mode.ramp().is_some() {
                    assert!(st.threshold >= prev_t);
                    if f as u32 - f_close >= n {
                        assert_eq!(st.threshold, Q_STAR);
                    }
                    prev_t = st.threshold;
                } else {
                    assert_eq!(st.threshold, Q_STAR);
                }
                if mode.ramp().is_none() || f as u32 - f_close >= n {
                    assert_eq!(st.budget, 8 * (s + q.saturating_sub(Q_STAR)));
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// signals

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Head {
    /// Digital zero for 0.3 s.
    Zero,
    /// A −96 dBFS (rms) uniform floor for 0.3 s.
    Floor,
    /// The voice from the first sample.
    Loud,
}

const HEADS: [Head; 3] = [Head::Zero, Head::Floor, Head::Loud];

/// A synthetic voice (formant-weighted harmonics of 140 Hz with a slow vibrato and syllable
/// envelope) after `head`, `secs` long, interleaved `nch` channels (the second slightly
/// quieter with its own floor). The floor runs under the whole file.
fn head_signal(head: Head, fs: u32, nch: usize, secs: f32) -> Vec<f32> {
    let n = (secs * fs as f32) as usize;
    let start = if head == Head::Loud {
        0
    } else {
        (0.3 * fs as f32) as usize
    };
    let floor = if head == Head::Zero { 0.0 } else { 2.7e-5 };
    let mut rng = Rng(0x05_cafe + u64::from(fs));
    let mut out = Vec::with_capacity(n * nch);
    let mut ph = 0.0f32;
    for i in 0..n {
        let mut v = 0.0f32;
        if i >= start {
            let t = (i - start) as f32 / fs as f32;
            let f0 = 140.0 * (1.0 + 0.01 * (2.0 * core::f32::consts::PI * 5.0 * t).sin());
            ph += f0 / fs as f32;
            let syl = 0.6 + 0.4 * (2.0 * core::f32::consts::PI * 3.0 * t).sin().abs();
            let att = (t * 40.0).min(1.0);
            for k in 1..40 {
                let fk = k as f32 * 140.0;
                let w = (-((fk - 700.0) / 300.0).powi(2)).exp()
                    + 0.6 * (-((fk - 1200.0) / 400.0).powi(2)).exp()
                    + 0.3 * (-((fk - 2600.0) / 600.0).powi(2)).exp();
                v += w / k as f32 * (2.0 * core::f32::consts::PI * k as f32 * ph).sin();
            }
            v *= 0.25 * syl * att;
        }
        for c in 0..nch {
            let g = if c == 0 { 1.0 } else { 0.8 };
            out.push(g * v + floor * (2.0 * rng.uniform() - 1.0));
        }
    }
    out
}

fn base(fs: u32, nch: u8, kbps: u16, q: QuantSearch, mode: StartReservoir) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
    // E-22 (D-0216 ④): the `Off` rows check the `Draw` budget without the 128 segment's
    // SHORT draw rule.
    c.overrides.rate_table = crate::RateTable::Off;
    c.overrides.quant_search = q;
    c.overrides.hull_gg1 = HullGg1::Search;
    c.overrides.start_reservoir = mode;
    c
}

/// `(main_data_begin, Σ part2_3_length, all units zero)` per audio frame of a tag-less
/// stream.
fn frames_of(mp3: &[u8]) -> Vec<(u32, u32, bool)> {
    let mut v = Vec::new();
    for (k, f) in FrameIter::new(mp3).enumerate() {
        if k == 0 && InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
            continue;
        }
        let si = SideInfo::parse_frame(&f.header, f.bytes).expect("side info");
        let mut p = 0u32;
        for gr in 0..usize::from(si.granules()) {
            for c in 0..usize::from(f.header.channels()) {
                p += u32::from(si.gr[gr][c].part2_3_length);
            }
        }
        v.push((u32::from(si.main_data_begin), p, p == 0));
    }
    v
}

const MODES: [StartReservoir; 5] = [
    StartReservoir::Off,
    StartReservoir::FloorDefer,
    StartReservoir::DrawRamp { half_secs: 1 },
    StartReservoir::DrawRamp { half_secs: 2 },
    StartReservoir::Both { half_secs: 2 },
];

/// Check the bitstream and logs of one encode against the 10 §4.7 rules (script 1·2).
/// Returns `(lead frames, deferred frames)`.
fn check_rules(
    mp3: &[u8],
    log: &[FrameRec],
    steps: &[StartStep],
    mode: StartReservoir,
    max_begin: u32,
    n_ramp: u32,
    tag: &str,
) -> (usize, usize) {
    let fr = frames_of(mp3);
    assert_eq!(fr.len(), log.len(), "{tag}");
    check_invariants(log, max_begin, tag);
    let q_star = max_begin * 4 / 5;
    if mode == StartReservoir::Off {
        assert!(steps.is_empty(), "{tag}: Off entered the policy");
    } else {
        assert_eq!(steps.len(), log.len(), "{tag}");
    }
    let mut f_close = 0u32;
    let mut was_open = mode.defers();
    let (mut leads, mut defers) = (0, 0);
    for (f, (r, &(mdb, p23, all_zero))) in log.iter().zip(&fr).enumerate() {
        assert_eq!(mdb, r.q, "{tag} frame {f}: main_data_begin");
        assert!(mdb <= max_begin, "{tag} frame {f}");
        assert!(p23 <= r.budget, "{tag} frame {f}: Σ part2_3 over B_f");
        let draw_off = 8 * (r.slots + r.q.saturating_sub(q_star));
        let Some(st) = steps.get(f) else {
            assert_eq!(r.budget, draw_off, "{tag} frame {f}: Off rule");
            continue;
        };
        assert_eq!(st.frame as usize, f);
        assert_eq!(st.budget, r.budget, "{tag} frame {f}");
        if st.lead {
            assert!(was_open, "{tag} frame {f}: latch reopened");
            leads += 1;
            // No draw in the lead-in; zero frame while q < Q_max.
            assert_eq!(st.defer, r.q < max_begin, "{tag} frame {f}");
            if st.defer {
                defers += 1;
                assert_eq!(r.budget, 0, "{tag} frame {f}");
                assert!(all_zero, "{tag} frame {f}: deferred frame not zero");
                assert_eq!(r.used, 0, "{tag} frame {f}");
                if let Some(next) = log.get(f + 1) {
                    assert_eq!(next.q, (r.q + r.slots).min(max_begin), "{tag} frame {f}");
                }
            } else {
                assert_eq!(r.budget, 8 * r.slots, "{tag} frame {f}: lead draw");
            }
            continue;
        }
        if was_open {
            f_close = f as u32;
            was_open = false;
        }
        match mode.ramp() {
            Some(_) => {
                let k = (f as u32 - f_close).min(n_ramp);
                let t = q_star * k / n_ramp;
                assert_eq!(st.threshold, t, "{tag} frame {f}");
                assert_eq!(
                    r.budget,
                    8 * (r.slots + r.q.saturating_sub(t)),
                    "{tag} frame {f}: ramp rule"
                );
            }
            None => assert_eq!(r.budget, draw_off, "{tag} frame {f}: Draw rule"),
        }
    }
    (leads, defers)
}

/// Enc test plan row 2: synthetic heads (digital zero / −96 dBFS floor / loud) × the five
/// branches × `Gain`·`Hull` × 44.1/48 kHz × 64/128 kbps (stereo, default blocks): the
/// `main_data_begin` column and budgets follow the script 1·2 rules; the floor and zero
/// heads open the latch and defer, the loud head does not; `Gain` and `Hull` defer the same
/// frames (same `init`).
#[test]
fn e05k_trajectory() {
    for fs in [44_100u32, 48_000] {
        for head in HEADS {
            let pcm = head_signal(head, fs, 2, 1.4);
            for kbps in [64u16, 128] {
                for mode in MODES {
                    let mut lead_of = Vec::new();
                    for q in [QuantSearch::Gain, QuantSearch::Hull] {
                        let tag = format!("{fs} {head:?} {kbps} {mode:?} {q:?}");
                        let (mp3, mut enc) = run(base(fs, 2, kbps, q, mode), &pcm, None);
                        assert_eq!(enc.violations, 0, "{tag}");
                        let steps = core::mem::take(&mut enc.coder_mut().start_log);
                        let n = mode.ramp().map_or(1, |h| ramp_frames(h, fs, 1152));
                        let (l, d) = check_rules(&mp3, &enc.frame_log, &steps, mode, 511, n, &tag);
                        if mode.defers() {
                            match head {
                                Head::Loud => assert_eq!(l, 0, "{tag}"),
                                _ => assert!(l >= 10 && d >= 1, "{tag}: lead {l} defer {d}"),
                            }
                            // The onset frame: FloorDefer gets Q_max − Q* more, Both the
                            // whole reservoir.
                            if head != Head::Loud {
                                let r = &enc.frame_log[l];
                                assert_eq!(r.q, 511, "{tag}: q at the onset");
                                let extra = if mode.ramp().is_some() { 511 } else { 103 };
                                assert_eq!(r.budget, 8 * (r.slots + extra), "{tag}");
                            }
                        }
                        lead_of.push((l, d));
                    }
                    assert_eq!(lead_of[0], lead_of[1], "{fs} {head:?} {kbps} {mode:?}");
                }
            }
        }
    }
}

/// Enc test plan row 1: `Off` (the default) never enters the policy and is byte-identical
/// to a configuration that does not name the field; the pinned default/hull fingerprint
/// tests (`e09a_default_md5`, `e05c`/`e05e`/`e07a2` fingerprints, E-05f/E-05g tests) run
/// in both builds unchanged.
#[test]
fn e05k_default_bytes() {
    assert_eq!(
        crate::Overrides::DEFAULT.start_reservoir,
        StartReservoir::Off
    );
    let pcm = head_signal(Head::Floor, 44_100, 2, 1.0);
    for q in [QuantSearch::Gain, QuantSearch::Hull] {
        let mut c = EncoderConfig::cbr(44_100, 2, 96).with_output_rate(crate::RateSelect::Input);
        c.overrides.quant_search = q;
        let plain = encode_to_vec(c, &pcm).unwrap();
        c.overrides.start_reservoir = StartReservoir::Off;
        assert_eq!(plain, encode_to_vec(c, &pcm).unwrap());
        let (_, mut enc) = run(c, &pcm, None);
        assert!(enc.coder_mut().start_log.is_empty());
    }
}

/// Enc test plan row 3: the E-05f criterion (`e05f_log_codes_quiet_floor`: zero
/// granule-channels ≤ `Gain` + 5 %p, fill ≥ 95 %; 44.1/48 kHz × mono/stereo × 64/96/128,
/// blocks off) with (A) and (A+B) on both paths.
#[test]
fn e05k_e05f_criterion() {
    for mode in [
        StartReservoir::FloorDefer,
        StartReservoir::Both { half_secs: 2 },
    ] {
        for fs in [44_100u32, 48_000] {
            for ch in [1usize, 2] {
                let pcm = clap_signal(3.0, fs, ch, 1e-4);
                for kbps in [64u16, 96, 128] {
                    let c = |q, g| {
                        let mut c = EncoderConfig::cbr(fs, ch as u8, kbps)
                            .with_output_rate(crate::RateSelect::Input);
                        c.overrides.block_switching = false;
                        c.overrides.long_blocks_only = true;
                        c.overrides.quant_search = q;
                        c.overrides.hull_gg1 = g;
                        c.overrides.start_reservoir = mode;
                        c
                    };
                    let zf = |c| {
                        let mp3 = encode_to_vec(c, &pcm).unwrap();
                        let (z, a, f) = zeros_and_fill(&mp3);
                        (100.0 * z as f64 / a as f64, f)
                    };
                    let (zg, _) = zf(c(QuantSearch::Gain, HullGg1::Log));
                    let (z, f) = zf(c(QuantSearch::Hull, HullGg1::Log));
                    assert!(
                        z <= zg + 5.0 && f >= 0.95,
                        "{mode:?} {fs} ch{ch} {kbps}: Log zero {z:.1} % (Gain {zg:.1} %), fill {f:.3}"
                    );
                }
            }
        }
    }
}

/// Enc test plan row 4: every branch × `Gain`·`Hull` × 44.1/48/24 kHz (LSF: `Q_max` 255)
/// × mono/stereo × 64/128 on the floor head — `main_data_begin` ≤ 511/255, Σ
/// `part2_3_length` ≤ `B_f`, our decoder and ffmpeg decode without error, length N.
#[test]
fn e05k_budget_and_syntax() {
    for (fs, rates) in [
        (44_100u32, [64u16, 128]),
        (48_000, [64, 128]),
        (24_000, [64, 128]),
    ] {
        let lsf = fs < 32_000;
        let max_begin = if lsf { 255 } else { 511 };
        let spf = if lsf { 576 } else { 1152 };
        for nch in [1usize, 2] {
            let pcm = head_signal(Head::Floor, fs, nch, 1.2);
            let n = pcm.len() / nch;
            for kbps in rates {
                for mode in MODES {
                    for q in [QuantSearch::Gain, QuantSearch::Hull] {
                        let tag = format!("{fs} ch{nch} {kbps} {mode:?} {q:?}");
                        let (mp3, mut enc) = run(base(fs, nch as u8, kbps, q, mode), &pcm, None);
                        assert_eq!(enc.violations, 0, "{tag}");
                        let steps = core::mem::take(&mut enc.coder_mut().start_log);
                        let nr = mode.ramp().map_or(1, |h| ramp_frames(h, fs, spf));
                        check_rules(&mp3, &enc.frame_log, &steps, mode, max_begin, nr, &tag);
                        // Our decoder (gapless needs the tag: encode once more with it).
                        let mut c = base(fs, nch as u8, kbps, q, mode);
                        c.info_tag = InfoTagMode::Placeholder;
                        let mut e = Encoder::new(c).unwrap();
                        e.push(&pcm).unwrap();
                        e.flush().unwrap();
                        let mut out = Vec::new();
                        e.drain_into(&mut out);
                        let tagf = e.info_frame().unwrap().to_vec();
                        out[..tagf.len()].copy_from_slice(&tagf);
                        let d = decode(&out);
                        assert_eq!(d.len(), n * nch, "{tag}: our decoder length");
                        if q == QuantSearch::Gain || nch == 2 {
                            if let Some(y) = ffmpeg_decode(&out, &format!("e05k-{fs}-{nch}.mp3")) {
                                assert_eq!(y.len(), n * nch, "{tag}: ffmpeg length");
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Enc test plan row 5: (B)·(A+B) with `FastV1`/`Normal` and `half_secs` ∉ {1, 2} are
/// refused; VBR is refused (no VBR path yet); (A) with the other outer layers is accepted.
#[test]
fn e05k_refusals() {
    let c = |mode, outer| {
        let mut c = EncoderConfig::cbr(44_100, 2, 128).with_output_rate(crate::RateSelect::Input);
        c.overrides.start_reservoir = mode;
        c.overrides.outer = outer;
        c.overrides.quant_search = QuantSearch::Hull;
        c
    };
    for mode in [
        StartReservoir::DrawRamp { half_secs: 1 },
        StartReservoir::Both { half_secs: 2 },
    ] {
        for outer in [Outer::FastV1, Outer::Normal] {
            assert_eq!(
                Encoder::new(c(mode, outer)).err(),
                Some(EncodeError::Unsupported(Feature::StartReservoirOuter))
            );
        }
        assert!(Encoder::new(c(mode, Outer::Draw)).is_ok());
    }
    for h in [0u8, 3, 4, 255] {
        for mode in [
            StartReservoir::DrawRamp { half_secs: h },
            StartReservoir::Both { half_secs: h },
        ] {
            assert_eq!(
                Encoder::new(c(mode, Outer::Draw)).err(),
                Some(EncodeError::Unsupported(Feature::StartReservoirRange))
            );
        }
    }
    for outer in [Outer::Draw, Outer::FastV1, Outer::Normal] {
        assert!(Encoder::new(c(StartReservoir::FloorDefer, outer)).is_ok());
    }
    let mut v = c(StartReservoir::FloorDefer, Outer::Draw);
    v.mode = RateMode::Vbr { quality: 2 };
    assert!(matches!(
        Encoder::new(v).err(),
        Some(EncodeError::Unsupported(_))
    ));
}

/// (A) with `FastV1`/`Normal`: the lead-in still defers (zero frames, no draw) and the
/// stream stays within its budget.
#[test]
fn e05k_floor_defer_other_outer() {
    let pcm = head_signal(Head::Floor, 44_100, 2, 1.0);
    for outer in [Outer::FastV1, Outer::Normal] {
        let mut c = base(44_100, 2, 96, QuantSearch::Hull, StartReservoir::FloorDefer);
        c.overrides.outer = outer;
        let (mp3, mut enc) = run(c, &pcm, None);
        assert_eq!(enc.violations, 0, "{outer:?}");
        check_invariants(&enc.frame_log, 511, "other outer");
        let steps = core::mem::take(&mut enc.coder_mut().start_log);
        let fr = frames_of(&mp3);
        let d = steps.iter().filter(|s| s.defer).count();
        assert!(d >= 1, "{outer:?}");
        for ((st, f), r) in steps.iter().zip(&fr).zip(&enc.frame_log) {
            if st.defer {
                assert!(f.2, "{outer:?}: deferred frame not zero");
            }
            if st.lead {
                assert_eq!(st.budget, if st.defer { 0 } else { 8 * r.slots });
            }
        }
    }
}

/// Enc test plan row 6: the same bytes twice and with push chunks of 1/577/8195 samples.
#[test]
fn e05k_determinism() {
    let pcm = head_signal(Head::Floor, 44_100, 2, 0.9);
    for mode in &MODES[1..] {
        for q in [QuantSearch::Gain, QuantSearch::Hull] {
            let mut c = base(44_100, 2, 96, q, *mode);
            c.info_tag = InfoTagMode::Placeholder;
            let a = encode_to_vec(c, &pcm).unwrap();
            assert_eq!(a, encode_to_vec(c, &pcm).unwrap(), "{mode:?} {q:?}");
            for chunk in [1usize, 577, 8195] {
                let mut e = Encoder::new(c).unwrap();
                for p in pcm.chunks(chunk * 2) {
                    e.push(p).unwrap();
                }
                e.flush().unwrap();
                let mut out = Vec::new();
                e.drain_into(&mut out);
                if let Some(t) = e.info_frame() {
                    out[..t.len()].copy_from_slice(t);
                }
                assert_eq!(a, out, "{mode:?} {q:?} chunk {chunk}");
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// enc measurement (10 §4.7 지표 M1·M2·0 그래뉼)

/// SNR (dB) of `y` against `x` over interleaved samples `[a, b)` (frames × channels).
fn snr_range(x: &[f32], y: &[f32], a: usize, b: usize) -> f64 {
    let (mut s, mut e) = (0.0f64, 0.0f64);
    for i in a..b.min(x.len()).min(y.len()) {
        s += f64::from(x[i]).powi(2);
        e += (f64::from(y[i]) - f64::from(x[i])).powi(2);
    }
    10.0 * (s / e.max(1e-30)).log10()
}

/// 10 §4.7 enc measurement: items of `refs/extra/corpus` (vocalise, drums — rock —,
/// piano and more), 64/128 kbps, `Gain` and `Hull + Search` (default blocks, `LrOnly`), the five
/// branches — M1 (SNR 0–1 s, 1–2 s, our decoder, gapless), M2 (`f*`, `W`, q at 0.5/1/2 s),
/// zero granule-channel share (first 2 s, whole) and usage.
#[test]
#[ignore = "E-05k measurement (prints, needs refs/extra/corpus)"]
fn e05k_report() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../refs/extra/corpus");
    let items = [
        "vocal-solo-vocalise",
        "vocal-solo-tagalog-b",
        "vocal-solo-english",
        "piano-regret",
        "rock-fight-them",
        "electronic-retrowave",
        "strings-violin-solo",
    ];
    let mut found = 0;
    let mut sums: std::collections::BTreeMap<String, [f64; 6]> = std::collections::BTreeMap::new();
    for item in items {
        let Some((fs, nch, x)) = crate::e04b_tests::read_wav(&root.join(format!("{item}.wav")))
        else {
            println!("{item}: missing");
            continue;
        };
        found += 1;
        // Stereo (L = R for mono items, the E-05g case); first 10 s.
        let n = x.len().min(10 * fs as usize * nch) / nch;
        let pcm: Vec<f32> = (0..n)
            .flat_map(|i| {
                let l = x[i * nch];
                let r = if nch == 2 { x[i * nch + 1] } else { l };
                [l, r]
            })
            .collect();
        let spf = 1152usize;
        let fr2 = (2 * fs as usize).div_ceil(spf);
        for kbps in [64u16, 128] {
            for q in [QuantSearch::Gain, QuantSearch::Hull] {
                for mode in MODES {
                    let mut c = base(fs, 2, kbps, q, mode);
                    c.info_tag = InfoTagMode::Placeholder;
                    let mut e = Encoder::new(c).unwrap();
                    e.push(&pcm).unwrap();
                    e.flush().unwrap();
                    let mut out = Vec::new();
                    e.drain_into(&mut out);
                    let t = e.info_frame().unwrap().to_vec();
                    out[..t.len()].copy_from_slice(&t);
                    let y = decode(&out);
                    let s = 2 * fs as usize;
                    let m1a = snr_range(&pcm, &y, 0, s);
                    let m1b = snr_range(&pcm, &y, s, 2 * s);
                    let all = snr_range(&pcm, &y, 0, pcm.len());
                    let fr = frames_of(&out);
                    let qs: Vec<u32> = fr.iter().map(|f| f.0).collect();
                    let q_star = 408;
                    let f_star = qs.iter().position(|&v| v >= q_star);
                    let mut w = 0u32;
                    for f in 0..f_star.unwrap_or(qs.len()).min(qs.len() - 1) {
                        w += qs[f + 1].min(q_star).saturating_sub(qs[f].min(q_star));
                    }
                    let mut zf = [0usize; 4];
                    for (k, f) in FrameIter::new(&out).enumerate() {
                        if k == 0 {
                            continue;
                        }
                        let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
                        for gr in 0..2 {
                            for ch in 0..2 {
                                let z = usize::from(si.gr[gr][ch].part2_3_length == 0);
                                zf[2] += z;
                                zf[3] += 1;
                                if k - 1 < fr2 {
                                    zf[0] += z;
                                    zf[1] += 1;
                                }
                            }
                        }
                    }
                    let (_, _, usage) = zeros_and_fill(&out);
                    let qat = |secs: f64| {
                        qs.get((secs * f64::from(fs) / spf as f64) as usize)
                            .copied()
                            .unwrap_or(0)
                    };
                    let mname = match mode {
                        StartReservoir::Off => "Off".into(),
                        StartReservoir::FloorDefer => "A".into(),
                        StartReservoir::DrawRamp { half_secs } => format!("B{}", half_secs),
                        StartReservoir::Both { half_secs } => format!("AB{}", half_secs),
                    };
                    println!(
                        "{item:22} {kbps:3} {q:?} {mname:4}: M1 {m1a:6.2} {m1b:6.2} all {all:6.2} | f* {} W {w:4} q@.5/1/2 {} {} {} | zero 2s {:5.2}% all {:5.2}% use {usage:.4}",
                        f_star.map_or("-".into(), |v| format!("{v}")),
                        qat(0.5),
                        qat(1.0),
                        qat(2.0),
                        100.0 * zf[0] as f64 / zf[1].max(1) as f64,
                        100.0 * zf[2] as f64 / zf[3].max(1) as f64,
                    );
                    let key = format!("{kbps} {q:?} {mname}");
                    let e = sums.entry(key).or_insert([0.0; 6]);
                    e[0] += m1a;
                    e[1] += m1b;
                    e[2] += all;
                    e[3] += 100.0 * zf[0] as f64 / zf[1].max(1) as f64;
                    e[4] += 100.0 * zf[2] as f64 / zf[3].max(1) as f64;
                    e[5] += 1.0;
                }
            }
        }
    }
    println!("mean over {found} items: M1 0–1 s, 1–2 s, all, zero 2 s %, zero all %");
    for (k, v) in &sums {
        let n = v[5].max(1.0);
        println!(
            "  {k:18}: {:6.2} {:6.2} {:6.2} | {:5.2} {:5.2}",
            v[0] / n,
            v[1] / n,
            v[2] / n,
            v[3] / n,
            v[4] / n
        );
    }
}
