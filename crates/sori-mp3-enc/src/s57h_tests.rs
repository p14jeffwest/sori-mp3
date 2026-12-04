//! S-57 (STATUS-patent request ③, design 09 §7 ②): the hull path's gap correction does
//! not solve scalefactors again.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::hull::{self, HullGg1, HullShift, HullWiden, Unit, K_NORMAL};
use crate::rate::{self, Analysed, MAX_BANDS};

/// Patent window request ③ (09 §7 ②, `STATUS-patent`): the hull path's gap correction
/// (09 §6.6) takes further edges of the hulls built before the sweep — it never solves a
/// scalefactor again. Over budgets that make it run (no fallback), every unit keeps the
/// `global_gain` it was built with, and every coded band's step is one of that band's
/// window candidates around the closed-form `sf` (09 §6.1) — the same as without a gap.
#[test]
fn s57_hull_gap_keeps_sf() {
    let mut rng = Rng(0x5703);
    let units: Vec<Unit> = (0..2)
        .map(|_| {
            let x: [f32; 576] = core::array::from_fn(|i| {
                let tilt = 1.0 / (1.0 + i as f32 / 40.0);
                tilt * rng.gauss() * if i % 7 == 0 { 3.0 } else { 1.0 }
            });
            let an = Analysed::new(&x, 0);
            let mask: [f32; MAX_BANDS] = core::array::from_fn(|k| 0.003 * an.energy[k]);
            let init = rate::init(&an, &mask, 0);
            let sfc = rate::represent(&init.sf, init.scale);
            Unit::new(an, &mask, init, sfc, 1500, HullGg1::Linear, true)
        })
        .collect();
    let half = K_NORMAL / 2;
    let mut ran = 0;
    for budget in (600..4000).step_by(37) {
        let out = hull::code_frame(
            &units,
            1,
            budget,
            None,
            None,
            HullShift::Centered,
            HullWiden::Legacy,
        );
        let st = &out.stats;
        if st.fallback || st.capped || st.widened || st.rerun {
            continue;
        }
        if st.gap > 0 {
            ran += 1;
        }
        for (u, c) in units.iter().zip(&out.coded) {
            let g = if u.init.scale { 4 } else { 2 };
            let gg = (u.gg1 + g * half).clamp(0, 255);
            assert_eq!(i32::from(c.gg), gg, "budget {budget}: gg moved");
            let lay = &u.an.lay;
            let shift = (gg - u.gg1) / g;
            for b in 0..lay.sf_bands() {
                if c.ix[lay.band(b)].iter().all(|&v| v == 0) {
                    continue;
                }
                let e = c.sfc.exponent(gg, b);
                let s = (gg - 210 - lay.sbg_offset(b) - e) / g;
                assert_eq!((gg - 210 - lay.sbg_offset(b) - e) % g, 0);
                let (lo, hi) = hull::sf_window(
                    i32::from(u.init.sf[b]),
                    i32::from(lay.sfmax(b)),
                    K_NORMAL,
                    shift,
                );
                assert!(
                    (lo..=hi).contains(&s),
                    "budget {budget} band {b}: {s} ∉ {lo}..={hi}"
                );
            }
        }
    }
    assert!(ran >= 3, "gap correction ran {ran} times");
}
