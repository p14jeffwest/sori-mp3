//! Task E-07a (design 13 §1.3, §7, §10.1; R-15 §3 ③): outer layer interface, the fast V1
//! budget rule and the SHORT budget flags (a1)(a2).

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    clippy::too_many_lines,
    clippy::items_after_statements,
    clippy::semicolon_if_nothing_returned
)]

extern crate std;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use std::println;

use sori_mp3_core::BlockType;
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};

use crate::e04_tests::Rng;
use crate::encoder::BlockMode;
use crate::outer::{fast_v1, DrawOuter, FastOuter, FrameInput, GranuleInfo, OuterLayer, FAST_HIST};
use crate::stream::FrameRec;
use crate::{
    EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode, Outer, Overrides, QuantSearch,
    ShortBudgetWeight, ShortReservoirDraw,
};

/// Task E-94b (D-0487): the bytes pinned here predate the Huffman region search (on by
/// default since E-94b) and V2's SHORT-granule `ΔL` (E-95) — every encode of this file takes
/// their off paths (`no_region_search`, `no_short_dl`; `e94b_tests`·`e95_tests` pin the new bytes).
fn encode_to_vec(
    mut c: crate::stream::EncoderConfig,
    pcm: &[f32],
) -> Result<alloc::vec::Vec<u8>, crate::EncodeError> {
    c.overrides.no_region_search = true;
    c.overrides.no_short_dl = true;
    c.overrides.no_c320_qc = true;
    crate::stream::encode_to_vec(c, pcm)
}

/// Task E-94b (D-0487): [`crate::Encoder::new`] on this file's off path (as its
/// `encode_to_vec`).
fn encoder_new(mut c: crate::stream::EncoderConfig) -> Result<Encoder, crate::EncodeError> {
    c.overrides.no_region_search = true;
    c.overrides.no_short_dl = true;
    c.overrides.no_c320_qc = true;
    Encoder::new(c)
}

/// A tone with noise bursts every ~0.25 s (attacks), interleaved; the right channel a
/// delayed, quieter copy plus its own tone.
pub(crate) fn signal(n: usize, nch: usize, fs: u32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut x = vec![0.0f32; n];
    let w = 2.0 * core::f32::consts::PI / fs as f32;
    for (i, v) in x.iter_mut().enumerate() {
        *v = 0.05 * (w * 440.0 * i as f32).sin() + 0.002 * rng.gauss();
    }
    let step = fs as usize / 4;
    let mut t = step / 3;
    while t < n {
        for k in 0..(fs as usize / 50).min(n - t) {
            x[t + k] += 0.5 * (-(k as f32) / (fs as f32 / 400.0)).exp() * rng.gauss();
        }
        t += step + (rng.next() % 2000) as usize;
    }
    let mut out = Vec::with_capacity(n * nch);
    for i in 0..n {
        out.push(x[i]);
        if nch == 2 {
            out.push(0.7 * x[(i + n - 301 % n) % n] + 0.03 * (w * 660.0 * i as f32).sin());
        }
    }
    out
}

pub(crate) fn cfg(fs: u32, nch: u8, kbps: u16, f: impl Fn(&mut Overrides)) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
    c.overrides.block_switching = true;
    // E-21 (D-0211 ②): written before the 128 segment's B4 values.
    c.overrides.rate_table = crate::RateTable::Off;
    f(&mut c.overrides);
    c
}

/// Encode with the streaming API (no tag), returning the bytes and the encoder (logs).
pub(crate) fn run(c: EncoderConfig, pcm: &[f32], blocks: Option<BlockMode>) -> (Vec<u8>, Encoder) {
    let mut c = c;
    c.info_tag = InfoTagMode::None;
    let mut enc = match blocks {
        Some(b) => Encoder::with_blocks(c, b).unwrap(),
        None => encoder_new(c).unwrap(),
    };
    let mut out = Vec::new();
    enc.push(pcm).unwrap();
    enc.flush().unwrap();
    enc.drain_into(&mut out);
    (out, enc)
}

pub(crate) fn decode(mp3: &[u8]) -> Vec<f32> {
    let d = decode_all(
        mp3,
        DecoderOptions {
            trim: Trim::Gapless,
            output_channels: None,
        },
    );
    assert!(
        d.flags
            .iter()
            .all(|(_, f)| !f.concealed && !f.main_data_missing),
        "concealed"
    );
    d.pcm
}

/// 13 §10.1 ②: `0 ≤ q ≤ Q_max`, `used ≤ q + S`, `8·used ≤ B_f ≤ 8·(q + S)`.
pub(crate) fn check_invariants(log: &[FrameRec], max_begin: u32, tag: &str) {
    for (f, r) in log.iter().enumerate() {
        assert!(r.q <= max_begin, "{tag} frame {f}: q {}", r.q);
        assert!(r.used <= r.q + r.slots, "{tag} frame {f}: used {}", r.used);
        assert!(8 * r.used <= r.budget, "{tag} frame {f}: used over B_f");
        assert!(
            r.budget <= 8 * (r.q + r.slots),
            "{tag} frame {f}: B_f over q + S"
        );
    }
}

// ---------------------------------------------------------------------------------------
// configuration

/// Defaults equal the `cbr` ones; `FastV1` at LSF and a SHORT weight with `Hull` are
/// refused; the other combinations are accepted.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn overrides_defaults_and_refusals() {
    let d = Overrides::default();
    assert_eq!(
        d,
        EncoderConfig::cbr(44_100, 2, 128)
            .with_output_rate(crate::RateSelect::Input)
            .overrides
    );
    assert_eq!(d.outer, Outer::Draw);
    assert_eq!(d.short_budget_weight, ShortBudgetWeight::W1_0);
    assert_eq!(d.short_reservoir_draw, ShortReservoirDraw::Current);
    let lsf = cfg(22_050, 2, 64, |o| o.outer = Outer::FastV1);
    assert_eq!(
        encoder_new(lsf).err(),
        Some(EncodeError::Unsupported(Feature::OuterLsf))
    );
    for w in [ShortBudgetWeight::W1_5, ShortBudgetWeight::W2_0] {
        let h = cfg(44_100, 2, 128, |o| {
            o.short_budget_weight = w;
            o.quant_search = QuantSearch::Hull;
        });
        assert_eq!(
            encoder_new(h).err(),
            Some(EncodeError::Unsupported(Feature::ShortWeightHull))
        );
        assert!(encoder_new(cfg(22_050, 1, 64, |o| o.short_budget_weight = w)).is_ok());
    }
    for outer in [Outer::Draw, Outer::FastV1] {
        for q in [QuantSearch::Gain, QuantSearch::Hull] {
            let c = cfg(48_000, 2, 128, |o| {
                o.outer = outer;
                o.quant_search = q;
                o.short_reservoir_draw = ShortReservoirDraw::Half;
            });
            assert!(encoder_new(c).is_ok());
        }
    }
    assert!(encoder_new(cfg(16_000, 1, 32, |o| {
        o.short_reservoir_draw = ShortReservoirDraw::Half;
    }))
    .is_ok());
}

// ---------------------------------------------------------------------------------------
// the 13 §7 curve

/// Hand-computed points of 13 §7 (`S` = 400, `Q_max` = 511, so `⌊0.8·Q_max⌋` = 408).
#[test]
fn fast_v1_curve_by_hand() {
    let s = 400;
    // Empty history: mean 0 → D 0 → B = 8·S.
    let st = fast_v1(1234, &[], 0, s, 511);
    assert_eq!(
        (st.mean, st.d, st.demand, st.raw, st.budget),
        (0.0, 0.0, 0.0, 3200, 3200)
    );
    let flat = [1000u32; 8];
    // D = 0 (dead zone).
    assert_eq!(fast_v1(1000, &flat, 100, s, 511).budget, 3200);
    // D = 0.4 (dead zone up to 0.45).
    assert_eq!(fast_v1(1400, &flat, 100, s, 511).demand, 0.0);
    // D = 0.5 → demand 0.05; Fq = 100/511 < 0.8 → no bonus; B = 3200·1.05 = 3360.
    let st = fast_v1(1500, &flat, 100, s, 511);
    assert!((st.d - 0.5).abs() < 1e-6);
    assert!((st.demand - 0.05).abs() < 1e-6);
    assert_eq!(st.bonus, 1.0);
    assert!((3352..=3360).contains(&st.raw), "{}", st.raw); // whole bytes (E-07a2)
    assert_eq!(st.budget, st.raw);
    // D = 2 → demand saturates at 1.5; q = 500: Fq = 0.97847, bonus = 1 + 0.5·0.17847/0.2
    // = 1.44618; raw = 3200·(1 + 2.16927) = 10141.7 → clamped to 8·(q + S) = 7200.
    let st = fast_v1(3000, &flat, 500, s, 511);
    assert_eq!(st.demand, 1.5);
    assert!((st.bonus - 1.446_18).abs() < 1e-4, "{}", st.bonus);
    assert!((10_136..=10_145).contains(&st.raw), "{}", st.raw);
    assert_eq!(st.budget, 7200);
    // D = 1 → demand 0.55, q = 450: Fq = 0.88063, bonus = 1.20157; raw = 3200·1.66086
    // = 5314.8; lower clamp 8·(400 + 42) = 3536, upper 6800.
    let st = fast_v1(2000, &flat, 450, s, 511);
    assert!((st.demand - 0.55).abs() < 1e-6);
    assert!((st.bonus - 1.201_57).abs() < 1e-4);
    assert!((5304..=5316).contains(&st.raw), "{}", st.raw);
    assert_eq!(st.budget, st.raw);
    // D = −0.5 → demand floor −0.2 → raw 2560; the S-26 lower clamp 8·max(0, 400 + 100 −
    // 408) = 736 lets it save (E-07a's first clamp ≥ 8·S gave 3200 — finding A, E-07a2).
    let st = fast_v1(500, &flat, 100, s, 511);
    assert_eq!(st.demand, -0.2);
    assert!((2552..=2560).contains(&st.raw));
    assert_eq!(st.budget, st.raw);
    // D = −0.1 (dead zone below), q = 500 > 408: lower clamp 8·(400 + 92) = 3936.
    let st = fast_v1(900, &flat, 500, s, 511);
    assert_eq!(st.demand, 0.0);
    assert_eq!(st.budget, 3936);
    // V1 outlier rule: m = 125, [62.5, 250] keeps the seven 100s → mean 100; r0 = 200 →
    // D = 1.
    let h = [100, 100, 100, 100, 100, 100, 100, 300];
    let st = fast_v1(200, &h, 0, s, 511);
    assert_eq!(st.mean, 100.0);
    assert_eq!(st.d, 1.0);
    // Nothing inside [0.5·m, 2·m] (m = 212.5): the plain mean.
    let h = [100, 100, 100, 100, 100, 100, 100, 1000];
    assert_eq!(fast_v1(0, &h, 0, s, 511).mean, 212.5);
    // LSF Q_max 255: ⌊0.8·255⌋ = 204.
    assert_eq!(fast_v1(0, &[], 250, 100, 255).budget, 8 * (100 + 46));
}

/// [`FastOuter`] keeps the last 8 frames (this one excluded), the last frame takes the
/// whole reservoir (13 §9.1), (a2) raises SHORT frames to `8·(S + ⌊q/2⌋)`.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn fast_outer_history_last_and_half() {
    let frame = |r0, q, has_short, last| FrameInput {
        slots: 400,
        q,
        max_begin: 511,
        r0_bits: r0,
        has_short,
        last,
        frames_left: None,
    };
    let mut o = FastOuter::new(2, None, ShortReservoirDraw::Current);
    assert!(o.needs_r0());
    // Frames 0..9 with r0 = 1000; frame 0 sees an empty history.
    for k in 0..10 {
        let d = o.decide(&frame(1000, 0, false, false));
        assert_eq!(d.budget_bits, 3200, "frame {k}");
    }
    // Ten 1000s then a 4000: D = 3 → demand 1.5, q = 0 → upper clamp 3200.
    assert_eq!(o.decide(&frame(4000, 0, false, false)).budget_bits, 3200);
    // History now 7 × 1000 + 4000: m = 1375, [687.5, 2750] keeps the 1000s → mean 1000.
    let d = o.decide(&frame(1500, 300, false, false));
    let st = o.last.unwrap();
    assert_eq!(st.mean, 1000.0);
    assert_eq!(d.budget_bits, st.budget);
    assert_eq!(FAST_HIST, 8);
    // Last frame: B_f = 8·(q + S).
    assert_eq!(o.decide(&frame(0, 300, false, true)).budget_bits, 8 * 700);
    // (a2): a SHORT frame draws up to half the reservoir.
    let mut h = FastOuter::new(2, None, ShortReservoirDraw::Half);
    assert_eq!(
        h.decide(&frame(1000, 300, true, false)).budget_bits,
        8 * 550
    );
    assert_eq!(h.decide(&frame(1000, 300, false, false)).budget_bits, 3200);
    // Block decisions pass through (no decider: nothing).
    o.push_granule(&GranuleInfo {
        attack: [crate::attack::AttackInfo::NONE; 2],
        pe: [0.0; 2],
    });
    assert_eq!(o.pop_block(), None);
}

/// [`DrawOuter`] is 10 §4.4's draw; (a2) floors the draw of SHORT frames at `⌊q/2⌋`.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn draw_outer_rule() {
    let mut d = DrawOuter::new(2, None, ShortReservoirDraw::Current);
    let mut h = DrawOuter::new(2, None, ShortReservoirDraw::Half);
    for q in [0u32, 100, 408, 409, 511] {
        for short in [false, true] {
            let f = FrameInput {
                slots: 417,
                q,
                max_begin: 511,
                r0_bits: 0,
                has_short: short,
                last: false,
                frames_left: None,
            };
            let draw = q.saturating_sub(408);
            assert_eq!(d.decide(&f).budget_bits, 8 * (417 + draw));
            let half = if short { draw.max(q / 2) } else { draw };
            assert_eq!(h.decide(&f).budget_bits, 8 * (417 + half));
        }
    }
    assert!(!d.needs_r0());
}

// ---------------------------------------------------------------------------------------
// the frame coder

/// Default `Draw` budgets are 10 §4.4's in every frame; `Half` raises SHORT frames; the
/// reservoir invariants hold for every outer layer and inner path.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn stream_budgets_and_invariants() {
    let fs = 44_100;
    let pcm = signal(fs as usize * 2, 2, fs, 0x07a1);
    for q in [QuantSearch::Gain, QuantSearch::Hull] {
        for outer in [Outer::Draw, Outer::FastV1] {
            for half in [ShortReservoirDraw::Current, ShortReservoirDraw::Half] {
                let c = cfg(fs, 2, 128, |o| {
                    o.quant_search = q;
                    o.outer = outer;
                    o.short_reservoir_draw = half;
                });
                let (mp3, enc) = run(c, &pcm, None);
                let tag = format!("{q:?} {outer:?} {half:?}");
                assert_eq!(enc.violations, 0, "{tag}");
                check_invariants(&enc.frame_log, 511, &tag);
                assert!(
                    enc.frame_log.iter().any(|r| r.short),
                    "{tag}: no SHORT frame"
                );
                let last = enc.frame_log.last().unwrap();
                for r in &enc.frame_log[..enc.frame_log.len() - 1] {
                    let draw = r.q.saturating_sub(408);
                    // 13 §7 S-26 lower clamp of `FastV1` (E-07a2): overflow only.
                    let fast_floor = (r.slots + r.q).saturating_sub(408);
                    let floor = if half == ShortReservoirDraw::Half && r.short {
                        draw.max(r.q / 2)
                    } else {
                        draw
                    };
                    match outer {
                        Outer::Draw => assert_eq!(r.budget, 8 * (r.slots + floor), "{tag}"),
                        Outer::FastV1 => {
                            let lo = if half == ShortReservoirDraw::Half && r.short {
                                r.slots + r.q / 2
                            } else {
                                fast_floor
                            };
                            assert!(r.budget >= 8 * lo, "{tag}");
                        }
                        Outer::Normal => unreachable!("not in this table"),
                    }
                }
                if outer == Outer::FastV1 {
                    assert_eq!(last.budget, 8 * (last.q + last.slots), "{tag}: last");
                }
                assert!(!mp3.is_empty());
                let full = encode_to_vec(c, &pcm).unwrap();
                assert_eq!(decode(&full).len(), pcm.len(), "{tag}");
            }
        }
    }
}

static SEQ: [BlockType; 8] = [
    BlockType::Normal,
    BlockType::Start,
    BlockType::Short,
    BlockType::Stop,
    BlockType::Start,
    BlockType::Short,
    BlockType::Short,
    BlockType::Stop,
];

/// (a1): every unit budget of the gain search is `⌊remaining·w_k / Σ_left w⌋` (long 2,
/// SHORT `2·w` in halves) — with `w = 1` the equal split `⌊remaining / left⌋`.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn short_weight_split() {
    let fs = 44_100;
    let pcm = signal(fs as usize, 2, fs, 0x07a2);
    let mut budgets = Vec::new();
    for w in [
        ShortBudgetWeight::W1_0,
        ShortBudgetWeight::W1_5,
        ShortBudgetWeight::W2_0,
    ] {
        // E-94b: the unit log records the gain search's bits (before the final region search).
        let c = cfg(fs, 2, 128, |o| {
            o.short_budget_weight = w;
            o.no_region_search = true;
        });
        let (mp3, mut enc) = run(c, &pcm, Some(BlockMode::Forced(&SEQ)));
        let frames = enc.frame_log.clone();
        let coder = enc.coder_mut();
        let (log, blocks) = (&coder.log, &coder.blocks);
        assert_eq!(log.len(), 4 * frames.len());
        let sw = w.halves();
        let mut first_short = None;
        for (f, r) in frames.iter().enumerate() {
            let bt = [blocks[2 * f], blocks[2 * f + 1]];
            let wt = |gr: usize| if bt[gr] == BlockType::Short { sw } else { 2 };
            let mut remaining = r.budget;
            let mut w_left: u64 = 2 * (wt(0) + wt(1));
            for k in 0..4 {
                let gr = k / 2;
                let want = ((u64::from(remaining) * wt(gr) / w_left) as u32).min(4095);
                let u = &log[4 * f + k];
                assert_eq!(u.budget, want, "{w:?} frame {f} unit {k}");
                if sw == 2 {
                    assert_eq!(u.budget, (remaining / (4 - k as u32)).min(4095));
                }
                if bt[gr] == BlockType::Short && first_short.is_none() {
                    first_short = Some((u.budget, r.budget));
                }
                remaining -= u.used;
                w_left -= wt(gr);
            }
        }
        budgets.push(first_short.unwrap());
        // No tag (no gapless trim): whole frames.
        assert_eq!(decode(&mp3).len(), frames.len() * 2304);
    }
    // Frame 1 = (SHORT, STOP): the SHORT units get B/4, 3B/10, B/3 of the same frame
    // budget (frame 1's q and B_f do not depend on the weight before any SHORT frame).
    let (b, frame) = budgets[0];
    assert_eq!(b, frame / 4);
    assert_eq!(budgets[1], (frame * 3 / 10, frame));
    assert_eq!(budgets[2], (frame / 3, frame));
}

/// 13 §10.1 ⑥: three push sizes give the same bytes, for every flag on.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn determinism_piece_sizes() {
    let fs = 48_000;
    let pcm = signal(fs as usize, 2, fs, 0x07a3);
    let c = cfg(fs, 2, 128, |o| {
        o.outer = Outer::FastV1;
        o.short_budget_weight = ShortBudgetWeight::W2_0;
        o.short_reservoir_draw = ShortReservoirDraw::Half;
    });
    let whole = encode_to_vec(c, &pcm).unwrap();
    assert_eq!(whole, encode_to_vec(c, &pcm).unwrap());
    for piece in [1usize, 577, 4099] {
        let mut cc = c;
        cc.info_tag = InfoTagMode::Placeholder;
        let mut enc = encoder_new(cc).unwrap();
        let mut out = Vec::new();
        for ch in pcm.chunks(piece) {
            enc.push(ch).unwrap();
            enc.drain_into(&mut out);
        }
        enc.flush().unwrap();
        enc.drain_into(&mut out);
        let tag = enc.info_frame().unwrap();
        out[..tag.len()].copy_from_slice(tag);
        assert_eq!(out, whole, "piece {piece}");
    }
}

/// 13 §10.1 ⑦: 1–3 frame inputs flush without panic, decode to their length, keep the
/// invariants; `FastV1`'s last frame has the whole reservoir.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn flush_short_inputs() {
    for fs in [44_100u32, 32_000] {
        for n in [1usize, 700, 1152, 2000, 3456] {
            for outer in [Outer::Draw, Outer::FastV1] {
                let pcm = signal(n, 2, fs, n as u64 + 7);
                let c = cfg(fs, 2, 64, |o| {
                    o.outer = outer;
                    o.short_reservoir_draw = ShortReservoirDraw::Half;
                });
                let (_, enc) = run(c, &pcm, None);
                assert_eq!(enc.violations, 0);
                check_invariants(&enc.frame_log, 511, "flush");
                if outer == Outer::FastV1 {
                    let l = enc.frame_log.last().unwrap();
                    assert_eq!(l.budget, 8 * (l.q + l.slots));
                }
                let mp3 = encode_to_vec(c, &pcm).unwrap();
                assert_eq!(decode(&mp3).len(), pcm.len(), "{fs} {n} {outer:?}");
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// measurement (task `## 결과`)

/// Stereo item from a mono `f64` signal: right = 0.8 × a 3 ms delayed copy.
pub(crate) fn stereo(x: &[f64]) -> Vec<f32> {
    let n = x.len();
    (0..n)
        .flat_map(|i| [x[i] as f32, 0.8 * x[(i + n - 132) % n] as f32])
        .collect()
}

/// Decaying piano-like tones (C E G C', 0.5 s each) over faint noise (as E-10b's report).
pub(crate) fn piano(n: usize, fs: u32) -> Vec<f64> {
    let mut r = Rng(4);
    let half = fs as usize / 2;
    (0..n)
        .map(|i| {
            let t = (i % half) as f64 / f64::from(fs);
            let f = [261.6f64, 329.6, 392.0, 523.3][(i / half) % 4];
            let ph = 2.0 * core::f64::consts::PI * f * i as f64 / f64::from(fs);
            0.4 * (-t * 6.0).exp() * ph.sin() + 0.002 * f64::from(r.gauss())
        })
        .collect()
}

/// Median of `v` (empty: 0).
pub(crate) fn median(mut v: Vec<f32>) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f32::total_cmp);
    v[v.len() / 2]
}

/// 13 §10.2 exhaustion: `λ*_f > 2·λ̃` and `q_f < 0.1·Q_max`, `λ̃` the median `λ*` of the
/// previous ~2 s (76 frames at 44.1 kHz). Returns (exhausted, of which SHORT frames, SHORT
/// frames).
fn exhaustion(log: &[FrameRec]) -> (usize, usize, usize) {
    const W: usize = 76;
    let (mut ex, mut ex_short, mut shorts) = (0, 0, 0);
    for (f, r) in log.iter().enumerate() {
        shorts += usize::from(r.short);
        if f == 0 || r.lambda <= 0.0 {
            continue;
        }
        let prev: Vec<f32> = log[f.saturating_sub(W)..f]
            .iter()
            .map(|r| r.lambda)
            .filter(|&l| l > 0.0)
            .collect();
        let lt = median(prev);
        if lt > 0.0 && r.lambda > 2.0 * lt && r.q * 10 < 511 {
            ex += 1;
            ex_short += usize::from(r.short);
        }
    }
    (ex, ex_short, shorts)
}

/// E-07a `## 결과` table: 44.1 kHz stereo, block switching on, attack items (clicks, castanets
/// over a tone, drum roll) and steady items (decaying tones, legato scale, vibrato trumpet),
/// CBR 64/128: per outer setting the exhaustion rate (hull path, all / SHORT frames),
/// mean `q/Q_max`, SHORT/long granule mean bits, bit use, encode time.
/// `cargo test --release -p sori-mp3-enc --lib e07a_report -- --ignored --nocapture`
#[test]
#[ignore = "measurement"]
fn e07a_report() {
    use crate::e04b_tests::{bursts_over_tone, sig_clicks, sig_legato, sig_roll, sig_trumpet};
    use std::time::Instant;
    let fs = 44_100;
    let n = fs as usize * 8;
    let items: Vec<(&str, bool, Vec<f32>)> = vec![
        ("clicks", true, stereo(&sig_clicks(n))),
        (
            "castanets",
            true,
            stereo(&bursts_over_tone(n, 0.01, 22, 1000.0)),
        ),
        ("drum roll", true, stereo(&sig_roll(n))),
        ("piano decay", false, stereo(&piano(n, fs))),
        ("legato", false, stereo(&sig_legato(n))),
        ("trumpet", false, stereo(&sig_trumpet(n))),
    ];
    type Set = (&'static str, fn(&mut Overrides));
    let sets: [Set; 6] = [
        ("Draw", |_| {}),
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
        ("FastV1+Half", |o| {
            o.outer = Outer::FastV1;
            o.short_reservoir_draw = ShortReservoirDraw::Half;
        }),
    ];
    for kbps in [64u16, 128] {
        for (item, attack, pcm) in &items {
            println!(
                "\n## {item} ({}) {kbps} kbps",
                if *attack { "attack" } else { "steady" }
            );
            println!(
                "| set | path | exhaust % | in SHORT % | SHORT fr % | q/Qmax | S/L bits | use % | ms |"
            );
            for (name, f) in &sets {
                for q in [QuantSearch::Gain, QuantSearch::Hull] {
                    let mut c = cfg(fs, 2, kbps, f);
                    if q == QuantSearch::Hull
                        && c.overrides.short_budget_weight != ShortBudgetWeight::W1_0
                    {
                        continue;
                    }
                    c.overrides.quant_search = q;
                    let t = Instant::now();
                    let (_, mut enc) = run(c, pcm, None);
                    let ms = t.elapsed().as_secs_f64() * 1e3;
                    let log = enc.frame_log.clone();
                    let (ex, exs, shorts) = exhaustion(&log);
                    let qm = log.iter().map(|r| f64::from(r.q)).sum::<f64>()
                        / (511.0 * log.len() as f64);
                    let used: u64 = log.iter().map(|r| u64::from(r.used)).sum();
                    let slots: u64 = log.iter().map(|r| u64::from(r.slots)).sum();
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
                    let pct = |a: usize, b: usize| {
                        if b == 0 {
                            0.0
                        } else {
                            100.0 * a as f64 / b as f64
                        }
                    };
                    let exhaust = if q == QuantSearch::Hull {
                        format!("{:.1} | {:.1}", pct(ex, log.len()), pct(exs, shorts))
                    } else {
                        String::from("— | —")
                    };
                    println!(
                        "| {name} | {q:?} | {exhaust} | {:.1} | {qm:.3} | {ratio} | {:.1} | {ms:.0} |",
                        pct(shorts, log.len()),
                        100.0 * used as f64 / slots as f64,
                    );
                }
            }
        }
    }
}
