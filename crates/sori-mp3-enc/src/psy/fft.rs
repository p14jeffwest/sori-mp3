//! Real-input FFT of the psychoacoustic model (design 06 §6.2): an `N`-point real transform
//! as one `N/2`-point complex radix-2 FFT (iterative, decimation in time, bit-reversed input
//! order) plus the split step. Twiddle factors are read from the `cos(π m/1024)` grid
//! (`sori_mp3_core::fmath::G`); every product and sum is in a fixed order, no FMA (D-0012).

// Short names follow the formulas of design 06 §3.
#![allow(clippy::many_single_char_names, clippy::similar_names)]

use sori_mp3_core::fmath::G;

/// Twiddle of the FFT: `(cos_grid(m), sin_grid(m))`, `m = 0..=1024` — every grid index the
/// radix stages (`< 1024`) and the split step (`≤ 1024`) read. `sin_grid(m)` =
/// `cos_grid(512 − m)`: for `m ≤ 512` that is `G[512 − m]`; for `512 < m ≤ 1024` it is
/// `cos_grid(m − 512)` by evenness (`512 − m` is negative, `rem_euclid` maps it to
/// `2048 − (m − 512)` and the fold back gives `m − 512`). Only lookups and a negation of `G`,
/// so the values are the grid functions' bit for bit.
///
/// E-53 kept these in an 8 KiB `const` table `TW`; E-57 (T-160 candidate 3) reads `G`
/// directly. To keep the table's speed the loops are split at `m = 512` so each half reads
/// one branch-free form: [`tw_lo`] (`m ≤ 512`) and [`tw_hi`] (`512 < m ≤ 1024`).
#[cfg(test)]
const fn tw(m: usize) -> (f32, f32) {
    if m <= 512 {
        tw_lo(m)
    } else {
        tw_hi(m)
    }
}

/// [`tw`] for `m ≤ 512`: `(G[m], G[512 − m])`.
#[inline]
const fn tw_lo(m: usize) -> (f32, f32) {
    (G[m], G[512 - m])
}

/// [`tw`] for `512 < m ≤ 1024`: `(−G[1024 − m], G[m − 512])` (`cos_grid` folded).
#[inline]
const fn tw_hi(m: usize) -> (f32, f32) {
    (-G[1024 - m], G[m - 512])
}

/// Bit reversal of the 9-bit index `i < 512` (E-53, `const`): the packing step reads
/// `REV9[i] >> (9 − log₂ m)` for `m ≤ 512` complex points (the long 1024-point transform);
/// it replaces `usize::reverse_bits` per sample. The values are the same indices.
const REV9: [u16; 512] = {
    let mut t = [0u16; 512];
    let mut i = 0;
    while i < 512 {
        let mut r = 0u16;
        let mut b = 0;
        while b < 9 {
            if i & (1 << b) != 0 {
                r |= 1 << (8 - b);
            }
            b += 1;
        }
        t[i] = r;
        i += 1;
    }
    t
};

/// A complex number `(re, im)`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Cplx {
    /// Real part.
    pub re: f32,
    /// Imaginary part.
    pub im: f32,
}

impl Cplx {
    /// `|z|²` (`re² + im²`).
    pub fn norm2(self) -> f32 {
        self.re * self.re + self.im * self.im
    }
}

/// `X[k] = Σ_n x[n] e^{−2πi kn/N}` for `k = 0..=N/2` (`out.len() = N/2 + 1`), `x.len() = N`
/// a power of two from 4 to 2048. `z` is scratch of `N/2` points.
pub fn real_fft(x: &[f32], z: &mut [Cplx], out: &mut [Cplx]) {
    let n = x.len();
    let m = n / 2;
    debug_assert!(n.is_power_of_two() && (4..=2048).contains(&n));
    debug_assert!(z.len() == m && out.len() == m + 1);
    // Pack even/odd samples into one complex sequence, bit-reversed.
    let bits = m.trailing_zeros();
    for (i, zi) in z.iter_mut().enumerate() {
        let j = if m <= 512 {
            usize::from(REV9[i]) >> (9 - bits)
        } else {
            // m = 1024: bit 9 of i becomes bit 0 of j.
            (usize::from(REV9[i & 511]) << 1) | (i >> 9)
        };
        *zi = Cplx {
            re: x[2 * j],
            im: x[2 * j + 1],
        };
    }
    // Radix-2 stages: W = e^{−2πi j/len} = cos − i·sin at grid index 2048·j/len.
    // E-65 (design 20 §2.6): the smallest stages run block outer, `j` inner with the stage's
    // twiddles read once into an array ([`small_stage`]); the larger stages keep E-53's `j`
    // outer, block inner ([`stage_column`]). E-65 took len 2 and 4; E-66 adds len 8 and 16
    // (≈ 340 B of wasm each, back in the budget of D-0378 ②). Each butterfly touches its own
    // two points and does the same products and sums in the same order, so the result is
    // bit-identical (`real_fft_e64` in the tests).
    if m >= 2 {
        small_stage::<1>(z);
    }
    if m >= 4 {
        small_stage::<2>(z);
    }
    if m >= 8 {
        small_stage::<4>(z);
    }
    if m >= 16 {
        small_stage::<8>(z);
    }
    let mut len = 32;
    while len <= m {
        let half = len / 2;
        let step = 2048 / len;
        // `step · half = 1024`: `j ≤ half/2` ⇔ grid index ≤ 512 (E-57: split, see [`tw`]).
        let mid = half / 2;
        for j in 0..=mid {
            stage_column(z, j, half, len, tw_lo(step * j));
        }
        for j in mid + 1..half {
            stage_column(z, j, half, len, tw_hi(step * j));
        }
        len *= 2;
    }
    // Split: Xe = ½(Z[k] + conj Z[m−k]), Xo = −½i(Z[k] − conj Z[m−k]),
    // X[k] = Xe + e^{−2πik/N}·Xo, grid index 2048·k/N.
    // `step · m = 1024`: `k ≤ m/2` ⇔ grid index ≤ 512 (E-57: split, see [`tw`]).
    // E-65 (design 20 §2.6): the partner `Z[(m − k mod m) mod m]` of `Z[k mod m]` (`k ≤ m`)
    // is found by a comparison and a subtraction instead of two remainders — the same points,
    // so the same bits.
    let step = 2048 / n;
    let (lo, hi) = out.split_at_mut(m / 2 + 1);
    let pair = |k: usize| {
        let ka = if k < m { k } else { 0 };
        let kb = if ka == 0 { 0 } else { m - ka };
        (z[ka], z[kb])
    };
    for (k, o) in lo.iter_mut().enumerate() {
        let (a, b) = pair(k);
        *o = split_bin(a, b, tw_lo(step * k));
    }
    for (k, o) in (m / 2 + 1..).zip(hi) {
        let (a, b) = pair(k);
        *o = split_bin(a, b, tw_hi(step * k));
    }
}

/// E-65: one radix-2 stage of `len = 2·H` points per block, block outer and `j` inner.
/// Twiddle `j` is at grid index `step·j` (`step = 1024/H`), `≤ 512` exactly for `j ≤ H/2`
/// (the split of [`real_fft`]). The butterfly is [`stage_column`]'s.
#[inline]
fn small_stage<const H: usize>(z: &mut [Cplx]) {
    let step = 1024 / H;
    let tw: [(f32, f32); H] = core::array::from_fn(|j| {
        if j <= H / 2 {
            tw_lo(step * j)
        } else {
            tw_hi(step * j)
        }
    });
    for blk in z.chunks_exact_mut(2 * H) {
        let (lo, hi) = blk.split_at_mut(H);
        for ((a, b), &(c, s)) in lo.iter_mut().zip(hi.iter_mut()).zip(&tw) {
            let (x, y) = (*a, *b);
            let tr = y.re * c + y.im * s;
            let ti = y.im * c - y.re * s;
            *a = Cplx {
                re: x.re + tr,
                im: x.im + ti,
            };
            *b = Cplx {
                re: x.re - tr,
                im: x.im - ti,
            };
        }
    }
}

/// One radix-2 butterfly column: index `j` of every block of `len` points, twiddle `(c, s)`.
#[inline]
fn stage_column(z: &mut [Cplx], j: usize, half: usize, len: usize, (c, s): (f32, f32)) {
    let m = z.len();
    let mut start = 0;
    while start < m {
        let a = z[start + j];
        let b = z[start + j + half];
        let tr = b.re * c + b.im * s;
        let ti = b.im * c - b.re * s;
        z[start + j] = Cplx {
            re: a.re + tr,
            im: a.im + ti,
        };
        z[start + j + half] = Cplx {
            re: a.re - tr,
            im: a.im - ti,
        };
        start += len;
    }
}

/// Output `k` of the split step from `a = Z[k]` and its partner `b = Z[(m − k) mod m]`,
/// twiddle `(c, s)` at grid index `2048·k/N`.
#[inline]
fn split_bin(a: Cplx, b: Cplx, (c, s): (f32, f32)) -> Cplx {
    let er = 0.5 * (a.re + b.re);
    let ei = 0.5 * (a.im - b.im);
    // (a − conj b) = (a.re − b.re) + i(a.im + b.im); times −½i:
    let or = 0.5 * (a.im + b.im);
    let oi = -0.5 * (a.re - b.re);
    // (or + i·oi)(c − i·s)
    let tr = or * c + oi * s;
    let ti = oi * c - or * s;
    Cplx {
        re: er + tr,
        im: ei + ti,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    extern crate std;
    use super::*;
    use alloc::vec;

    /// E-53: the `const` tables hold exactly the values the grid functions return.
    #[test]
    #[allow(clippy::cast_possible_wrap)]
    fn tables_match_grid_functions() {
        use sori_mp3_core::fmath::{cos_grid, sin_grid};
        for (m, (c, s)) in (0..=1024).map(|m| (m, tw(m))) {
            assert_eq!(c.to_bits(), cos_grid(m as i32).to_bits(), "cos {m}");
            assert_eq!(s.to_bits(), sin_grid(m as i32).to_bits(), "sin {m}");
        }
        for bits in 1..=10u32 {
            let m = 1usize << bits;
            for i in 0..m {
                let want = i.reverse_bits() >> (usize::BITS - bits);
                let got = if m <= 512 {
                    usize::from(REV9[i]) >> (9 - bits)
                } else {
                    (usize::from(REV9[i & 511]) << 1) | (i >> 9)
                };
                assert_eq!(got, want, "m {m} i {i}");
            }
        }
    }

    /// E-65: the E-64 transform (every stage `j` outer, split step with remainders), kept as
    /// the reference the reordered stages and the remainder-free split must match bit for bit.
    #[allow(clippy::many_single_char_names)]
    fn real_fft_e64(x: &[f32], z: &mut [Cplx], out: &mut [Cplx]) {
        let n = x.len();
        let m = n / 2;
        debug_assert!(n.is_power_of_two() && (4..=2048).contains(&n));
        debug_assert!(z.len() == m && out.len() == m + 1);
        // Pack even/odd samples into one complex sequence, bit-reversed.
        let bits = m.trailing_zeros();
        for (i, zi) in z.iter_mut().enumerate() {
            let j = if m <= 512 {
                usize::from(REV9[i]) >> (9 - bits)
            } else {
                // m = 1024: bit 9 of i becomes bit 0 of j.
                (usize::from(REV9[i & 511]) << 1) | (i >> 9)
            };
            *zi = Cplx {
                re: x[2 * j],
                im: x[2 * j + 1],
            };
        }
        // Radix-2 stages: W = e^{−2πi j/len} = cos − i·sin at grid index 2048·j/len.
        // E-53: the twiddle of index `j` is read once per stage and applied to every
        // block (`j` outer, block inner). Each butterfly touches its own two points and does the
        // same products and sums in the same order as before, so the result is bit-identical.
        let mut len = 2;
        while len <= m {
            let half = len / 2;
            let step = 2048 / len;
            // `step · half = 1024`: `j ≤ half/2` ⇔ grid index ≤ 512 (E-57: split, see [`tw`]).
            let mid = half / 2;
            for j in 0..=mid.min(half - 1) {
                stage_column_e64(z, j, half, len, tw_lo(step * j));
            }
            for j in mid + 1..half {
                stage_column_e64(z, j, half, len, tw_hi(step * j));
            }
            len *= 2;
        }
        // Split: Xe = ½(Z[k] + conj Z[m−k]), Xo = −½i(Z[k] − conj Z[m−k]),
        // X[k] = Xe + e^{−2πik/N}·Xo, grid index 2048·k/N.
        // `step · m = 1024`: `k ≤ m/2` ⇔ grid index ≤ 512 (E-57: split, see [`tw`]).
        let step = 2048 / n;
        let (lo, hi) = out.split_at_mut(m / 2 + 1);
        for (k, o) in lo.iter_mut().enumerate() {
            *o = split_bin_e64(z, m, k, tw_lo(step * k));
        }
        for (k, o) in (m / 2 + 1..).zip(hi) {
            *o = split_bin_e64(z, m, k, tw_hi(step * k));
        }
    }

    /// One radix-2 butterfly column: index `j` of every block of `len` points, twiddle `(c, s)`.
    fn stage_column_e64(z: &mut [Cplx], j: usize, half: usize, len: usize, (c, s): (f32, f32)) {
        let m = z.len();
        let mut start = 0;
        while start < m {
            let a = z[start + j];
            let b = z[start + j + half];
            let tr = b.re * c + b.im * s;
            let ti = b.im * c - b.re * s;
            z[start + j] = Cplx {
                re: a.re + tr,
                im: a.im + ti,
            };
            z[start + j + half] = Cplx {
                re: a.re - tr,
                im: a.im - ti,
            };
            start += len;
        }
    }

    /// Output `k` of the split step, twiddle `(c, s)` at grid index `2048·k/N`.
    fn split_bin_e64(z: &[Cplx], m: usize, k: usize, (c, s): (f32, f32)) -> Cplx {
        let a = z[k % m];
        let b = z[(m - k % m) % m];
        let er = 0.5 * (a.re + b.re);
        let ei = 0.5 * (a.im - b.im);
        // (a − conj b) = (a.re − b.re) + i(a.im + b.im); times −½i:
        let or = 0.5 * (a.im + b.im);
        let oi = -0.5 * (a.re - b.re);
        // (or + i·oi)(c − i·s)
        let tr = or * c + oi * s;
        let ti = oi * c - or * s;
        Cplx {
            re: er + tr,
            im: ei + ti,
        }
    }

    /// E-65/E-66: the reordered transform equals the E-64 one bit for bit (every size, random
    /// and special inputs — zeros of both signs, huge values, infinities, NaN). From `n = 16`
    /// on it runs the len 8 small stage, from `n = 32` on also len 16 (E-66).
    #[test]
    fn e65_matches_e64_bitwise() {
        let mut st = 0x2545_f491_4f6c_dd1du64;
        for n in [4usize, 8, 16, 32, 64, 128, 256, 512, 1024, 2048] {
            for trial in 0..10 {
                let x: alloc::vec::Vec<f32> = (0..n)
                    .map(|i| {
                        st ^= st << 13;
                        st ^= st >> 7;
                        st ^= st << 17;
                        let r = ((st >> 40) as f32 / (1u64 << 24) as f32 - 0.5) * 65536.0;
                        match (trial, i % 5) {
                            (0, _) => 0.0,
                            (1, k) if k < 2 => -0.0,
                            (2, 0) => 3.0e38,
                            (3, 1) => f32::INFINITY,
                            (4, 2) => f32::NAN,
                            (5, _) => r * 1.0e-40,
                            _ => r,
                        }
                    })
                    .collect();
                let (mut z1, mut z2) = (vec![Cplx::default(); n / 2], vec![Cplx::default(); n / 2]);
                let mut o1 = vec![Cplx::default(); n / 2 + 1];
                let mut o2 = vec![Cplx::default(); n / 2 + 1];
                real_fft(&x, &mut z1, &mut o1);
                real_fft_e64(&x, &mut z2, &mut o2);
                for (k, (a, b)) in o1.iter().zip(&o2).enumerate() {
                    assert_eq!(
                        (a.re.to_bits(), a.im.to_bits()),
                        (b.re.to_bits(), b.im.to_bits()),
                        "n {n} trial {trial} k {k}"
                    );
                }
            }
        }
    }

    /// The pre-E-53 transform (twiddles from the grid functions per butterfly, block outer,
    /// `reverse_bits` packing), kept as the reference the table version must match bit for bit.
    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
    fn real_fft_ref(x: &[f32], z: &mut [Cplx], out: &mut [Cplx]) {
        use sori_mp3_core::fmath::{cos_grid, sin_grid};
        let n = x.len();
        let m = n / 2;
        let bits = m.trailing_zeros();
        for (i, zi) in z.iter_mut().enumerate() {
            let j = i.reverse_bits() >> (usize::BITS - bits);
            *zi = Cplx {
                re: x[2 * j],
                im: x[2 * j + 1],
            };
        }
        let mut len = 2;
        while len <= m {
            let half = len / 2;
            let step = (2048 / len) as i32;
            let mut start = 0;
            while start < m {
                for j in 0..half {
                    let c = cos_grid(step * j as i32);
                    let s = sin_grid(step * j as i32);
                    let a = z[start + j];
                    let b = z[start + j + half];
                    let tr = b.re * c + b.im * s;
                    let ti = b.im * c - b.re * s;
                    z[start + j] = Cplx {
                        re: a.re + tr,
                        im: a.im + ti,
                    };
                    z[start + j + half] = Cplx {
                        re: a.re - tr,
                        im: a.im - ti,
                    };
                }
                start += len;
            }
            len *= 2;
        }
        let step = (2048 / n) as i32;
        for (k, o) in out.iter_mut().enumerate() {
            let a = z[k % m];
            let b = z[(m - k % m) % m];
            let er = 0.5 * (a.re + b.re);
            let ei = 0.5 * (a.im - b.im);
            let or = 0.5 * (a.im + b.im);
            let oi = -0.5 * (a.re - b.re);
            let c = cos_grid(step * k as i32);
            let s = sin_grid(step * k as i32);
            let tr = or * c + oi * s;
            let ti = oi * c - or * s;
            *o = Cplx {
                re: er + tr,
                im: ei + ti,
            };
        }
    }

    /// E-53: the table transform equals the reference bit for bit (every size, random and
    /// special inputs — zeros of both signs, a huge value).
    #[test]
    fn matches_reference_bitwise() {
        let mut st = 0x9e37_79b9_7f4a_7c15u64;
        for n in [4usize, 8, 16, 32, 64, 128, 256, 512, 1024, 2048] {
            for trial in 0..6 {
                let x: alloc::vec::Vec<f32> = (0..n)
                    .map(|i| {
                        st ^= st << 13;
                        st ^= st >> 7;
                        st ^= st << 17;
                        match (trial, i % 7) {
                            (0, _) => 0.0,
                            (1, k) if k < 3 => -0.0,
                            (2, 0) => 3.0e30,
                            _ => ((st >> 40) as f32 / (1u64 << 24) as f32 - 0.5) * 65536.0,
                        }
                    })
                    .collect();
                let (mut z1, mut z2) = (vec![Cplx::default(); n / 2], vec![Cplx::default(); n / 2]);
                let mut o1 = vec![Cplx::default(); n / 2 + 1];
                let mut o2 = vec![Cplx::default(); n / 2 + 1];
                real_fft(&x, &mut z1, &mut o1);
                real_fft_ref(&x, &mut z2, &mut o2);
                for (k, (a, b)) in o1.iter().zip(&o2).enumerate() {
                    assert_eq!(
                        (a.re.to_bits(), a.im.to_bits()),
                        (b.re.to_bits(), b.im.to_bits()),
                        "n {n} trial {trial} k {k}"
                    );
                }
            }
        }
    }

    /// Against a direct `f64` DFT: relative L2 error ≤ 2⁻¹⁹ (06 §6.3).
    #[test]
    fn matches_direct_dft() {
        let mut st = 0x1234_5678_9abc_def1u64;
        for n in [8usize, 16, 64, 256, 1024] {
            for _ in 0..4 {
                let x: alloc::vec::Vec<f32> = (0..n)
                    .map(|_| {
                        st ^= st << 13;
                        st ^= st >> 7;
                        st ^= st << 17;
                        ((st >> 40) as f32 / (1u64 << 24) as f32 - 0.5) * 1000.0
                    })
                    .collect();
                let mut z = vec![Cplx::default(); n / 2];
                let mut out = vec![Cplx::default(); n / 2 + 1];
                real_fft(&x, &mut z, &mut out);
                let (mut num, mut den) = (0.0f64, 0.0f64);
                for (k, o) in out.iter().enumerate() {
                    let (mut re, mut im) = (0.0f64, 0.0f64);
                    for (i, &v) in x.iter().enumerate() {
                        let a = -2.0 * core::f64::consts::PI * ((k * i) % n) as f64 / n as f64;
                        re += f64::from(v) * a.cos();
                        im += f64::from(v) * a.sin();
                    }
                    num += (f64::from(o.re) - re).powi(2) + (f64::from(o.im) - im).powi(2);
                    den += re * re + im * im;
                }
                let rel = (num / den).sqrt();
                assert!(rel <= 2f64.powi(-19), "n {n}: rel {rel:e}");
            }
        }
    }
}
