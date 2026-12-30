//! Task E-05j: `quant_search = IsoLoop` (design 09 §6.9 — ISO/IEC 11172-3 Annex C loops,
//! measurement only) and the `Quantiser::Flat` experiment override (R-CR-F1 §4, V14).
//!
//! 09 §6.9 enc 시험 계획: ① default bytes (the existing fingerprint tests in both builds —
//! `e09a_default_md5`, `e04g_default`, … — plus [`flat_override_default_bytes`]), ② absent
//! without the feature (commands in the task's `## 결과`), ③ [`roundtrip_steps`] ④
//! [`loop_properties`] ⑤ [`roundtrip_steps`] (budget, 4095, 8206) ⑥ [`scfsi_hand`] ⑦
//! [`refused`] ⑧ [`deterministic`]. The script examples A, B, B′, C of
//! `verify_iso_loop.py`: [`toy_examples`], [`toy_example_c`].

#![allow(
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    clippy::items_after_statements,
    clippy::doc_markdown
)]

extern crate std;

use alloc::vec::Vec;

use sori_mp3_core::tables::{ISO_BIG_VALUE_TABLES, PRETAB};
use sori_mp3_core::{BlockType, FrameIter, SideInfo};
use sori_mp3_dec::granule::decode_main_data;
use sori_mp3_dec::reservoir::{Assembled, BitReservoir};
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};

use crate::encoder::Quantiser;
use crate::huffman::HuffPlan;
use crate::iso_loop::{self, Call, Gr0, IsoParts, Logged, Stop, N_OUT};
use crate::rate::{self, Analysed, Layout, MAX_BANDS};
use crate::stream::{Encoder, EncoderConfig, Feature, InfoTagMode};
use crate::{EncodeError, GgSearch, HfHoleFill, MsStereo, QuantSearch, SfCap, SfRepr, SfSmooth};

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

mod toy;

/// One inner call of the script's trace.
pub(super) struct ToyCall {
    pub gg: i32,
    pub sf_sum: u32,
    pub scale: bool,
    pub pre: bool,
    pub over: &'static [usize],
    pub bits: u32,
}

/// A toy granule of `verify_iso_loop.py` and the script's result.
pub(super) struct Toy {
    pub budget: u32,
    pub stop: &'static str,
    pub gg: i32,
    pub scale: bool,
    pub pre: bool,
    pub bits: u32,
    pub sf: &'static [u8],
    pub calls: &'static [ToyCall],
    pub x: &'static [f32],
    pub mask: &'static [f32],
}

/// The script's toy part 3 over all 576 lines: 1 bit per zero line, `2·bitlen(|ix|) + 1`
/// otherwise.
#[allow(clippy::unnecessary_wraps)] // the `plan` hook's signature
fn toy_plan(ix: &[i32; 576]) -> Option<HuffPlan> {
    let bits = ix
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

fn toy_input(t: &Toy) -> (Analysed, [f32; MAX_BANDS]) {
    let x: [f32; 576] = core::array::from_fn(|i| t.x[i]);
    let an = Analysed::with_layout(&x, Layout::long(0));
    let mask = core::array::from_fn(|b| if b < 21 { t.mask[b] } else { f32::INFINITY });
    (an, mask)
}

fn stop_name(s: Stop) -> &'static str {
    match s {
        Stop::C => "c",
        Stop::A => "a",
        Stop::B => "b",
        Stop::Time => "time",
        Stop::NoFit => "no-fit",
        Stop::Zero => "zero",
    }
}

/// Run a toy granule and compare call by call with the script.
fn run_toy(t: &Toy, gr0: Option<(&Gr0, [bool; 4])>) -> (iso_loop::Out, Vec<Call>) {
    let (an, mask) = toy_input(t);
    let mut tr = Vec::new();
    let out = iso_loop::unit_with(
        &an,
        &mask,
        t.budget,
        gr0,
        IsoParts::Full,
        &mut toy_plan,
        Some(&mut tr),
    );
    assert_eq!(tr.len(), t.calls.len(), "calls");
    for (k, (c, e)) in tr.iter().zip(t.calls).enumerate() {
        let over: Vec<usize> = (0..21).filter(|&b| c.over[b]).collect();
        let sf_sum: u32 = c.sf[..21].iter().map(|&v| u32::from(v)).sum();
        assert_eq!(
            (c.gg, sf_sum, c.scale, c.preflag, &over[..], c.bits),
            (e.gg, e.sf_sum, e.scale, e.pre, e.over, e.bits),
            "call {}",
            k + 1
        );
    }
    let c = out.coded.unwrap();
    assert_eq!(stop_name(out.stop), t.stop);
    assert_eq!(
        (
            i32::from(c.gg),
            &c.sfc.sf[..21],
            c.sfc.scale,
            c.sfc.preflag,
            c.bits()
        ),
        (t.gg, t.sf, t.scale, t.pre, t.bits)
    );
    (out, tr)
}

/// 09 §6.9 예 A, B, B′ (`verify_iso_loop.py` 1, 2, 2′): stop reason, inner calls, the gain,
/// scalefactors, bands over and bits of every call as the script — and the table's prose.
#[test]
fn toy_examples() {
    // A: sfb 8 alone over at calls 1–2, resolved at call 3 (sf₈ = 2), stop (c).
    let (out, tr) = run_toy(&toy::EX_A, None);
    assert_eq!((out.stop, out.calls), (Stop::C, 3));
    assert!(tr.iter().all(|c| c.gg == 230));
    assert_eq!(out.coded.unwrap().sfc.sf[8], 2);
    // B: 6 calls, gg 239 → 251, still 21 bands over, preflag 1, stop (a).
    let (out, tr) = run_toy(&toy::EX_B, None);
    assert_eq!((out.stop, out.calls), (Stop::A, 6));
    assert_eq!((tr[0].gg, tr[5].gg), (239, 251));
    assert_eq!(tr[5].over.iter().filter(|&&o| o).count(), 21);
    assert!(out.coded.unwrap().sfc.preflag && !tr[0].preflag && tr[1].preflag);
    // B′: sf 0 → 15 at scale 0 (calls 1–16), 8 at scale 1 (call 17), 15 (call 24), stop (b).
    let (out, tr) = run_toy(&toy::EX_B2, None);
    assert_eq!((out.stop, out.calls), (Stop::B, 24));
    assert_eq!((tr[15].sf[3], tr[15].scale), (15, false));
    assert_eq!((tr[16].sf[3], tr[16].scale), (8, true));
    assert_eq!((tr[23].sf[3], tr[23].scale), (15, true));
    assert_eq!((tr[0].gg, tr[23].gg), (232, 239));
    assert!(tr.windows(2).all(|w| w[0].gg <= w[1].gg));
}

/// 09 §6.9 예 C (`verify_iso_loop.py` 3): granule 0 turns preflag on after call 1 and stops
/// (c) after 9 calls; granule 1 (× 1.1) shares all four groups by the C.1.5.4.2.3 decision,
/// takes scale/preflag/sf from granule 0, one call, part 2 = 0, decoder steps = encoder's.
#[test]
fn toy_example_c() {
    let (o0, tr0) = run_toy(&toy::EX_C0, None);
    assert_eq!((o0.stop, o0.calls), (Stop::C, 9));
    assert!(!tr0[0].preflag && tr0[1].preflag);
    let c0 = o0.coded.unwrap();
    let g0 = Gr0 {
        sf: c0.sfc.sf,
        scale: c0.sfc.scale,
        preflag: c0.sfc.preflag,
    };
    let (an0, m0) = toy_input(&toy::EX_C0);
    let (an1, m1) = toy_input(&toy::EX_C1);
    let sc = iso_loop::scfsi_decision(&an0.lay, &an0.x, &an1.x, &m0, &m1);
    assert_eq!(sc, [true; 4]);
    let (o1, tr1) = run_toy(&toy::EX_C1, Some((&g0, sc)));
    let c1 = o1.coded.unwrap();
    assert_eq!(o1.calls, 1);
    assert!(tr1.iter().all(|c| c.sf == c0.sfc.sf));
    assert_eq!((c1.sfc.part2, c1.sfc.scfsi), (0, [true; 4]));
    assert_eq!(
        (c1.sfc.scale, c1.sfc.preflag),
        (c0.sfc.scale, c0.sfc.preflag)
    );
    let dec = decoder_steps_long(i32::from(c1.gg), &c1.sfc, Some(&g0));
    for (b, &d) in dec.iter().enumerate() {
        assert_eq!(d, c1.sfc.exponent(i32::from(c1.gg), b));
    }
}

/// Steps a decoder rebuilds for a long unit: shared groups take granule 0's values.
fn decoder_steps_long(gg: i32, sfc: &rate::Scalefac, gr0: Option<&Gr0>) -> [i32; 22] {
    let g = if sfc.scale { 4 } else { 2 };
    core::array::from_fn(|b| {
        if b == 21 {
            return gg - 210;
        }
        let sf = match gr0 {
            Some(g0) if sfc.scfsi[rate::scfsi_group(b)] => g0.sf[b],
            _ => sfc.sf[b],
        };
        let pre = if sfc.preflag { PRETAB[b] } else { 0 };
        gg - 210 - g * (i32::from(sf) + i32::from(pre))
    })
}

/// A deterministic generator (no `rand` dependency).
struct Lcg(u64);

impl Lcg {
    #[allow(clippy::cast_precision_loss)] // 24 bits
    fn unit(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 40) as f32) / 16_777_216.0
    }
    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.unit()
    }
}

/// A random granule of layout `lay`: band levels (dB) with a tilt, random signs; masks
/// `SMR` 0–18 dB under the band energy (the script's `signal`, our bands).
fn random_unit(r: &mut Lcg, lay: Layout, base: f32, tilt: f32) -> (Analysed, [f32; MAX_BANDS]) {
    let mut x = [0.0f32; 576];
    let mut mask = [0.0f32; MAX_BANDS];
    for b in 0..lay.bands() {
        let pos = if lay.is_short() { b / 3 } else { b };
        #[allow(clippy::cast_precision_loss)] // < 40
        let lvl = base - tilt * pos as f32 + r.range(-6.0, 6.0);
        let amp = 10f32.powf(lvl / 20.0) / 32768.0;
        let mut e = 0.0f32;
        for i in lay.band(b) {
            let s = if r.unit() < 0.5 { -1.0 } else { 1.0 };
            x[i] = s * amp * r.range(0.3, 1.0);
            e += x[i] * x[i];
        }
        mask[b] = e * 10f32.powf(-r.range(0.0, 18.0) / 10.0);
    }
    let an = Analysed::with_layout(&x, lay);
    (an, mask)
}

/// 09 §6.9 ④ with the real bit count (`plan_block`, `Simple`) on random long and short
/// granules (pairs for `scfsi`): output = the last inner call's (gg, sf, scale, preflag);
/// part 2 + part 3 < B; gg never falls between calls; sf ≤ 15/7; calls ≤ 64; the stop agrees
/// with the standard's condition (c: nothing over in the output; a: every amplifiable band
/// amplified; b: a band at its limit and over); granule 1's shared bands = granule 0's,
/// scale/preflag the same, never amplified; preflag only switched on after call 1.
#[test]
#[allow(clippy::too_many_lines)]
fn loop_properties() {
    let mut r = Lcg(0x05_0a_15_10);
    let mut stops = [0u32; 6];
    let mut shared_units = 0;
    let mut short_units = 0;
    for k in 0..600u32 {
        let row = (k % 3) as usize;
        let short = k % 5 == 4;
        let lay = if short {
            #[allow(clippy::cast_possible_truncation)] // < 8
            let sbg = [(k % 3) as u8, 0, (k % 2) as u8];
            Layout::new(row, BlockType::Short, sbg)
        } else {
            Layout::long(row)
        };
        let base = r.range(40.0, 90.0);
        let tilt = r.range(0.5, 2.5);
        let (an0, m0) = random_unit(&mut r, lay, base, tilt);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let budget = r.range(300.0, 3600.0) as u32;
        let (an1, m1) = if r.unit() < 0.5 {
            // A similar granule 1 (sharing likely).
            let s = r.range(0.8, 1.25);
            let x1: [f32; 576] = core::array::from_fn(|i| an0.x[i] * s);
            let m1: [f32; MAX_BANDS] = core::array::from_fn(|b| m0[b] * s * s);
            (Analysed::with_layout(&x1, lay), m1)
        } else {
            let b1 = base + r.range(-30.0, 30.0);
            random_unit(&mut r, lay, b1, tilt)
        };
        let mut plan = |ix: &[i32; 576]| crate::huffman::plan_block(ix, row, lay.block);
        let mut tr0 = Vec::new();
        let o0 = iso_loop::unit_with(
            &an0,
            &m0,
            budget,
            None,
            IsoParts::Full,
            &mut plan,
            Some(&mut tr0),
        );
        let g0 = o0.coded.map(|c| Gr0 {
            sf: c.sfc.sf,
            scale: c.sfc.scale,
            preflag: c.sfc.preflag,
        });
        let sc = if short {
            [false; 4]
        } else {
            iso_loop::scfsi_decision(&lay, &an0.x, &an1.x, &m0, &m1)
        };
        let hand = g0.as_ref().filter(|_| sc.contains(&true)).map(|g| (g, sc));
        let mut tr1 = Vec::new();
        let o1 = iso_loop::unit_with(
            &an1,
            &m1,
            budget,
            hand,
            IsoParts::Full,
            &mut plan,
            Some(&mut tr1),
        );
        for (o, tr, an, mask, h) in [(&o0, &tr0, &an0, &m0, None), (&o1, &tr1, &an1, &m1, hand)] {
            stops[o.stop as usize] += 1;
            short_units += u32::from(short);
            let nsf = lay.sf_bands();
            assert!(o.calls <= N_OUT && o.calls as usize == tr.len());
            let Some(c) = o.coded else {
                assert!(matches!(o.stop, Stop::NoFit | Stop::Zero));
                continue;
            };
            let last = tr.last().unwrap();
            // A stalled loop repeats the stalled call to the end (measurement: the cap's
            // cost without any change of the output).
            if let Some(k) = o.stalled {
                let at = &tr[k as usize - 1];
                assert!(tr[k as usize - 1..]
                    .iter()
                    .all(|t| (t.gg, t.sf, t.scale, t.preflag)
                        == (at.gg, at.sf, at.scale, at.preflag)));
                assert!(
                    h.is_some() && o.stop == Stop::Time,
                    "only a granule 1 with sharing stalls"
                );
            }
            assert_eq!(
                (i32::from(c.gg), c.sfc.sf, c.sfc.scale, c.sfc.preflag),
                (last.gg, last.sf, last.scale, last.preflag),
                "output = last call"
            );
            assert!(c.bits() < budget, "budget");
            assert!(tr.windows(2).all(|w| w[0].gg <= w[1].gg), "gg monotone");
            assert!((0..nsf).all(|b| c.sfc.sf[b] <= lay.sfmax(b)), "sf limits");
            // Recompute the bands over in the output.
            let over: Vec<bool> = (0..nsf)
                .map(|b| {
                    let n = rate::band_noise_in(
                        &an.x,
                        &c.ix,
                        c.sfc.exponent(i32::from(c.gg), b),
                        &lay,
                        b,
                    );
                    n > mask[b]
                })
                .collect();
            assert_eq!(&over[..], &last.over[..nsf]);
            let free = |b: usize| short || !c.sfc.scfsi[rate::scfsi_group(b)];
            match o.stop {
                Stop::C => assert!(!over.contains(&true)),
                // (a): every free band amplified — or the last amplification switched the
                // scale (a band at its limit and over) and the re-expression decides.
                Stop::A => assert!(
                    (0..nsf)
                        .filter(|&b| free(b))
                        .all(|b| c.sfc.sf[b] + u8::from(over[b]) > 0)
                        || (!c.sfc.scale
                            && (0..nsf).any(|b| over[b] && c.sfc.sf[b] == lay.sfmax(b))),
                    "(a)"
                ),
                // (b): a free band at its limit is over, at scale 1 (or locked).
                Stop::B => assert!(
                    (0..nsf).any(|b| over[b] && free(b) && c.sfc.sf[b] == lay.sfmax(b))
                        && (c.sfc.scale || h.is_some()),
                    "(b)"
                ),
                Stop::Time => assert_eq!(o.calls, N_OUT),
                Stop::NoFit | Stop::Zero => {}
            }
            // preflag: never at call 1 of an unlocked unit; never switched off.
            if h.is_none() {
                assert!(!tr[0].preflag);
            }
            assert!(tr.windows(2).all(|w| !w[0].preflag || w[1].preflag));
            assert!(tr
                .iter()
                .skip(2)
                .zip(tr.iter().skip(1))
                .all(|(b, a)| b.preflag == a.preflag));
            if let Some((g, s)) = h {
                shared_units += 1;
                assert_eq!(
                    (c.sfc.scale, c.sfc.preflag, c.sfc.scfsi),
                    (g.scale, g.preflag, s)
                );
                for b in (0..21).filter(|&b| s[rate::scfsi_group(b)]) {
                    assert!(tr.iter().all(|t| t.sf[b] == g.sf[b]), "shared band fixed");
                }
                let dec = decoder_steps_long(i32::from(c.gg), &c.sfc, Some(g));
                for (b, &d) in dec.iter().enumerate() {
                    assert_eq!(d, c.sfc.exponent(i32::from(c.gg), b));
                }
            }
        }
    }
    std::println!(
        "stops c/a/b/time/no_fit/zero {stops:?}, granule 1 with scfsi {shared_units}, short units {short_units}"
    );
    assert!(shared_units > 50 && stops[Stop::C as usize] > 50 && stops[Stop::A as usize] > 10);
}

/// 09 §6.9 ⑥: `int{log2}` (toward zero, 0 → −200) and the decision's criteria by hand.
#[test]
fn scfsi_hand() {
    use iso_loop::scfsi_decision as dec;
    let lay = Layout::long(0); // 44.1 kHz: sfb 0 = lines 0..4, …
                               // Granule with band energies E_b = 2^k_b: one line per band at √(2^k).
    let gran = |k: &dyn Fn(usize) -> i32| -> [f32; 576] {
        let mut x = [0.0f32; 576];
        for b in 0..21 {
            x[lay.band(b).start] = 2f32.powi(k(b)).sqrt();
        }
        x
    };
    // Masks with xm_b = log2(M_b / bw_b) = j_b exactly.
    #[allow(clippy::cast_precision_loss)]
    let mask = |j: &dyn Fn(usize) -> i32| -> [f32; MAX_BANDS] {
        core::array::from_fn(|b| {
            if b < 21 {
                2f32.powi(j(b)) * lay.band(b).len() as f32
            } else {
                0.0
            }
        })
    };
    let x0 = gran(&|_| -10);
    let m0 = mask(&|_| -20);
    // Same → all shared.
    assert_eq!(dec(&lay, &x0, &x0, &m0, &m0), [true; 4]);
    // en differs by 2 in every band of group 0 (6 bands → Σ 12 ≥ 10): group 0 off only.
    // en_tot −5 (log2 21·2^-10 = −5.6) vs −4 (log2 39·2^-10 = −4.7): within 10.
    let x1 = gran(&|b| if b < 6 { -8 } else { -10 });
    assert_eq!(dec(&lay, &x0, &x1, &m0, &m0), [false, true, true, true]);
    // en differs by 2 in two bands of group 0 → Σ 4 < 10: shared; xm differs by 2 in
    // group 3 (5 bands → 10): group 3 off.
    let x2 = gran(&|b| if b < 2 { -8 } else { -10 });
    let m2 = mask(&|b| if b >= 16 { -18 } else { -20 });
    assert_eq!(dec(&lay, &x0, &x2, &m0, &m2), [true, true, true, false]);
    // xm differs by 1 in group 3 → Σ 5 < 10: shared.
    let m3 = mask(&|b| if b >= 16 { -19 } else { -20 });
    assert_eq!(dec(&lay, &x0, &x0, &m0, &m3), [true; 4]);
    // en_tot differs by 10 (every band ×2^10): general criterion → nothing.
    let x4 = gran(&|_| 2);
    assert_eq!(dec(&lay, &x0, &x4, &m0, &m0), [false; 4]);
    // Σ|en₀ − en₁| = 100 (≥ 100) with en_tot within 10: bands alternate ±10 … use 5 bands +20.
    let x5 = gran(&|b| if b % 4 == 0 && b < 20 { -30 } else { -10 });
    // en_tot₁ = int log2(16·2^-10 + 5·2^-30) = −6 vs −5 (21·2^-10): |Δ| = 1; Σ|Δen| = 100.
    assert_eq!(dec(&lay, &x0, &x5, &m0, &m0), [false; 4]);
    let x6 = gran(&|b| if b % 4 == 0 && b < 16 { -30 } else { -10 }); // Σ 80 < 100
    assert_eq!(dec(&lay, &x0, &x6, &m0, &m0), [false, false, false, true]);
    // A zero granule shares nothing; a zero mask band is −200.
    assert_eq!(dec(&lay, &x0, &[0.0; 576], &m0, &m0), [false; 4]);
    let mut mz = m0;
    mz[0] = 0.0; // xm₀ = −200 vs −20: group 0 off
    assert_eq!(dec(&lay, &x0, &x0, &m0, &mz), [false, true, true, true]);
}

fn input(fs: u32, nch: u8, ms: usize) -> Vec<f32> {
    // Two tones, noise and three clicks (SHORT blocks with block switching on).
    let n = fs as usize * ms / 1000;
    let mut r = Lcg(u64::from(fs) ^ (u64::from(nch) << 20));
    let mut out = Vec::with_capacity(n * usize::from(nch));
    #[allow(clippy::cast_precision_loss)]
    for i in 0..n {
        let t = i as f32 / fs as f32;
        let click = [n / 5, n / 2, 4 * n / 5]
            .iter()
            .any(|&c| i >= c && i < c + 40);
        for ch in 0..nch {
            let f = if ch == 0 { 440.0 } else { 660.0 };
            let mut v = 0.25 * (core::f32::consts::TAU * f * t).sin()
                + 0.12 * (core::f32::consts::TAU * 3150.0 * t).sin()
                + 0.05 * r.range(-1.0, 1.0);
            if click {
                v += 0.7 * r.range(-1.0, 1.0);
            }
            out.push(v);
        }
    }
    out
}

fn cfg(fs: u32, nch: u8, kbps: u16, parts: IsoParts, ms: bool) -> EncoderConfig {
    let mut e = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
    e.overrides.quant_search = QuantSearch::IsoLoop(parts);
    if ms {
        e.overrides.ms_stereo = MsStereo::MsAlways;
    }
    e
}

fn log_on() {
    iso_loop::LOG.with(|l| *l.borrow_mut() = Some(Vec::new()));
}

fn log_take() -> Vec<Logged> {
    iso_loop::LOG.with(|l| l.borrow_mut().take().unwrap_or_default())
}

/// Per frame: side info and the decoded main data (our decoder's reservoir).
fn frames(mp3: &[u8]) -> Vec<(SideInfo, sori_mp3_dec::granule::FrameMainData)> {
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

/// Steps the decoder rebuilds from the side info and the decoded scalefactors (shared
/// groups already copied by the decoder): long 22 bands, short 39 (`3s + w`).
fn stream_steps(
    g: &sori_mp3_core::GranuleChannel,
    s: &sori_mp3_core::scalefac::Scalefactors,
) -> Vec<i32> {
    let gg = i32::from(g.global_gain);
    let m = if g.scalefac_scale { 4 } else { 2 };
    if g.window_switching_flag && g.block_type == BlockType::Short {
        (0..39)
            .map(|k| {
                let (sfb, w) = (k / 3, k % 3);
                let sf = if sfb < 12 { i32::from(s.s[sfb][w]) } else { 0 };
                gg - 210 - 8 * i32::from(g.subblock_gain[w]) - m * sf
            })
            .collect()
    } else {
        (0..22)
            .map(|b| {
                if b == 21 {
                    return gg - 210;
                }
                let pre = if g.preflag { i32::from(PRETAB[b]) } else { 0 };
                gg - 210 - m * (i32::from(s.l[b]) + pre)
            })
            .collect()
    }
}

/// Encode once with the log on; the stream through our decoder: no concealment, N samples;
/// per unit (in coding order) `part2_3_length` ≤ 4095 = the bits the decoder read, `|is|`
/// ≤ 8206, decoded `is` = the encoder's, the decoder's steps = the steps the loop judged
/// the noise with, `scfsi` = the loop's sharing (shared values = granule 0's); the loop's
/// units under budget. Returns the log.
#[allow(clippy::too_many_lines)]
fn check(c: EncoderConfig, pcm: &[f32], what: &str) -> Vec<Logged> {
    let nch = usize::from(c.channels);
    log_on();
    let mp3 = encode_to_vec(c, pcm).unwrap();
    let log = log_take();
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
    let fr = frames(&mp3);
    assert_eq!(
        log.len(),
        fr.len() * 2 * nch,
        "{what}: one log entry per unit"
    );
    let mut k = 0;
    for (si, md) in &fr {
        for gr in 0..2 {
            for ch in 0..nch {
                let l = &log[k];
                k += 1;
                let g = &si.gr[gr][ch];
                let dg = &md.granules[gr][ch];
                assert_eq!(l.gr, gr);
                assert!(g.part2_3_length <= 4095, "{what}: 4095");
                assert_eq!(dg.bits_used, g.part2_3_length, "{what}: bits written");
                assert_eq!(u32::from(g.part2_3_length), l.bits, "{what}: bits");
                assert_eq!(g.global_gain, l.gg, "{what}: gain");
                if l.gr0.is_some() && l.out.coded.is_some() {
                    assert_eq!(l.sfc.scfsi, l.decided, "{what}: the decision is sent");
                }
                assert!(
                    dg.is.iter().all(|v| v.unsigned_abs() <= 8206),
                    "{what}: 8206"
                );
                let ix: Vec<i32> = dg.is.iter().map(|&v| i32::from(v)).collect();
                assert_eq!(&ix[..], &l.ix[..], "{what}: ix round trip");
                if l.out.coded.is_some() {
                    assert!(l.bits < l.budget, "{what}: budget");
                }
                let st = stream_steps(g, &dg.scalefac);
                assert_eq!(
                    &st[..],
                    &l.steps[..st.len()],
                    "{what}: decoder steps = encoder's"
                );
                if gr == 1 {
                    assert_eq!(si.scfsi[ch], l.sfc.scfsi, "{what}: scfsi");
                    if let Some(g0) = &l.gr0 {
                        for b in (0..21).filter(|&b| si.scfsi[ch][rate::scfsi_group(b)]) {
                            assert_eq!(dg.scalefac.l[b], g0.sf[b], "{what}: shared value");
                        }
                    }
                } else {
                    assert_eq!(l.sfc.scfsi, [false; 4]);
                }
            }
        }
    }
    log
}

/// 09 §6.9 ③⑤: `Full`/`Core` × 44.1/48/32 kHz × mono / stereo L/R / stereo M/S × 64/128,
/// block switching on (the default): round trip with the decoder's steps = the encoder's.
/// Also counts the stops, SHORT units and `scfsi` (the sharing must occur with `Full`).
#[test]
fn roundtrip_steps() {
    let mut shared = 0;
    let mut short = 0;
    let mut stops = [0u32; 6];
    for fs in [44_100u32, 48_000, 32_000] {
        for (nch, ms) in [(1u8, false), (2, false), (2, true)] {
            let pcm = input(fs, nch, 450);
            for kbps in [64u16, 128] {
                for parts in [IsoParts::Full, IsoParts::Core] {
                    let what = std::format!("{fs} {nch}ch ms {ms} {kbps} {parts:?}");
                    let log = check(cfg(fs, nch, kbps, parts, ms), &pcm, &what);
                    for l in &log {
                        stops[l.out.stop as usize] += 1;
                        short += u32::from(l.short);
                        if l.sfc.scfsi.contains(&true) {
                            assert_eq!(parts, IsoParts::Full);
                            shared += 1;
                        }
                        if parts == IsoParts::Core {
                            assert!(
                                !l.sfc.preflag || l.out.coded.is_none(),
                                "Core: no preemphasis"
                            );
                        }
                    }
                }
            }
        }
    }
    std::println!("stops c/a/b/time/no_fit/zero {stops:?}, short {short}, shared {shared}");
    assert!(shared > 0 && short > 0);
}

/// 09 §6.9 ⑧: the same bytes twice and for push sizes 1/577/8195.
#[test]
fn deterministic() {
    for (nch, parts) in [(2u8, IsoParts::Full), (1, IsoParts::Core)] {
        let c = cfg(44_100, nch, 128, parts, false);
        let pcm = input(44_100, nch, 300);
        let mp3 = encode_to_vec(c, &pcm).unwrap();
        assert_eq!(mp3, encode_to_vec(c, &pcm).unwrap());
        for step in [1usize, 577, 8195] {
            let mut c = c;
            c.info_tag = InfoTagMode::Placeholder;
            let mut e = encoder_new(c).unwrap();
            let mut out = Vec::new();
            for part in pcm.chunks(step * usize::from(nch)) {
                e.push(part).unwrap();
                e.drain_into(&mut out);
            }
            e.flush().unwrap();
            e.drain_into(&mut out);
            let tag = e.info_frame().unwrap();
            out[..tag.len()].copy_from_slice(tag);
            assert_eq!(out, mp3, "step {step}");
        }
    }
}

/// 09 §6.9 ⑦: LSF, `Flat` and the gain quantiser's flags with `IsoLoop` → `Unsupported`.
#[test]
fn refused() {
    let un = |f| Some(EncodeError::Unsupported(f));
    let iso = |fs: u32| cfg(fs, 2, 64, IsoParts::Full, false);
    assert_eq!(encoder_new(iso(24_000)).err(), un(Feature::IsoLoopLsf));
    assert_eq!(encoder_new(iso(22_050)).err(), un(Feature::IsoLoopLsf));
    let mut c = iso(44_100);
    c.overrides.quantiser = Quantiser::Flat;
    assert_eq!(encoder_new(c).err(), un(Feature::IsoLoopFlat));
    let flags: [&dyn Fn(&mut EncoderConfig); 5] = [
        &|c| c.overrides.sf_repr = SfRepr::Bits,
        &|c| c.overrides.sf_smooth = SfSmooth::Equal,
        &|c| c.overrides.sf_cap = SfCap::Lower { max_units: 2 },
        &|c| c.overrides.hf_hole_fill = HfHoleFill::On { t_db: 0 },
        &|c| c.overrides.gg_search = GgSearch::Fast(crate::FastGg::default()),
    ];
    for (k, f) in flags.iter().enumerate() {
        for parts in [IsoParts::Full, IsoParts::Core] {
            let mut c = cfg(44_100, 2, 128, parts, false);
            f(&mut c);
            assert_eq!(encoder_new(c).err(), un(Feature::IsoLoopFlags), "flag {k}");
        }
    }
    // The same flags without `IsoLoop` are fine; `IsoLoop` alone too.
    for f in flags {
        let mut c = EncoderConfig::cbr(44_100, 2, 128).with_output_rate(crate::RateSelect::Input);
        f(&mut c);
        assert!(encoder_new(c).is_ok());
    }
    assert!(encoder_new(iso(44_100)).is_ok());
    assert_eq!(
        EncoderConfig::cbr(44_100, 2, 128)
            .with_output_rate(crate::RateSelect::Input)
            .overrides
            .quantiser,
        Quantiser::Iso
    );
    assert!(iso(44_100).overrides.is_experiment());
}

/// R-CR-F1 §4: `Overrides::quantiser` — `Iso` is the default (the same bytes as not
/// touching it), `Flat` is an experiment value.
#[test]
fn flat_override_default_bytes() {
    let pcm = input(44_100, 2, 300);
    let c = EncoderConfig::cbr(44_100, 2, 128).with_output_rate(crate::RateSelect::Input);
    let mut c2 = c;
    c2.overrides.quantiser = Quantiser::Iso;
    assert!(!c2.overrides.is_experiment());
    assert_eq!(
        encode_to_vec(c, &pcm).unwrap(),
        encode_to_vec(c2, &pcm).unwrap()
    );
    let mut f = c;
    f.overrides.quantiser = Quantiser::Flat;
    assert!(f.overrides.is_experiment());
}

/// R-CR-F1 §4 (V14): `Quantiser::Flat` through `Overrides` — 44.1/48 kHz × mono/stereo ×
/// 64/128: our decoder conceals nothing, every unit has `scalefac_compress` 0 (sf ≡ 0, the
/// gain alone), the same bytes as the internal `Config.rate = Flat` path.
#[test]
fn flat_override_roundtrip() {
    for fs in [44_100u32, 48_000] {
        for nch in [1u8, 2] {
            let pcm = input(fs, nch, 300);
            for kbps in [64u16, 128] {
                let mut c =
                    EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
                c.overrides.quantiser = Quantiser::Flat;
                let mp3 = encode_to_vec(c, &pcm).unwrap();
                let d = decode_all(
                    &mp3,
                    DecoderOptions {
                        trim: Trim::Gapless,
                        output_channels: None,
                    },
                );
                assert!(d
                    .flags
                    .iter()
                    .all(|(_, f)| !f.concealed && !f.main_data_missing));
                assert_eq!(d.pcm.len(), pcm.len());
                let mut short = 0;
                for (si, _) in frames(&mp3) {
                    for gr in 0..2 {
                        for ch in 0..usize::from(nch) {
                            let g = &si.gr[gr][ch];
                            assert_eq!(g.scalefac_compress, 0);
                            assert!(!g.preflag && !g.scalefac_scale);
                            short += u32::from(g.block_type == BlockType::Short);
                        }
                    }
                }
                // The default block switching stays on with the flat quantiser.
                assert!(short > 0, "{fs} {nch} {kbps}: SHORT blocks");
            }
        }
    }
}

/// One encode of the report: bytes, the frame coder's logs, wall time (test build).
fn report_run(
    c: EncoderConfig,
    pcm: &[f32],
) -> (Vec<u8>, Vec<Logged>, Vec<crate::encoder::GranuleLog>, f64) {
    let mut c = c;
    c.info_tag = InfoTagMode::Placeholder;
    let t = std::time::Instant::now();
    log_on();
    let mut e = encoder_new(c).unwrap();
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    let secs = t.elapsed().as_secs_f64();
    let tag = e.info_frame().unwrap();
    out[..tag.len()].copy_from_slice(tag);
    let iso = log_take();
    let glog = core::mem::take(&mut e.coder_mut().log);
    (out, iso, glog, secs)
}

fn snr_db(pcm: &[f32], mp3: &[u8]) -> f64 {
    let d = decode_all(
        mp3,
        DecoderOptions {
            trim: Trim::Gapless,
            output_channels: None,
        },
    );
    let (mut s, mut n) = (0.0f64, 0.0f64);
    for (&a, &b) in pcm.iter().zip(&d.pcm) {
        s += f64::from(a) * f64::from(a);
        n += (f64::from(a) - f64::from(b)).powi(2);
    }
    10.0 * (s / n.max(1e-30)).log10()
}

/// E-05j enc measurement (09 §6.9 위생 지표 on real items): `Gain` (기본) vs
/// `IsoLoop(Full)`, `IsoLoop(Core)`, `Quantiser::Flat` — stop reasons (c/a/b/time/no_fit,
/// zero units apart), inner calls per unit (median/p95/max), units at the cap 64, model NMR
/// (band mean over units with energy, dB; `Flat` has no model), decoded SNR, real-time
/// factor (test build — includes the test logging, compare across columns only). Needs
/// `refs/extra/corpus` (`crates/conformance/corpus/make-extra-corpus.sh`).
#[test]
#[ignore = "report: cargo test --release -p sori-mp3-enc --features experiments --lib e05j_report -- --ignored --nocapture"]
#[allow(
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn e05j_report() {
    use std::println;
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../refs/extra/corpus");
    let items = [
        "rock-theme-song",
        "rock-metal-boss-battle",
        "vocal-solo-english",
        "vocal-solo-vocalise",
        "piano-regret",
        "piano-vampire",
        "strings-violin-solo",
    ];
    let secs_max: usize = std::env::var("E05J_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(15);
    #[derive(Clone, Copy, PartialEq)]
    enum Col {
        Gain,
        Full,
        Core,
        Flat,
    }
    let cols = [
        ("Gain", Col::Gain),
        ("Full", Col::Full),
        ("Core", Col::Core),
        ("Flat", Col::Flat),
    ];
    // Pooled per (kbps, col): stops [6], calls, cap hits, NMR (Σ, n), SNR Σ, items, time, audio s.
    #[derive(Default, Clone)]
    struct Pool {
        stops: [u64; 6],
        stalled: u64,
        calls: Vec<u32>,
        nmr: (f64, u64),
        snr: f64,
        items: u32,
        time: f64,
        audio: f64,
    }
    let mut pool: std::collections::BTreeMap<(u16, usize), Pool> =
        std::collections::BTreeMap::new();
    println!("항목 | kbps | 열 | c/a/b/time/no_fit % (zero) | 호출 중앙/p95/최대 | 상한 % | 모델 NMR dB | SNR dB | ×rt");
    for name in items {
        let Some((fs, nch, x)) = crate::e04b_tests::read_wav(&dir.join(std::format!("{name}.wav")))
        else {
            println!("건너뜀: {name} 없음");
            continue;
        };
        let n = (fs as usize * secs_max).min(x.len() / nch) * nch;
        let pcm = &x[..n];
        let audio = (n / nch) as f64 / f64::from(fs);
        for kbps in [64u16, 128] {
            for (k, (cname, col)) in cols.iter().enumerate() {
                #[allow(clippy::cast_possible_truncation)]
                let mut c = EncoderConfig::cbr(fs, nch as u8, kbps)
                    .with_output_rate(crate::RateSelect::Input);
                match col {
                    Col::Gain => {}
                    Col::Full => c.overrides.quant_search = QuantSearch::IsoLoop(IsoParts::Full),
                    Col::Core => c.overrides.quant_search = QuantSearch::IsoLoop(IsoParts::Core),
                    Col::Flat => c.overrides.quantiser = Quantiser::Flat,
                }
                let (mp3, iso, glog, secs) = report_run(c, pcm);
                let snr = snr_db(pcm, &mp3);
                let (ns, nn) = glog.iter().fold((0.0, 0u64), |(s, n), g| {
                    (s + g.nmr_mask.1, n + u64::from(g.nmr_mask.0))
                });
                let p = pool.entry((kbps, k)).or_default();
                p.snr += snr;
                p.items += 1;
                p.time += secs;
                p.audio += audio;
                p.nmr.0 += ns;
                p.nmr.1 += nn;
                let mut stops = [0u64; 6];
                let mut calls: Vec<u32> = Vec::new();
                for l in &iso {
                    stops[l.out.stop as usize] += 1;
                    p.stalled += u64::from(l.out.stalled.is_some() && l.out.stop == Stop::Time);
                    if l.out.stop != Stop::Zero {
                        calls.push(l.out.calls);
                    }
                }
                for (a, b) in p.stops.iter_mut().zip(stops) {
                    *a += b;
                }
                p.calls.extend(&calls);
                calls.sort_unstable();
                let q = |v: &[u32], f: f64| {
                    v.get(((v.len().max(1) - 1) as f64 * f) as usize)
                        .copied()
                        .unwrap_or(0)
                };
                let units: u64 = stops[..5].iter().sum();
                let pct = |v: u64| 100.0 * v as f64 / units.max(1) as f64;
                let cap = calls.iter().filter(|&&c| c >= N_OUT).count() as u64;
                let nmr = if nn > 0 {
                    std::format!("{:+.2}", ns / nn as f64)
                } else {
                    "—".into()
                };
                let st = if iso.is_empty() {
                    "—".into()
                } else {
                    std::format!(
                        "{:.1}/{:.1}/{:.1}/{:.2}/{:.2} ({})",
                        pct(stops[0]),
                        pct(stops[1]),
                        pct(stops[2]),
                        pct(stops[3]),
                        pct(stops[4]),
                        stops[5]
                    )
                };
                let cl = if iso.is_empty() {
                    "—".into()
                } else {
                    std::format!(
                        "{}/{}/{}",
                        q(&calls, 0.5),
                        q(&calls, 0.95),
                        calls.last().copied().unwrap_or(0)
                    )
                };
                println!(
                    "{name} | {kbps} | {cname} | {st} | {cl} | {} | {nmr} | {snr:.2} | {:.1}",
                    if iso.is_empty() {
                        "—".into()
                    } else {
                        std::format!("{:.2}", pct(cap))
                    },
                    audio / secs
                );
            }
        }
    }
    println!("\n풀링 | kbps | 열 | c/a/b/time/no_fit % | 호출 중앙/p95/최대 | 상한 % | 모델 NMR dB | SNR 평균 dB | ×rt");
    for ((kbps, k), p) in &pool {
        let mut calls = p.calls.clone();
        calls.sort_unstable();
        let q = |f: f64| {
            calls
                .get(((calls.len().max(1) - 1) as f64 * f) as usize)
                .copied()
                .unwrap_or(0)
        };
        let units: u64 = p.stops[..5].iter().sum();
        let pct = |v: u64| 100.0 * v as f64 / units.max(1) as f64;
        let cap = calls.iter().filter(|&&c| c >= N_OUT).count() as u64;
        println!(
            "전체 | {kbps} | {} | {:.1}/{:.1}/{:.1}/{:.2}/{:.2} | {}/{}/{} | {:.2} (멈춘 상태 {:.2}) | {} | {:.2} | {:.1}",
            cols[*k].0,
            pct(p.stops[0]),
            pct(p.stops[1]),
            pct(p.stops[2]),
            pct(p.stops[3]),
            pct(p.stops[4]),
            q(0.5),
            q(0.95),
            calls.last().copied().unwrap_or(0),
            pct(cap),
            pct(p.stalled),
            if p.nmr.1 > 0 { std::format!("{:+.2}", p.nmr.0 / p.nmr.1 as f64) } else { "—".into() },
            p.snr / f64::from(p.items.max(1)),
            p.audio / p.time
        );
    }
}
