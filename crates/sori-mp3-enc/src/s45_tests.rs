//! S-45 (design 10 §4.8, C27 ②): SHORT reservoir draw by block type + long recovery guard —
//! engineering-sample tests (experiment only).

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names
)]

extern crate std;

use alloc::format;
use alloc::vec::Vec;

use sori_mp3_core::BlockType;

use crate::e04_tests::Rng;
use crate::e07a_tests::{cfg, check_invariants, decode, run, signal};
use crate::outer::fast_floor;
use crate::shortdraw::{step, DrawState};
use crate::{Overrides, ShortDrawRule, ShortReservoirDraw};

const R1: ShortDrawRule = ShortDrawRule {
    rho: 4,
    cap: 4,
    stop: 4,
    repay: 1,
    keep: 0,
    target: true,
};

/// The hand example of 10 §4.8.4 (= `verify_short_draw.py` check 1): 128 kbps stereo
/// 44.1 kHz, `S = 382`, `Q_max = 511`, `q = 380`, `r1`.
#[test]
fn s45_hand_example() {
    use BlockType::{Normal, Short, Start, Stop};
    let mut st = DrawState::default();
    let s = 382;
    // [START, SHORT]: class 8, want min(190, ⌊382·4·8/64⌋ = 191) = 190.
    let a = step(R1, &mut st, &[Start, Short], 380, s, 511, 8 * s, false);
    assert_eq!(
        (a.class, a.drawn, a.budget, a.extra),
        (8, 190, 8 * 572, [0, 1520])
    );
    assert_eq!(a.debt, 190);
    // [SHORT, STOP] with q = 190 + 1: class 12, want min(95, 286) = 95, extra 760 split 2 : 1.
    let b = step(R1, &mut st, &[Short, Stop], 191, s, 511, 8 * s, false);
    assert_eq!((b.class, b.drawn), (12, 95));
    assert_eq!(b.extra, [506, 254]);
    assert_eq!(b.debt, 285);
    // all long, q = 96 + 0: repay ⌊382/16⌋ = 23 B.
    let c = step(R1, &mut st, &[Normal, Normal], 96, s, 511, 8 * s, false);
    assert_eq!((c.saved, c.budget, c.debt), (23, 8 * (s - 23), 262));
    // [NORMAL, START]: no repayment before an attack.
    let d = step(R1, &mut st, &[Normal, Start], 119, s, 511, 8 * s, false);
    assert_eq!((d.saved, d.budget, d.debt), (0, 8 * s, 262));
    // The gap guard: at q = 400 the debt is cut to 408 − 400 = 8.
    let e = step(R1, &mut st, &[Normal, Normal], 400, s, 511, 8 * s, false);
    assert_eq!((e.saved, e.debt), (8, 0));
}

/// Random frames: the budget never leaves `[overflow floor, 8·(q + S)]`, a SHORT-class
/// frame never gets less than the outer layer gave, the debt never passes the gap, and a
/// zero rule is the identity.
#[test]
fn s45_step_limits() {
    let mut rng = Rng(0x5450);
    let types = [
        BlockType::Normal,
        BlockType::Start,
        BlockType::Short,
        BlockType::Stop,
    ];
    for _ in 0..20_000 {
        let rule = ShortDrawRule {
            rho: (rng.next() % 9) as u8,
            cap: (rng.next() % 17) as u8,
            stop: (rng.next() % 9) as u8,
            repay: (rng.next() % 17) as u8,
            keep: (rng.next() % 9) as u8,
            target: rng.next() % 2 == 0,
        };
        let max_begin = if rng.next() % 4 == 0 { 255 } else { 511 };
        let mut st = DrawState {
            debt: (rng.next() % 600) as u32,
        };
        let mut zst = st;
        for _ in 0..8 {
            let q = (rng.next() % u64::from(max_begin + 1)) as u32;
            let slots = 40 + (rng.next() % 1400) as u32;
            let ngr = if max_begin == 255 { 1 } else { 2 };
            let bt: Vec<BlockType> = (0..ngr).map(|_| types[(rng.next() % 4) as usize]).collect();
            let floor = fast_floor(q, slots, max_begin);
            let outer = 8 * (slots + q.saturating_sub(max_begin * 4 / 5));
            let last = rng.next() % 50 == 0;
            let s = step(rule, &mut st, &bt, q, slots, max_begin, outer, last);
            let tag = format!("{rule:?} {bt:?} q {q} S {slots}");
            assert!(s.budget <= 8 * (q + slots), "{tag}");
            assert!(s.budget >= 8 * floor, "{tag}");
            assert_eq!(s.budget % 8, 0, "{tag}");
            if s.class > 0 {
                assert!(s.budget >= outer && s.saved == 0, "{tag}");
            } else {
                assert!(s.budget <= outer && s.drawn == 0, "{tag}");
            }
            assert!(
                s.extra[0] + s.extra[1] <= s.budget - outer.min(s.budget),
                "{tag}"
            );
            assert!(
                s.debt <= (max_begin * 4 / 5).saturating_sub(q) + s.drawn,
                "{tag}"
            );
            let zero = ShortDrawRule::default();
            let z = step(zero, &mut zst, &bt, q, slots, max_begin, outer, last);
            assert_eq!(z.budget, outer, "{tag}");
        }
    }
}

/// Stream: the zero rule is byte-identical to the default, `r1` changes the bytes, keeps
/// the 13 §10.1 ② invariants, decodes without concealment, is deterministic, and gives
/// SHORT granules more bits than the default.
#[test]
fn s45_stream() {
    let fs = 44_100;
    let pcm = signal(fs as usize * 3, 2, fs, 0x5451);
    // `EncoderConfig::cbr` = DEF (attack pre-gate 15 dB, `MsRule`, α ½) + blocks on.
    let base = |_: &mut Overrides| {};
    let (def, def_enc) = run(cfg(fs, 2, 128, base), &pcm, None);
    let (zero, _) = run(
        cfg(fs, 2, 128, |o| {
            base(o);
            o.short_reservoir_draw = ShortReservoirDraw::Rule(ShortDrawRule::default());
        }),
        &pcm,
        None,
    );
    assert_eq!(def, zero, "zero rule = default bytes");
    for rule in [
        R1,
        ShortDrawRule {
            cap: 8,
            repay: 2,
            ..R1
        },
        ShortDrawRule {
            target: false,
            ..R1
        },
    ] {
        let c = cfg(fs, 2, 128, |o| {
            base(o);
            o.short_reservoir_draw = ShortReservoirDraw::Rule(rule);
        });
        let (a, mut enc) = run(c, &pcm, None);
        let (b, _) = run(c, &pcm, None);
        let tag = format!("{rule:?}");
        assert_eq!(a, b, "{tag}: deterministic");
        assert_ne!(a, def, "{tag}: no effect");
        assert_eq!(enc.violations, 0, "{tag}");
        check_invariants(&enc.frame_log, 511, &tag);
        let _ = decode(&a);
        let mean = |log: &[crate::stream::FrameRec]| {
            let v: Vec<u32> = log.iter().filter(|r| r.short).map(|r| r.used).collect();
            v.iter().sum::<u32>() as f32 / v.len() as f32
        };
        let (m_rule, m_def) = (mean(&enc.frame_log), mean(&def_enc.frame_log));
        assert!(
            m_rule > m_def + 20.0,
            "{tag}: SHORT frames {m_rule} vs {m_def} B"
        );
        let steps = core::mem::take(&mut enc.coder_mut().sdr_log);
        assert_eq!(steps.len(), enc.frame_log.len(), "{tag}");
        for (s, r) in steps.iter().zip(&enc.frame_log) {
            assert_eq!(s.budget, r.budget, "{tag}");
            assert!(s.debt <= 408u32.saturating_sub(r.q) + s.drawn, "{tag}");
        }
        assert!(steps.iter().any(|s| s.saved > 0), "{tag}: no repayment");
    }
}

/// `Rule` rides on `Draw` only and checks its ranges; it is an experiment value.
#[test]
fn s45_refusals() {
    use crate::{EncodeError, Encoder, Feature, Outer};
    let rule = |r: ShortDrawRule, outer: Outer| {
        cfg(44_100, 2, 128, |o| {
            o.short_reservoir_draw = ShortReservoirDraw::Rule(r);
            o.outer = outer;
        })
    };
    assert!(Encoder::new(rule(R1, Outer::Draw)).is_ok());
    assert!(rule(R1, Outer::Draw).overrides.is_experiment());
    for (r, outer) in [
        (R1, Outer::FastV1),
        (ShortDrawRule { rho: 9, ..R1 }, Outer::Draw),
        (ShortDrawRule { cap: 17, ..R1 }, Outer::Draw),
        (ShortDrawRule { keep: 9, ..R1 }, Outer::Draw),
    ] {
        assert_eq!(
            Encoder::new(rule(r, outer)).err(),
            Some(EncodeError::Unsupported(Feature::ShortDrawRule)),
            "{r:?} {outer:?}"
        );
    }
}
