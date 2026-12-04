//! E-08b crate-internal tests (design 14 §3): the boundary-zone rules, the hysteresis table
//! of 14 §7.1 ③ on synthetic hulls, and the corpus report of the task. The byte identity
//! with main, the round trip and 14 §7.1 ④ are in `tests/e08b_band.rs`.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::float_cmp,
    clippy::too_many_lines
)]

extern crate std;

use alloc::vec::Vec;
use std::println;

use crate::bandwidth::{
    b_max_long, table_cutoff, zone_rules, BandHysteresis, BandState, Cutoff, ZeroRule, H_BW,
    OFF_SCALE, ON_SCALE,
};
use crate::hull::{lower_hull, zero_rule_points, Point};

/// `λ` of the synthetic hulls.
const LAMBDA: f32 = 0.01;
/// Bits of the synthetic "on" point.
const R_ON: u32 = 10;

/// One long granule of a synthetic band (14 §7.1 ③): band-zero point `(0, d0)` and one
/// coded point with Lagrangian cost `j_on` at [`LAMBDA`]. Applies the state's rule, builds
/// the hull, takes the point of least `D + λR` (first on a tie, i.e. the cheaper) and
/// records the result in the state. Returns whether the band is coded.
fn granule(st: &mut BandState, mode: BandHysteresis, d0: f32, j_on: f32) -> bool {
    let mut pts = [
        Point {
            r: 0,
            d: d0,
            e: i32::MAX,
        },
        Point {
            r: R_ON,
            d: j_on - LAMBDA * R_ON as f32,
            e: 0,
        },
    ];
    let (h, n) = lower_hull(zero_rule_points(&mut pts, st.rule(0, mode, 0.0, 0.0, 0)));
    let best = h[..n]
        .iter()
        .min_by(|a, b| {
            (a.d + LAMBDA * a.r as f32)
                .total_cmp(&(b.d + LAMBDA * b.r as f32))
                .then(a.r.cmp(&b.r))
        })
        .unwrap();
    let on = best.e != i32::MAX;
    st.update(0, on);
    on
}

/// 14 §7.1 ③: on/off sequence of one band under [`BandHysteresis::Default`] against the
/// §3.2 rule — `ε_off` keeps a band on until `J_on > D_0/0.98`, `ε_on` keeps it off until
/// `J_on < 0.95·D_0` (both checked just above and below the threshold), the hold of
/// `H_bw = 4` (the changing granule + 3) forces the state, and a held-on band with
/// `D_0 ≤ 1` is not forced. The same sequence with [`BandHysteresis::Off`] follows pure
/// cost (`J_on < D_0`).
#[test]
fn hysteresis_table() {
    assert_eq!(H_BW, 4);
    assert_eq!(ON_SCALE, 0.95);
    assert_eq!(OFF_SCALE, 1.0 / 0.98);
    let up = 1.0 + 1e-4;
    let dn = 1.0 - 1e-4;
    // (D_0, J_on, coded with Default, age after, coded with Off)
    let rows: [(f32, f32, bool, u8, bool); 16] = [
        // start: on, no hold
        (2.0, 2.0 * 1.01, true, 255, false), // pure cost would turn it off
        (2.0, 2.0 * OFF_SCALE * dn, true, 255, false),
        (2.0, 2.0 * OFF_SCALE * up, false, 1, false), // ε_off crossed → off
        (2.0, 0.2, false, 2, true),                   // held off (age 1)
        (2.0, 0.2, false, 3, true),                   // held off (age 2)
        (2.0, 0.2, false, 4, true),                   // held off (age 3)
        (2.0, 2.0 * 0.96, false, 5, true),            // free: 0.96 > 0.95 stays off
        (2.0, 2.0 * ON_SCALE * up, false, 6, true),
        (2.0, 2.0 * ON_SCALE * dn, true, 1, true), // ε_on crossed → on
        (2.0, 100.0, true, 2, false),              // held on, D_0 > 1: forced
        (2.0, 100.0, true, 3, false),
        (2.0, 100.0, true, 4, false),
        (2.0, 100.0, false, 1, false), // free again: off
        (0.5, 0.15, false, 2, true),   // held off
        (0.5, 0.15, false, 3, true),
        (0.5, 0.15, false, 4, true),
    ];
    let mut st = BandState::START;
    for (k, &(d0, j, want, age, _)) in rows.iter().enumerate() {
        assert_eq!(
            granule(&mut st, BandHysteresis::Default, d0, j),
            want,
            "row {k}"
        );
        assert_eq!(st.age[0], age, "row {k}");
    }
    // Held on with D_0 ≤ 1: no forcing — the band goes off by cost.
    let mut st = BandState::START;
    assert!(!granule(&mut st, BandHysteresis::Default, 2.0, 3.0));
    assert!(!granule(&mut st, BandHysteresis::Default, 2.0, 1.0)); // held off
    for _ in 0..2 {
        granule(&mut st, BandHysteresis::Default, 2.0, 1.0);
    }
    assert!(granule(&mut st, BandHysteresis::Default, 2.0, 1.0)); // free → on, age 1
    assert_eq!(st.age[0], 1);
    assert!(!granule(&mut st, BandHysteresis::Default, 0.5, 100.0)); // held, D_0 ≤ 1
    assert_eq!(st.age[0], 1);
    // Off: pure cost every granule, the state is only recorded.
    let mut st = BandState::START;
    for (k, &(d0, j, _, _, want)) in rows.iter().enumerate() {
        assert_eq!(
            granule(&mut st, BandHysteresis::Off, d0, j),
            want,
            "off row {k}"
        );
    }
}

/// The band-zero point rules on their own: scaling by the two literals, removal, the
/// zero point alone, the forced zero with `D = 0`, and a held-on band with no coded point
/// keeping its zero point.
#[test]
fn zero_rule_points_cases() {
    let base = [
        Point {
            r: 0,
            d: 4.0,
            e: i32::MAX,
        },
        Point { r: 7, d: 1.0, e: 3 },
        Point {
            r: 20,
            d: 0.1,
            e: 1,
        },
    ];
    let run = |rule, n: usize| {
        let mut p = base;
        zero_rule_points(&mut p[..n], rule).to_vec()
    };
    assert_eq!(run(ZeroRule::Keep, 3), base.to_vec());
    let on = run(
        ZeroRule::Hyst {
            on: true,
            hold: false,
        },
        3,
    );
    assert_eq!(on[0].d, 4.0 * OFF_SCALE);
    let off = run(
        ZeroRule::Hyst {
            on: false,
            hold: false,
        },
        3,
    );
    assert_eq!(off[0].d, 4.0 * ON_SCALE);
    assert_eq!(
        run(
            ZeroRule::Hyst {
                on: true,
                hold: true
            },
            3
        ),
        base[1..].to_vec()
    );
    assert_eq!(
        run(
            ZeroRule::Hyst {
                on: true,
                hold: true
            },
            1
        ),
        base[..1].to_vec()
    );
    assert_eq!(
        run(
            ZeroRule::Hyst {
                on: false,
                hold: true
            },
            3
        ),
        base[..1].to_vec()
    );
    let f = run(ZeroRule::Forced, 3);
    assert_eq!(f.len(), 1);
    assert_eq!((f[0].r, f[0].d, f[0].e), (0, 0.0, i32::MAX));
}

/// `b_max` of the 44.1 kHz stereo table rows (14 §2.2) and the zone rules: L/R zone
/// `[b_max−2, b_max]`, S with `s_band_offset = 1` `[b_max−3, b_max−1]` + `b_max` forced,
/// `Off` → `Keep` in the zone.
#[test]
fn zone_of_the_table() {
    for (kbps, want) in [
        (32u16, 16usize),
        (48, 17),
        (64, 18),
        (96, 19),
        (128, 20),
        (160, 21),
    ] {
        let cut = table_cutoff(44_100, 2, kbps).unwrap();
        assert_eq!(b_max_long(0, cut), want, "{kbps}");
    }
    assert_eq!(b_max_long(0, Cutoff::NONE), 21);
    let st = BandState {
        on: [true, false, true],
        age: [9, 2, 255],
        ..BandState::START
    };
    let (r, z) = zone_rules(
        18,
        st,
        BandHysteresis::Default,
        false,
        [0.0; 3],
        [0.0; 3],
        0,
    );
    assert_eq!(z, [16, 17, 18]);
    assert_eq!(
        r[16],
        ZeroRule::Hyst {
            on: true,
            hold: false
        }
    );
    assert_eq!(
        r[17],
        ZeroRule::Hyst {
            on: false,
            hold: true
        }
    );
    assert_eq!(
        r[18],
        ZeroRule::Hyst {
            on: true,
            hold: false
        }
    );
    assert!(r
        .iter()
        .enumerate()
        .all(|(b, &x)| (16..=18).contains(&b) || x == ZeroRule::Keep));
    let (r, z) = zone_rules(18, st, BandHysteresis::Default, true, [0.0; 3], [0.0; 3], 0);
    assert_eq!(z, [15, 16, 17]);
    assert_eq!(r[18], ZeroRule::Forced);
    assert_eq!(
        r[15],
        ZeroRule::Hyst {
            on: true,
            hold: false
        }
    );
    let (r, _) = zone_rules(18, st, BandHysteresis::Off, true, [0.0; 3], [0.0; 3], 0);
    assert!(r.iter().enumerate().all(|(b, &x)| x
        == if b == 18 {
            ZeroRule::Forced
        } else {
            ZeroRule::Keep
        }));
    let (r, _) = zone_rules(18, st, BandHysteresis::Off, false, [0.0; 3], [0.0; 3], 0);
    assert!(r.iter().all(|&x| x == ZeroRule::Keep));
}

// ---------------------------------------------------------------------------------------
// corpus report (T-04c 24 items under `refs/`, not committed)

use crate::e04b_tests::corpus;
use crate::hull::QuantSearch;
use crate::stream::{Encoder, EncoderConfig};
use crate::MsStereo;
use sori_mp3_core::{FrameIter, InfoTag, SideInfo};

/// One encode's numbers: seconds, zone changes (all slots), zone
/// `N/M` values, used and budget bits, S `part2_3` bits of M/S frames, M/S frames, frames.
#[derive(Default, Clone)]
struct Row {
    secs: f64,
    changes: u64,
    quiet: u64,
    nmr: Vec<f64>,
    used: u64,
    budget: u64,
    s_bits: u64,
    ms: u64,
    frames: u64,
}

fn run(fs: u32, nch: usize, x: &[f32], kbps: u16, edit: impl Fn(&mut EncoderConfig)) -> Row {
    let mut c = EncoderConfig::cbr(fs, nch as u8, kbps).with_output_rate(crate::RateSelect::Input);
    c.overrides.quant_search = QuantSearch::Hull;
    edit(&mut c);
    let mut enc = Encoder::new(c).unwrap();
    let mut mp3 = Vec::new();
    enc.push(x).unwrap();
    enc.flush().unwrap();
    enc.drain_into(&mut mp3);
    let co = enc.coder_mut();
    let mut r = Row {
        secs: x.len() as f64 / nch as f64 / f64::from(fs),
        changes: co.band_changes.iter().map(|c| c.0).sum(),
        quiet: co.band_changes.iter().map(|c| c.2).sum(),
        nmr: core::mem::take(&mut co.band_nmr),
        ..Row::default()
    };
    for s in &co.hull_log {
        r.used += u64::from(s.used);
        r.budget += u64::from(s.budget);
    }
    for f in FrameIter::new(&mp3) {
        if InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
            continue;
        }
        r.frames += 1;
        if f.header.mode_extension & 2 != 0 {
            r.ms += 1;
            let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
            for gr in 0..usize::from(si.granules()) {
                r.s_bits += u64::from(si.gr[gr][1].part2_3_length);
            }
        }
    }
    r
}

/// Zone `N_b/M_b` summary: `10·log10` of the mean (totalNMR), the mean of the per-band dB
/// values (floored at −100 dB) and the share of bands with `N > M`.
fn nmr_db(v: &[f64]) -> (f64, f64, f64) {
    if v.is_empty() {
        return (f64::NAN, f64::NAN, f64::NAN);
    }
    let n = v.len() as f64;
    let total = 10.0 * (v.iter().sum::<f64>() / n).log10();
    let mean_db = v.iter().map(|&x| 10.0 * x.max(1e-10).log10()).sum::<f64>() / n;
    let over = 100.0 * v.iter().filter(|&&x| x > 1.0).count() as f64 / n;
    (total, mean_db, over)
}

/// Task E-08b `## 결과` measurement: T-04c 24 items × CBR 64/96/128 on `Hull` — `Off` vs
/// `Default`: zone changes per second per channel·band (14 §7.3 ③, target ≤ 2), bit use,
/// zone `totalNMR` (dB of the mean `N_b/M_b` over zone bands with energy); then
/// `s_band_offset` 0 vs 1 on `MsHull + Hull` 96/128: S bits of M/S frames (kbit/s), M/S
/// frame share. ΔIID needs `conformance::stereo` (run outside the crate, `## 결과`).
/// `cargo test --release -p sori-mp3-enc --lib e08b_report -- --ignored --nocapture`
#[test]
#[ignore = "needs the T-04c corpus under refs/"]
fn e08b_report() {
    let items = corpus();
    assert!(!items.is_empty(), "no corpus under refs/");
    println!("items {}", items.len());
    println!(
        "kbps mode     chg/s (E≤M %)  chg/s(max item)  bits%   zone totalNMR dB / mean dB / N>M %"
    );
    for kbps in [64u16, 96, 128] {
        for mode in [BandHysteresis::Off, BandHysteresis::Default] {
            let mut tot = Row::default();
            let mut worst = (0.0f64, "");
            for (name, fs, nch, x) in &items {
                let r = run(*fs, *nch, x, kbps, |c| c.overrides.band_hysteresis = mode);
                let per = r.changes as f64 / (*nch as f64 * 3.0) / r.secs;
                if per > worst.0 {
                    worst = (per, name.as_str());
                }
                tot.secs += r.secs * *nch as f64 * 3.0;
                tot.changes += r.changes;
                tot.quiet += r.quiet;
                tot.used += r.used;
                tot.budget += r.budget;
                tot.nmr.extend(r.nmr);
            }
            let z = nmr_db(&tot.nmr);
            println!(
                "{kbps:4} {:8} {:6.2} ({:4.1})  {:6.2} {:26} {:6.2}  {:7.2} / {:6.2} / {:5.1}",
                std::format!("{mode:?}"),
                tot.changes as f64 / tot.secs,
                100.0 * tot.quiet as f64 / tot.changes.max(1) as f64,
                worst.0,
                worst.1,
                100.0 * tot.used as f64 / tot.budget as f64,
                z.0,
                z.1,
                z.2
            );
        }
    }
    println!("kbps off  S kbit/s  M/S %  bits%");
    for kbps in [96u16, 128] {
        for off in [0u8, 1] {
            let mut tot = Row::default();
            for (_, fs, nch, x) in &items {
                if *nch != 2 {
                    continue;
                }
                let r = run(*fs, *nch, x, kbps, |c| {
                    c.overrides.ms_stereo = MsStereo::MsHull;
                    c.overrides.s_band_offset = off;
                });
                tot.secs += r.secs;
                tot.s_bits += r.s_bits;
                tot.ms += r.ms;
                tot.frames += r.frames;
                tot.used += r.used;
                tot.budget += r.budget;
            }
            println!(
                "{kbps:4} {off:3}  {:7.2}  {:5.1}  {:6.2}",
                tot.s_bits as f64 / tot.secs / 1000.0,
                100.0 * tot.ms as f64 / tot.frames as f64,
                100.0 * tot.used as f64 / tot.budget as f64
            );
        }
    }
}
