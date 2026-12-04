//! E-22 (design 10 §4.8.3 정식 판 시험): the 128 segment's default SHORT draw rule (S-45 r3)
//! — reservoir limits on random frames and on streams, decoding, and the per-frame debt
//! bound. Both builds (the rule runs without the `experiments` feature now).

#![allow(clippy::cast_possible_truncation)]

extern crate std;

use alloc::format;
use alloc::vec::Vec;

use sori_mp3_core::BlockType;

use crate::e04_tests::Rng;
use crate::e07a_tests::{check_invariants, decode, run, signal};
use crate::outer::fast_floor;
use crate::shortdraw::{step, DrawState};
use crate::{EncoderConfig, RateSelect, ShortDrawRule};

/// S-45 r3, the segment's rule.
const R3: ShortDrawRule = ShortDrawRule {
    rho: 4,
    cap: 4,
    stop: 0,
    repay: 1,
    keep: 0,
    target: true,
};

/// Random 2·10⁴ frame sequences of r3 and of random rules: `8·max(0, S + q − q_T) ≤ B_f ≤
/// 8·(q + S)`, a SHORT-class frame never below the outer budget, a repaying frame never
/// above it, the targeted extra within the draw, the debt ≤ gap + this frame's draw.
#[test]
fn e22_step_limits_random() {
    let mut rng = Rng(0xe22);
    let types = [
        BlockType::Normal,
        BlockType::Start,
        BlockType::Short,
        BlockType::Stop,
    ];
    let mut violations = 0u32;
    for n in 0..20_000 {
        let rule = if n % 2 == 0 {
            R3
        } else {
            ShortDrawRule {
                rho: (rng.next() % 9) as u8,
                cap: (rng.next() % 17) as u8,
                stop: (rng.next() % 9) as u8,
                repay: (rng.next() % 17) as u8,
                keep: (rng.next() % 9) as u8,
                target: rng.next() % 2 == 0,
            }
        };
        let max_begin = if rng.next() % 4 == 0 { 255 } else { 511 };
        let ngr = if max_begin == 255 { 1 } else { 2 };
        let mut st = DrawState {
            debt: (rng.next() % 600) as u32,
        };
        for _ in 0..8 {
            let q = (rng.next() % u64::from(max_begin + 1)) as u32;
            let slots = 40 + (rng.next() % 1400) as u32;
            let bt: Vec<BlockType> = (0..ngr).map(|_| types[(rng.next() % 4) as usize]).collect();
            let floor = fast_floor(q, slots, max_begin);
            let outer = 8 * (slots + q.saturating_sub(max_begin * 4 / 5));
            let last = rng.next() % 50 == 0;
            let s = step(rule, &mut st, &bt, q, slots, max_begin, outer, last);
            let ok = s.budget <= 8 * (q + slots)
                && s.budget >= 8 * floor
                && s.budget % 8 == 0
                && if s.class > 0 {
                    s.budget >= outer && s.saved == 0
                } else {
                    s.budget <= outer && s.drawn == 0
                }
                && s.extra[0] + s.extra[1] <= s.budget - outer.min(s.budget)
                && s.debt <= (max_begin * 4 / 5).saturating_sub(q) + s.drawn;
            violations += u32::from(!ok);
        }
    }
    assert_eq!(violations, 0);
}

/// Streams with the new default at 128 (44.1/48 kHz stereo, attack signal): the rule runs,
/// 13 §10.1 ② holds in every frame (`main_data_begin ≤ Q_max`, Σ `part2_3_length` ≤ `B_f` ≤
/// `8(q + S)`), the debt bound holds per frame, our decoder conceals nothing.
#[test]
fn e22_default_streams_keep_limits() {
    for fs in [44_100u32, 48_000] {
        let pcm = signal(fs as usize * 3, 2, fs, 0xe22 + u64::from(fs));
        let c = EncoderConfig::cbr(fs, 2, 128).with_output_rate(RateSelect::Input);
        let (bytes, mut enc) = run(c, &pcm, None);
        let tag = format!("{fs} Hz");
        assert_eq!(enc.violations, 0, "{tag}");
        check_invariants(&enc.frame_log, 511, &tag);
        let steps = core::mem::take(&mut enc.coder_mut().sdr_log);
        assert_eq!(steps.len(), enc.frame_log.len(), "{tag}: the rule runs");
        for (s, r) in steps.iter().zip(&enc.frame_log) {
            assert_eq!(s.budget, r.budget, "{tag}");
            assert!(s.budget >= 8 * fast_floor(r.q, r.slots, 511), "{tag}");
            assert!(s.debt <= 408u32.saturating_sub(r.q) + s.drawn, "{tag}");
        }
        assert!(steps.iter().any(|s| s.drawn > 0), "{tag}: no draw");
        assert!(steps.iter().any(|s| s.saved > 0), "{tag}: no repayment");
        let st = enc.stats().short_draw;
        assert_eq!(
            st.drawn_bytes,
            steps.iter().map(|s| u64::from(s.drawn)).sum::<u64>(),
            "{tag}"
        );
        let _ = decode(&bytes);
    }
}
