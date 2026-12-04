//! E-05h crate-internal tests: U3b `sf_smooth` (granule-1 smoothing for `scfsi`) and
//! `sf_cap` (scalefactor-cap shift) — design 09 §6.5.2–§6.5.4.
//!
//! Unit tests on the hand examples of `docs/design/tables/verify_sf_smooth.py` (A, B, C with
//! the script's toy part-3 count; D for `sf_cap`), properties over thousands of real
//! granules (the 09 §5.3 search), stream tests (the nine rows of the 09 §6.5.4 enc test
//! plan) and the `#[ignore]` measurement report. Everything runs with the `experiments`
//! feature (the module is compiled only then).

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    clippy::needless_range_loop,
    clippy::float_cmp,
    clippy::many_single_char_names,
    clippy::type_complexity,
    clippy::items_after_statements,
    clippy::unnecessary_wraps, // the count hook returns Option
    clippy::too_many_arguments
)]

extern crate std;

use alloc::vec::Vec;
use std::println;

use sori_mp3_core::tables::PRETAB;

use crate::huffman::{self, HuffPlan};
use crate::quant::{quant, step34};
use crate::rate::{self, Analysed, Layout, Scalefac, BANDS, MAX_BANDS};
use crate::sfrepr::Count;
use crate::smooth::{self, smooth, smooth_with, Coded, Outcome, SfCap, SfSmooth};

mod toy;

/// A toy unit of the design script (44.1 kHz sfb).
pub(super) struct ToyUnit {
    pub gg: i32,
    pub scale: bool,
    pub pre: bool,
    pub sf: [u8; 21],
    pub zero: [bool; 21],
    pub mask: &'static [f32],
    pub x: &'static [f32],
    pub ix: &'static [i32],
}

/// A toy pair (granule 0, granule 1) and the script's result.
pub(super) struct Pair {
    pub u0: ToyUnit,
    pub u1: ToyUnit,
    pub shared: [bool; 4],
    /// Part 2 before → after.
    pub part2: (u32, u32),
    /// `part2 + toy part 3` before → after.
    pub bits: (u32, u32),
}

const S5: SfSmooth = SfSmooth::Scfsi { margin_tenths: 5 };
const S30: SfSmooth = SfSmooth::Scfsi { margin_tenths: 30 };

/// The script's toy part 3 over the 21 scalefactor bands (lines 0..418): 1 bit per zero
/// line, `2·bitlen(|ix|) + 1` otherwise.
fn toy_plan(ix: &[i32; 576]) -> Option<HuffPlan> {
    let bits = ix[..418]
        .iter()
        .map(|&v| {
            if v == 0 {
                1
            } else {
                2 * (32 - v.unsigned_abs().leading_zeros()) + 1
            }
        })
        .sum();
    Some(HuffPlan {
        bits,
        ..HuffPlan::ZERO
    })
}

/// `(analysis, mask, coded unit)` of a toy unit: quantised by our kernel, checked against
/// the script's quantiser.
fn toy_coded(u: &ToyUnit) -> (Analysed, [f32; MAX_BANDS], Coded) {
    let x: [f32; 576] = core::array::from_fn(|i| u.x[i]);
    let an = Analysed::with_layout(&x, Layout::long(0));
    let mask = core::array::from_fn(|b| if b < 21 { u.mask[b] } else { f32::INFINITY });
    let mut sf = [0u8; MAX_BANDS];
    sf[..21].copy_from_slice(&u.sf);
    let mut sfc = rate::represent_plain(&sf, u.scale);
    sfc.preflag = u.pre;
    let mut ix = [0i32; 576];
    assert!(rate::quantize(&an, u.gg, &sfc, 0, &mut ix));
    for b in 0..21 {
        if u.zero[b] {
            for i in an.lay.band(b) {
                ix[i] = 0;
            }
        }
    }
    assert_eq!(&ix[..], u.ix, "our quantiser = the script's");
    let plan = toy_plan(&ix).unwrap();
    (
        an,
        mask,
        Coded {
            ix,
            gg: u.gg,
            sfc,
            plan,
        },
    )
}

fn nmr_db(an: &Analysed, c: &Coded, mask: &[f32; MAX_BANDS], b: usize) -> f64 {
    let n = rate::band_noise_in(&an.x, &c.ix, c.sfc.exponent(c.gg, b), &an.lay, b);
    10.0 * f64::from(n / mask[b]).log10()
}

/// Steps a decoder rebuilds for granule 1 `c` after `scfsi`: shared groups take granule 0's
/// transmitted values.
fn decoder_steps(gr0: &Scalefac, c: &Coded) -> [i32; 21] {
    let g = if c.sfc.scale { 4 } else { 2 };
    core::array::from_fn(|b| {
        let sf = if c.sfc.scfsi[rate::scfsi_group(b)] {
            gr0.sf[b]
        } else {
            c.sfc.sf[b]
        };
        let pre = if c.sfc.preflag { PRETAB[b] } else { 0 };
        c.gg - 210 - g * (i32::from(sf) + i32::from(pre))
    })
}

/// 09 §6.5.2 hand example A (`verify_sf_smooth.py` check 1): group 1 equal, group 0's
/// sfb 2 one unit coarser inside the 0.5 dB margin (NMR −6.0 → −1.3 dB), group 2's sfb 12
/// finer and paid by the part-2 saving, group 3 refused (sfb 18 on its mask). Shared
/// [0, 1, 2], part 2 53 → 10, R 2115 → 2068 (toy count).
#[test]
fn example_a_success() {
    let p = &toy::EX_A;
    let (an, mask, c1) = toy_coded(&p.u1);
    let (_, _, c0) = toy_coded(&p.u0);
    let (r, o) = smooth_with(&an, &mask, &c1, &c0.sfc, S5, &mut toy_plan);
    let r = r.expect("example A smooths");
    assert_eq!(r.sfc.scfsi, p.shared);
    assert_eq!(p.shared, [true, true, true, false]);
    assert_eq!((c1.sfc.part2, r.sfc.part2), p.part2);
    assert_eq!(p.part2, (53, 10));
    assert_eq!((c1.bits(), r.bits()), p.bits);
    assert_eq!(p.bits, (2115, 2068));
    let (n0, n1) = (nmr_db(&an, &c1, &mask, 2), nmr_db(&an, &r, &mask, 2));
    assert!(
        (n0 + 6.0).abs() < 0.05 && (n1 + 1.3).abs() < 0.05,
        "{n0} {n1}"
    );
    assert!(nmr_db(&an, &c1, &mask, 18).abs() < 0.05);
    assert_eq!(o.groups, [1, 1, 1]); // group 1 equal, 0 coarser, 2 finer
    assert!(!o.reverted && !o.aligned && o.counts == 2);
    assert_eq!(
        decoder_steps(&c0.sfc, &r)[..],
        (0..21).map(|b| r.sfc.exponent(r.gg, b)).collect::<Vec<_>>()[..]
    );
}

/// Hand example B (check 2): granule 1 scale 1 vs granule 0 scale 0 — the alignment is exact
/// (sf × 2, one count), every group would make a band on its mask 6 dB coarser → no group,
/// revert, output = input.
#[test]
fn example_b_revert() {
    let p = &toy::EX_B;
    let (an, mask, c1) = toy_coded(&p.u1);
    let (_, _, c0) = toy_coded(&p.u0);
    let (r, o) = smooth_with(&an, &mask, &c1, &c0.sfc, S5, &mut toy_plan);
    assert!(r.is_none());
    assert!(o.reverted && o.aligned);
    assert_eq!(o.counts, 1);
    assert_eq!(o.groups, [0; 3]);
    assert_eq!(p.shared, [false; 4]);
    assert_eq!(p.bits.0, p.bits.1);
    // Equal leaves a different representation alone.
    let (r, o) = smooth_with(&an, &mask, &c1, &c0.sfc, SfSmooth::Equal, &mut toy_plan);
    assert!(r.is_none() && o.aligned && !o.reverted && o.counts == 0);
}

/// Hand example C (check 3): `Equal` shares the groups whose coded bands equal granule 0's
/// — group 2 too (its sfb 13 is zero in granule 1), which the strict 09 §6.5 rule
/// ([`rate::with_scfsi`]) refuses — every ix and coded step unchanged, part 2 53 → 15.
#[test]
fn example_c_equal() {
    let p = &toy::EX_C;
    let (an, mask, c1) = toy_coded(&p.u1);
    let (_, _, c0) = toy_coded(&p.u0);
    let (r, o) = smooth_with(&an, &mask, &c1, &c0.sfc, SfSmooth::Equal, &mut toy_plan);
    let r = r.expect("example C shares");
    assert_eq!(r.sfc.scfsi, [true, false, true, true]);
    assert_eq!(r.sfc.scfsi, p.shared);
    assert_eq!(r.ix, c1.ix);
    for b in 0..21 {
        if !p.u1.zero[b] {
            assert_eq!(r.sfc.exponent(r.gg, b), c1.sfc.exponent(c1.gg, b));
        }
    }
    assert_eq!((c1.sfc.part2, r.sfc.part2), (53, 15));
    assert_eq!((c1.sfc.part2, r.sfc.part2), p.part2);
    assert_eq!(o.counts, 0);
    assert_eq!(o.groups, [3, 0, 0]);
    // The strict rule shares [0, 3] only.
    assert_eq!(
        rate::with_scfsi(&c1.sfc, &c0.sfc).scfsi,
        [true, false, false, true]
    );
}

/// `need_b` of the script's example D (scale 1, `gg0 = 210 + max e*`).
fn need_of(estar: &[i32; 21], gg0: i32, g: i32) -> [Option<i32>; BANDS] {
    core::array::from_fn(|b| (b < 21).then(|| (gg0 - 210 - estar[b] + g - 1) / g))
}

/// 09 §6.5.3 hand example D (check 4): `Clamp` clamps sfb 13–16 (sfb 15 ten steps = 15 dB
/// coarse), `Lower{2}` gg0 182 / L 2 / sfb 15 two steps coarse / sfb 0 eight steps finer,
/// `Lower{15}` gg0 178 / L 3 / none / sfb 0 twelve steps finer.
#[test]
fn example_d_sf_cap() {
    let estar = [
        -20, -22, -24, -24, -26, -26, -28, -28, -30, -30, -32, -40, -44, -50, -52, -58, -50, -46,
        -40, -30, -26,
    ];
    let gg0 = 210 + estar.iter().copied().max().unwrap();
    let g = 4;
    let need = need_of(&estar, gg0, g);
    let rows = [
        (0, 190, 0, 4u32, 10, 0, [5u8, 6, 7, 7, 7, 7]),
        (2, 182, 2, 1, 2, 8, [3, 4, 6, 6, 7, 6]),
        (15, 178, 3, 0, 0, 12, [2, 3, 5, 5, 7, 5]),
    ];
    for (l_max, gq, l, clamped, worst, fine0, sf11) in rows {
        let c = rate::cap_shift(gg0, g, &need, l_max);
        assert_eq!(c.d, 3);
        assert_eq!(
            (gg0 - g * c.l, c.l, c.clamped),
            (gq, l, clamped),
            "L_max {l_max}"
        );
        let step = |b: usize| gq - 210 - g * i32::from(c.sf[b]);
        let w = (0..21).map(|b| step(b) - estar[b]).max().unwrap();
        assert_eq!(w.max(0), worst, "L_max {l_max}");
        assert_eq!(estar[0] - step(0), fine0);
        assert_eq!(c.sf[11..17], sf11);
        assert_eq!(c.depth, (w.max(0) + g - 1) / g);
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
    fn int(&mut self, lo: i32, hi: i32) -> i32 {
        lo + (self.next() * f64::from(hi - lo + 1)) as i32
    }
}

/// Script check 6 on 2·10⁴ random `e*` vectors: `Lower{15}` leaves no clamped band when
/// `L = D`, never moves a band coarser than `Clamp`, the coarsest band gets exactly `L·g`
/// finer; `Lower{2}` leaves a depth ≤ max(0, D − 2); `Clamp` is the 09 §5.2 rule.
#[test]
fn sf_cap_random_vectors() {
    let mut r = Rng(0x05a3_3031);
    let mut capped = 0;
    for _ in 0..20_000 {
        let g = if r.next() < 0.5 { 2 } else { 4 };
        let spread = [20, 40, 60][r.int(0, 2) as usize];
        let estar: [Option<i32>; 21] =
            core::array::from_fn(|_| (r.next() >= 0.1).then(|| r.int(-spread, 0)));
        let Some(top) = estar.iter().flatten().copied().max() else {
            continue;
        };
        let gg0 = (210 + top).min(255);
        let need: [Option<i32>; BANDS] = core::array::from_fn(|b| {
            estar
                .get(b)
                .copied()
                .flatten()
                .map(|e| (gg0 - 210 - e + g - 1) / g)
        });
        let c = rate::cap_shift(gg0, g, &need, 0);
        let l15 = rate::cap_shift(gg0, g, &need, 15);
        let l2 = rate::cap_shift(gg0, g, &need, 2);
        capped += u32::from(c.clamped > 0);
        for b in 0..21 {
            if let Some(n) = need[b] {
                assert_eq!(i32::from(c.sf[b]), n.min(i32::from(rate::sfmax(b))));
                let e_c = gg0 - 210 - g * i32::from(c.sf[b]);
                let e_l = gg0 - g * l15.l - 210 - g * i32::from(l15.sf[b]);
                assert!(e_l <= e_c);
            }
        }
        assert_eq!(c.l, 0);
        if l15.l == l15.d {
            assert_eq!(l15.clamped, 0);
        }
        assert!(l2.depth <= (l2.d - 2).max(0));
        // The coarsest coded band (largest e*, first on ties) is L·g finer.
        let cb = (0..21)
            .filter(|&b| estar[b].is_some())
            .max_by_key(|&b| (estar[b], -(b as i32)))
            .unwrap();
        let e_c = gg0 - 210 - g * i32::from(c.sf[cb]);
        let e_l = gg0 - g * l15.l - 210 - g * i32::from(l15.sf[cb]);
        assert_eq!(e_c - e_l, g * l15.l);
    }
    println!("random e*: {capped} with a clamp under Clamp");
    assert!(capped > 1000);
}

/// A pair of related real granules (44.1 kHz): granule 1 is granule 0's band envelope with
/// small per-band changes and new noise; the masks share per-band ratios. Both coded by the
/// 09 §5.2–§5.3 path (`init` → `represent` → `search_gg`, `Simple` count).
fn real_pair(r: &mut Rng) -> Option<[(Analysed, [f32; MAX_BANDS], Coded); 2]> {
    let lay = Layout::long(0);
    // Half the pairs mild (scale 0 at `init`), half with deep weak bands (scale 1).
    let mild = r.next() < 0.5;
    let tilt = r.next() * if mild { 1.0 } else { 3.0 };
    let level = 10f64.powf(-1.0 - 2.0 * r.next());
    let env: [f64; 22] = core::array::from_fn(|b| {
        let weak = if r.next() < 0.15 {
            if mild {
                0.3
            } else {
                1e-3
            }
        } else {
            1.0
        };
        level * weak * (-(b as f64) * tilt / 21.0 * 2.3).exp() * (0.5 + r.next())
    });
    let ratio: [f32; 22] =
        core::array::from_fn(|_| 10f64.powf(-1.0 - if mild { 0.6 } else { 2.5 } * r.next()) as f32);
    let budget = 300 + r.int(0, 2200) as u32;
    let mut out = Vec::new();
    for gr in 0..2 {
        let mut x = [0f32; 576];
        for b in 0..22 {
            let k = if gr == 1 { 0.7 + 0.6 * r.next() } else { 1.0 };
            for i in lay.band(b) {
                x[i] = ((r.next() - 0.5) * env[b] * k) as f32;
            }
        }
        let an = Analysed::with_layout(&x, lay);
        let mask: [f32; MAX_BANDS] =
            core::array::from_fn(|b| if b < 22 { ratio[b] * an.energy[b] } else { 0.0 });
        let init = rate::init(&an, &mask, 0);
        let sfc = rate::represent(&init.sf, init.scale);
        let f = rate::search_gg(&an, &sfc, init.gg0, budget, None, 0);
        if f.fallback {
            return None;
        }
        let c = Coded {
            ix: f.ix,
            gg: i32::from(f.gg),
            sfc: f.sfc,
            plan: f.plan,
        };
        out.push((an, mask, c));
    }
    let b = out.pop()?;
    let a = out.pop()?;
    Some([a, b])
}

/// `c` re-expressed in the other `scalefac_scale` (09 §6.5.1 candidate, `preflag` 0), if
/// it fits.
fn rescale(an: &Analysed, c: &Coded) -> Option<Coded> {
    let coded: [bool; MAX_BANDS] =
        core::array::from_fn(|b| b < 21 && an.lay.band(b).any(|i| c.ix[i] != 0));
    let s = !c.sfc.scale;
    let cand = crate::sfrepr::candidate(&an.lay, c.gg, &c.sfc, &coded, s, false)?;
    let sfc = crate::sfrepr::scalefac_of(&an.lay, &cand, s, false);
    let mut ix = [0; 576];
    if !rate::quantize(an, c.gg, &sfc, 0, &mut ix) {
        return None;
    }
    for b in 0..22 {
        if !coded[b] {
            for i in an.lay.band(b) {
                ix[i] = 0;
            }
        }
    }
    let plan = huffman::plan_block(&ix, 0, an.lay.block)?;
    Some(Coded {
        ix,
        gg: c.gg,
        sfc,
        plan,
    })
}

/// 09 §6.5.4 `Scfsi` 성질·`Equal` 불변·왕복(스텝) on thousands of real granule pairs (and the
/// same with granule 1 forced to the other scale): bits never rise, coded bands stay coded,
/// zero bands stay zero, every coarser band keeps `N′ ≤ max(N, M)·κ`, a revert returns the
/// input, ≤ 5 counts per unit; `Equal` keeps every ix and coded step; the steps a decoder
/// rebuilds (granule 0's values in the shared groups) are the encoder's and every coded
/// value is `quant()` of its step (the noise was measured on what the decoder rebuilds).
#[test]
fn real_granule_properties() {
    let mut r = Rng(0x05a3_0005);
    let mut shared = [0u64; 3];
    let (mut units, mut aligned, mut reverts, mut max_count) = (0u64, 0u64, [0u64; 3], 0u32);
    let mut part2 = [(0u64, 0u64); 3];
    for t in 0..3000 {
        let Some([(an0, _, mut c0), (an, mask, mut c1)]) = real_pair(&mut r) else {
            continue;
        };
        if t % 4 == 0 {
            // One granule in the other scale (the same steps, 09 §6.5.1 — finer only).
            if let Some(c) = rescale(&an, &c1) {
                c1 = c;
            } else if let Some(c) = rescale(&an0, &c0) {
                c0 = c;
            }
        }
        units += 1;
        let coded: [bool; 21] = core::array::from_fn(|b| an.lay.band(b).any(|i| c1.ix[i] != 0));
        for (k, level) in [SfSmooth::Equal, S5, S30].into_iter().enumerate() {
            let (out, o): (Option<Coded>, Outcome) =
                smooth(&an, &mask, &c1, &c0.sfc, level, Count::Simple);
            max_count = max_count.max(o.counts);
            assert!(o.counts <= 5);
            aligned += u64::from(o.aligned && k == 1);
            reverts[k] += u64::from(o.reverted);
            part2[k].0 += u64::from(c1.sfc.part2);
            let Some(v) = out else {
                part2[k].1 += u64::from(c1.sfc.part2);
                continue;
            };
            part2[k].1 += u64::from(v.sfc.part2);
            shared[k] += v.sfc.scfsi.iter().filter(|&&s| s).count() as u64;
            assert!(v.bits() <= c1.bits());
            assert_eq!(v.sfc.part2, rate::compress_shared(&v.sfc.sf, v.sfc.scfsi).1);
            assert_eq!(
                v.plan.bits,
                huffman::plan_block(&v.ix, 0, an.lay.block).unwrap().bits
            );
            assert_eq!((v.sfc.scale, v.sfc.preflag), (c0.sfc.scale, c0.sfc.preflag));
            let ds = decoder_steps(&c0.sfc, &v);
            for b in 0..21 {
                let band = an.lay.band(b);
                if !coded[b] {
                    assert!(band.clone().all(|i| v.ix[i] == 0), "zero stays zero");
                    continue;
                }
                assert!(band.clone().any(|i| v.ix[i] != 0), "coded stays coded");
                let e = v.sfc.exponent(v.gg, b);
                assert_eq!(ds[b], e, "decoder step");
                let st = step34(e);
                for i in band.clone() {
                    let q = quant(an.a[i], st).unwrap() as i32;
                    assert_eq!(v.ix[i], if an.x[i] < 0.0 { -q } else { q });
                }
                let e1 = c1.sfc.exponent(c1.gg, b);
                if level == SfSmooth::Equal {
                    assert_eq!(e, e1);
                } else if e > e1 {
                    let n = rate::band_noise_in(&an.x, &v.ix, e, &an.lay, b);
                    let n1 = rate::band_noise_in(&an.x, &c1.ix, e1, &an.lay, b);
                    assert!(n <= n1.max(mask[b]) * level.kappa().unwrap(), "noise rule");
                }
            }
            if level == SfSmooth::Equal {
                assert_eq!(v.ix, c1.ix);
            }
            for b in 0..21 {
                if v.sfc.scfsi[rate::scfsi_group(b)] {
                    assert_eq!(v.sfc.sf[b], c0.sfc.sf[b]);
                }
            }
        }
    }
    let rate = |k: usize| shared[k] as f64 / (4 * units) as f64;
    println!(
        "{units} real pairs ({aligned} aligned): shared groups Equal {:.3} ≤ Scfsi 0.5 {:.3} ≤ Scfsi 3 {:.3}; reverts {reverts:?}; part2 {:?}; counts ≤ {max_count}",
        rate(0),
        rate(1),
        rate(2),
        part2
    );
    assert!(units > 2000 && aligned > 100);
    assert!(rate(0) <= rate(1) && rate(1) <= rate(2) && rate(0) > 0.0);
}

/// 09 §6.5.3 on real granules: `init` (Clamp) is `cap_shift` with `L_max = 0`; `Lower{15}`
/// never makes a coded band coarser than `Clamp` and leaves no clamp when `L = D`;
/// `Lower{2}` leaves a clamp depth ≤ max(0, D − 2); short blocks are untouched.
#[test]
fn sf_cap_real_granules() {
    let mut r = Rng(0x05a3_cafe);
    let mut with_clamp = 0;
    for _ in 0..3000 {
        let Some([(an, mask, _), _]) = real_pair(&mut r) else {
            continue;
        };
        let c = rate::init(&an, &mask, 0);
        let l15 = rate::init_capped(&an, &mask, 0, Some(15));
        let l2 = rate::init_capped(&an, &mask, 0, Some(2));
        assert_eq!((c.scale, c.zero), (l15.scale, l15.zero));
        let g = if c.scale { 4 } else { 2 };
        let base = i32::from(c.gg0) - 210;
        let need: [Option<i32>; BANDS] = core::array::from_fn(|b| {
            (b < 21 && !c.zero[b]).then(|| ((base - c.e_star[b]).max(0) + g - 1) / g)
        });
        let s0 = rate::cap_shift(i32::from(c.gg0), g, &need, 0);
        assert_eq!(s0.sf[..21], c.sf[..21], "Clamp = 09 §5.2");
        with_clamp += u32::from(s0.clamped > 0);
        let s15 = rate::cap_shift(i32::from(c.gg0), g, &need, 15);
        let s2 = rate::cap_shift(i32::from(c.gg0), g, &need, 2);
        assert_eq!(i32::from(l15.gg0), i32::from(c.gg0) - g * s15.l);
        assert_eq!(l15.sf[..21], s15.sf[..21]);
        assert_eq!(i32::from(l2.gg0), i32::from(c.gg0) - g * s2.l);
        for b in 0..21 {
            if !c.zero[b] {
                let e_c = i32::from(c.gg0) - 210 - g * i32::from(c.sf[b]);
                let e_l = i32::from(l15.gg0) - 210 - g * i32::from(l15.sf[b]);
                assert!(e_l <= e_c, "never coarser than Clamp");
            }
        }
        if s15.l == s15.d {
            assert_eq!(s15.clamped, 0);
        }
        assert!(s2.depth <= (s2.d - 2).max(0));
    }
    println!("real granules with a clamp: {with_clamp}");
    assert!(with_clamp > 50);
    // Short blocks: `init_capped` = `init`.
    let mut x = [0f32; 576];
    for (i, v) in x.iter_mut().enumerate() {
        *v = ((i * 7919 % 113) as f32 - 56.0) * 1e-3 * if i % 3 == 0 { 1.0 } else { 1e-3 };
    }
    let lay = Layout::new(0, sori_mp3_core::BlockType::Short, [0; 3]);
    let an = Analysed::with_layout(&x, lay);
    let mask: [f32; MAX_BANDS] = core::array::from_fn(|b| an.energy[b] * 1e-4);
    assert_eq!(
        rate::init(&an, &mask, 0),
        rate::init_capped(&an, &mask, 0, Some(15))
    );
}

/// Validity of the values (09 §6.5.4 거절 row, value side).
#[test]
fn value_ranges() {
    for (v, ok) in [
        (SfSmooth::Off, true),
        (SfSmooth::Equal, true),
        (S5, true),
        (S30, true),
        (SfSmooth::Scfsi { margin_tenths: 0 }, false),
        (SfSmooth::Scfsi { margin_tenths: 10 }, false),
        (SfSmooth::Scfsi { margin_tenths: 255 }, false),
    ] {
        assert_eq!(v.is_valid(), ok, "{v:?}");
    }
    for (v, ok) in [
        (SfCap::Clamp, true),
        (SfCap::Lower { max_units: 2 }, true),
        (SfCap::Lower { max_units: 15 }, true),
        (SfCap::Lower { max_units: 0 }, false),
        (SfCap::Lower { max_units: 3 }, false),
        (SfCap::Lower { max_units: 16 }, false),
    ] {
        assert_eq!(v.is_valid(), ok, "{v:?}");
    }
    assert_eq!(S5.kappa(), Some(10f64.powf(0.05) as f32));
    assert_eq!(S30.kappa(), Some(10f64.powf(0.3) as f32));
}

// ---------------------------------------------------------------------------------------
// Streams.

mod streams {
    use super::*;
    use crate::bandwidth::BandHysteresis;
    use crate::holefill::HfHoleFill;
    use crate::hull::{HullGg1, QuantSearch};
    use crate::sfrepr::SfRepr;
    use crate::stereo::MsStereo;
    use crate::stream::{encode_to_vec, Encoder, EncoderConfig, Feature, InfoTagMode};
    use crate::EncodeError;
    use sori_mp3_core::tables::ISO_BIG_VALUE_TABLES;
    use sori_mp3_core::{BlockType, FrameIter, SideInfo};
    use sori_mp3_dec::granule::decode_main_data;
    use sori_mp3_dec::reservoir::{Assembled, BitReservoir};
    use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};

    pub(super) fn log_on() {
        smooth::LOG.with(|l| *l.borrow_mut() = Some(Vec::new()));
        smooth::KEPT.with(|l| *l.borrow_mut() = Some(Vec::new()));
        smooth::CAP.with(|c| *c.borrow_mut() = [0; 5]);
    }

    pub(super) fn log_take() -> (Vec<Outcome>, Vec<(Scalefac, Coded)>, [u64; 5]) {
        (
            smooth::LOG.with(|l| l.borrow_mut().take().unwrap_or_default()),
            smooth::KEPT.with(|l| l.borrow_mut().take().unwrap_or_default()),
            smooth::CAP.with(|c| *c.borrow()),
        )
    }

    /// Interleaved test input: the broadband stereo signal of T-26 (mono: its left channel).
    pub(super) fn input(fs: u32, nch: u8, ms: usize) -> Vec<f32> {
        let st = crate::e05c_tests::t26_signal(fs as usize * ms / 1000, fs);
        if nch == 2 {
            st
        } else {
            st.iter().step_by(2).copied().collect()
        }
    }

    pub(super) fn cfg(
        fs: u32,
        nch: u8,
        kbps: u16,
        q: QuantSearch,
        s: SfSmooth,
        c: SfCap,
    ) -> EncoderConfig {
        let mut e = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
        // E-06f (D-0172): written before the `MsRule` + α ½ default.
        e.overrides.ms_stereo = crate::MsStereo::LrOnly;
        e.overrides.quant_shape = crate::QuantShape::Mask;
        e.overrides.quant_search = q;
        if q == QuantSearch::Hull {
            e.overrides.hull_gg1 = HullGg1::Search;
        }
        e.overrides.sf_smooth = s;
        e.overrides.sf_cap = c;
        e
    }

    /// Per frame: header, side info and the decoded main data (our decoder's reservoir).
    pub(super) fn frames(mp3: &[u8]) -> Vec<(SideInfo, sori_mp3_dec::granule::FrameMainData)> {
        let mut res = BitReservoir::new();
        let mut out = Vec::new();
        for f in FrameIter::new(mp3).skip(1) {
            let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
            let Ok(Assembled::Ready(main)) = res.push(&f.header, f.bytes, &si) else {
                panic!("main data not ready");
            };
            let md = decode_main_data(&f.header, &si, &main, &ISO_BIG_VALUE_TABLES);
            assert!(!md.corrupt);
            out.push((si, md));
        }
        out
    }

    /// What a stream check found.
    #[derive(Default, Debug, Clone, Copy)]
    pub(super) struct Found {
        /// Granule-1 rows (long, both granules long) and those with an scfsi bit.
        pub rows: u64,
        pub scfsi_rows: u64,
        /// Smoothed units matched in the stream and checked step by step.
        pub matched: u64,
    }

    /// Encode, then: deterministic; our decoder conceals nothing and gives N samples;
    /// `part2_3_length` ≤ 4095 and = the bits the decoder read; scfsi only with two long
    /// granules of the same (scale, preflag), shared bands not sent (09 §6.5.4 문법); every
    /// smoothed unit's decoder steps (granule 0's values copied) = the encoder's, and its ix
    /// = the decoded ones (왕복); the hull budget and the gain path's (test-build asserts in
    /// the frame coder). `steps`: also push sizes 1/577/8195 (결정성).
    pub(super) fn check(
        c: EncoderConfig,
        pcm: &[f32],
        steps: bool,
        what: &str,
    ) -> (Vec<u8>, Found) {
        let nch = usize::from(c.channels);
        log_on();
        let mp3 = encode_to_vec(c, pcm).unwrap();
        let (_, kept, _) = log_take();
        assert_eq!(mp3, encode_to_vec(c, pcm).unwrap(), "{what}: deterministic");
        let mut enc = Encoder::new(c).unwrap();
        enc.push(pcm).unwrap();
        enc.flush().unwrap();
        let co = enc.coder_mut();
        assert!(
            co.hull_log.iter().all(|s| s.used <= s.budget),
            "{what}: budget"
        );
        if steps {
            for step in [1usize, 577, 8195] {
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
        let mut found = Found::default();
        let mut used = alloc::vec![false; kept.len()];
        for (si, md) in frames(&mp3) {
            for ch in 0..nch {
                for gr in 0..2 {
                    let g = &si.gr[gr][ch];
                    assert!(g.part2_3_length <= 4095);
                    assert_eq!(
                        md.granules[gr][ch].bits_used, g.part2_3_length,
                        "{what}: part2_3_length = the bits written"
                    );
                }
                let (g0, g1) = (&si.gr[0][ch], &si.gr[1][ch]);
                let long = |g: &sori_mp3_core::GranuleChannel| {
                    !(g.window_switching_flag && g.block_type == BlockType::Short)
                };
                let sc = si.scfsi[ch];
                if long(g0) && long(g1) {
                    found.rows += 1;
                }
                if sc == [false; 4] {
                    continue;
                }
                found.scfsi_rows += 1;
                assert!(long(g0) && long(g1), "{what}: scfsi with a SHORT granule");
                assert_eq!(
                    (g0.scalefac_scale, g0.preflag),
                    (g1.scalefac_scale, g1.preflag),
                    "{what}: scfsi with another representation"
                );
                // Bits of part 2 = the sent bands only.
                let s = &md.granules[1][ch].scalefac;
                let p2: u32 = (0..21)
                    .filter(|&b| !sc[rate::scfsi_group(b)])
                    .map(|b| u32::from(s.slen[usize::from(b >= 11)]))
                    .sum();
                let ix: [i32; 576] = core::array::from_fn(|i| i32::from(md.granules[1][ch].is[i]));
                assert!(p2 <= u32::from(g1.part2_3_length));
                // Step round trip of a smoothed unit (matched by gain and values).
                let gg = i32::from(g1.global_gain);
                let Some(k) =
                    (0..kept.len()).find(|&k| !used[k] && kept[k].1.gg == gg && kept[k].1.ix == ix)
                else {
                    continue; // the hull path's strict 09 §6.5 sharing
                };
                used[k] = true;
                found.matched += 1;
                let (r0, u) = &kept[k];
                let g = if g1.scalefac_scale { 4 } else { 2 };
                let lay = Layout::long(c_row(c.sample_rate));
                for b in 0..21 {
                    if sc[rate::scfsi_group(b)] {
                        assert_eq!(s.l[b], r0.sf[b], "{what}: copied value");
                    }
                    if lay.band(b).any(|i| u.ix[i] != 0) {
                        let pre = if g1.preflag { i32::from(PRETAB[b]) } else { 0 };
                        let dec = gg - 210 - g * (i32::from(s.l[b]) + pre);
                        assert_eq!(dec, u.sfc.exponent(gg, b), "{what}: step b{b}");
                    }
                }
            }
        }
        (mp3, found)
    }

    fn c_row(fs: u32) -> usize {
        crate::encoder::Config::new(1, fs, 128).unwrap().sfb_row
    }

    const LEVELS: [SfSmooth; 3] = [SfSmooth::Equal, S5, S30];

    /// 09 §6.5.4 문법·왕복·예산·결정성: `Equal`/`Scfsi{5}`/`Scfsi{30}` × `Gain`/`Hull + Search`
    /// × 64/128 × mono/stereo × 44.1/48/32 kHz (blocks on, the default), with `Lower{15}`
    /// on half of them; ffmpeg decodes a subset.
    #[test]
    fn streams_are_valid() {
        let mut tot = [Found::default(); 2];
        for (qi, q) in [QuantSearch::Gain, QuantSearch::Hull]
            .into_iter()
            .enumerate()
        {
            for fs in [44_100u32, 48_000, 32_000] {
                for nch in [1u8, 2] {
                    let pcm = input(fs, nch, 700);
                    for kbps in [64u16, 128] {
                        for (li, s) in LEVELS.into_iter().enumerate() {
                            let cap = if li == 1 {
                                SfCap::Lower { max_units: 15 }
                            } else {
                                SfCap::Clamp
                            };
                            let c = cfg(fs, nch, kbps, q, s, cap);
                            let what = std::format!("{q:?} {fs} {nch} {kbps} {s:?} {cap:?}");
                            let steps = fs == 44_100 && nch == 2 && kbps == 64;
                            let (mp3, f) = check(c, &pcm, steps, &what);
                            tot[qi].rows += f.rows;
                            tot[qi].scfsi_rows += f.scfsi_rows;
                            tot[qi].matched += f.matched;
                            if fs == 44_100 && kbps == 64 {
                                let name = std::format!("e05h-{qi}-{nch}-{li}.mp3");
                                if let Some(y) = crate::e04_tests::ffmpeg_decode(&mp3, &name) {
                                    assert!(!y.is_empty(), "{what}: ffmpeg");
                                }
                            }
                        }
                    }
                }
            }
        }
        println!("Gain {:?}\nHull {:?}", tot[0], tot[1]);
        for t in tot {
            assert!(t.scfsi_rows > 100 && t.matched > 100, "{t:?}");
        }
    }

    /// 09 §6.5.4 기본 바이트 불변: `Off`·`Clamp` set explicitly = the default bytes, `Gain`
    /// and `Hull` × 64/128 × mono/stereo (the fingerprint tests cover both builds).
    #[test]
    fn off_clamp_is_default() {
        for nch in [1u8, 2] {
            let pcm = input(44_100, nch, 500);
            for q in [QuantSearch::Gain, QuantSearch::Hull] {
                for kbps in [64u16, 128] {
                    let mut d = EncoderConfig::cbr(44_100, nch, kbps)
                        .with_output_rate(crate::RateSelect::Input);
                    d.overrides.quant_search = q;
                    // E-06f: `cfg` pins the default before D-0172 (`LrOnly`, α 1).
                    d.overrides.ms_stereo = crate::MsStereo::LrOnly;
                    d.overrides.quant_shape = crate::QuantShape::Mask;
                    let c = cfg(44_100, nch, kbps, q, SfSmooth::Off, SfCap::Clamp);
                    let mut c = c;
                    c.overrides.hull_gg1 = d.overrides.hull_gg1;
                    assert_eq!(
                        encode_to_vec(c, &pcm).unwrap(),
                        encode_to_vec(d, &pcm).unwrap(),
                        "{q:?} {nch} {kbps}"
                    );
                }
            }
        }
    }

    /// 09 §6.5.4 거절: LSF (24 kHz) with any non-default value, out-of-range values.
    /// (`Quantiser::Flat` is not reachable from `EncoderConfig` — internal `Config.rate` only —
    /// and its path returns before any smoothing: [`flat_quantiser_untouched`].)
    #[test]
    fn refused() {
        let lsf = |s: SfSmooth, c: SfCap| {
            let mut e =
                EncoderConfig::cbr(24_000, 2, 64).with_output_rate(crate::RateSelect::Input);
            e.overrides.sf_smooth = s;
            e.overrides.sf_cap = c;
            Encoder::new(e).err()
        };
        let un = |f| Some(EncodeError::Unsupported(f));
        for s in LEVELS {
            assert_eq!(lsf(s, SfCap::Clamp), un(Feature::SfSmoothLsf));
        }
        assert_eq!(
            lsf(SfSmooth::Off, SfCap::Lower { max_units: 2 }),
            un(Feature::SfSmoothLsf)
        );
        assert_eq!(lsf(SfSmooth::Off, SfCap::Clamp), None);
        for (s, c) in [
            (SfSmooth::Scfsi { margin_tenths: 4 }, SfCap::Clamp),
            (SfSmooth::Scfsi { margin_tenths: 31 }, SfCap::Clamp),
            (SfSmooth::Off, SfCap::Lower { max_units: 1 }),
            (SfSmooth::Equal, SfCap::Lower { max_units: 16 }),
        ] {
            let mut e =
                EncoderConfig::cbr(44_100, 2, 128).with_output_rate(crate::RateSelect::Input);
            e.overrides.sf_smooth = s;
            e.overrides.sf_cap = c;
            assert_eq!(
                Encoder::new(e).err(),
                un(Feature::SfSmoothRange),
                "{s:?} {c:?}"
            );
            assert_eq!(lsf(s, c), un(Feature::SfSmoothRange), "range first");
        }
    }

    /// The flat quantiser (sf ≡ 0, internal) never reaches the smoothing or the shift: the
    /// same bytes with `sf_smooth`/`sf_cap` set on the internal configuration.
    #[test]
    fn flat_quantiser_untouched() {
        use crate::encoder::{FrameEncoder, Quantiser};
        let pcm = input(44_100, 2, 300);
        let run = |s: SfSmooth, c: SfCap| {
            let mut cfg = crate::encoder::Config::new(2, 44_100, 128).unwrap();
            cfg.rate = Quantiser::Flat;
            cfg.sf_smooth = s;
            cfg.sf_cap = c;
            let mut fe = FrameEncoder::new(cfg);
            let mut out = Vec::new();
            let spf = 1152 * 2;
            for f in pcm.chunks_exact(spf) {
                fe.encode_frame(f, &mut out);
            }
            out
        };
        let base = run(SfSmooth::Off, SfCap::Clamp);
        assert!(!base.is_empty());
        assert_eq!(base, run(S30, SfCap::Lower { max_units: 15 }));
    }

    /// 09 §6.5.4 조합: with `hf_hole_fill = On`, `sf_repr = Bits`, `ms_stereo = MsHull`,
    /// `band_hysteresis` and `Hull` together — budget, 4095, decode, scfsi syntax, step round
    /// trip and determinism hold.
    #[test]
    fn combinations_are_valid() {
        let pcm = input(44_100, 2, 1000);
        let mut f = Found::default();
        for q in [QuantSearch::Gain, QuantSearch::Hull] {
            for kbps in [64u16, 128] {
                let variants: [(&str, fn(&mut EncoderConfig)); 5] = [
                    ("Bits", |c| c.overrides.sf_repr = SfRepr::Bits),
                    ("fill", |c| {
                        c.overrides.hf_hole_fill = HfHoleFill::On { t_db: 6 }
                    }),
                    ("MsHull", |c| c.overrides.ms_stereo = MsStereo::MsHull),
                    ("MsAlways+fill", |c| {
                        c.overrides.ms_stereo = MsStereo::MsAlways;
                        c.overrides.hf_hole_fill = HfHoleFill::On { t_db: 0 };
                    }),
                    ("all", |c| {
                        c.overrides.sf_repr = SfRepr::Bits;
                        c.overrides.hf_hole_fill = HfHoleFill::On { t_db: 6 };
                        c.overrides.ms_stereo = MsStereo::MsHull;
                        c.overrides.band_hysteresis = BandHysteresis::Audible;
                        c.overrides.sf_cap = SfCap::Lower { max_units: 2 };
                    }),
                ];
                for (name, v) in variants {
                    for s in [SfSmooth::Equal, S5] {
                        let mut c = cfg(44_100, 2, kbps, q, s, SfCap::Clamp);
                        v(&mut c);
                        let (_, x) = check(
                            c,
                            &pcm,
                            name == "all",
                            &std::format!("{q:?} {kbps} {name} {s:?}"),
                        );
                        f.scfsi_rows += x.scfsi_rows;
                        f.matched += x.matched;
                    }
                }
            }
        }
        println!("{f:?}");
        assert!(f.matched > 100);
    }

    /// `sf_smooth` with a forced block sequence of SHORT, START and STOP granules: never an
    /// scfsi bit next to a SHORT granule (checked in [`check`]); START/STOP pairs are long
    /// and may share.
    #[test]
    fn short_granules_untouched() {
        use sori_mp3_core::BlockType::{Normal as N, Short as S, Start as A, Stop as P};
        let pat = [N, A, S, P, A, S, S, P, N, N, A, P, A, P];
        let seq: Vec<BlockType> = pat.iter().copied().cycle().take(400).collect();
        let seq: &'static [BlockType] = Vec::leak(seq);
        let pcm = input(44_100, 2, 400);
        for q in [QuantSearch::Gain, QuantSearch::Hull] {
            let mut c = cfg(44_100, 2, 64, q, S30, SfCap::Clamp);
            c.overrides.block_sequence = Some(seq);
            let (mp3, f) = check(c, &pcm, false, "forced");
            let short = frames(&mp3)
                .iter()
                .filter(|(si, _)| si.gr.iter().any(|g| g[0].block_type == BlockType::Short))
                .count();
            println!("{q:?}: frames with SHORT {short}, {f:?}");
            assert!(short > 5 && f.scfsi_rows > 0 && f.rows < 2 * frames(&mp3).len() as u64);
        }
    }

    /// 09 §6.5.4 `sf_cap` on streams: with `Lower{15}` the long granules' clamps are only
    /// those `⌊gg0/g⌋` or `L_max` left (`init` record: clamps fall from `Clamp`'s).
    #[test]
    fn sf_cap_streams() {
        let pcm = input(44_100, 2, 1000);
        let mut rows = Vec::new();
        for cap in [
            SfCap::Clamp,
            SfCap::Lower { max_units: 2 },
            SfCap::Lower { max_units: 15 },
        ] {
            for q in [QuantSearch::Gain, QuantSearch::Hull] {
                log_on();
                let c = cfg(44_100, 2, 64, q, SfSmooth::Off, cap);
                let _ = encode_to_vec(c, &pcm).unwrap();
                let (_, _, t) = log_take();
                rows.push((cap, q, t));
                let _ = check(c, &pcm, false, &std::format!("{cap:?} {q:?}"));
            }
        }
        for (cap, q, t) in &rows {
            println!(
                "{cap:?} {q:?}: long inits {} clamped bands {} ΣL {} granules with a clamp {}",
                t[0], t[1], t[2], t[3]
            );
        }
        assert!(rows.iter().all(|r| r.2[4] == 0), "a clamp left with L = D");
        let clamp: u64 = rows
            .iter()
            .filter(|r| r.0 == SfCap::Clamp)
            .map(|r| r.2[3])
            .sum();
        let l15: u64 = rows
            .iter()
            .filter(|r| r.0 == SfCap::Lower { max_units: 15 })
            .map(|r| r.2[3])
            .sum();
        assert!(
            clamp > 0 && l15 < clamp / 4,
            "granules with a clamp {clamp} → {l15}"
        );
    }
}

// ---------------------------------------------------------------------------------------
// Measurement (task E-05h `## 결과`).

mod report {
    use super::streams::{frames, log_on, log_take};
    use super::*;
    use crate::e04b_tests::corpus;
    use crate::hull::{HullGg1, QuantSearch};
    use crate::stream::{Encoder, EncoderConfig};
    use sori_mp3_core::{BlockType, FrameIter};

    /// Totals of one variant over the corpus.
    #[derive(Default, Clone)]
    struct Tot {
        secs: f64,
        time: f64,
        gr1_rows: u64,
        scfsi_rows: u64,
        long_rows: u64,
        cap_cells: u64,
        part2: u64,
        part23: u64,
        capacity: u64,
        calls: u64,
        reverted: u64,
        groups: [u64; 3],
        counts: u64,
        count_max: u32,
        inits: u64,
        clamped: u64,
    }

    fn run(
        fs: u32,
        nch: usize,
        x: &[f32],
        kbps: u16,
        q: QuantSearch,
        s: SfSmooth,
        c: SfCap,
        t: &mut Tot,
    ) {
        let mut e =
            EncoderConfig::cbr(fs, nch as u8, kbps).with_output_rate(crate::RateSelect::Input);
        e.overrides.quant_search = q;
        if q == QuantSearch::Hull {
            e.overrides.hull_gg1 = HullGg1::Search;
        }
        e.overrides.sf_smooth = s;
        e.overrides.sf_cap = c;
        e.info_tag = crate::stream::InfoTagMode::Placeholder; // `frames` skips the tag frame
        log_on();
        let start = std::time::Instant::now();
        let mut enc = Encoder::new(e).unwrap();
        enc.push(x).unwrap();
        enc.flush().unwrap();
        let mut mp3 = Vec::new();
        enc.drain_into(&mut mp3);
        t.time += start.elapsed().as_secs_f64();
        t.secs += x.len() as f64 / nch as f64 / f64::from(fs);
        let (outs, _, cap) = log_take();
        for o in outs {
            t.calls += 1;
            t.reverted += u64::from(o.reverted);
            for k in 0..3 {
                t.groups[k] += u64::from(o.groups[k]);
            }
            t.counts += u64::from(o.counts);
            t.count_max = t.count_max.max(o.counts);
        }
        t.inits += cap[0];
        t.clamped += cap[1];
        let over = crate::encoder::Config::new(nch as u8, fs, kbps)
            .unwrap()
            .overhead();
        for f in FrameIter::new(&mp3).skip(1) {
            t.capacity += 8 * (f.bytes.len() - over) as u64;
        }
        for (si, md) in frames(&mp3) {
            for ch in 0..nch {
                t.gr1_rows += 1;
                t.scfsi_rows += u64::from(si.scfsi[ch] != [false; 4]);
                for gr in 0..2 {
                    let g = &si.gr[gr][ch];
                    let s = &md.granules[gr][ch].scalefac;
                    t.part23 += u64::from(g.part2_3_length);
                    let short = g.window_switching_flag && g.block_type == BlockType::Short;
                    if short {
                        t.part2 += 18 * u64::from(s.slen[0]) + 18 * u64::from(s.slen[1]);
                        continue;
                    }
                    t.long_rows += 1;
                    let shared = if gr == 1 { si.scfsi[ch] } else { [false; 4] };
                    for b in 0..21 {
                        let sl = u64::from(s.slen[usize::from(b >= 11)]);
                        if !shared[rate::scfsi_group(b)] {
                            t.part2 += sl;
                        }
                        let max = if b < 11 { 15 } else { 7 };
                        t.cap_cells += u64::from(s.l[b] >= max);
                    }
                }
            }
        }
    }

    /// Task E-05h `## 결과` measurement (09 §6.5.4 위생 지표, enc side): T-04c 24 items ×
    /// CBR 64/96/128, current defaults (blocks on + G 15), branches ①–⑦ on `Gain` (main) and
    /// ①②③④⑥ on `Hull + Search` (side): scfsi rate, sf-cap cell ratio (long), part-2 share,
    /// stuffing/capacity, shared groups equal/coarser/finer, reverts per call, `count_bits` per
    /// unit (mean/max), clamped bands per long `init`, real-time factor.
    /// `cargo test --release -p sori-mp3-enc --features experiments --lib e05h_report -- --ignored --nocapture`
    #[test]
    #[ignore = "needs the T-04c corpus under refs/"]
    fn e05h_report() {
        let items = corpus();
        assert!(!items.is_empty(), "no corpus under refs/");
        println!("items {}", items.len());
        println!("path kbps # branch            scfsi%  cap%   part2%  stuff%  calls  revert%  groups eq/coarse/fine  counts mean/max  clamp/init  ×rt");
        let l2 = SfCap::Lower { max_units: 2 };
        let l15 = SfCap::Lower { max_units: 15 };
        let branches = [
            ("①", SfSmooth::Off, SfCap::Clamp, true),
            ("②", SfSmooth::Equal, SfCap::Clamp, true),
            ("③", S5, SfCap::Clamp, true),
            ("④", S30, SfCap::Clamp, true),
            ("⑤", SfSmooth::Off, l2, false),
            ("⑥", SfSmooth::Off, l15, true),
            ("⑦", S5, l15, false),
        ];
        for q in [QuantSearch::Gain, QuantSearch::Hull] {
            for kbps in [64u16, 96, 128] {
                for (n, s, c, side) in branches {
                    if q == QuantSearch::Hull && !side {
                        continue;
                    }
                    let mut t = Tot::default();
                    for (_, fs, nch, x) in &items {
                        run(*fs, *nch, x, kbps, q, s, c, &mut t);
                    }
                    let pct = |a: u64, b: u64| 100.0 * a as f64 / b.max(1) as f64;
                    let name = std::format!("{s:?}/{c:?}")
                        .replace("Scfsi { margin_tenths: ", "S")
                        .replace("Lower { max_units: ", "L")
                        .replace(" }", "");
                    println!(
                        "{:4} {kbps:4} {n} {name:16} {:6.2} {:6.3} {:6.2} {:6.2} {:6} {:7.1}  {:7}/{:6}/{:6}  {:6.2}/{}  {:9.3}  {:5.1}",
                        if q == QuantSearch::Gain { "Gain" } else { "Hull" },
                        pct(t.scfsi_rows, t.gr1_rows),
                        pct(t.cap_cells, 21 * t.long_rows),
                        pct(t.part2, t.part23),
                        100.0 - pct(t.part23, t.capacity),
                        t.calls,
                        pct(t.reverted, t.calls),
                        t.groups[0],
                        t.groups[1],
                        t.groups[2],
                        t.counts as f64 / t.calls.max(1) as f64,
                        t.count_max,
                        t.clamped as f64 / t.inits.max(1) as f64,
                        t.secs / t.time,
                    );
                }
            }
        }
    }
}
