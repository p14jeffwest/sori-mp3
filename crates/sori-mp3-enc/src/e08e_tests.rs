//! E-08e crate-internal tests (design 14 §3.2.2): `BandHysteresis::AudibleRelease` — the
//! release table and its age (enc test plan (2)), the widening to the coarsest finer coded
//! scalefactor and exception E1 on synthetic units ((1)), the budget and frame clean-up on
//! encodes ((4)), and the enc measurement report of the task. Byte identity of the older
//! values, refusals, determinism and the round trip are in `tests/e08e_band.rs` ((3), (4));
//! the E1 and release columns of `e08c_report` are (5).

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::single_match_else,
    clippy::float_cmp,
    clippy::too_many_lines,
    clippy::many_single_char_names
)]

extern crate std;

use alloc::vec::Vec;
use core::cell::RefCell;
use std::println;

use crate::bandwidth::{h_aud, release_theta, BandHysteresis, BandState, ZeroRule, ON_SCALE};
use crate::e04_tests::Rng;
use crate::hull::{self, lower_hull, zero_rule_points, HullGg1, Point, Unit, ZERO_E};
use crate::quant::{quant, step34};
use crate::rate::{self, Analysed, MAX_BANDS};

/// One zone band of a long granule ruled [`ZeroRule::Release`], logged by the encoder
/// after the state update (tests).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Released {
    /// Final result: the band is coded.
    pub on: bool,
    /// The state changed (granule 1 of a frame is ruled from the state before the frame,
    /// so a band released in both granules changes in granule 0 only).
    pub changed: bool,
    /// `max(D_0,g−1, D_0,g) > 1`.
    pub audible: bool,
    /// The slot's age of the band after the update.
    pub age: u8,
}

std::thread_local! {
    /// Final held-on zone bands of `AudibleRelease` with no coded step up to `SFMAX_b`
    /// (exception E1, 14 §3.2.2).
    pub(crate) static E1: RefCell<u64> = const { RefCell::new(0) };
    /// Final `HeldWiden` bands whose window coded nothing: `[widened, window top already
    /// SFMAX_b (E1), finer steps tried but all zero (E1)]`.
    pub(crate) static WIDEN: RefCell<[u64; 3]> = const { RefCell::new([0; 3]) };
    /// Every released zone band (14 §3.2.2 strong entry).
    pub(crate) static RELEASES: RefCell<Vec<Released>> = const { RefCell::new(Vec::new()) };
    /// `N/M` of long sfb 18 of every long granule/channel (T-42 §3.28 column).
    pub(crate) static NMR18: RefCell<Vec<f64>> = const { RefCell::new(Vec::new()) };
}

const R6: BandHysteresis = BandHysteresis::AudibleRelease { release_db: 6 };
const R10: BandHysteresis = BandHysteresis::AudibleRelease { release_db: 10 };

/// `λ` of the synthetic hulls.
const LAMBDA: f32 = 0.01;
/// Bits of the synthetic "on" point.
const R_ON: u32 = 10;

/// One synthetic band (as `e08c_tests::choose`): band-zero point `(0, d0)` and one coded
/// point of Lagrangian cost `j_on` under the rule of `front`; the cheaper `D + λR`.
fn choose(front: BandState, mode: BandHysteresis, peak: f32, h: u8, d0: f32, j_on: f32) -> bool {
    let mut pts = [
        Point {
            r: 0,
            d: d0,
            e: ZERO_E,
        },
        Point {
            r: R_ON,
            d: j_on - LAMBDA * R_ON as f32,
            e: 0,
        },
    ];
    let (hl, n) = lower_hull(zero_rule_points(&mut pts, front.rule(0, mode, peak, d0, h)));
    let best = hl[..n]
        .iter()
        .min_by(|a, b| {
            (a.d + LAMBDA * a.r as f32)
                .total_cmp(&(b.d + LAMBDA * b.r as f32))
                .then(a.r.cmp(&b.r))
        })
        .unwrap();
    best.e != ZERO_E
}

/// 14 §3.2.2 enc test plan (2): `θ_rel` literals; inside `H_aud` on an audible granule a
/// held-on band is `HeldWiden` and a held-off band is released exactly when
/// `D_0,g > θ_rel` (otherwise held off); outside the hold or on an inaudible granule the
/// §3.2 scaling as `Audible`. A released band is scaled by `1 − ε_on` and, when it turns
/// on, the flip is audible and the age is 1; then the next `H_aud` audible granules hold it
/// on.
#[test]
fn release_rule_table() {
    assert_eq!(release_theta(6), 10f64.powf(0.6) as f32);
    assert_eq!(release_theta(10), 10.0);
    let h = h_aud(44_100);
    for (mode, r) in [(R6, 6u8), (R10, 10)] {
        let th = release_theta(r);
        let up = f32::from_bits(th.to_bits() + 1);
        for on in [false, true] {
            for age in [1u8, h - 1, h, 255] {
                let mut s = BandState::START;
                s.on[0] = on;
                s.age[0] = age;
                for (peak, d0) in [
                    (0.5f32, 0.5f32),
                    (1.0, 1.0),
                    (2.0, 0.5),
                    (th, th),
                    (up, up),
                    (40.0, 40.0),
                    (40.0, 1.5),
                ] {
                    let held = age < h && peak > 1.0;
                    let want = match (held, on) {
                        (false, _) => ZeroRule::Hyst { on, hold: false },
                        (true, true) => ZeroRule::HeldWiden,
                        (true, false) if d0 > th => ZeroRule::Release,
                        (true, false) => ZeroRule::Held { on: false },
                    };
                    let got = s.rule(0, mode, peak, d0, h);
                    assert_eq!(got, want, "r {r} on {on} age {age} peak {peak} d0 {d0}");
                    // `Audible` is the same except that it never releases or widens.
                    let a = s.rule(0, BandHysteresis::Audible, peak, d0, h);
                    let a_want = match want {
                        ZeroRule::HeldWiden => ZeroRule::Held { on: true },
                        ZeroRule::Release => ZeroRule::Held { on: false },
                        w => w,
                    };
                    assert_eq!(a, a_want);
                }
            }
        }
        // Release = the unheld off band: band-zero point scaled by 1 − ε_on.
        let mut p = [
            Point {
                r: 0,
                d: 20.0,
                e: ZERO_E,
            },
            Point { r: 5, d: 1.0, e: 3 },
        ];
        let q = zero_rule_points(&mut p, ZeroRule::Release);
        assert_eq!(q.len(), 2);
        assert_eq!(q[0].d, 20.0 * ON_SCALE);
        // A released band that the cost turns on: audible flip, age 1, then held on.
        let mut st = BandState::START;
        st.on[0] = false;
        st.age[0] = 1;
        st.d0_prev[0] = 0.5;
        let d0 = th * 2.0;
        assert_eq!(st.rule(0, mode, d0, d0, h), ZeroRule::Release);
        assert!(choose(st, mode, d0, h, d0, 0.5 * d0));
        let (changed, audible) = st.update_with(0, true, mode, d0, 0.0);
        assert!(changed && audible);
        assert_eq!(st.age[0], 1);
        for g in 0..h - 1 {
            let peak = st.d0_prev[0].max(2.0);
            assert_eq!(st.rule(0, mode, peak, 2.0, h), ZeroRule::HeldWiden, "{g}");
            // Held on even where the cost alone would turn it off.
            assert!(choose(st, mode, peak, h, 2.0, 100.0), "{g}");
            st.update_with(0, true, mode, 2.0, 0.0);
        }
        assert_eq!(st.age[0], h);
        // A held-off band below θ_rel stays off whatever the cost.
        let mut st = BandState::START;
        st.on[0] = false;
        st.age[0] = 2;
        assert!(!choose(st, mode, th, h, th, 1e-6));
        // Audible holds it off even above θ_rel.
        assert!(!choose(st, BandHysteresis::Audible, 40.0, h, 40.0, 1e-6));
        assert!(choose(st, mode, 40.0, h, 40.0, 1e-6));
    }
}

/// A long hull unit (44.1 kHz) of a noise spectrum where band `b` is a constant `amp` and
/// starts at scalefactor 0 (window `[0, 3]`), under `zero`.
fn widen_unit(b: usize, amp: f32, zero: ZeroRule) -> Unit {
    let row = 0;
    let mut r = Rng(17);
    let probe = Analysed::new(&[0.0; 576], row);
    let lines = probe.lay.band(b);
    let x: [f32; 576] = core::array::from_fn(|i| {
        let n = 0.05 * r.gauss();
        if lines.contains(&i) {
            if i % 2 == 0 {
                amp
            } else {
                -amp
            }
        } else {
            n
        }
    });
    let an = Analysed::new(&x, row);
    let mask: [f32; MAX_BANDS] = core::array::from_fn(|k| 0.01 * an.energy[k]);
    let init = rate::init(&an, &mask, row);
    let sfc = rate::represent(&init.sf, init.scale);
    let mut u = Unit::new(an, &mask, init, sfc, 1500, HullGg1::Linear, true);
    u.init.sf[b] = 0;
    u.zero[b] = zero;
    u
}

/// The first scalefactor `s` in `from..=sfmax` at which band `b` of `u` (global gain `gg`)
/// quantises to a non-zero line with no overflow, by brute force.
fn first_coded(u: &Unit, b: usize, gg: i32, from: i32) -> Option<i32> {
    let lay = &u.an.lay;
    let g = if u.init.scale { 4 } else { 2 };
    (from..=i32::from(lay.sfmax(b))).find(|&s| {
        let st = step34(gg - 210 - lay.sbg_offset(b) - g * s);
        let q: Vec<Option<u32>> = lay.band(b).map(|i| quant(u.an.a[i], st)).collect();
        q.iter().all(Option::is_some) && q.iter().any(|v| v.unwrap() > 0)
    })
}

/// 14 §3.2.2 enc test plan (1): a held-on band whose window codes nothing gains exactly
/// one coded point — the coarsest `s ≥ hi + 1` with a non-zero line (brute force) — and
/// with none up to `SFMAX_b` keeps the band-zero point alone (E1). `Audible`'s
/// `Held { on: true }` on the same unit keeps only the band-zero point (the hole); bands
/// whose window already codes something are untouched by the widening.
#[test]
fn widen_to_coarsest_coded() {
    let mut widened = 0;
    let mut e1 = 0;
    let mut inside = 0;
    for b in [5usize, 12, 18] {
        let mut amp = 0.3f32;
        for _ in 0..80 {
            amp *= 0.84;
            let u = widen_unit(b, amp, ZeroRule::HeldWiden);
            let (pts, gg, hi) = hull::band_points(&u, b);
            let lay = &u.an.lay;
            let g = if u.init.scale { 4 } else { 2 };
            let window = first_coded(&u, b, gg, 0).filter(|&s| s <= hi);
            let held = widen_unit(b, amp, ZeroRule::Held { on: true });
            let (hp, hgg, hhi) = hull::band_points(&held, b);
            assert_eq!((hgg, hhi), (gg, hi));
            if window.is_some() {
                // The window codes: no widening, same points as `Held { on: true }`.
                assert_eq!(pts, hp, "b {b} amp {amp}");
                inside += 1;
                continue;
            }
            assert_eq!(hp.len(), 1, "Audible keeps the hole: b {b} amp {amp}");
            assert_eq!(hp[0].e, ZERO_E);
            match first_coded(&u, b, gg, hi + 1) {
                Some(s) => {
                    let e = gg - 210 - lay.sbg_offset(b) - g * s;
                    assert_eq!(pts.len(), 1, "b {b} amp {amp}: {pts:?}");
                    assert_eq!(pts[0].e, e, "b {b} amp {amp}: s {s} hi {hi}");
                    let mut ix = [0i32; 576];
                    let st = step34(e);
                    for i in lay.band(b) {
                        ix[i] = quant(u.an.a[i], st).unwrap() as i32;
                    }
                    assert_eq!(
                        Some(pts[0].r),
                        crate::huffman::band_min_bits(&ix[lay.band(b)])
                    );
                    widened += 1;
                }
                None => {
                    assert_eq!(pts.len(), 1);
                    assert_eq!(pts[0].e, ZERO_E, "E1: b {b} amp {amp}");
                    e1 += 1;
                }
            }
        }
    }
    println!("inside {inside}, widened {widened}, E1 {e1}");
    assert!(
        inside > 0 && widened > 0 && e1 > 0,
        "{inside} {widened} {e1}"
    );
}

use crate::e08c_tests::{wobble, CLEANUPS};
use crate::hull::QuantSearch;
use crate::stream::{Encoder, EncoderConfig};
use crate::MsStereo;

/// 14 §3.2.2 enc test plan (4) on encodes: `AudibleRelease{6,10}` on `Hull + Search` /
/// `MsHull + Hull`, 44.1/48/32 kHz × 64/128 stereo: every frame within its budget and
/// every unit's `part2_3_length` ≤ 4095; the frame clean-up as `Audible` (ends (off, off),
/// bits recounted); every released band is on an audible granule, and one whose state
/// changes turns on with age 1. The signal releases somewhere, and the output differs from
/// `Audible` somewhere.
#[test]
fn encodes_within_budget() {
    let (mut released, mut rel_on, mut differs) = (0usize, 0usize, 0usize);
    for fs in [44_100u32, 48_000, 32_000] {
        for kbps in [64u16, 128] {
            for ms in [false, true] {
                let pcm = wobble(fs as usize * 2, 2, u64::from(fs) + u64::from(kbps));
                let mut bytes = Vec::new();
                for mode in [BandHysteresis::Audible, R6, R10] {
                    CLEANUPS.with(|v| v.borrow_mut().clear());
                    RELEASES.with(|v| v.borrow_mut().clear());
                    let mut c =
                        EncoderConfig::cbr(fs, 2, kbps).with_output_rate(crate::RateSelect::Input);
                    c.overrides.quant_search = QuantSearch::Hull;
                    c.overrides.hull_gg1 = HullGg1::Search;
                    c.overrides.band_hysteresis = mode;
                    if ms {
                        c.overrides.ms_stereo = MsStereo::MsHull;
                    }
                    let mut enc = Encoder::new(c).unwrap();
                    enc.push(&pcm).unwrap();
                    enc.flush().unwrap();
                    let mut out = Vec::new();
                    enc.drain_into(&mut out);
                    bytes.push(out);
                    let co = enc.coder_mut();
                    for s in &co.hull_log {
                        assert!(s.used <= s.budget, "{fs} {kbps} {ms} {mode:?}: budget");
                    }
                    for e in &CLEANUPS.with(|v| v.borrow().clone()) {
                        assert!(e.ok, "{e:?}");
                        assert_eq!(e.after, [false, false], "{e:?}");
                        assert_eq!(e.bits.1, e.part2 + e.recount, "{e:?}");
                    }
                    let rel = RELEASES.with(|v| v.borrow().clone());
                    if mode == BandHysteresis::Audible {
                        assert!(rel.is_empty());
                    }
                    for r in &rel {
                        // A release is ruled only on an audible granule.
                        assert!(r.audible, "{r:?}");
                        if r.changed {
                            // Off → on: an audible flip with age 1.
                            assert!(r.on, "{r:?}");
                            assert_eq!(r.age, 1, "{fs} {kbps} {ms} {mode:?}: {r:?}");
                        }
                    }
                    released += rel.len();
                    rel_on += rel.iter().filter(|r| r.changed).count();
                }
                differs += usize::from(bytes[1] != bytes[0]) + usize::from(bytes[2] != bytes[0]);
            }
        }
    }
    println!("released {released} (on {rel_on}), differ {differs}/24");
    assert!(rel_on > 0 && differs > 0);
}

// ---------------------------------------------------------------------------------------
// enc measurement report (task `## 결과`; corpus under `refs/`, not committed)

use crate::e04b_tests::corpus;

/// One encode's numbers.
#[derive(Default, Clone)]
struct Row {
    secs: f64,
    changes: u64,
    audible: u64,
    broken: u64,
    released: u64,
    rel_on: u64,
    e1: u64,
    widen: [u64; 3],
    held: [u64; 4],
    nmr18: Vec<f64>,
    used: u64,
    budget: u64,
    time: f64,
}

fn run(fs: u32, nch: usize, x: &[f32], kbps: u16, mode: BandHysteresis) -> Row {
    let mut c = EncoderConfig::cbr(fs, nch as u8, kbps).with_output_rate(crate::RateSelect::Input);
    c.overrides.quant_search = QuantSearch::Hull;
    c.overrides.hull_gg1 = HullGg1::Search;
    c.overrides.band_hysteresis = mode;
    crate::e08c_tests::HELD_ON.with(|v| *v.borrow_mut() = [0; 4]);
    E1.with(|v| *v.borrow_mut() = 0);
    WIDEN.with(|v| *v.borrow_mut() = [0; 3]);
    RELEASES.with(|v| v.borrow_mut().clear());
    NMR18.with(|v| v.borrow_mut().clear());
    let t = std::time::Instant::now();
    let mut enc = Encoder::new(c).unwrap();
    enc.push(x).unwrap();
    enc.flush().unwrap();
    let time = t.elapsed().as_secs_f64();
    let co = enc.coder_mut();
    let rel = RELEASES.with(|v| v.borrow().clone());
    let mut r = Row {
        secs: x.len() as f64 / nch as f64 / f64::from(fs),
        changes: co.band_changes.iter().map(|c| c.0).sum(),
        audible: co.band_audible.iter().map(|c| c.0).sum(),
        broken: co.band_audible.iter().map(|c| c.1).sum(),
        released: rel.len() as u64,
        rel_on: rel.iter().filter(|r| r.changed).count() as u64,
        e1: E1.with(|v| *v.borrow()),
        widen: WIDEN.with(|v| *v.borrow()),
        held: crate::e08c_tests::HELD_ON.with(|v| *v.borrow()),
        nmr18: NMR18.with(|v| v.borrow().clone()),
        time,
        ..Row::default()
    };
    for s in &co.hull_log {
        r.used += u64::from(s.used);
        r.budget += u64::from(s.budget);
    }
    r
}

/// `p`-th percentile (nearest rank) of `v` in dB.
fn pct_db(v: &[f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let k = ((p / 100.0 * s.len() as f64).ceil() as usize).clamp(1, s.len()) - 1;
    10.0 * s[k].max(1e-10).log10()
}

/// Task E-08e `## 결과` measurement: the corpus under `refs/` (or `SORI_CORPUS`) × CBR
/// 64/96/128 on `Hull + Search` (current defaults otherwise) — `Audible` vs
/// `AudibleRelease{6}`·`{10}`: audible flips per second per channel·band (pooled and the
/// worst item), flips inside `H_aud` that are not releases (broken), releases per second
/// (rule applied / turned on), E1 count, held-on bands left off (no coded / coded
/// candidate), sfb 18 NMR p90 (pooled and per item), bit use, time.
/// `cargo test --release -p sori-mp3-enc --features experiments --lib e08e_report -- --ignored --nocapture`
#[test]
#[ignore = "needs a corpus under refs/"]
fn e08e_report() {
    let items = corpus();
    assert!(!items.is_empty(), "no corpus under refs/");
    println!("items {}", items.len());
    println!(
        "kbps mode        all/s  aud/s  aud max (item)              broken rel/s  relon/s  E1   held(none/off,coded/off,n)  nmr18p90 bits%  time  widened/E1@SFMAX/E1 tried"
    );
    let mut per_item = Vec::new();
    for kbps in [64u16, 96, 128] {
        for mode in [BandHysteresis::Audible, R6, R10] {
            let mut tot = Row::default();
            let mut worst = (0.0f64, "");
            for (name, fs, nch, x) in &items {
                let r = run(*fs, *nch, x, kbps, mode);
                let unit_secs = r.secs * *nch as f64 * 3.0;
                let per = r.audible as f64 / unit_secs;
                if per > worst.0 {
                    worst = (per, name.as_str());
                }
                per_item.push((
                    kbps,
                    std::format!("{mode:?}"),
                    name.clone(),
                    per,
                    r.released as f64 / unit_secs,
                    r.e1,
                    pct_db(&r.nmr18, 90.0),
                ));
                tot.secs += unit_secs;
                tot.changes += r.changes;
                tot.audible += r.audible;
                tot.broken += r.broken;
                tot.released += r.released;
                tot.rel_on += r.rel_on;
                tot.e1 += r.e1;
                for k in 0..3 {
                    tot.widen[k] += r.widen[k];
                }
                for k in 0..4 {
                    tot.held[k] += r.held[k];
                }
                tot.used += r.used;
                tot.budget += r.budget;
                tot.time += r.time;
                tot.nmr18.extend(r.nmr18);
            }
            println!(
                "{kbps:4} {:11} {:6.2} {:6.2} {:6.2} {:22} {:6} {:6.3} {:7.3} {:5} {:6}/{:4}/{:7} {:8.2} {:6.2} {:6.1}  {}/{}/{}",
                std::format!("{mode:?}").replace("AudibleRelease { release_db: ", "Rel{").replace(" }", "}"),
                tot.changes as f64 / tot.secs,
                tot.audible as f64 / tot.secs,
                worst.0,
                worst.1,
                tot.broken,
                tot.released as f64 / tot.secs,
                tot.rel_on as f64 / tot.secs,
                tot.e1,
                tot.held[0],
                tot.held[2],
                tot.held.iter().sum::<u64>(),
                pct_db(&tot.nmr18, 90.0),
                100.0 * tot.used as f64 / tot.budget as f64,
                tot.time,
                tot.widen[0],
                tot.widen[1],
                tot.widen[2]
            );
        }
    }
    println!("per item: kbps mode item aud/s rel/s E1 nmr18p90");
    for (k, m, n, a, r, e, p) in per_item {
        println!("{k} {m} {n} {a:.2} {r:.3} {e} {p:.2}");
    }
}
