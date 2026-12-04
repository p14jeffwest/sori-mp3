//! S-52 (design 10 §4.8.8 / 11 §3.2, C34): START weight of the SHORT draw rule (a) and the
//! onset-position run cap `attack_run_cap = 1` (b) — engineering-sample tests.

#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]

extern crate std;

use alloc::vec::Vec;

use sori_mp3_core::BlockType;

use crate::e04_tests::Rng;
use crate::e07a_tests::{cfg, decode, run};
use crate::shortdraw::{step, step_start, DrawState};
use crate::{Encoder, EncoderConfig, Overrides, ShortDrawRule, ShortReservoirDraw};

const R3: ShortDrawRule = ShortDrawRule {
    rho: 4,
    cap: 4,
    stop: 0,
    repay: 1,
    keep: 0,
    target: true,
};

/// Quiet floor with decaying clicks at random offsets (onsets at every slot), stereo.
fn clicks(n: usize, fs: u32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut x: Vec<f32> = (0..n).map(|_| 0.001 * rng.gauss()).collect();
    let mut t = 2000usize;
    while t + 4000 < n {
        for k in 0..3000 {
            x[t + k] += 0.4 * rng.gauss() * (-(k as f32) / 400.0).exp();
        }
        t += (fs as usize) / 5 + (rng.next() % 4000) as usize;
    }
    let mut out = Vec::with_capacity(2 * n);
    for v in x {
        out.push(v);
        out.push(v);
    }
    out
}

fn r3(f: impl Fn(&mut Overrides)) -> EncoderConfig {
    cfg(44_100, 2, 128, |o: &mut Overrides| {
        o.short_reservoir_draw = ShortReservoirDraw::Rule(R3);
        f(o);
    })
}

/// (a) on one frame: weight 0 = the adopted `step`; a START-only frame draws with
/// `start > 0` (class `start`, cap `κ·S·start/64`) and the split gives START `start/(8+start)`
/// next to a SHORT granule; repaying frames are unchanged.
#[test]
fn s52_step_start_frame() {
    let (q, slots, max_begin, outer) = (300, 417, 511, 8 * 417);
    for bt in [
        [BlockType::Normal, BlockType::Start],
        [BlockType::Start, BlockType::Short],
        [BlockType::Short, BlockType::Stop],
        [BlockType::Normal, BlockType::Normal],
    ] {
        let mut a = DrawState { debt: 40 };
        let mut b = a;
        assert_eq!(
            step(R3, &mut a, &bt, q, slots, max_begin, outer, false),
            step_start(R3, 0, &mut b, &bt, q, slots, max_begin, outer, false),
            "{bt:?}"
        );
    }
    let mut st = DrawState::default();
    let only = [BlockType::Normal, BlockType::Start];
    let s = step_start(R3, 4, &mut st, &only, q, slots, max_begin, outer, false);
    assert_eq!(s.class, 4);
    assert_eq!(s.drawn, (slots * 4 * 4 / 64).min(q * 4 / 8));
    assert_eq!(s.extra, [0, 8 * s.drawn]);
    let mut st = DrawState::default();
    let both = [BlockType::Start, BlockType::Short];
    let s = step_start(R3, 4, &mut st, &both, q, slots, max_begin, outer, false);
    assert_eq!(s.class, 12);
    assert_eq!(s.extra[0], 8 * s.drawn * 4 / 12);
    assert_eq!(s.extra[0] + s.extra[1], 8 * s.drawn);
    // A frame with a START granule never repays.
    let mut st = DrawState { debt: 50 };
    let s = step_start(R3, 4, &mut st, &only, q, slots, max_begin, outer, false);
    assert_eq!(s.saved, 0);
}

/// (a) in the encoder: 0 = the rule's bytes (= the default field); 4 and 8 change the bytes,
/// draw in more frames (the START-only ones), keep the block decision, decode, are deterministic.
#[test]
fn s52_start_weight_encoder() {
    let fs = 44_100;
    let pcm = clicks(fs as usize * 4, fs, 0x5201);
    assert_eq!(Overrides::default().short_draw_start, 0);
    let (def, e0) = run(r3(|_| {}), &pcm, None);
    assert_eq!(run(r3(|o| o.short_draw_start = 0), &pcm, None).0, def);
    let n0 = e0.frame_log.iter().filter(|r| r.short).count();
    let mut e0 = e0;
    let d0 = e0
        .coder_mut()
        .sdr_log
        .iter()
        .filter(|s| s.drawn > 0)
        .count();
    for w in [4u8, 8] {
        let (a, mut e) = run(r3(|o| o.short_draw_start = w), &pcm, None);
        assert_ne!(a, def, "w {w}");
        assert_eq!(
            e.frame_log.iter().filter(|r| r.short).count(),
            n0,
            "block decision"
        );
        let log = core::mem::take(&mut e.coder_mut().sdr_log);
        let draws = log.iter().filter(|s| s.drawn > 0).count();
        assert!(
            draws > d0,
            "w {w}: drawing frames {draws} vs {d0} (START-only frames draw)"
        );
        assert_eq!(
            a,
            run(r3(|o| o.short_draw_start = w), &pcm, None).0,
            "deterministic"
        );
        let _ = decode(&a);
    }
}

/// (b) `attack_run_onset` ("`attack_run_cap = 1`"): never more SHORT frames, still some,
/// decodes, deterministic, changes the bytes on onsets at every slot; off as before.
#[test]
fn s52_run_cap_one() {
    let fs = 44_100;
    let pcm = clicks(fs as usize * 4, fs, 0x5202);
    let shorts = |c: EncoderConfig| {
        let (mp3, e) = run(c, &pcm, None);
        let n = e.frame_log.iter().filter(|r| r.short).count();
        (mp3, n)
    };
    let (def, n0) = shorts(r3(|_| {}));
    assert_eq!(shorts(r3(|o| o.attack_run_onset = false)).0, def);
    assert!(!Overrides::default().attack_run_onset);
    let (a, n1) = shorts(r3(|o| o.attack_run_onset = true));
    assert!(n1 > 0 && n1 <= n0, "SHORT frames {n1} vs {n0}");
    assert_ne!(a, def);
    assert_eq!(
        a,
        shorts(r3(|o| o.attack_run_onset = true)).0,
        "deterministic"
    );
    let _ = decode(&a);
    // (a) + (b) together.
    let (ab, _) = shorts(r3(|o| {
        o.attack_run_onset = true;
        o.short_draw_start = 8;
    }));
    assert_ne!(ab, a);
    let _ = decode(&ab);
}

/// Ranges: START weight 0..=8 only (a no-op without a `Rule` draw); (b) is its own switch.
#[test]
fn s52_ranges() {
    for w in [9u8, 16, 255] {
        assert!(
            Encoder::new(r3(|o| o.short_draw_start = w)).is_err(),
            "w {w}"
        );
    }
    // Without a `Rule` draw the weight does nothing (mono 128 keeps its bytes).
    let pcm = clicks(44_100, 44_100, 0x5203);
    let plain = run(cfg(44_100, 2, 128, |_| {}), &pcm, None).0;
    let no_rule = cfg(44_100, 2, 128, |o: &mut Overrides| o.short_draw_start = 4);
    assert_eq!(run(no_rule, &pcm, None).0, plain);
    for w in 0u8..=8 {
        assert!(
            Encoder::new(r3(|o| o.short_draw_start = w)).is_ok(),
            "w {w}"
        );
    }
    // (b) is its own switch; `attack_run_cap` keeps its range (off / 2).
    assert!(Encoder::new(r3(|o| o.attack_run_cap = Some(1))).is_err());
    assert!(Encoder::new(r3(|o| o.attack_run_onset = true)).is_ok());
}
