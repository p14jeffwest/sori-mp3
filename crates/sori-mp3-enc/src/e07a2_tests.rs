//! Task E-07a2 (design 13 §7 S-26 lower clamp, §7.1 (a3) `short_mask = LongFloor`,
//! §10.1 ②⑥⑦, §10.2 S-26 exhaustion; R-15 §3 ③).

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    clippy::too_many_lines,
    clippy::items_after_statements,
    clippy::many_single_char_names
)]

extern crate std;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use std::println;

use sori_mp3_core::tables::SFB_SHORT;
use sori_mp3_core::BlockType;

use crate::e04_tests::{ffmpeg_decode, Rng};
use crate::e07a_tests::{cfg, check_invariants, decode, median, piano, run, signal, stereo};
use crate::outer::{fast_floor, fast_v1, FastOuter, FrameInput, OuterLayer, FAST_HIST};
use crate::shortmask::{self, SHORT_FOLD};
use crate::stream::FrameRec;
use crate::{
    encode_to_vec, Encoder, EncoderConfig, InfoTagMode, Outer, Overrides, PsyModel, QuantSearch,
    ShortMask, ShortReservoirDraw,
};

// ---------------------------------------------------------------------------------------
// 13 §7 lower clamp (S-26)

/// The six hand-computed rows of 13 §7 (`S` = 400, `Q_max` = 511, `⌊0.8·Q_max⌋` = 408):
/// D −0.5/0/+1 × q 100·380·450 as the table lists them.
#[test]
fn clamp_hand_table() {
    let s = 400;
    let flat = [1000u32; 8];
    // (r0 for D, q, lower, upper, B_f, q_{f+1} when the whole budget is spent)
    let rows: [(u32, u32, u32, u32, u32, u32); 5] = [
        (500, 100, 736, 4000, 2560, 180),
        (500, 380, 2976, 6240, 2976, 408),
        (1000, 100, 736, 4000, 3200, 100),
        (1000, 450, 3536, 6800, 3536, 408),
        (2000, 100, 736, 4000, 4000, 0),
    ];
    for (r0, q, lo, hi, bf, next) in rows {
        let st = fast_v1(r0, &flat, q, s, 511);
        assert_eq!(8 * fast_floor(q, s, 511), lo, "D {} q {q}", st.d);
        assert_eq!(8 * (q + s), hi);
        // raw is a floor of an f32 product in whole bytes: allow one byte below.
        assert!(
            st.budget == bf || (st.budget + 8 == bf && st.budget == st.raw),
            "{st:?}"
        );
        assert_eq!(q + s - bf / 8, next, "D {} q {q}", st.d);
    }
    // D = +1, q = 450: R_budget 1.20, B = 5314 inside the clamp.
    let st = fast_v1(2000, &flat, 450, s, 511);
    assert!((st.bonus - 1.2016).abs() < 1e-3, "{}", st.bonus);
    assert!((5304..=5312).contains(&st.budget), "{}", st.budget);
    assert_eq!(st.budget, st.raw);
    let next = 450 + s - st.budget / 8;
    assert!((186..=187).contains(&next), "{next}");
    // The first clamp (≥ 8·S) would have given 3200 for the first row: it now saves 80.
    assert_eq!(fast_v1(500, &flat, 100, s, 511).budget / 8, 320);
}

/// 13 §7 reservoir bound (S-26 script 2 as a property): over ≥ 10⁴ random frames, spending
/// the whole budget leaves `q_{f+1} ≤ ⌊0.8·Q_max⌋`; the budget stays in
/// `[8·max(0, S + q − ⌊0.8·Q_max⌋), 8·(q + S)]`; a negative demand with room saves
/// (`B_f < 8·S`). The same through [`FastOuter`] on random streams.
#[test]
fn clamp_property() {
    let mut rng = Rng(0x07a2);
    let (mut saved, mut negative) = (0u32, 0u32);
    for _ in 0..20_000 {
        let max_begin = if rng.next() % 2 == 0 { 511 } else { 255 };
        let slots = 20 + (rng.next() % 1400) as u32;
        let q = (rng.next() % u64::from(max_begin + 1)) as u32;
        let n = (rng.next() % (FAST_HIST as u64 + 1)) as usize;
        let hist: Vec<u32> = (0..n).map(|_| (rng.next() % 12_000) as u32).collect();
        let r0 = (rng.next() % 12_000) as u32;
        let st = fast_v1(r0, &hist, q, slots, max_begin);
        let f = max_begin * 4 / 5;
        assert!(st.budget >= 8 * fast_floor(q, slots, max_begin));
        assert!(st.budget <= 8 * (q + slots));
        assert!(q + slots - st.budget / 8 <= f, "q {q} S {slots} {st:?}");
        if st.demand < 0.0 && st.raw < 8 * slots && 8 * fast_floor(q, slots, max_begin) <= st.raw {
            negative += 1;
            assert!(st.budget < 8 * slots, "{st:?}");
            saved += 1;
        }
    }
    assert!(negative > 1000, "{negative}");
    assert_eq!(saved, negative);
    // Streams: the reservoir follows `q' = min(q + S − used, Q_max)`, `used ≤ B_f/8`.
    for seed in 0..20u64 {
        let mut rng = Rng(0x5eed + seed);
        let mut o = FastOuter::new(2, None, ShortReservoirDraw::Current);
        let mut q = 0u32;
        let mut stream_saves = 0;
        for k in 0..600 {
            let slots = 417 + u32::from(k % 3 == 0);
            let r0 = 2000 + (rng.next() % 4000) as u32;
            let f = FrameInput {
                slots,
                q,
                max_begin: 511,
                r0_bits: r0,
                has_short: false,
                last: false,
                frames_left: None,
            };
            let b = o.decide(&f).budget_bits;
            assert!(b <= 8 * (q + slots));
            let used = if rng.next() % 4 == 0 {
                (rng.next() % u64::from(b / 8 + 1)) as u32
            } else {
                b / 8
            };
            if used == b / 8 {
                assert!(q + slots - used <= 408, "seed {seed} frame {k}");
            }
            stream_saves += u32::from(b < 8 * slots);
            q = (q + slots - used).min(511);
        }
        assert!(stream_saves > 0, "seed {seed}");
    }
}

// ---------------------------------------------------------------------------------------
// 13 §7.1 fold table

/// Core sfb table rows in [`SHORT_FOLD`] order and the design file's rate names.
const RATES: [&str; 9] = ["44.1", "48", "32", "22.05", "24", "16", "11.025", "12", "8"];

/// [`SHORT_FOLD`] equals `docs/design/tables/short-mask-fold.txt` (S-26) row by row; each
/// row's weights sum to `3·(hi − lo)` of the core short sfb table and cover exactly the long
/// lines `[3·lo, 3·hi)`; 13 §7.1's 44.1 kHz examples.
#[test]
fn fold_table_matches_design() {
    let text = include_str!("../../../docs/design/tables/short-mask-fold.txt");
    let mut seen = 0;
    for line in text.lines().filter(|l| l.starts_with("F ")) {
        let p: Vec<&str> = line.split_whitespace().collect();
        let row = RATES.iter().position(|&r| r == p[1]).unwrap();
        let b: usize = p[2].parse().unwrap();
        let total: u32 = p[3].parse().unwrap();
        let t = &SHORT_FOLD[row][b];
        assert_eq!(u32::from(t[0]), total, "{line}");
        let mut lw = Vec::new();
        for x in &p[4..] {
            let (l, w) = x.split_once(':').unwrap();
            lw.push((l.parse::<usize>().unwrap(), w.parse::<u8>().unwrap()));
        }
        let ours: Vec<(usize, u8)> = t[2..]
            .iter()
            .enumerate()
            .filter(|(_, &w)| w != 0)
            .map(|(i, &w)| (usize::from(t[1]) + i, w))
            .collect();
        assert_eq!(ours, lw, "{line}");
        seen += 1;
    }
    assert_eq!(seen, 9 * 13);
    for (row, rows) in SHORT_FOLD.iter().enumerate() {
        let long = &sori_mp3_core::tables::SFB_LONG[row];
        for (b, t) in rows.iter().enumerate() {
            let (lo, hi) = (
                3 * usize::from(SFB_SHORT[row][b]),
                3 * usize::from(SFB_SHORT[row][b + 1]),
            );
            let sum: u32 = t[2..].iter().map(|&w| u32::from(w)).sum();
            assert_eq!(sum as usize, hi - lo, "row {row} b {b}");
            assert_eq!(usize::from(t[0]), hi - lo);
            // Overlap with the long sfb boundaries (21 closes at 576).
            for (i, &w) in t[2..].iter().enumerate() {
                let l = usize::from(t[1]) + i;
                let (a, z) = if l < 22 {
                    (usize::from(long[l]), usize::from(long[l + 1]))
                } else {
                    (0, 0)
                };
                let ov = z.min(hi).saturating_sub(a.max(lo));
                assert_eq!(usize::from(w), ov, "row {row} b {b} l {l}");
            }
        }
    }
    // 13 §7.1 (44.1 kHz): short 0 = 0:4·1:4·2:4 / 12, 5 = 11:8·12:16 / 24,
    // 12 = 20:10·21:158 / 168.
    assert_eq!(SHORT_FOLD[0][0], [12, 0, 4, 4, 4, 0, 0, 0]);
    assert_eq!(SHORT_FOLD[0][5], [24, 11, 8, 16, 0, 0, 0, 0]);
    assert_eq!(SHORT_FOLD[0][12], [168, 20, 10, 158, 0, 0, 0, 0]);
}

/// The fold of equal long ratios is that ratio; a single long band's ratio reaches only
/// the short bands that overlap it, by its weight; `apply` is a per-window min.
#[test]
fn fold_math() {
    for row in 0..9 {
        let f = shortmask::fold(&[0.25; 22], row);
        for v in f {
            assert!((v - 0.25).abs() < 1e-6, "{v}");
        }
    }
    let mut r = [0.0f32; 22];
    r[12] = 1.0;
    // 44.1 kHz: long 12 sits in short 5 (16 of 24 lines).
    let f = shortmask::fold(&r, 0);
    assert!((f[5] - 16.0 / 24.0).abs() < 1e-6);
    assert_eq!(f.iter().filter(|&&v| v > 0.0).count(), 1);
    // Long sfb 21 (the sfb21_thr value) reaches short 12 only.
    let mut r = [0.0f32; 22];
    r[21] = 1.0;
    let f = shortmask::fold(&r, 0);
    assert!((f[12] - 158.0 / 168.0).abs() < 1e-6);
    let mut s = [[0.5f32; 13]; 3];
    s[1][3] = 0.01;
    shortmask::apply(&mut s, &[0.1; 22], 0);
    for (w, win) in s.iter().enumerate() {
        for (b, &v) in win.iter().enumerate() {
            let want = if (w, b) == (1, 3) { 0.01 } else { 0.1 };
            assert!((v - want).abs() < 1e-6);
        }
    }
}

// ---------------------------------------------------------------------------------------
// the encoder

fn bytes(c: EncoderConfig, pcm: &[f32]) -> Vec<u8> {
    encode_to_vec(c, pcm).unwrap()
}

/// `short_mask` defaults to `Iso`; `LongFloor` changes nothing without SHORT granules
/// (block switching off) and tightens some short (window, sfb) ratios with them — both
/// models; the block types are the same as with `Iso`. LSF and MPEG-2.5 rates run no model
/// yet, so the flag is accepted there without effect.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn long_floor_scope() {
    assert_eq!(Overrides::default().short_mask, ShortMask::Iso);
    for fs in [44_100u32, 22_050, 16_000] {
        let pcm = signal(fs as usize / 2, 2, fs, 0x0a3 + u64::from(fs));
        let kbps = if fs > 30_000 { 128 } else { 48 };
        for model in [PsyModel::Iso, PsyModel::Fast] {
            let tag = format!("{fs} {model:?}");
            let off = |m| {
                cfg(fs, 2, kbps, |o| {
                    o.block_switching = false;
                    o.psy_model = model;
                    o.short_mask = m;
                })
            };
            assert_eq!(
                bytes(off(ShortMask::Iso), &pcm),
                bytes(off(ShortMask::LongFloor), &pcm),
                "{tag}: no SHORT"
            );
            let on = |m| {
                cfg(fs, 2, kbps, |o| {
                    o.psy_model = model;
                    o.short_mask = m;
                })
            };
            let (iso, mut e_iso) = run(on(ShortMask::Iso), &pcm, None);
            let (lf, mut e_lf) = run(on(ShortMask::LongFloor), &pcm, None);
            // LSF/MPEG-2.5 have no model (flat quantiser until LSF scalefactors, as E-10d's
            // `ns_profile`): accepted, no effect. Its fold rows are checked above.
            assert_eq!(e_iso.coder_mut().fold_tight, [0, 0]);
            let [tight, all] = e_lf.coder_mut().fold_tight;
            if fs > 30_000 {
                assert!(iso != lf, "{tag}: LongFloor changed nothing");
                assert!(tight > 0 && all > 0, "{tag}: {tight}/{all}");
            } else {
                assert!(iso == lf, "{tag}: LSF bytes moved");
                assert_eq!(all, 0, "{tag}");
            }
            assert_eq!(e_iso.coder_mut().blocks, e_lf.coder_mut().blocks, "{tag}");
            assert!(e_lf.coder_mut().blocks.contains(&BlockType::Short));
            assert_eq!(
                decode(&bytes(on(ShortMask::LongFloor), &pcm)).len(),
                pcm.len()
            );
        }
    }
}

/// The two E-07a2 settings under test.
type Setting = (&'static str, fn(&mut Overrides));

fn settings() -> [Setting; 2] {
    [
        ("FastV1", |o| o.outer = Outer::FastV1),
        ("LongFloor", |o| o.short_mask = ShortMask::LongFloor),
    ]
}

/// 13 §10.1 ②: `0 ≤ q ≤ Q_max`, `used ≤ q + S`, `8·used ≤ B_f ≤ 8·(q + S)` for both inner
/// paths; the corrected `FastV1` saves (some `B_f < 8·S`) and keeps `q ≤ ⌊0.8·Q_max⌋` after
/// each frame that spends its budget.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn reservoir_invariants() {
    let fs = 44_100;
    let pcm = signal(fs as usize * 2, 2, fs, 0x07a5);
    for (name, f) in settings() {
        for q in [QuantSearch::Gain, QuantSearch::Hull] {
            let c = cfg(fs, 2, 128, |o| {
                f(o);
                o.quant_search = q;
            });
            let (_, enc) = run(c, &pcm, None);
            let tag = format!("{name} {q:?}");
            assert_eq!(enc.violations, 0, "{tag}");
            check_invariants(&enc.frame_log, 511, &tag);
            if name == "FastV1" {
                let log = &enc.frame_log;
                assert!(
                    log.iter().any(|r| r.budget < 8 * r.slots),
                    "{tag}: no saving"
                );
                for r in &log[..log.len() - 1] {
                    if 8 * r.used + 8 > r.budget {
                        assert!(r.q + r.slots - r.used <= 408, "{tag}");
                    }
                }
            }
        }
    }
}

/// 13 §10.1 ⑥: three push sizes give the same bytes (each setting alone).
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn determinism_piece_sizes() {
    let fs = 48_000;
    let pcm = signal(fs as usize, 2, fs, 0x07a6);
    for (name, f) in settings() {
        let c = cfg(fs, 2, 128, f);
        let whole = bytes(c, &pcm);
        assert_eq!(whole, bytes(c, &pcm), "{name}");
        for piece in [1usize, 577, 4099] {
            let mut cc = c;
            cc.info_tag = InfoTagMode::Placeholder;
            let mut enc = Encoder::new(cc).unwrap();
            let mut out = Vec::new();
            for ch in pcm.chunks(piece) {
                enc.push(ch).unwrap();
                enc.drain_into(&mut out);
            }
            enc.flush().unwrap();
            enc.drain_into(&mut out);
            let tag = enc.info_frame().unwrap();
            out[..tag.len()].copy_from_slice(tag);
            assert_eq!(out, whole, "{name} piece {piece}");
        }
    }
}

/// 13 §10.1 ⑦: 1–3 frame inputs flush without panic, decode to their length and keep the
/// invariants; `FastV1`'s last frame has the whole reservoir.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn flush_short_inputs() {
    for fs in [44_100u32, 32_000] {
        for n in [1usize, 700, 1152, 2000, 3456] {
            for (name, f) in settings() {
                let pcm = signal(n, 2, fs, n as u64 + 11);
                let c = cfg(fs, 2, 64, f);
                let (_, enc) = run(c, &pcm, None);
                assert_eq!(enc.violations, 0);
                check_invariants(&enc.frame_log, 511, name);
                if name == "FastV1" {
                    let l = enc.frame_log.last().unwrap();
                    assert_eq!(l.budget, 8 * (l.q + l.slots));
                }
                assert_eq!(decode(&bytes(c, &pcm)).len(), pcm.len(), "{fs} {n} {name}");
            }
        }
    }
}

/// Round trip: each setting × CBR 64/128/192 × 44.1/48/32 kHz × mono/stereo × block
/// switching off/on — ffmpeg decodes to the same length as our decoder (the full input),
/// `part2_3_length ≤ 4095` (the frame coder's own check: no violation).
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn round_trip_ffmpeg() {
    for fs in [44_100u32, 48_000, 32_000] {
        for nch in [1u8, 2] {
            let pcm = signal(fs as usize * 2 / 5, usize::from(nch), fs, 0x07a7);
            for kbps in [64u16, 128, 192] {
                for blocks in [false, true] {
                    for (name, f) in settings() {
                        let c = cfg(fs, nch, kbps, |o| {
                            o.block_switching = blocks;
                            f(o);
                        });
                        let tag = format!("{name} {fs} {nch} {kbps} {blocks}");
                        let (_, enc) = run(c, &pcm, None);
                        assert_eq!(enc.violations, 0, "{tag}");
                        let mp3 = bytes(c, &pcm);
                        let ours = decode(&mp3);
                        assert_eq!(ours.len(), pcm.len(), "{tag}");
                        if let Some(ff) = ffmpeg_decode(&mp3, &format!("e07a2-{fs}-{nch}.mp3")) {
                            // ffmpeg trims the gapless padding from the Info tag too.
                            assert_eq!(ff.len(), pcm.len(), "{tag}: ffmpeg");
                        }
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// measurement (task `## 결과`)

/// 13 §10.2 (S-26): frames of `log` with `λ*_f > 2·λ̃^ref_f`, `λ̃^ref_f` the median `λ*` of
/// the reference log `refl` over the previous `W` = 76 frames (44.1 kHz ≈ 2 s). Returns
/// (exhausted, of which SHORT, SHORT frames).
fn exhaustion_ref(log: &[FrameRec], refl: &[FrameRec]) -> (usize, usize, usize) {
    const W: usize = 76;
    let (mut ex, mut ex_short, mut shorts) = (0, 0, 0);
    for (f, r) in log.iter().enumerate() {
        shorts += usize::from(r.short);
        if f == 0 || r.lambda <= 0.0 || f > refl.len() {
            continue;
        }
        let prev: Vec<f32> = refl[f.saturating_sub(W)..f]
            .iter()
            .map(|r| r.lambda)
            .filter(|&l| l > 0.0)
            .collect();
        let lt = median(prev);
        if lt > 0.0 && r.lambda > 2.0 * lt {
            ex += 1;
            ex_short += usize::from(r.short);
        }
    }
    (ex, ex_short, shorts)
}

fn pct(a: u64, b: u64) -> f64 {
    if b == 0 {
        0.0
    } else {
        100.0 * a as f64 / b as f64
    }
}

/// E-07a2 `## 결과`: 44.1 kHz stereo, attack items (clicks, castanets, drum roll) and steady
/// items (piano decay, legato, trumpet; harpsichord-like and glockenspiel-like tones for
/// (ii)), CBR 64/128. (i) block switching off and on: `Draw` vs `FastV1` (S-26 clamp; the
/// first clamp's numbers are E-07a's `## 결과`) — mean `q/Q_max`, S-26 exhaustion (`Hull`, reference = `Draw`),
/// reservoir floor (`q < 0.1·Q_max`), bit use. (ii) block switching on (default): `Iso` vs
/// `LongFloor` — SHORT/long mean granule bits, share of tightened (window, sfb), time.
/// `cargo test --release -p sori-mp3-enc --lib e07a2_report -- --ignored --nocapture`
#[test]
#[ignore = "measurement"]
fn e07a2_report() {
    use crate::e04b_tests::{bursts_over_tone, sig_clicks, sig_legato, sig_roll, sig_trumpet};
    use std::time::Instant;
    let fs = 44_100;
    let n = fs as usize * 8;
    let harpsichord: Vec<f64> = (0..n)
        .map(|i| {
            let t = (i % (fs as usize / 4)) as f64 / f64::from(fs);
            let f0 = [220.0f64, 247.0, 262.0, 294.0][(i / (fs as usize / 4)) % 4];
            let mut v = 0.0;
            for h in 1..=12 {
                let ph = 2.0 * core::f64::consts::PI * f0 * f64::from(h) * i as f64 / f64::from(fs);
                v += (-t * (4.0 + f64::from(h))).exp() * ph.sin() / f64::from(h);
            }
            0.3 * v
        })
        .collect();
    let glock: Vec<f64> = (0..n)
        .map(|i| {
            let t = (i % (fs as usize / 3)) as f64 / f64::from(fs);
            let f0 = [1568.0f64, 2093.0, 1760.0][(i / (fs as usize / 3)) % 3];
            let mut v = 0.0;
            for (k, m) in [1.0f64, 2.76, 5.40].iter().enumerate() {
                let ph = 2.0 * core::f64::consts::PI * f0 * m * i as f64 / f64::from(fs);
                v += (-t * (3.0 + 4.0 * k as f64)).exp() * ph.sin() / (1.0 + k as f64);
            }
            0.3 * v
        })
        .collect();
    let items: Vec<(&str, &str, Vec<f32>)> = vec![
        ("clicks", "attack", stereo(&sig_clicks(n))),
        (
            "castanets",
            "attack",
            stereo(&bursts_over_tone(n, 0.01, 22, 1000.0)),
        ),
        ("drum roll", "attack", stereo(&sig_roll(n))),
        ("piano decay", "steady", stereo(&piano(n, fs))),
        ("legato", "steady", stereo(&sig_legato(n))),
        ("trumpet", "steady", stereo(&sig_trumpet(n))),
        ("harpsichord", "tonal", stereo(&harpsichord)),
        ("glockenspiel", "tonal", stereo(&glock)),
    ];
    println!("\n# (i) Draw vs FastV1 (S-26)");
    println!(
        "| kbps | item | blocks | set | path | q/Qmax | exhaust % | in SHORT % | floor % | use % |"
    );
    for kbps in [64u16, 128] {
        for (item, kind, pcm) in items.iter().take(6) {
            for blocks in [false, true] {
                for q in [QuantSearch::Gain, QuantSearch::Hull] {
                    let mk = |outer| {
                        cfg(fs, 2, kbps, |o| {
                            o.block_switching = blocks;
                            o.quant_search = q;
                            o.outer = outer;
                        })
                    };
                    let (_, e_ref) = run(mk(Outer::Draw), pcm, None);
                    let refl = e_ref.frame_log.clone();
                    for (name, outer) in [("Draw", Outer::Draw), ("FastV1", Outer::FastV1)] {
                        let log = if outer == Outer::Draw {
                            refl.clone()
                        } else {
                            run(mk(outer), pcm, None).1.frame_log.clone()
                        };
                        let nf = log.len() as u64;
                        let qm =
                            log.iter().map(|r| f64::from(r.q)).sum::<f64>() / (511.0 * nf as f64);
                        let floor = log.iter().filter(|r| r.q * 10 < 511).count() as u64;
                        let used: u64 = log.iter().map(|r| u64::from(r.used)).sum();
                        let slots: u64 = log.iter().map(|r| u64::from(r.slots)).sum();
                        let ex = if q == QuantSearch::Hull {
                            let (e, es, s) = exhaustion_ref(&log, &refl);
                            format!("{:.1} | {:.1}", pct(e as u64, nf), pct(es as u64, s as u64))
                        } else {
                            String::from("— | —")
                        };
                        println!(
                            "| {kbps} | {item} ({kind}) | {} | {name} | {q:?} | {qm:.3} | {ex} | {:.1} | {:.1} |",
                            if blocks { "on" } else { "off" },
                            pct(floor, nf),
                            pct(used, slots)
                        );
                    }
                }
            }
        }
    }
    println!("\n# (ii) Iso vs LongFloor (blocks on, default)");
    println!("| kbps | item | model | mask | SHORT gr % | S/L bits | S bits | tightened % | ms |");
    for kbps in [64u16, 128] {
        for (item, kind, pcm) in &items {
            for model in [PsyModel::Iso, PsyModel::Fast] {
                for (name, m) in [("Iso", ShortMask::Iso), ("LongFloor", ShortMask::LongFloor)] {
                    let c = cfg(fs, 2, kbps, |o| {
                        o.psy_model = model;
                        o.short_mask = m;
                    });
                    let t = Instant::now();
                    let (_, mut enc) = run(c, pcm, None);
                    let ms = t.elapsed().as_secs_f64() * 1e3;
                    let coder = enc.coder_mut();
                    let (mut sb, mut sn, mut lb, mut ln) = (0u64, 0u64, 0u64, 0u64);
                    for (k, u) in coder.log.iter().enumerate() {
                        if coder.blocks[k / 2] == BlockType::Short {
                            sb += u64::from(u.used);
                            sn += 1;
                        } else {
                            lb += u64::from(u.used);
                            ln += 1;
                        }
                    }
                    let ratio = if sn > 0 && ln > 0 {
                        format!("{:.2}", (sb as f64 / sn as f64) / (lb as f64 / ln as f64))
                    } else {
                        String::from("—")
                    };
                    let sbits = if sn > 0 {
                        format!("{:.0}", sb as f64 / sn as f64)
                    } else {
                        String::from("—")
                    };
                    let [tt, all] = coder.fold_tight;
                    println!(
                        "| {kbps} | {item} ({kind}) | {model:?} | {name} | {:.1} | {ratio} | {sbits} | {:.1} | {ms:.0} |",
                        pct(sn, sn + ln),
                        pct(tt, all)
                    );
                }
            }
        }
    }
}
