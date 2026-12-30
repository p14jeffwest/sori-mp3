//! Quantisation kernel (design 09 §2, D-0055 ①②) and the E-01 minimal quantiser (09 §4).
//!
//! `ix = nint((|x| · 2^(−e/4))^(3/4) − 0.0946)` (11172-3 p.103) is split as
//! `a = |x|^(3/4)` once per granule/channel ([`pow34`]) times `2^(−3e/16)` per candidate
//! step ([`step34`]), then `trunc(a·S + 0.4054)` ([`quant`]). The result of this kernel *is*
//! the definition of the sori quantiser: it differs from the exact `nint` only next to the
//! rounding boundaries (09 §2.3), which the decoder does not care about.

use sori_mp3_core::pow::{pow43_f32, QUARTER, Q_MAX};

/// Largest quantised magnitude a stream can carry (linbits 13: 15 + 8191, D-0044).
pub const MAX_IX: u32 = 8206;

/// `2^(1/4) − 1`: slope of the chord start value of the fourth-root Newton iteration
/// (the five-step division kernel of 09 §2.2 — since E-64 the tests' reference only).
#[cfg(test)]
const C1: f64 = QUARTER[1] - 1.0;

/// `2^(s/16)`, `s = 0..16`, correctly rounded `f64` literals (`S16[4k] == QUARTER[k]`,
/// checked in the tests; 09 §2.3).
pub(crate) const S16: [f64; 16] = [
    1.0,
    1.044_273_782_427_413_8,
    1.090_507_732_665_257_7,
    1.138_788_634_756_691_6,
    1.189_207_115_002_721,
    1.241_857_812_073_484,
    1.296_839_554_651_009_6,
    1.354_255_546_936_892_7,
    core::f64::consts::SQRT_2,
    1.476_826_145_939_499_3,
    1.542_210_825_407_940_7,
    1.610_490_331_949_254_3,
    1.681_792_830_507_429,
    1.756_252_160_373_299_5,
    1.834_008_086_409_342_4,
    1.915_206_561_397_147_4,
];

/// Rounding offset `0.5 − 0.0946` (09 §2.3).
const ROUND: f32 = 0.4054;

/// Smallest magnitude that can quantise to a non-zero value at any step the encoder uses;
/// below it `a = 0` (09 §2.4: `2^-100`).
const TINY: f32 = f32::from_bits(0x0D80_0000); // 2^-100: biased exponent 27, mantissa 0

/// `2^p` as an exact `f64` (`p` well inside the normal range).
#[allow(clippy::cast_sign_loss)] // p + 1023 > 0 for every caller
fn pow2(p: i32) -> f64 {
    debug_assert!((-1000..1000).contains(&p));
    f64::from_bits(((p + 1023) as u64) << 52)
}

/// `x = m · 2^k` with `m ∈ [1, 2)` and `r = m^(1/4)` (09 §2.2): mantissa and exponent from
/// the bits (normal `x` only), then the division-free root [`root4_div_free`] (E-64; the
/// five-step division kernel it replaced is `root4_div5` in the tests).
fn root4_split(x: f32) -> (f64, i32) {
    let bits = x.to_bits();
    #[allow(clippy::cast_possible_wrap)] // 8-bit field
    let k = ((bits >> 23) & 0xFF) as i32 - 127;
    let m = f64::from(f32::from_bits((bits & 0x007F_FFFF) | 0x3F80_0000));
    (root4_div_free(m), k)
}

/// `2^(−1/4) − 1`: slope of the chord start of the inverse fourth root (S-72).
const C1_INV: f64 = 0.840_896_415_253_714_5 - 1.0;

/// S-72 (design 20 §2.1): `m^(1/4)` without division — four Newton steps of the inverse
/// fourth root `y = m^(−1/4)` (`y ← y·(5/4 − m·y⁴/4)`) from the chord start, then
/// `m·y³`. Its `f32` results of [`pow34`] and [`sqrt_q`] equal the five-step division
/// kernel's for every mantissa and quarter class (exhaustive: `s72_root4_div_free_exact`),
/// though the `f64` value differs in the last bits.
#[inline]
fn root4_div_free(m: f64) -> f64 {
    let mut y = 1.0 + C1_INV * (m - 1.0);
    for _ in 0..4 {
        let y2 = y * y;
        y *= 1.25 - 0.25 * m * (y2 * y2);
    }
    m * y * y * y
}

/// S-72 (design 20 §2.2): [`pow34_sqrt`] of `x[i].abs()` for `i < n`, into `a` and `h`
/// (lines `n..` are left as they are). The same operations per line in the same order as
/// [`pow34_sqrt`] — bit for bit — but straight-line
/// (no early return, no table lookup: the quarter class is a compare-and-select, `2^p` is
/// built from bits) so the compiler can run it two `f64` lanes at a time (SSE2, wasm
/// `simd128`). Invalid lines (`< 2^-100`, NaN, ∞) compute on 1.0 and are then selected to 0.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]
pub fn pow34_sqrt_lines(x: &[f32; 576], n: usize, a: &mut [f32; 576], h: &mut [f32; 576]) {
    #[inline(always)] // S-72: measured with forced inlining (design 20 §6)
    #[allow(clippy::inline_always)]
    fn quarter(s: i32) -> f64 {
        let q = if s == 1 { QUARTER[1] } else { QUARTER[0] };
        let q = if s == 2 { QUARTER[2] } else { q };
        if s == 3 {
            QUARTER[3]
        } else {
            q
        }
    }
    #[inline(always)]
    #[allow(clippy::inline_always)]
    fn two_pow(p: i32) -> f64 {
        f64::from_bits(((p + 1023) as u64) << 52)
    }
    let n = n.min(576);
    for ((&xi, ai), hi) in x[..n].iter().zip(&mut a[..n]).zip(&mut h[..n]) {
        let v = xi.abs();
        let ok = v.is_finite() && v >= TINY;
        let bits = if ok { v.to_bits() } else { 1.0f32.to_bits() };
        let k = ((bits >> 23) & 0xFF) as i32 - 127;
        let m = f64::from(f32::from_bits((bits & 0x007F_FFFF) | 0x3F80_0000));
        let z = root4_div_free(m);
        let (k3, k2) = (3 * k, 2 * k);
        let a3 = ((z * z * z) * quarter(k3 & 3) * two_pow(k3 >> 2)) as f32;
        let h2 = ((z * z) * quarter(k2 & 3) * two_pow(k2 >> 2)) as f32;
        *ai = if ok { a3 } else { 0.0 };
        *hi = if ok { h2 } else { 0.0 };
    }
}

/// `x^(3/4)` for `x ≥ 0` (09 §2.2), within 1 ulp of the exact value. Values below `2^-100`,
/// NaN and infinities give 0.
#[allow(clippy::cast_possible_truncation, clippy::many_single_char_names)] // 09 §2.2 names
pub fn pow34(x: f32) -> f32 {
    if !x.is_finite() || x < TINY {
        return 0.0;
    }
    let (r, k) = root4_split(x);
    let p = (3 * k).div_euclid(4);
    #[allow(clippy::cast_sign_loss)] // rem_euclid ∈ 0..4
    let s = (3 * k).rem_euclid(4) as usize;
    ((r * r * r) * QUARTER[s] * pow2(p)) as f32
}

/// `x^(1/2)` for `x ≥ 0` from the same fourth-root kernel (09 §2.2 `sqrt_q`): the `h_i` of
/// the noise model (R-03 §3.1). Values below `2^-100`, NaN and infinities give 0.
/// Since E-53 the encoder takes it from [`pow34_sqrt`]; kept as the reference (tests).
#[cfg_attr(not(test), allow(dead_code))]
#[allow(clippy::cast_possible_truncation, clippy::many_single_char_names)] // 09 §2.2 names
pub fn sqrt_q(x: f32) -> f32 {
    if !x.is_finite() || x < TINY {
        return 0.0;
    }
    let (r, k) = root4_split(x);
    let p = (2 * k).div_euclid(4);
    #[allow(clippy::cast_sign_loss)] // rem_euclid ∈ 0..4
    let s = (2 * k).rem_euclid(4) as usize;
    ((r * r) * QUARTER[s] * pow2(p)) as f32
}

/// E-53: `(pow34(x), sqrt_q(x))` from one fourth-root kernel call — the same two results bit
/// for bit (the same `root4_split`, then each function's own products), at half the Newton
/// steps when both are needed. Since E-64 the encoder runs [`pow34_sqrt_lines`]; this
/// per-line form is its reference (tests).
#[allow(clippy::cast_possible_truncation, clippy::many_single_char_names)] // 09 §2.2 names
#[cfg(test)]
pub fn pow34_sqrt(x: f32) -> (f32, f32) {
    if !x.is_finite() || x < TINY {
        return (0.0, 0.0);
    }
    let (r, k) = root4_split(x);
    let p3 = (3 * k).div_euclid(4);
    #[allow(clippy::cast_sign_loss)] // rem_euclid ∈ 0..4
    let s3 = (3 * k).rem_euclid(4) as usize;
    let p2 = (2 * k).div_euclid(4);
    #[allow(clippy::cast_sign_loss)] // rem_euclid ∈ 0..4
    let s2 = (2 * k).rem_euclid(4) as usize;
    (
        ((r * r * r) * QUARTER[s3] * pow2(p3)) as f32,
        ((r * r) * QUARTER[s2] * pow2(p2)) as f32,
    )
}

/// `P8(e) = 2^(3e/8)` rounded to `f32` once (09 §5.2): `3e = 8p + s'`, `S16[2s'] · 2^p`.
#[allow(clippy::cast_possible_truncation)] // the single f64 → f32 rounding
pub fn p8(e: i32) -> f32 {
    let p = (3 * e).div_euclid(8);
    #[allow(clippy::cast_sign_loss)] // rem_euclid ∈ 0..8
    let s = (3 * e).rem_euclid(8) as usize;
    (S16[2 * s] * pow2(p)) as f32
}

/// `2^(−3e/16)` rounded to `f32` once (09 §2.3): the step multiplier of exponent `e`.
#[allow(clippy::cast_possible_truncation)] // the single f64 → f32 rounding
pub fn step34(e: i32) -> f32 {
    let p = (-3 * e).div_euclid(16);
    #[allow(clippy::cast_sign_loss)] // rem_euclid ∈ 0..16
    let s = (-3 * e).rem_euclid(16) as usize;
    (S16[s] * pow2(p)) as f32
}

/// Entries of the encoder's own `n^(4/3)` table [`POW43_LO`] (E-61, T-160 #7). The core
/// table (1024 entries, shared with the decoder) is not linked into the encoder: quantised
/// magnitudes ≥ 256 are rare, so they take [`pow43_f32`] (the same `const fn`, same bits).
const POW43_LO_LEN: usize = 256;

/// `POW43_LO[n] = n^(4/3)` for `n < 256`, generated by the core [`pow43_f32`] (bit-equal to
/// `sori_mp3_core::pow::POW43[n]`, checked in the tests).
static POW43_LO: [f32; POW43_LO_LEN] = {
    let mut t = [0.0f32; POW43_LO_LEN];
    let mut n = 0;
    while n < POW43_LO_LEN {
        #[allow(clippy::cast_possible_truncation)] // n < 256
        let v = pow43_f32(n as u32);
        t[n] = v;
        n += 1;
    }
    t
};

/// `n^(4/3)` as `f32` — the same bits as `sori_mp3_core::pow::pow43(n)` for every `n`
/// (E-61: small table, else the core `const fn`).
#[must_use]
#[inline]
pub fn pow43(n: u16) -> f32 {
    match POW43_LO.get(usize::from(n)) {
        Some(&v) => v,
        None => pow43_f32(u32::from(n)),
    }
}

/// `2^(q/4)` as `f32` — the same bits as `sori_mp3_core::pow::gain(q)` for every `q`
/// (E-61, T-160 #7: computed, no table). Core: `QUARTER[q mod 4] · 2^⌊q/4⌋` in `f64`, one
/// rounding, exponent clamped to `[-1024, Q_MAX]`; the power of two `2^⌊q/4⌋ ∈ [2^-256,
/// 2^11]` is exact both as core's halving/doubling loop and as the bit pattern of [`pow2`].
#[must_use]
#[inline]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // one f64 → f32 rounding; rem_euclid ∈ 0..4
pub fn gain(q: i32) -> f32 {
    let q = q.clamp(-1024, Q_MAX);
    (QUARTER[q.rem_euclid(4) as usize] * pow2(q.div_euclid(4))) as f32
}

/// Quantised magnitude of `a = |x|^(3/4)` at step multiplier `step = step34(e)`, or `None`
/// when `a·S + 0.4054 > 8206.5` (09 §2.4: the step is then not allowed; values are never
/// clipped). The result is at most [`MAX_IX`].
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0 ≤ w ≤ 8206.5
pub fn quant(a: f32, step: f32) -> Option<u32> {
    let w = a * step + ROUND;
    if w > 8206.5 {
        return None;
    }
    #[cfg(feature = "experiments")]
    let q = crate::r72::nearest(
        a * step,
        s129_round(
            a * step,
            w as u32,
            ROUND_MODE.load(core::sync::atomic::Ordering::Relaxed),
        ),
    );
    #[cfg(not(feature = "experiments"))]
    let q = w as u32;
    Some(q)
}

/// S-129 (09 §2.3.1): which decision boundaries `quant` uses for `k ≥ 1` — 0 the ISO
/// `k + 0.5946` (09 §2.3, the default), 1 the reconstruction midpoints [`s129_bound`] (`rn`),
/// 2 halfway between the two (`rh`). Process-wide (like the R-74 hooks): a measurement knob,
/// set through `Encoder::set_round_kernel` before encoding. Only with `experiments`.
#[cfg(feature = "experiments")]
pub(crate) static ROUND_MODE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

/// `t_k` for `k = 1 … 16`, the `f32` nearest the exact
/// `((k^(4/3) + (k+1)^(4/3)) / 2)^(3/4)` (computed at 40 digits).
#[cfg(feature = "experiments")]
#[allow(clippy::excessive_precision, clippy::unreadable_literal)]
const T_LOW: [f32; 16] = [
    1.527_987_8,
    2.516_710_5,
    3.511_920_7,
    4.509_266_9,
    5.507_579_8,
    6.506_412_5,
    7.505_557,
    8.504_903,
    9.504_387,
    10.503_969,
    11.503_624,
    12.503_334,
    13.503_087,
    14.502_873,
    15.502_688,
    16.502_525,
];

/// S-129 (09 §2.3.1): the decision boundary between `k` and `k + 1` (`k ≥ 1`) that halves the
/// distance to the two reconstruction levels `k^(4/3)` and `(k+1)^(4/3)` in the `|x|^(3/4)`
/// domain: `t_k = ((k^(4/3) + (k+1)^(4/3)) / 2)^(3/4)` (Lloyd–Max midpoint). `k ≤ 16` from
/// [`T_LOW`]; above, `h + 1/(24 h)` with `h = k + 1/2` in `f32` equals the `f32` of the exact
/// value for every `k` in 17…8205 (tested against the exact value for all `k`).
#[cfg(feature = "experiments")]
#[must_use]
#[allow(clippy::cast_precision_loss)] // k ≤ 8205
pub fn s129_bound(k: u32) -> f32 {
    if (1..=16).contains(&k) {
        return T_LOW[k as usize - 1];
    }
    let h = k as f32 + 0.5;
    h + 1.0 / (24.0 * h)
}

/// S-129: the boundary between `k` and `k + 1` for `mode` (0: `k + 0.5946`).
#[cfg(feature = "experiments")]
#[must_use]
#[allow(clippy::cast_precision_loss)] // k ≤ 8205
pub fn s129_mode_bound(k: u32, mode: u8) -> f32 {
    let iso = k as f32 + (1.0 - ROUND);
    match mode {
        1 => s129_bound(k),
        2 => f32::midpoint(iso, s129_bound(k)),
        _ => iso,
    }
}

/// S-130 (09 §2.3.2): [`quant`] with the boundaries of `mode` given here instead of the
/// process-wide [`ROUND_MODE`] (and without the R-74 hook) — the `ra` step quantises once
/// with the midpoints at the gain and scalefactors the ISO search already fixed.
#[cfg(feature = "experiments")]
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0 ≤ w ≤ 8206.5
pub fn quant_with(a: f32, step: f32, mode: u8) -> Option<u32> {
    let w = a * step + ROUND;
    if w > 8206.5 {
        return None;
    }
    Some(s129_round(a * step, w as u32, mode))
}

/// S-129: `q = trunc(y + 0.4054)` moved up by one when `y` passes the `mode` boundary
/// between `q` and `q + 1` (`q ≥ 1`; every `mode` boundary lies below the ISO one, so the
/// value only ever moves up, and never past [`MAX_IX`]). `k = 0` keeps 0.5946.
#[cfg(feature = "experiments")]
#[inline]
fn s129_round(y: f32, q: u32, mode: u8) -> u32 {
    if mode == 0 || q == 0 || q >= MAX_IX {
        return q;
    }
    q + u32::from(y >= s129_mode_bound(q, mode))
}

/// Quantise a granule at exponent `e = gg − 210` (scalefactors 0, E-01): `ix[i]` with the
/// sign of `x[i]`, from `a[i] = pow34(|x[i]|)`. `false` (and `ix` unspecified) if any line
/// exceeds [`MAX_IX`].
#[allow(clippy::cast_possible_wrap)] // magnitude ≤ 8206
pub fn quantize_flat(x: &[f32; 576], a: &[f32; 576], e: i32, ix: &mut [i32; 576]) -> bool {
    let step = step34(e);
    for ((o, &xi), &ai) in ix.iter_mut().zip(x.iter()).zip(a.iter()) {
        let Some(q) = quant(ai, step) else {
            return false;
        };
        *o = if xi < 0.0 { -(q as i32) } else { q as i32 };
    }
    true
}

#[cfg(test)]
#[allow(
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    fn ulps(a: f32, b: f32) -> u32 {
        a.to_bits().abs_diff(b.to_bits())
    }

    /// E-61: the encoder's `pow43`·`gain` give the core functions' bits for every input
    /// (all `u16`; gain exponents far beyond both clamps).
    #[test]
    fn e61_pow43_gain_match_core() {
        for n in 0..=u16::MAX {
            assert_eq!(
                pow43(n).to_bits(),
                sori_mp3_core::pow::pow43(n).to_bits(),
                "n {n}"
            );
        }
        for q in -5000..5000 {
            assert_eq!(
                gain(q).to_bits(),
                sori_mp3_core::pow::gain(q).to_bits(),
                "q {q}"
            );
        }
        for q in [i32::MIN, i32::MIN + 1, i32::MAX, i32::MAX - 3] {
            assert_eq!(gain(q).to_bits(), sori_mp3_core::pow::gain(q).to_bits());
        }
    }

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        /// Random f32 with exponent in `lo..hi` and a random mantissa.
        fn f32_exp(&mut self, lo: i32, hi: i32) -> f32 {
            let span = (hi - lo) as u64;
            let e = lo + (self.next() % span) as i32;
            let m = (self.next() >> 41) as u32 & 0x007F_FFFF;
            f32::from_bits((((e + 127) as u32) << 23) | m)
        }
    }

    #[test]
    fn s16_literals() {
        for (s, &v) in S16.iter().enumerate() {
            let exact = 2f64.powf(s as f64 / 16.0);
            assert!((v - exact).abs() <= exact * 1.2e-16, "{s}");
        }
        for k in 0..4 {
            assert_eq!(S16[4 * k], QUARTER[k]);
        }
        assert_eq!(C1, QUARTER[1] - 1.0);
        assert_eq!(TINY, 2f32.powi(-100));
    }

    /// The five-step division kernel of 09 §2.2 (the reference of the S-72 roots).
    fn root4_div5(m: f64) -> f64 {
        let mut z = 1.0 + C1 * (m - 1.0);
        for _ in 0..5 {
            z = (3.0 * z + m / (z * z * z)) / 4.0;
        }
        z
    }

    /// E-64: the pre-S-72 per-line kernel — [`pow34_sqrt`] on the five-step division root —
    /// kept as the reference of the default (division-free, line-batched) path.
    #[allow(clippy::cast_possible_truncation)]
    fn pow34_sqrt_div5(x: f32) -> (f32, f32) {
        if !x.is_finite() || x < TINY {
            return (0.0, 0.0);
        }
        let bits = x.to_bits();
        let k = ((bits >> 23) & 0xFF) as i32 - 127;
        let r = root4_div5(f64::from(f32::from_bits(
            (bits & 0x007F_FFFF) | 0x3F80_0000,
        )));
        let (p3, s3) = ((3 * k).div_euclid(4), (3 * k).rem_euclid(4) as usize);
        let (p2, s2) = ((2 * k).div_euclid(4), (2 * k).rem_euclid(4) as usize);
        (
            ((r * r * r) * QUARTER[s3] * pow2(p3)) as f32,
            ((r * r) * QUARTER[s2] * pow2(p2)) as f32,
        )
    }

    /// S-72 (design 20 §2.1): the division-free root gives the five-step `f32` results of
    /// `pow34` and `sqrt_q` for every mantissa (2²³) × quarter class (4) — the products
    /// `(r³ or r²) · QUARTER[s]` rounded to `f32`; the `2^p` factor is exact and the results
    /// stay normal (09 §2.4), so the exponent does not change the rounding. Also recorded:
    /// four division steps are exact too, three are one case short. Release only (2²⁵
    /// cases × 3).
    #[test]
    #[cfg_attr(debug_assertions, ignore = "2^25 cases: release only")]
    #[allow(clippy::cast_possible_truncation)]
    fn s72_root4_div_free_exact() {
        let div = |m: f64, n: usize| {
            let mut z = 1.0 + C1 * (m - 1.0);
            for _ in 0..n {
                z = (3.0 * z + m / (z * z * z)) / 4.0;
            }
            z
        };
        let (mut free, mut d4, mut d3) = (0u32, 0u32, 0u32);
        for mb in 0u32..(1 << 23) {
            let m = f64::from(f32::from_bits(mb | 0x3F80_0000));
            let z5 = root4_div5(m);
            let (zf, z4, z3) = (root4_div_free(m), div(m, 4), div(m, 3));
            for q in QUARTER {
                let f = |z: f64| (((z * z * z) * q) as f32, ((z * z) * q) as f32);
                free += u32::from(f(zf) != f(z5));
                d4 += u32::from(f(z4) != f(z5));
                d3 += u32::from(f(z3) != f(z5));
            }
        }
        assert_eq!(free, 0, "division-free, 4 steps");
        assert_eq!(d4, 0, "division, 4 steps");
        assert_eq!(d3, 1, "division, 3 steps");
    }

    /// S-72 (design 20 §2.2): the line-batched kernel = `pow34_sqrt` bit for bit over every
    /// exponent with mantissa samples, the special values, and a partial `n`.
    #[test]
    fn s72_lines_match_pow34_sqrt() {
        let mut xs: Vec<f32> = Vec::new();
        for e in 0u32..256 {
            for mb in [0u32, 1, 0x12_3457, 0x38_f2ad, 0x40_0000, 0x7F_FFFF] {
                xs.push(f32::from_bits((e << 23) | mb));
                xs.push(-f32::from_bits((e << 23) | mb));
            }
        }
        xs.extend([
            0.0,
            -0.0,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            TINY,
            -TINY,
        ]);
        for chunk in xs.chunks(576) {
            let mut x = [0.0f32; 576];
            x[..chunk.len()].copy_from_slice(chunk);
            for n in [chunk.len(), chunk.len() / 2] {
                let (mut a, mut h) = ([7.0f32; 576], [7.0f32; 576]);
                pow34_sqrt_lines(&x, n, &mut a, &mut h);
                for i in 0..576 {
                    if i < n {
                        let (wa, wh) = pow34_sqrt(x[i].abs());
                        assert_eq!(
                            (a[i].to_bits(), h[i].to_bits()),
                            (wa.to_bits(), wh.to_bits()),
                            "{}",
                            x[i]
                        );
                        // E-64: and the pre-S-72 division kernel (the old default).
                        let (oa, oh) = pow34_sqrt_div5(x[i].abs());
                        assert_eq!(
                            (a[i].to_bits(), h[i].to_bits()),
                            (oa.to_bits(), oh.to_bits()),
                            "div5 {}",
                            x[i]
                        );
                    } else {
                        assert_eq!((a[i], h[i]), (7.0, 7.0));
                    }
                }
            }
        }
    }

    /// 09 §9 ①: `pow34` within 1 ulp of the f64 reference — random samples over exponents
    /// 2^-100..2^20 plus m = 1, 1.5 and just below 2 at every exponent.
    /// E-53: the fused kernel equals the two separate functions bit for bit.
    #[test]
    fn pow34_sqrt_matches_separate() {
        let mut rng = Rng(0x0e53_0e53_0e53_0e53);
        let mut xs: Vec<f32> = (0..300_000).map(|_| rng.f32_exp(-110, 30)).collect();
        xs.extend([
            0.0,
            -0.0,
            1e-31,
            f32::NAN,
            f32::INFINITY,
            f32::MAX,
            1.0,
            16.0,
            TINY,
        ]);
        xs.push(f32::from_bits(TINY.to_bits() - 1));
        for &x in &xs {
            let (a, h) = pow34_sqrt(x);
            assert_eq!(a.to_bits(), pow34(x).to_bits(), "pow34 {x:e}");
            assert_eq!(h.to_bits(), sqrt_q(x).to_bits(), "sqrt_q {x:e}");
        }
    }

    #[test]
    fn pow34_within_one_ulp() {
        let mut rng = Rng(0x1234_5678_9abc_def1);
        let mut xs: Vec<f32> = (0..200_000).map(|_| rng.f32_exp(-100, 21)).collect();
        for e in -100..=20 {
            for m in [1.0f32, 1.5, 2.0 - f32::EPSILON] {
                xs.push(m * 2f32.powi(e));
            }
        }
        let mut worst = 0;
        for &x in &xs {
            let want = (f64::from(x)).powf(0.75) as f32;
            let got = pow34(x);
            let d = ulps(got, want);
            assert!(d <= 1, "pow34({x:e}) = {got:e}, want {want:e}");
            worst = worst.max(d);
        }
        assert!(worst <= 1);
        assert_eq!(pow34(0.0), 0.0);
        assert_eq!(pow34(1e-31), 0.0);
        assert_eq!(pow34(f32::NAN), 0.0);
        assert_eq!(pow34(f32::INFINITY), 0.0);
        assert_eq!(pow34(1.0), 1.0);
        assert_eq!(pow34(16.0), 8.0);
    }

    #[test]
    fn sqrt_q_within_one_ulp() {
        let mut rng = Rng(0x5eed_0000_1111_2222);
        for _ in 0..200_000 {
            let x = rng.f32_exp(-100, 21);
            let want = f64::from(x).sqrt() as f32;
            assert!(ulps(sqrt_q(x), want) <= 1, "{x:e}");
        }
        assert_eq!(sqrt_q(4.0), 2.0);
        assert_eq!(sqrt_q(0.0), 0.0);
        assert_eq!(sqrt_q(f32::NAN), 0.0);
    }

    #[test]
    fn p8_matches_reference() {
        for e in -338..=45 {
            let want = 2f64.powf(3.0 * f64::from(e) / 8.0) as f32;
            assert!(ulps(p8(e), want) <= 1, "{e}");
        }
        assert_eq!(p8(0), 1.0);
        assert_eq!(p8(8), 8.0);
    }

    #[test]
    fn step34_matches_reference() {
        for e in -338..=45 {
            let want = 2f64.powf(-3.0 * f64::from(e) / 16.0) as f32;
            assert!(ulps(step34(e), want) <= 1, "{e}");
        }
        assert_eq!(step34(0), 1.0);
        assert_eq!(step34(-16), 8.0);
    }

    /// 09 §9 ①: the quantiser decision equals the exact `nint(t − 0.0946)` except next to a
    /// rounding boundary (relative 1e-5); never more than one apart.
    #[test]
    fn quant_matches_exact_nint_away_from_boundaries() {
        let mut rng = Rng(0x0dd_ba11_cafe_f00d);
        let (mut checked, mut near) = (0u32, 0u32);
        for _ in 0..30_000 {
            let x = rng.f32_exp(-60, 4);
            let e = -338 + (rng.next() % 384) as i32;
            let t = (f64::from(x) * 2f64.powf(-f64::from(e) / 4.0)).powf(0.75);
            let exact_w = t + 0.4054;
            let got = quant(pow34(x), step34(e));
            if exact_w > 8206.5 {
                continue;
            }
            let Some(got) = got else {
                // Only at the edge 8206.5 itself.
                assert!(exact_w > 8206.49, "{x} {e}");
                continue;
            };
            let want = exact_w.floor() as u32;
            let frac = exact_w - exact_w.floor();
            let boundary = frac.min(1.0 - frac) <= 1e-5 * exact_w.max(1.0);
            if boundary {
                near += 1;
                assert!(got.abs_diff(want) <= 1);
            } else {
                assert_eq!(got, want, "x {x:e} e {e} t {t}");
                checked += 1;
            }
        }
        assert!(checked > 10_000, "{checked} {near}");
    }

    /// S-129: `s129_bound(k)` is the `f32` of the exact midpoint boundary for every
    /// `k = 1 … 8205`; it lies between the ISO boundary and `k + 1/2`; the modes order
    /// `rn ≤ rh ≤ iso`; `k = 0` keeps 0.5946 in every mode.
    #[cfg(feature = "experiments")]
    #[test]
    fn s129_bounds_match_exact() {
        let mut off = 0;
        for k in 1..MAX_IX {
            let kf = f64::from(k);
            let exact = f64::midpoint(kf.powf(4.0 / 3.0), (kf + 1.0).powf(4.0 / 3.0)).powf(0.75);
            let b = s129_bound(k);
            if b != exact as f32 {
                off += 1;
            }
            assert!(ulps(b, exact as f32) <= 1, "{k} {b} {exact}");
            assert!(
                f64::from(b) >= kf + 0.5 && f64::from(b) < kf + 0.5946,
                "{k}"
            );
            let (rn, rh, iso) = (
                s129_mode_bound(k, 1),
                s129_mode_bound(k, 2),
                s129_mode_bound(k, 0),
            );
            assert!(rn <= rh && rh <= iso, "{k}");
        }
        assert_eq!(off, 0, "boundaries off the f32 of the exact value");
        for m in 0..3 {
            assert_eq!(s129_round(0.5945, 0, m), 0);
        }
        // 1.53 rounds to 2 at the midpoints (1.528), stays 1 under ISO (1.5946) and rh (1.561).
        assert_eq!(s129_round(1.53, 1, 0), 1);
        assert_eq!(s129_round(1.53, 1, 1), 2);
        assert_eq!(s129_round(1.53, 1, 2), 1);
        assert_eq!(s129_round(1.57, 1, 2), 2);
        // Never past MAX_IX.
        assert_eq!(s129_round(8206.4, 8206, 1), 8206);
    }

    #[test]
    fn values_above_8206_are_refused_not_clipped() {
        // a·S + 0.4054 > 8206.5: refused (09 §2.4).
        assert_eq!(quant(8206.2, 1.0), None);
        assert_eq!(quant(8206.0, 1.0), Some(8206));
        assert_eq!(quant(0.5945, 1.0), Some(0)); // 0.9999 → 0
        assert_eq!(quant(0.5946, 1.0), Some(1));
        let x = [1.0e6f32; 576];
        let a = core::array::from_fn(|i| pow34(x[i]));
        let mut ix = [0; 576];
        // 1e6 at e = 0: (1e6)^0.75 ≈ 31623 > 8206.
        assert!(!quantize_flat(&x, &a, 0, &mut ix));
        assert!(quantize_flat(&x, &a, 20, &mut ix)); // 2^(-15/4 ... ) brings it under
        assert!(ix.iter().all(|&v| v > 0 && v <= 8206));
    }
}
