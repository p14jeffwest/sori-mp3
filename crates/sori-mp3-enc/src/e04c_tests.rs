//! E-04c tests (design 11 §2.6.9, §8 ⑭; 16 §2.2.1): the fifth attack gate (b5)
//! `attack_onset_gate` behind `Overrides` with `Off` as default. The `temporal_post` fall
//! margin δ = 3 dB (D-0106) is tested with the other post-masking tests in `e10a_tests`.
//!
//! - ⑭ ① `Off` = current bytes: with block switching off every gate value gives the default
//!   bytes; with it on, `Off` is the default (`e04b_tests::defaults_keep_block_sequences`,
//!   `tests/e09a_default_md5.rs` unchanged).
//! - ⑭ ② the path of every granule × channel is the same with every gate value and `att`
//!   after the gate is `OnsetGate::keeps(path)`.
//! - ⑭ ③ false-positive set of 11 §2.6.6: ≤ 2 % SHORT with `NoPeOnly`/`RequireOnset`, no
//!   signal gets more SHORT through the gate.
//! - ⑭ ④ J retention of the click / castanets controls (`NoPeOnly` ≥ 95 %).
//! - ⑭ ⑥ determinism and round trips; corpus report `e04c_corpus_report` (`#[ignore]`).

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::too_many_lines,
    clippy::doc_markdown,
    clippy::format_push_string
)]

extern crate std;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use std::println;

use sori_mp3_core::BlockType;

use crate::blocks::{coded_block_types, AttPath, OnsetGate, Trace};
use crate::e04_tests::{attack_item, music_with_clicks, Rng};
use crate::e04b_tests::{
    config, count_labels, decode, deinterleave, encode_trace, j_granules, retention, short_labels,
    signals, to_f32, Kind, ATTACK5, FLAGSETS, FS,
};
use crate::{encode_to_vec, EncoderConfig, InfoTagMode, Overrides, TemporalPost};

const GATES: [OnsetGate; 3] = [OnsetGate::Off, OnsetGate::NoPeOnly, OnsetGate::RequireOnset];

/// Block switching on, every other gate flag at its default, (b5) = `gate`.
fn cfg(fs: u32, nch: u8, kbps: u16, gate: OnsetGate) -> EncoderConfig {
    let mut c = config(fs, nch, kbps, &FLAGSETS[0]);
    c.overrides.attack_onset_gate = gate;
    c
}

fn stereo_of(x: &[f32]) -> Vec<f32> {
    let n = x.len();
    x.iter()
        .enumerate()
        .flat_map(|(i, &v)| [v, 0.7 * x[(i + 401) % n]])
        .collect()
}

/// ⑭ ②: the gate rule of 11 §2.6.9 and the defaults.
#[test]
fn onset_gate_rule_and_default() {
    assert_eq!(OnsetGate::default(), OnsetGate::Off);
    assert_eq!(Overrides::DEFAULT.attack_onset_gate, OnsetGate::Off);
    assert_eq!(
        EncoderConfig::cbr(44_100, 2, 128)
            .with_output_rate(crate::RateSelect::Input)
            .overrides,
        Overrides::default()
    );
    let paths = [
        None,
        Some(AttPath::P1),
        Some(AttPath::P2),
        Some(AttPath::P3),
    ];
    let want = [
        (OnsetGate::Off, [false, true, true, true]),
        (OnsetGate::NoPeOnly, [false, true, true, false]),
        (OnsetGate::RequireOnset, [false, true, false, false]),
    ];
    for (g, w) in want {
        for (p, &k) in paths.iter().zip(&w) {
            assert_eq!(g.keeps(*p), k, "{g:?} {p:?}");
        }
    }
}

/// ⑭ ①: with block switching off the gate cannot matter — every value gives the default
/// bytes (44.1/48/32 kHz, mono/stereo, CBR 64/128).
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn gate_without_block_switching_is_inert() {
    for fs in [44_100u32, 48_000, 32_000] {
        let x = music_with_clicks(fs as usize * 2, fs, 7);
        for (nch, pcm) in [(1u8, x.clone()), (2, stereo_of(&x))] {
            for kbps in [64u16, 128] {
                // E-22: without the 128 segment's C29 leg (its high-band attacks reach the
                // gate on this input).
                let mut b =
                    EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
                b.overrides.rate_table = crate::RateTable::Off;
                let base = encode_to_vec(b, &pcm).unwrap();
                for g in GATES {
                    let mut c = b;
                    c.overrides.attack_onset_gate = g;
                    assert_eq!(
                        encode_to_vec(c, &pcm).unwrap(),
                        base,
                        "{fs} {nch} {kbps} {g:?}"
                    );
                }
            }
        }
    }
}

/// ⑭ ②: the path classification does not depend on the gate (the detector and the score
/// do not see the decision), `att` after the gate is `keeps(path)` (no (b2) here), P3 means
/// no onset, and `on_j` follows the gated `att` — so `need` is `att[b] ∨ att[b−1]` with
/// onset slot `≥ J_PM` exactly as the traces say.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn paths_same_and_att_gated() {
    for fs in [44_100u32, 48_000, 32_000] {
        let mut rng = Rng(0x0e04_c002 + u64::from(fs));
        let (x, _) = attack_item(0, fs as usize * 3, fs, &mut rng);
        let music = music_with_clicks(fs as usize * 3, fs, 11);
        for (name, pcm, nch) in [("attack0", stereo_of(&x), 2u8), ("music", music, 1)] {
            let (_, base) = encode_trace(cfg(fs, nch, 128, OnsetGate::Off), &pcm);
            assert!(!base.is_empty());
            let mut seen = [0usize; 3];
            for g in GATES {
                let (_, tr) = encode_trace(cfg(fs, nch, 128, g), &pcm);
                assert_eq!(tr.len(), base.len(), "{fs} {name} {g:?}");
                let mut prev: [Option<&Trace>; 2] = [None, None];
                for (a, (t2, b2)) in tr.iter().zip(&base).enumerate() {
                    for ch in 0..usize::from(nch) {
                        let (t, b) = (&t2[ch], &b2[ch]);
                        assert_eq!(t.path, b.path, "{fs} {name} {g:?} granule {a} ch {ch}");
                        assert_eq!(t.att, g.keeps(t.path), "{fs} {name} {g:?} {a} {ch}");
                        if t.path == Some(AttPath::P3) || t.path == Some(AttPath::P2) {
                            assert!(t.info.onset.is_none());
                        }
                        if let Some(p) = t.path {
                            seen[p as usize] += 1;
                        }
                        let carry = prev[ch].is_some_and(|p| {
                            p.att
                                && p.info.onset.unwrap_or(crate::attack::J_PM)
                                    >= crate::attack::J_PM
                        });
                        assert_eq!(t.need, t.att || carry, "{fs} {name} {g:?} {a} {ch}");
                        prev[ch] = Some(t);
                    }
                }
            }
            println!("⑭ ② {fs} {name}: path counts P1/P2/P3 (3 gates) {seen:?}");
        }
    }
}

/// ⑭ ③ ④ on the 11 §2.6.6 set (mono 44.1 kHz CBR 128, W = block, G = 20): the three
/// false-positive signals ≤ 2 % SHORT with either gate; no signal gets more SHORT than with
/// `Off`; J retention of clicks and castanets ≥ 95 % with `NoPeOnly` (reported for
/// `RequireOnset`, which 11 §2.6.9 expects to fail ⑩).
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn false_positive_set_and_retention() {
    let n = FS as usize * 4;
    let mut table = String::new();
    for (name, kind, x) in signals(n) {
        let x = to_f32(&x);
        let chans = [x.iter().map(|&v| f64::from(v)).collect::<Vec<f64>>()];
        let res: Vec<_> = GATES
            .iter()
            .map(|&g| {
                let mp3 = encode_to_vec(cfg(FS, 1, 128, g), &x).unwrap();
                let blocks = coded_block_types(&mp3);
                let nb = (x.len() / 576).min(blocks.len());
                let sl = short_labels(&chans, FS, &blocks[..nb]);
                (sl.len(), nb - 2, count_labels(&sl), sl)
            })
            .collect();
        let jbase = j_granules(&res[0].3);
        table += &format!("| {name} |");
        for (g, (ns, tot, l, sl)) in GATES.iter().zip(&res) {
            let r = retention(&jbase, sl);
            table += &format!(
                " {ns} ({:.1} %) {}/{}/{} J{:.0}% |",
                100.0 * *ns as f64 / *tot as f64,
                l[0],
                l[1],
                l[2],
                100.0 * r
            );
            assert!(*ns <= res[0].0, "{name} {g:?}: SHORT grew");
            match kind {
                Kind::Fp if *g != OnsetGate::Off => {
                    assert!(*ns as f64 <= 0.02 * *tot as f64, "{name} {g:?}: {ns}/{tot}");
                }
                Kind::Att if *g == OnsetGate::NoPeOnly && name != "drum roll 6 slots" => {
                    assert!(r >= 0.95, "{name} {g:?}: J retention {r}");
                }
                _ => {}
            }
        }
        table += "\n";
    }
    println!(
        "E-04c 11 §2.6.6 (SHORT granules (share) A/B/J, J retention; W = block, G = 20)\n\
         | signal | off | no_pe_only | require_onset |\n{table}"
    );
}

/// ⑭ ⑥ and the round-trip condition: three gate values × block switching on × CBR 64/128 ×
/// 44.1/48/32 kHz stereo, and `temporal_post` on (gate `Off`, block switching on and off)
/// on the same grid — our decoder gives N samples, two encodes and three push sizes give
/// the same bytes.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn round_trip_and_determinism() {
    for fs in [44_100u32, 48_000, 32_000] {
        let n = fs as usize * 2;
        let mut rng = Rng(0x0e04_c0d0 + u64::from(fs));
        let (x, _) = attack_item(1, n, fs, &mut rng);
        let pcm = stereo_of(&x);
        let mut cases: Vec<(String, EncoderConfig)> = Vec::new();
        for kbps in [64u16, 128] {
            for g in GATES {
                cases.push((format!("{g:?} {kbps}"), cfg(fs, 2, kbps, g)));
            }
            for bs in [false, true] {
                let mut c =
                    EncoderConfig::cbr(fs, 2, kbps).with_output_rate(crate::RateSelect::Input);
                c.overrides.block_switching = bs;
                c.overrides.temporal_post = TemporalPost::Jesteadt;
                cases.push((format!("post bs {bs} {kbps}"), c));
            }
        }
        for (name, c) in cases {
            let a = encode_to_vec(c, &pcm).unwrap();
            assert_eq!(a, encode_to_vec(c, &pcm).unwrap(), "{fs} {name}");
            assert_eq!(decode(&a).len(), pcm.len(), "{fs} {name}");
            if name.ends_with("128") {
                for piece in [1usize, 577, 4099] {
                    let mut cc = c;
                    cc.info_tag = InfoTagMode::Placeholder;
                    let mut enc = crate::Encoder::new(cc).unwrap();
                    let mut out = Vec::new();
                    for ch in pcm.chunks(piece) {
                        enc.push(ch).unwrap();
                        enc.drain_into(&mut out);
                    }
                    enc.flush().unwrap();
                    enc.drain_into(&mut out);
                    let tag = enc.info_frame().unwrap();
                    out[..tag.len()].copy_from_slice(tag);
                    assert_eq!(out, a, "{fs} {name} piece {piece}");
                }
            }
        }
    }
}

/// ⑭ ④ ⑤ on the T-04c corpus (CBR 64 and 128, block switching on): SHORT granules and A
/// labels of sustained 19 / attack 5, J retention on attack 5, the ⑬ path table, and the
/// SHORT granules per path with each gate value.
/// `cargo test --release -p sori-mp3-enc --lib e04c_corpus_report -- --ignored --nocapture`
#[test]
#[ignore = "needs the T-04c corpus under refs/"]
fn e04c_corpus_report() {
    let items = crate::e04b_tests::corpus();
    assert!(!items.is_empty(), "no corpus");
    println!("E-04c corpus: {} items", items.len());
    for kbps in [64u16, 128] {
        // [gate][sustained/attack] = (SHORT granules, A labels, coded granules)
        let mut short = [[(0usize, 0usize, 0usize); 2]; 3];
        let mut kept = [(0usize, 0usize); 3];
        // [gate][sustained/attack][P1/P2/P3] = (att granule×channel after the gate, SHORT A, B, J)
        let mut paths = [[[[0usize; 4]; 3]; 2]; 3];
        let mut lines = String::new();
        for (name, fs, nch, x) in &items {
            let chans = deinterleave(x, *nch);
            let set = usize::from(ATTACK5.contains(&name.as_str()));
            let ons: Vec<Vec<usize>> = chans
                .iter()
                .map(|c| crate::e04b_tests::pcm_onsets(c, *fs))
                .collect();
            let mut base = Vec::new();
            lines += &format!("| {name} |");
            for (gi, &g) in GATES.iter().enumerate() {
                let (mp3, tr) = encode_trace(cfg(*fs, *nch as u8, kbps, g), x);
                let blocks = coded_block_types(&mp3);
                let sl = short_labels(&chans, *fs, &blocks);
                let l = count_labels(&sl);
                let e = &mut short[gi][set];
                e.0 += sl.len();
                e.1 += l[0];
                e.2 += blocks.len().saturating_sub(2);
                if gi == 0 {
                    base = j_granules(&sl);
                }
                if set == 1 {
                    let k = base
                        .iter()
                        .filter(|b| sl.iter().any(|(c, _)| c == *b))
                        .count();
                    kept[gi].0 += k;
                    kept[gi].1 += base.len();
                }
                lines += &format!(" S{} A{} |", sl.len(), l[0]);
                for (a, t2) in tr.iter().enumerate() {
                    for (c, t) in t2.iter().enumerate().take(*nch) {
                        let Some(p) = t.path else { continue };
                        if !t.att {
                            continue;
                        }
                        let v = &mut paths[gi][set][p as usize];
                        v[0] += 1;
                        if a >= 2 && blocks.get(a) == Some(&BlockType::Short) {
                            let lab = crate::e04b_tests::label(&chans[c], *fs, &ons[c], a, 20.0);
                            v[1 + "ABJ".find(lab).unwrap()] += 1;
                        }
                    }
                }
            }
            lines += "\n";
        }
        println!("\n== CBR {kbps}: per item SHORT granules / A labels (off | no_pe_only | require_onset)\n{lines}");
        println!("| gate | sustained 19 SHORT (share) | A | attack 5 SHORT (share) | A | J kept/base (attack 5) | retention |");
        for (gi, g) in GATES.iter().enumerate() {
            let [s, a] = short[gi];
            let (k, b) = kept[gi];
            println!(
                "| {g:?} | {} ({:.2} %) | {} | {} ({:.2} %) | {} | {k}/{b} | {:.1} % |",
                s.0,
                100.0 * s.0 as f64 / s.2.max(1) as f64,
                s.1,
                a.0,
                100.0 * a.0 as f64 / a.2.max(1) as f64,
                a.1,
                100.0 * k as f64 / b.max(1) as f64
            );
        }
        println!("\n⑬ att paths after the gate (granule × channel; SHORT labels from granule 2)");
        println!("| gate | set | path | att | SHORT A | B | J |");
        for (gi, g) in GATES.iter().enumerate() {
            for (si, set) in ["sustained 19", "attack 5"].iter().enumerate() {
                for (pi, p) in ["P1", "P2", "P3"].iter().enumerate() {
                    let v = paths[gi][si][pi];
                    println!(
                        "| {g:?} | {set} | {p} | {} | {} | {} | {} |",
                        v[0], v[1], v[2], v[3]
                    );
                }
            }
        }
    }
}
