//! E-08d crate-internal tests: pass-band hole filling `hf_hole_fill` (design 14 §3.6, §7.5).
//!
//! Unit tests of the judgement, the fill step and `fill_and_fit` (hand examples of
//! `docs/design/tables/verify_hf_hole_fill.py`), stream tests (round trip, budget,
//! determinism, combinations) and the `#[ignore]` measurement report.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    clippy::needless_range_loop,
    clippy::float_cmp,
    clippy::many_single_char_names,
    clippy::manual_range_contains,
    clippy::manual_memcpy,
    clippy::type_complexity,
    clippy::items_after_statements
)]

extern crate std;

use alloc::vec::Vec;
use std::println;

use sori_mp3_core::tables::PRETAB;

use crate::analysis::Analysis;
use crate::holefill::{self, b_hf, e1_of, fill_and_fit, judge, HfHoleFill, Outcome, Slot};
use crate::hybrid::GranuleSubbands;
use crate::psy::fast::{FastEnergy, FastPsy};
use crate::psy::tables::for_rate;
use crate::psy::{Psy, PsyOut, LONG_SFB};
use crate::quant::{quant, step34};
use crate::rate::{self, Analysed, Layout, Scalefac, MAX_BANDS};

mod toy;

/// A toy granule of the design script (44.1 kHz sfb, scale 0, no `preflag`).
pub(super) struct Toy {
    pub gg: i32,
    pub budget: u32,
    pub r0: u32,
    pub r1: u32,
    pub x: &'static [f32],
    pub mask: &'static [f32],
    pub en: &'static [f32],
    pub qthr: &'static [f32],
    pub sf: [u8; 22],
    pub filled: &'static [usize],
    pub unfillable: &'static [usize],
    pub donors: &'static [usize],
    pub reverted: bool,
    pub sf_after: [u8; 22],
}

/// The script's toy part 3: 1 bit per zero line, `2·bitlen(|ix|) + 1` otherwise.
fn toy_part3(ix: &[i32; 576]) -> u32 {
    ix.iter()
        .map(|&v| {
            if v == 0 {
                1
            } else {
                2 * (32 - v.unsigned_abs().leading_zeros()) + 1
            }
        })
        .sum()
}

/// The script's `bits()`: part 2 (`choose_compress`) + the toy part 3.
fn toy_count(sl: &[Slot]) -> u32 {
    sl.iter().map(|s| s.sfc.part2 + toy_part3(&s.ix)).sum()
}

/// `(analysed, mask, ath = qthr/en, sfc, ix)` of a toy granule (row 0 = 44.1 kHz).
fn toy_parts(t: &Toy) -> (Analysed, [f32; MAX_BANDS], [f32; 22], Scalefac, [i32; 576]) {
    let x: [f32; 576] = core::array::from_fn(|i| t.x[i]);
    let an = Analysed::with_layout(&x, Layout::long(0));
    let mask = core::array::from_fn(|b| if b < 22 { t.mask[b] } else { 0.0 });
    let ath = core::array::from_fn(|b| {
        if t.en[b] > 0.0 {
            t.qthr[b] / t.en[b]
        } else {
            f32::INFINITY
        }
    });
    let sfc = rate::represent_plain(&t.sf, false);
    let mut ix = [0i32; 576];
    assert!(rate::quantize(&an, t.gg, &sfc, 0, &mut ix));
    (an, mask, ath, sfc, ix)
}

fn bits(list: &[usize]) -> u32 {
    list.iter().fold(0, |m, &b| m | 1 << b)
}

/// 14 §3.6 hand examples A, B, C (`verify_hf_hole_fill.py` checks 2–4): the same fills,
/// unfillable band, donor steps (final scalefactors) and bits before/after as the script;
/// C reverts to exactly the input.
#[test]
fn toy_examples_match_script() {
    for (name, t) in [("A", &toy::EX_A), ("B", &toy::EX_B), ("C", &toy::EX_C)] {
        let (an, mask, ath, sfc, ix) = toy_parts(t);
        for b in 14..17 {
            if t.filled.contains(&b) || t.unfillable.contains(&b) {
                assert!(
                    an.lay.band(b).all(|i| ix[i] == 0),
                    "{name}: band {b} is a hole"
                );
            }
        }
        let mut slots = [Slot {
            an: &an,
            mask: &mask,
            gg: t.gg,
            sfc,
            ix,
            holes: 0,
            donor: true,
        }];
        assert_eq!(b_hf(0, 44_100), 14);
        // b_max = 19 → candidates [14, 17); T = 0 dB.
        judge(&mut slots, &[ath; 2], false, 14, [17, 17], 1.0);
        assert_eq!(toy_count(&slots), t.r0, "{name}: R0");
        let o = fill_and_fit(&mut slots, t.budget, &mut toy_count);
        let s = &slots[0];
        assert_eq!(o.reverted, t.reverted, "{name}");
        assert_eq!(
            o.unfillable as usize,
            t.unfillable.len(),
            "{name}: unfillable"
        );
        if t.reverted {
            assert_eq!(o.fill_bands[0], 0);
            assert_eq!(s.ix, ix, "{name}: reverted = before");
            assert_eq!(s.sfc, sfc, "{name}: reverted = before");
            assert!(o.refused > 0, "{name}: donors refused (NMR > 1)");
        } else {
            assert_eq!(o.fill_bands[0], bits(t.filled), "{name}: filled");
            assert_eq!(o.donors as usize, t.donors.len(), "{name}: donor steps");
            assert_eq!(o.donor_bands[0], bits(t.donors), "{name}: donor bands");
            for &b in t.filled {
                let m = an.lay.band(b).map(|i| s.ix[i].abs()).max().unwrap();
                assert_eq!(m, 1, "{name}: band {b} max |ix|");
            }
        }
        assert_eq!(&s.sfc.sf[..22], &t.sf_after[..], "{name}: scalefactors");
        assert_eq!(
            toy_count(&slots),
            t.r1,
            "{name}: R after (part 2 change counted)"
        );
        assert!(o.counts <= 1 + holefill::DONOR_STEPS);
        println!("{name}: {o:?}");
    }
}

/// xorshift in [0, 1).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// `e1` by bisection is the kernel's definition: `quant(a, e1) ≥ 1`, `quant(a, e1 + 1) = 0`,
/// also at the boundary values `a = 0.5946·2^(3e/16)` and their f32 neighbours; and the
/// closed form `⌊(16/3)·log2(a/0.5946)⌋` away from the boundaries (script check 1).
#[test]
fn e1_is_the_kernel_boundary() {
    let ge1 = |a: f32, e: i32| quant(a, step34(e)).is_none_or(|q| q >= 1);
    let check = |a: f32| {
        let Some(e1) = e1_of(a) else {
            assert!(!ge1(a, rate::E_MIN));
            return;
        };
        assert!(ge1(a, e1), "{a}");
        if e1 < rate::E_MAX {
            assert!(!ge1(a, e1 + 1), "{a}");
        }
        let cf = (16.0 / 3.0 * (f64::from(a) / 0.5946).log2()).floor() as i32;
        let frac = (16.0 / 3.0 * (f64::from(a) / 0.5946).log2()).fract().abs();
        if frac > 1e-3 && frac < 1.0 - 1e-3 && cf <= rate::E_MAX && cf >= rate::E_MIN {
            assert_eq!(e1, cf, "{a}");
        }
    };
    let mut r = Rng(0x08d1);
    for _ in 0..100_000 {
        check(10f64.powf(-3.0 + 7.0 * r.next()) as f32);
    }
    for e in -40..45 {
        let a = (0.5946 * 2f64.powf(3.0 * f64::from(e) / 16.0)) as f32;
        for v in [
            a,
            f32::from_bits(a.to_bits() - 1),
            f32::from_bits(a.to_bits() + 1),
        ] {
            check(v);
        }
    }
}

/// One long granule with one loud low band and a quiet band 15 (a hole at the coarse
/// gain), scale `s`, `preflag` `p`.
fn single_hole(seed: u64, s: bool, p: bool, amp: f32) -> (Analysed, Scalefac, i32) {
    let mut r = Rng(seed);
    let lay = Layout::long(0);
    let mut x = [0.0f32; 576];
    for i in lay.band(3) {
        x[i] = (0.5 + r.next() as f32) * if r.next() < 0.5 { -1.0 } else { 1.0 };
    }
    for i in lay.band(15) {
        x[i] = amp * (0.3 + 0.7 * r.next() as f32) * if r.next() < 0.5 { -1.0 } else { 1.0 };
    }
    let an = Analysed::with_layout(&x, lay);
    let mut sf = [0u8; MAX_BANDS];
    if p {
        for b in 11..21 {
            sf[b] = PRETAB[b];
        }
    }
    let mut sfc = rate::represent_plain(&sf, s);
    if p {
        for b in 11..21 {
            sfc.sf[b] = 0;
        }
        sfc = rate::represent_plain(&sfc.sf, s);
        sfc.preflag = true;
    }
    // A gain coarse enough that band 15 is zero but band 3 is coded.
    let a15 = lay.band(15).map(|i| an.a[i]).fold(0.0f32, f32::max);
    let e1 = e1_of(a15).unwrap();
    let gg = (210 + e1 + 6 + if p { 2 * i32::from(PRETAB[15]) } else { 0 }).clamp(0, 255);
    (an, sfc, gg)
}

/// The filled band's largest |ix| is exactly 1 for g = 2 and 4, `preflag` 0 and 1, over
/// many magnitudes and gains (script check 1's |ix| part on the real kernel).
#[test]
fn filled_band_max_is_one() {
    let mask = [1e30f32; MAX_BANDS];
    let mut n = 0;
    for seed in 1..400u64 {
        for (s, p) in [(false, false), (true, false), (false, true), (true, true)] {
            let amp = 10f32.powf(-3.0 + 5.0 * (seed % 97) as f32 / 97.0);
            let (an, sfc, gg) = single_hole(seed, s, p, amp);
            let mut ix = [0i32; 576];
            if !rate::quantize(&an, gg, &sfc, 0, &mut ix) {
                continue;
            }
            if an.lay.band(15).any(|i| ix[i] != 0) {
                continue;
            }
            let mut slots = [Slot {
                an: &an,
                mask: &mask,
                gg,
                sfc,
                ix,
                holes: 1 << 15,
                donor: true,
            }];
            let o = fill_and_fit(&mut slots, u32::MAX - 1, &mut toy_count);
            if o.unfillable > 0 {
                continue;
            }
            assert_eq!(o.fill_bands[0], 1 << 15);
            let m = an.lay.band(15).map(|i| slots[0].ix[i].abs()).max().unwrap();
            assert_eq!(m, 1, "seed {seed} s {s} p {p}");
            assert_eq!(slots[0].sfc.preflag, p);
            assert_eq!(slots[0].sfc.scale, s);
            n += 1;
        }
    }
    assert!(n > 1000, "{n}");
}

/// `sf_need > SFMAX_b` → not filled (counted as unfillable), the slot unchanged.
#[test]
fn unfillable_over_sfmax() {
    let mask = [1e30f32; MAX_BANDS];
    // Band 15 (SFMAX 7, g = 2: at most 14 steps finer) far below the coarse gain's step.
    let (an, sfc, _) = single_hole(7, false, false, 1e-6);
    let gg = 200;
    let mut ix = [0i32; 576];
    assert!(rate::quantize(&an, gg, &sfc, 0, &mut ix));
    let mut slots = [Slot {
        an: &an,
        mask: &mask,
        gg,
        sfc,
        ix,
        holes: 1 << 15,
        donor: true,
    }];
    let o = fill_and_fit(&mut slots, u32::MAX - 1, &mut toy_count);
    assert_eq!(o.unfillable, 1);
    assert_eq!(o.filled, 0);
    assert_eq!(o.counts, 0);
    assert_eq!(slots[0].ix, ix);
    assert_eq!(slots[0].sfc, sfc);
}

/// Donor order `(NMR, c, b)`: two identical slots — the cleanest band of slot 0 first (tie
/// → the lower slot); a step whose NMR would exceed 1 is put back and that band never tried
/// again; at most 8 steps (≤ 9 counts); over budget at the end → the input back exactly.
#[test]
fn donor_order_and_refusal() {
    let t = &toy::EX_B;
    let (an, _, ath, sfc, ix) = toy_parts(t);
    let noise = |b: usize| rate::band_noise_in(&an.x, &ix, sfc.exponent(t.gg, b), &an.lay, b);
    let coded = |b: usize| an.lay.band(b).any(|i| ix[i] != 0);
    // (1) Masks with room (0.5·E): every step is kept.
    let mask: [f32; MAX_BANDS] = core::array::from_fn(|b| an.energy[b] * 0.5);
    let mk = |mask| Slot {
        an: &an,
        mask,
        gg: t.gg,
        sfc,
        ix,
        holes: 0,
        donor: true,
    };
    let mut slots = [mk(&mask), mk(&mask)];
    judge(&mut slots, &[ath, ath], false, 14, [17, 17], 1.0);
    let holes = slots[0].holes;
    assert_eq!(holes, slots[1].holes);
    let mut probe = slots.clone();
    let _ = fill_and_fit(&mut probe, u32::MAX - 1, &mut toy_count);
    let need = toy_count(&probe);
    let o = fill_and_fit(&mut slots, need - 1, &mut toy_count);
    assert!(!o.reverted && o.donors >= 1, "{o:?}");
    let first = (0..21)
        .filter(|&b| holes & (1 << b) == 0 && sfc.sf[b] > 0 && coded(b))
        .min_by(|&a, &b| (noise(a) / mask[a]).total_cmp(&(noise(b) / mask[b])))
        .unwrap();
    assert_eq!(o.trail[0], (0, first as u8, true), "{o:?}");
    // (2) Masks at NMR 0.9: the next step raises the noise by more than 11 % — every step is refused,
    // in NMR order, each band once, slot 0 before slot 1 on ties; 8 steps, then revert.
    let tight: [f32; MAX_BANDS] = core::array::from_fn(|b| noise(b) / 0.9);
    let mut slots = [mk(&tight), mk(&tight)];
    slots[0].holes = holes;
    slots[1].holes = holes;
    let mut n = 0;
    let o = fill_and_fit(&mut slots, need - 500, &mut |sl: &[Slot]| {
        n += 1;
        toy_count(sl)
    });
    println!("{o:?}");
    assert!(o.reverted);
    assert_eq!(o.donors + o.refused, holefill::DONOR_STEPS);
    assert!(n <= 1 + holefill::DONOR_STEPS as usize);
    // A refused (slot, band) never comes back; a kept one may (another step).
    for (k, &(c, b, kept)) in o.trail.iter().enumerate() {
        if !kept {
            assert!(!o.trail[k + 1..]
                .iter()
                .any(|&(c2, b2, _)| (c2, b2) == (c, b)));
        }
    }
    assert!(o.refused > 0);
    // Equal NMR in both slots: the first band is refused in slot 0, then in slot 1.
    assert_eq!((o.trail[0].0, o.trail[1].0), (0, 1), "{o:?}");
    assert_eq!(o.trail[0].1, o.trail[1].1, "{o:?}");
    assert!(slots.iter().all(|s| s.ix == ix && s.sfc == sfc));
}

/// M/S judgement (14 §3.6 조합): a band is a hole only when M and S are both zero there,
/// either L or R judged it, and it goes to the side with more energy (M on a tie) inside
/// that side's range.
#[test]
fn ms_judgement() {
    let lay = Layout::long(0);
    let make = |amp: f32, band: usize| {
        let mut x = [0.0f32; 576];
        for i in lay.band(3) {
            x[i] = 1.0;
        }
        for i in lay.band(band) {
            x[i] = amp;
        }
        Analysed::with_layout(&x, lay)
    };
    let mask = [1.0f32; MAX_BANDS];
    let zero_hf = |an: &Analysed| {
        let mut ix = [0i32; 576];
        for i in an.lay.band(3) {
            ix[i] = 1;
        }
        ix
    };
    let (m, s) = (make(1e-3, 15), make(2e-3, 15));
    let slot = |an| Slot {
        an,
        mask: &mask,
        gg: 150,
        sfc: Scalefac::ZERO,
        ix: zero_hf(an),
        holes: 0,
        donor: true,
    };
    let lo = [1.0f32; 22]; // judged
    let hi = [1e9f32; 22]; // not judged
                           // Only R judges band 15: a hole, in S (more energy).
    let mut sl = [slot(&m), slot(&s)];
    judge(&mut sl, &[hi, lo.map(|_| 0.5)], true, 14, [17, 17], 1.0);
    assert_eq!((sl[0].holes, sl[1].holes), (0, 1 << 15));
    // S out of its range (S zone one band lower): no hole at all.
    let mut sl = [slot(&m), slot(&s)];
    judge(&mut sl, &[hi, lo.map(|_| 0.5)], true, 14, [17, 15], 1.0);
    assert_eq!((sl[0].holes, sl[1].holes), (0, 0));
    // M coded in band 15: not a hole for S either.
    let mut sl = [slot(&m), slot(&s)];
    for i in lay.band(15) {
        sl[0].ix[i] = 1;
    }
    judge(&mut sl, &[lo.map(|_| 0.5); 2], true, 14, [17, 17], 1.0);
    assert_eq!((sl[0].holes, sl[1].holes), (0, 0));
    // Neither judged: nothing; equal energy: M.
    let mut sl = [slot(&m), slot(&m)];
    judge(&mut sl, &[hi, hi], true, 14, [17, 17], 1.0);
    assert_eq!((sl[0].holes, sl[1].holes), (0, 0));
    judge(&mut sl, &[lo.map(|_| 0.5), hi], true, 14, [17, 17], 1.0);
    assert_eq!((sl[0].holes, sl[1].holes), (1 << 15, 0));
    // L/R: each by its own judgement, the threshold strict.
    let mut sl = [slot(&m), slot(&s)];
    judge(&mut sl, &[lo, lo.map(|_| 0.5)], false, 14, [17, 17], 1.0);
    assert_eq!((sl[0].holes, sl[1].holes), (0, 1 << 15));
}

/// `b_hf` (first long sfb starting at or above 4 kHz) of every encodable rate.
#[test]
fn b_hf_of_rates() {
    for (fs, want) in [
        (44_100u32, 14usize),
        (48_000, 14),
        (32_000, 15),
        (24_000, 15),
        (22_050, 16),
        (16_000, 18),
    ] {
        let row = crate::encoder::Config::new(1, fs, 32).unwrap().sfb_row;
        assert_eq!(b_hf(row, fs), want, "{fs}");
        let edge = sori_mp3_core::tables::SFB_LONG[row];
        assert!(f64::from(edge[want]) * f64::from(fs) / 1152.0 >= 4000.0);
        assert!(f64::from(edge[want - 1]) * f64::from(fs) / 1152.0 < 4000.0);
    }
}

/// `w1·v[bu] + Σ v[bu+1..bo] + w2·v[bo]` in the model's order (06 §3 l).
fn fold(m: &crate::psy::tables::Sfb, v: &[f32]) -> f32 {
    let (bu, bo) = (usize::from(m.bu), usize::from(m.bo));
    let mut acc = m.w1 * v[bu];
    for &x in &v[bu + 1..bo.min(v.len())] {
        acc += x;
    }
    acc + m.w2 * v.get(bo).copied().unwrap_or(0.0)
}

fn noise(n: usize, seed: u64) -> Vec<f32> {
    let mut r = Rng(seed);
    let mut lp = 0.0f32;
    (0..n)
        .map(|_| {
            let u = r.next() as f32 - 0.5;
            lp = 0.9 * lp + 0.1 * u;
            0.3 * lp + 0.001 * u
        })
        .collect()
}

/// `ath_ratio_l` = sfb-mapped table `qthr` / sfb-mapped `eb` (the same w1/w2 as `ratio_l`),
/// ∞ where `en = 0` and at index 21 — bit for bit, both models, every MPEG-1 rate; `None`
/// when not enabled (the model output is otherwise unchanged).
#[cfg(feature = "experiments")] // D-0138 ①: the model output is an experiment branch
#[test]
fn ath_ratio_is_the_folded_qthr() {
    let mut a = Analysis::new();
    for fs in [44_100u32, 48_000, 32_000] {
        let t = for_rate(fs).unwrap();
        let q: Vec<f32> = t.long.iter().map(|p| p.qthr).collect();
        let want = |o: &PsyOut| -> [f32; 22] {
            core::array::from_fn(|b| {
                if b < LONG_SFB && o.en_l[b] > 0.0 {
                    fold(&t.long_sfb[b], &q) / o.en_l[b]
                } else {
                    f32::INFINITY
                }
            })
        };
        let x = noise(576 * 8, u64::from(fs));
        let mut off = Psy::new(fs, 1).unwrap();
        let mut on = Psy::new(fs, 1).unwrap();
        on.setup.enable_ath_ratio();
        let mut fast = FastPsy::new(fs, 1, FastEnergy::Mdct2, 4).unwrap();
        fast.setup.enable_ath_ratio();
        for g in 0..8 {
            let pcm: [f32; 576] = core::array::from_fn(|i| x[576 * g + i]);
            let o0 = off.granule(0, &pcm);
            let o1 = on.granule(0, &pcm);
            assert_eq!(o0.ath_ratio_l, None);
            assert_eq!(
                PsyOut {
                    ath_ratio_l: None,
                    ..o1
                },
                o0
            );
            let r = o1.ath_ratio_l.unwrap();
            assert_eq!(r, want(&o1), "{fs} granule {g}");
            assert!(r.iter().take(LONG_SFB).any(|&v| v.is_finite() && v > 0.0));
            let mut sub: GranuleSubbands = [[0.0; 32]; 18];
            for (k, s) in sub.iter_mut().enumerate() {
                let slot: [f32; 32] = core::array::from_fn(|j| pcm[32 * k + j]);
                *s = a.slot(&slot);
            }
            fast.push(0, g as u64, &sub);
            let f = fast.long(0, g as u64);
            assert_eq!(f.ath_ratio_l.unwrap(), want(&f), "fast {fs} granule {g}");
        }
    }
}

// ---------------------------------------------------------------------------------------
// Streams (the `experiments` feature).

#[cfg(feature = "experiments")]
mod streams {
    use super::*;
    use crate::bandwidth::BandHysteresis;
    use crate::hull::{HullWiden, QuantSearch};
    use crate::sfrepr::SfRepr;
    use crate::stereo::{MsMaskMono, MsStereo};
    use crate::stream::{encode_to_vec, Encoder, EncoderConfig, InfoTagMode};
    use crate::EncodeError;
    use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};

    pub(super) fn log_on() {
        holefill::LOG.with(|l| *l.borrow_mut() = Some(Vec::new()));
    }

    pub(super) fn log_take() -> Vec<Outcome> {
        holefill::LOG.with(|l| l.borrow_mut().take().unwrap_or_default())
    }

    /// Interleaved test input: tones + low-passed noise with a weak, falling high band
    /// (the rate control leaves holes above 4 kHz at the lower rates).
    pub(super) fn input(fs: u32, nch: u8, ms: usize) -> Vec<f32> {
        let st = crate::e05c_tests::t26_signal(fs as usize * ms / 1000, fs);
        let mut r = Rng(0x08d2);
        let mut hp = [0.0f32; 2];
        let mut prev = [0.0f32; 2];
        let mut out = Vec::with_capacity(st.len());
        for (i, &v) in st.iter().enumerate() {
            let ch = i % 2;
            if nch == 1 && ch == 1 {
                continue;
            }
            // First difference of white noise: a rising (high) band, then scaled down.
            let u = r.next() as f32 - 0.5;
            hp[ch] = u - prev[ch];
            prev[ch] = u;
            out.push(v + 0.004 * hp[ch]);
        }
        out
    }

    fn cfg(fs: u32, nch: u8, kbps: u16, q: QuantSearch, t: u8, blocks: bool) -> EncoderConfig {
        let mut c = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
        c.overrides.quant_search = q;
        c.overrides.block_switching = blocks;
        c.overrides.hf_hole_fill = HfHoleFill::On { t_db: t };
        c
    }

    /// Encode `pcm`, check our decoder (no concealment, N samples), part 2 + 3 ≤ 4095 and the
    /// hull frame budget, two encodes equal; with `steps` also three push sizes.
    fn check(c: EncoderConfig, pcm: &[f32], steps: bool, what: &str) -> Vec<u8> {
        let nch = usize::from(c.channels);
        let mp3 = encode_to_vec(c, pcm).unwrap();
        assert_eq!(mp3, encode_to_vec(c, pcm).unwrap(), "{what}: deterministic");
        let mut enc = Encoder::new(c).unwrap();
        enc.push(pcm).unwrap();
        enc.flush().unwrap();
        let co = enc.coder_mut();
        assert!(
            co.log.iter().all(|g| g.used <= crate::hull::MAX_PART23),
            "{what}"
        );
        assert!(
            co.hull_log.iter().all(|s| s.used <= s.budget),
            "{what}: budget"
        );
        if steps {
            for step in [1usize, 577, 4099] {
                let mut c = c;
                c.info_tag = InfoTagMode::Placeholder;
                let mut e = Encoder::new(c).unwrap();
                let mut out = Vec::new();
                for part in pcm.chunks(step * nch) {
                    e.push(part).unwrap();
                    e.drain_into(&mut out);
                }
                e.flush().unwrap();
                e.drain_into(&mut out);
                let tag = e.info_frame().unwrap();
                out[..tag.len()].copy_from_slice(tag);
                assert_eq!(out, mp3, "{what}: step {step}");
            }
        }
        let d = decode_all(
            &mp3,
            DecoderOptions {
                trim: Trim::Gapless,
                output_channels: None,
            },
        );
        assert!(
            d.flags
                .iter()
                .all(|(_, f)| !f.concealed && !f.main_data_missing),
            "{what}: concealed"
        );
        assert_eq!(d.pcm.len(), pcm.len(), "{what}: length");
        mp3
    }

    /// 14 §7.5 왕복·예산: `On{0,6,12}` × CBR 64/128/192 × 44.1/48/32 kHz × mono/stereo ×
    /// `Gain`/`Hull` × blocks on/off, plus LSF 24 kHz (accepted, no effect): our decoder
    /// conceals nothing, N samples, budget and 4095 hold, deterministic, push size free.
    #[test]
    fn streams_are_valid() {
        let mut out = Vec::new();
        for q in [QuantSearch::Gain, QuantSearch::Hull] {
            for fs in [44_100u32, 48_000, 32_000] {
                for nch in [1u8, 2] {
                    let pcm = input(fs, nch, 700);
                    for kbps in [64u16, 128, 192] {
                        for t in [0u8, 6, 12] {
                            for blocks in [true, false] {
                                let c = cfg(fs, nch, kbps, q, t, blocks);
                                let what = std::format!("{q:?} {fs} {nch} {kbps} T{t} b{blocks}");
                                log_on();
                                let steps = t == 6 && blocks && kbps == 64;
                                check(c, &pcm, steps, &what);
                                let o = log_take();
                                // Fills only in [b_hf, b_max − 2) (below the boundary zone).
                                let cf = crate::encoder::Config::new(nch, fs, kbps).unwrap();
                                let lo = b_hf(cf.sfb_row, fs);
                                let hi = crate::bandwidth::b_max_long(cf.sfb_row, cf.cut) - 2;
                                let range = ((1u32 << hi) - 1) & !((1u32 << lo) - 1);
                                for x in &o {
                                    assert!(
                                        x.fill_bands.iter().all(|&m| m & !range == 0),
                                        "{what}"
                                    );
                                }
                                let filled = o.iter().filter(|o| !o.reverted).map(|o| o.filled);
                                out.push((what, o.len(), filled.sum::<u32>()));
                            }
                        }
                    }
                }
            }
        }
        // LSF: accepted, the same bytes as off (no scalefactors, no model yet).
        for nch in [1u8, 2] {
            let pcm = input(24_000, nch, 700);
            for kbps in [32u16, 64] {
                let c = cfg(24_000, nch, kbps, QuantSearch::Gain, 6, true);
                let mp3 = check(c, &pcm, true, "LSF");
                let mut d = c;
                d.overrides.hf_hole_fill = HfHoleFill::Off;
                assert_eq!(mp3, encode_to_vec(d, &pcm).unwrap(), "LSF = off");
            }
        }
        let calls: usize = out.iter().map(|o| o.1).sum();
        let fills: u32 = out.iter().map(|o| o.2).sum();
        println!("fill_and_fit calls {calls}, kept fills {fills}");
        for (w, n, f) in out.iter().filter(|o| o.1 > 0).take(12) {
            println!("  {w}: calls {n}, fills {f}");
        }
        assert!(fills > 100, "the input must exercise the filling");
        for q in ["Gain", "Hull"] {
            assert!(out.iter().any(|o| o.0.starts_with(q) && o.2 > 0), "{q}");
        }
    }

    /// 14 §7.5 조합: with `sf_repr = Bits`, `ms_mask_mono`, `hull_widen`, `band_hysteresis`
    /// and `ms_stereo = MsHull` on — budget, 4095, decode and determinism hold.
    #[test]
    fn combinations_are_valid() {
        let pcm = input(44_100, 2, 1000);
        let mut fills = 0;
        for q in [QuantSearch::Gain, QuantSearch::Hull] {
            for kbps in [64u16, 128] {
                let variants: [(&str, fn(&mut EncoderConfig)); 6] = [
                    ("Bits", |c| c.overrides.sf_repr = SfRepr::Bits),
                    ("MsHull", |c| c.overrides.ms_stereo = MsStereo::MsHull),
                    ("MsAlways+mono", |c| {
                        c.overrides.ms_stereo = MsStereo::MsAlways;
                        c.overrides.ms_mask_mono = MsMaskMono::Reassign;
                    }),
                    ("widen", |c| c.overrides.hull_widen = HullWiden::FineAtZero),
                    ("hyst", |c| {
                        c.overrides.band_hysteresis = BandHysteresis::Audible;
                        c.overrides.s_band_offset = 1;
                        c.overrides.ms_stereo = MsStereo::MsAlways;
                    }),
                    ("all", |c| {
                        c.overrides.sf_repr = SfRepr::Bits;
                        c.overrides.ms_stereo = MsStereo::MsHull;
                        c.overrides.ms_mask_mono = MsMaskMono::Reassign;
                        c.overrides.hull_widen = HullWiden::FineAtZero;
                        c.overrides.band_hysteresis = BandHysteresis::Default;
                    }),
                ];
                for (name, f) in variants {
                    for t in [0u8, 12] {
                        let mut c = cfg(44_100, 2, kbps, q, t, true);
                        f(&mut c);
                        log_on();
                        check(
                            c,
                            &pcm,
                            name == "all",
                            &std::format!("{q:?} {kbps} {name} T{t}"),
                        );
                        fills += log_take()
                            .iter()
                            .filter(|o| !o.reverted)
                            .map(|o| o.filled)
                            .sum::<u32>();
                    }
                }
            }
        }
        println!("kept fills {fills}");
        assert!(fills > 0);
    }

    /// `Off` set explicitly = the default bytes; `t_db` outside {0, 6, 12} is refused.
    #[test]
    fn off_is_default_and_range() {
        let pcm = input(44_100, 2, 500);
        for q in [QuantSearch::Gain, QuantSearch::Hull] {
            let mut d =
                EncoderConfig::cbr(44_100, 2, 128).with_output_rate(crate::RateSelect::Input);
            d.overrides.quant_search = q;
            let mut c = d;
            c.overrides.hf_hole_fill = HfHoleFill::Off;
            assert_eq!(
                encode_to_vec(c, &pcm).unwrap(),
                encode_to_vec(d, &pcm).unwrap()
            );
        }
        for t in [1u8, 3, 9, 13, 255] {
            let mut c =
                EncoderConfig::cbr(44_100, 2, 128).with_output_rate(crate::RateSelect::Input);
            c.overrides.hf_hole_fill = HfHoleFill::On { t_db: t };
            assert_eq!(
                Encoder::new(c).err(),
                Some(EncodeError::Unsupported(crate::Feature::HoleFillRange))
            );
        }
    }

    /// SHORT granules are outside the filling: an all-SHORT sequence calls nothing.
    #[test]
    fn short_granules_untouched() {
        let pcm = input(44_100, 2, 500);
        for q in [QuantSearch::Gain, QuantSearch::Hull] {
            let mut c = cfg(44_100, 2, 64, q, 0, true);
            // E-23: the S2 segment's `MsAlways` codes this input M/S, where the long run fills
            // nothing; `Off` = the configuration this test was written for (64 `Input`).
            c.overrides.rate_table = crate::RateTable::Off;
            static SEQ: [sori_mp3_core::BlockType; 400] = [sori_mp3_core::BlockType::Short; 400];
            c.overrides.block_sequence = Some(&SEQ);
            log_on();
            let mut e = Encoder::new(c).unwrap();
            e.push(&pcm).unwrap();
            e.flush().unwrap();
            let o = log_take();
            let blocks = &e.coder_mut().blocks;
            assert!(blocks.iter().all(|&b| b == sori_mp3_core::BlockType::Short));
            assert!(o.is_empty(), "{q:?}: {}", o.len());
            // The same input long: the filling runs.
            c.overrides.block_sequence = None;
            c.overrides.block_switching = false;
            log_on();
            let _ = encode_to_vec(c, &pcm).unwrap();
            assert!(!log_take().is_empty(), "{q:?}");
        }
    }
}

// ---------------------------------------------------------------------------------------
// Corpus report (T-04c 24 items under `refs/`, not committed).

#[cfg(feature = "experiments")]
mod report {
    use super::streams::{log_on, log_take};
    use super::*;
    use crate::e04b_tests::corpus;
    use crate::hull::{HullGg1, QuantSearch};
    use crate::stream::{Encoder, EncoderConfig};
    use sori_mp3_core::BlockType;

    /// Totals of one variant over the corpus.
    #[derive(Default, Clone)]
    struct Tot {
        secs: f64,
        time: f64,
        long_units: u64,
        filled_units: u64,
        calls: u64,
        tried: u64,
        reverted: u64,
        filled: u64,
        unfillable: u64,
        above: u64,
        holes: u64,
        donor_db: [f64; 4],
        donor_n: [u64; 4],
        big: u64,
    }

    fn group(b: u8) -> usize {
        match b {
            0..=5 => 0,
            6..=11 => 1,
            12..=16 => 2,
            _ => 3,
        }
    }

    fn run(fs: u32, nch: usize, x: &[f32], kbps: u16, q: QuantSearch, h: HfHoleFill, t: &mut Tot) {
        let mut c =
            EncoderConfig::cbr(fs, nch as u8, kbps).with_output_rate(crate::RateSelect::Input);
        c.overrides.quant_search = q;
        if q == QuantSearch::Hull {
            c.overrides.hull_gg1 = HullGg1::Search;
        }
        c.overrides.hf_hole_fill = h;
        holefill::JUDGED.with(|j| *j.borrow_mut() = [0; 2]);
        log_on();
        let start = std::time::Instant::now();
        let mut enc = Encoder::new(c).unwrap();
        enc.push(x).unwrap();
        enc.flush().unwrap();
        t.time += start.elapsed().as_secs_f64();
        t.secs += x.len() as f64 / nch as f64 / f64::from(fs);
        let co = enc.coder_mut();
        t.long_units += co
            .log
            .iter()
            .filter(|g| g.block != BlockType::Short)
            .count() as u64;
        let j = holefill::JUDGED.with(|j| *j.borrow());
        t.above += j[0];
        t.holes += j[1];
        for o in log_take() {
            t.calls += 1;
            t.unfillable += u64::from(o.unfillable);
            if o.filled == 0 {
                continue;
            }
            t.tried += 1;
            if o.reverted {
                t.reverted += 1;
                continue;
            }
            t.filled += u64::from(o.filled);
            t.big += u64::from(o.big);
            t.filled_units += o.fill_bands.iter().filter(|&&m| m != 0).count() as u64;
            for &(b, n0, n1) in &o.dnmr[..o.donors as usize] {
                let g = group(b);
                t.donor_db[g] += 10.0 * f64::from(n1.max(1e-12) / n0.max(1e-12)).log10();
                t.donor_n[g] += 1;
            }
        }
    }

    /// Task E-08d `## 결과` measurement (14 §7.5 위생 지표, enc side): T-04c 24 items × CBR
    /// 64/96/128, current defaults (blocks on + G 15), `Gain` (main) and `Hull + Search`
    /// (side) — `Off` and `On{0,6,12}`: share of long granule·channels with a kept fill,
    /// reverted share of the calls that filled, unfillable share of the judged holes, the
    /// encoder-side hole ratio (judged holes / bands above ATH + T in `[b_hf, b_max − 2)`,
    /// before → after filling), donor steps and their mean NMR change per sfb group, real-time
    /// factor.
    /// `cargo test --release -p sori-mp3-enc --features experiments --lib e08d_report -- --ignored --nocapture`
    #[test]
    #[ignore = "needs the T-04c corpus under refs/"]
    fn e08d_report() {
        let items = corpus();
        assert!(!items.is_empty(), "no corpus under refs/");
        println!("items {}", items.len());
        println!(
            "path kbps variant  fill%units revert%calls unfill%holes  holes%(before→after)  donor steps g0/g1/g2/g3 (mean ΔNMR dB)  ×realtime  fills(|ix|>1)"
        );
        for q in [QuantSearch::Gain, QuantSearch::Hull] {
            for kbps in [64u16, 96, 128] {
                for h in [
                    HfHoleFill::Off,
                    HfHoleFill::On { t_db: 0 },
                    HfHoleFill::On { t_db: 6 },
                    HfHoleFill::On { t_db: 12 },
                ] {
                    let mut t = Tot::default();
                    for (_, fs, nch, x) in &items {
                        run(*fs, *nch, x, kbps, q, h, &mut t);
                    }
                    let pct = |a: u64, b: u64| 100.0 * a as f64 / b.max(1) as f64;
                    let donors: std::string::String = (0..4)
                        .map(|g| {
                            std::format!(
                                "{}({:+.2})",
                                t.donor_n[g],
                                t.donor_db[g] / t.donor_n[g].max(1) as f64
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("/");
                    let name = match h {
                        HfHoleFill::Off => std::string::String::from("Off"),
                        HfHoleFill::On { t_db } => std::format!("On{t_db}"),
                    };
                    println!(
                        "{:4} {kbps:4} {name:5} {:9.2} {:11.2} {:11.2} {:8.3}→{:6.3} {:44} {:7.1} {}({})",
                        if q == QuantSearch::Gain {
                            "Gain"
                        } else {
                            "Hull"
                        },
                        pct(t.filled_units, t.long_units),
                        pct(t.reverted, t.tried),
                        pct(t.unfillable, t.filled + t.unfillable),
                        pct(t.holes, t.above),
                        pct(t.holes - t.filled.min(t.holes), t.above),
                        donors,
                        t.secs / t.time,
                        t.filled,
                        t.big
                    );
                }
            }
        }
    }
}
