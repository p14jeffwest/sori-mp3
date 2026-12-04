//! Fast front-end transforms (task E-09c, D-0096 ②): the folded analysis matrix of design
//! 08 §2.3 and the DCT-IV MDCT of 08 §3.4. The slow O(N²) forms in `crate::analysis` and
//! `crate::hybrid` stay as the reference ([`Transform::Reference`], D-0006) and are the
//! tolerance yardstick of the tests here (08 §7: fast ≠ slow bit for bit, "same
//! implementation → same bits").
//!
//! - **Analysis** `S[i] = Σ_{k=0}^{63} cos((2i+1)(k−16)π/64) Y[k]`: with `j = k − 16` the
//!   cosine is even in `j` and `cos((2i+1)(64−j)π/64) = −cos((2i+1)jπ/64)` (the `j = 32`
//!   column is 0), so `Y` folds into 32 values `V` and `S` is the 32-point DCT-III
//!   `S[i] = Σ_{j=0}^{31} V[j] cos((2i+1)jπ/64)` ([`fold_y`], [`dct3_32`]). The DCT-III runs
//!   as the even/odd split of B. G. Lee, "A new algorithm to compute the discrete cosine
//!   transform", IEEE Trans. ASSP 32(6), 1984: `X[i] = E[i] + O[i] / (2 cos φ_i)`,
//!   `X[N−1−i] = E[i] − O[i] / (2 cos φ_i)`, `φ_i = (2i+1)π/(2N)`, where `E` is the half-size
//!   DCT-III of the even inputs and `O` that of `w[m] = v[2m+1] + v[2m−1]` (`v[−1] = 0`).
//!   80 multiplications instead of 2048.
//! - **MDCT** (08 §3.4): fold the windowed block `z` (n = 2N) into `u` (N values), then the
//!   N-point DCT-IV `x_i = Σ_k u_k cos(π/N (k+½)(i+½))` from a const table — the angles are
//!   `π/72 · (2k+1)(2i+1)` (N = 18) and `π/72 · 3(2k+1)(2i+1)` (N = 6), read from the same
//!   grid `core::mdct::cos72` as the slow path. 324 (long) / 36 (short) multiplications
//!   instead of 648 / 72, and no per-coefficient grid lookups.
//!
//! All coefficients are rounded to `f32` once at compile time (D-0012: no libm, no FMA,
//! fixed summation order).

use sori_mp3_core::mdct::cos72;

/// Which implementation of the analysis filterbank and the MDCT the encoder runs (task
/// E-09c, D-0096 ②).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Transform {
    /// Folded analysis matrix + Lee DCT-III, folded MDCT + table DCT-IV (this module) —
    /// the default since D-0096 ②. Within the tolerance of design 08 §2.3 / 04 §8.3 of the
    /// reference, not bit-identical to it.
    #[default]
    Fast,
    /// The O(N²) forms of design 08 §2.1 / §3.3 in the order of the original text
    /// (E-01) — reproduces the bytes of the encoder before E-09c.
    Reference,
}

const PI: f64 = core::f64::consts::PI;

/// `cos x`, `0 ≤ x ≤ π/4`: 12-term Taylor series, Horner form (as design 04 §7.2).
const fn cos_taylor(x: f64) -> f64 {
    let x2 = x * x;
    let mut r = 1.0f64;
    let mut n = 12u32;
    while n >= 1 {
        r = 1.0 - x2 / (((2 * n - 1) * (2 * n)) as f64) * r;
        n -= 1;
    }
    r
}

/// `sin x`, `0 ≤ x ≤ π/4`: 12-term Taylor series, Horner form (as design 04 §7.2).
const fn sin_taylor(x: f64) -> f64 {
    let x2 = x * x;
    let mut r = 1.0f64;
    let mut n = 12u32;
    while n >= 1 {
        r = 1.0 - x2 / (((2 * n) * (2 * n + 1)) as f64) * r;
        n -= 1;
    }
    x * r
}

/// `cos(π a / b)` for `0 ≤ a/b ≤ ½` in f64: the cosine series up to π/4, the sine series of
/// the complement above.
const fn cos_pi_frac(a: u32, b: u32) -> f64 {
    if 4 * a <= b {
        cos_taylor(PI * (a as f64) / (b as f64))
    } else {
        sin_taylor(PI * ((b - 2 * a) as f64) / ((2 * b) as f64))
    }
}

/// Lee's post-multipliers `1 / (2 cos((2i+1)π / (2N)))`, `i = 0..N/2`, for
/// `N = 32, 16, 8, 4, 2` back to back: the factors of size `N` start at `32 − N`. Each is
/// one f64 → f32 rounding.
pub const LEE: [f32; 31] = {
    let mut t = [0.0f32; 31];
    let mut n = 32u32;
    while n >= 2 {
        let base = (32 - n) as usize;
        let mut i = 0u32;
        while i < n / 2 {
            let c = cos_pi_frac(2 * i + 1, 2 * n);
            #[allow(clippy::cast_possible_truncation)] // the single f64 → f32 rounding
            let v = (1.0 / (2.0 * c)) as f32;
            t[base + i as usize] = v;
            i += 1;
        }
        n /= 2;
    }
    t
};

/// DCT-IV table `T[i][k] = cos(π/N (k+½)(i+½))` for `N = 18` (`step = 1`) or `N = 6`
/// (`step = 3`), row-major `T[N·i + k]`: `cos72(step·(2k+1)(2i+1))`.
#[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)] // n ≤ 18
const fn dct4_table<const L: usize>(n: usize, step: i32) -> [f32; L] {
    let mut t = [0.0f32; L];
    let mut i = 0;
    while i < n {
        let mut k = 0;
        while k < n {
            t[n * i + k] = cos72(step * (2 * k as i32 + 1) * (2 * i as i32 + 1));
            k += 1;
        }
        i += 1;
    }
    t
}

/// 18-point DCT-IV table (long blocks).
pub const DCT4_18: [f32; 324] = dct4_table::<324>(18, 1);
/// 6-point DCT-IV table (short blocks).
pub const DCT4_6: [f32; 36] = dct4_table::<36>(6, 3);

/// Bytes of the const tables of this module (size report, task E-09c).
pub const TABLE_BYTES: usize = 4 * (LEE.len() + DCT4_18.len() + DCT4_6.len());

/// Fold the 64 windowed sums `Y` of one analysis slot into the 32 DCT-III inputs `V`
/// (module docs): `V[0] = Y[16]`, `V[j] = Y[16+j] + Y[16−j]` (`j = 1..=16`),
/// `V[j] = Y[16+j] − Y[80−j]` (`j = 17..=31`); `Y[48]` has a zero coefficient.
pub fn fold_y(y: &[f32; 64]) -> [f32; 32] {
    let mut v = [0.0f32; 32];
    v[0] = y[16];
    for j in 1..=16 {
        v[j] = y[16 + j] + y[16 - j];
    }
    for j in 17..32 {
        v[j] = y[16 + j] - y[80 - j];
    }
    v
}

/// 32-point DCT-III `X[i] = Σ_{j=0}^{31} v[j] cos((2i+1)jπ/64)` by Lee's recursion.
/// S-72 (design 20 §2.4): one function per size (fixed arrays, no slices, no zeroed
/// 16-wide scratch per level) so each level unrolls — the same operations in the same
/// order as the recursive `dct3` (the pre-E-64 default, now the tests' reference), bit for
/// bit (`s72_dct_sized_matches`).
pub fn dct3_32(v: &[f32; 32]) -> [f32; 32] {
    dct3_n::<32, 16>(v, |e| {
        dct3_n::<16, 8>(e, |e| dct3_n::<8, 4>(e, |e| dct3_n::<4, 2>(e, dct3_2)))
    })
}

/// S-72: the 2-point level of Lee's DCT-III (its 1-point halves are the inputs themselves).
#[inline(always)] // S-72: measured with forced inlining (design 20 §6)
#[allow(clippy::inline_always)]
fn dct3_2(v: &[f32; 2]) -> [f32; 2] {
    let t = v[1] * LEE[30];
    [v[0] + t, v[0] - t]
}

/// S-72: one level of Lee's DCT-III of size `N = 2H` with the half-size transform `half`.
#[inline(always)]
#[allow(clippy::inline_always)]
fn dct3_n<const N: usize, const H: usize>(
    v: &[f32; N],
    half: impl Fn(&[f32; H]) -> [f32; H],
) -> [f32; N] {
    let mut ev = [0.0f32; H];
    let mut od = [0.0f32; H];
    ev[0] = v[0];
    od[0] = v[1];
    for m in 1..H {
        ev[m] = v[2 * m];
        od[m] = v[2 * m + 1] + v[2 * m - 1];
    }
    let e = half(&ev);
    let o = half(&od);
    let mut out = [0.0f32; N];
    for i in 0..H {
        let t = o[i] * LEE[32 - N + i];
        out[i] = e[i] + t;
        out[N - 1 - i] = e[i] - t;
    }
    out
}

/// Lee's DCT-III of size `v.len() ∈ {1, 2, 4, …, 32}` into `out` (same length).
/// Since E-64 the reference of [`dct3_32`] (tests).
#[allow(clippy::many_single_char_names)] // the names of the module docs
#[cfg(test)]
fn dct3(v: &[f32], out: &mut [f32]) {
    let n = v.len();
    if n == 1 {
        out[0] = v[0];
        return;
    }
    let h = n / 2;
    let mut ev = [0.0f32; 16];
    let mut od = [0.0f32; 16];
    ev[0] = v[0];
    od[0] = v[1];
    for m in 1..h {
        ev[m] = v[2 * m];
        od[m] = v[2 * m + 1] + v[2 * m - 1];
    }
    let mut e = [0.0f32; 16];
    let mut o = [0.0f32; 16];
    dct3(&ev[..h], &mut e[..h]);
    dct3(&od[..h], &mut o[..h]);
    let k = &LEE[32 - n..32 - n + h];
    for i in 0..h {
        let t = o[i] * k[i];
        out[i] = e[i] + t;
        out[n - 1 - i] = e[i] - t;
    }
}

/// N-point DCT-IV from `table` (row-major), `k` ascending.
fn dct4<const N: usize>(u: &[f32; N], table: &[f32]) -> [f32; N] {
    // S-72 (design 20 §2.5): loops swapped — every output `i` still adds `u_k·T[i][k]` for
    // `k` ascending into its own accumulator (bit for bit), but the inner loop now runs over
    // `i`, independent lanes the compiler can widen. The table is symmetric
    // (`T[i][k] = T[k][i]`, the cosine argument is symmetric in `i`, `k`), so row `k` is the
    // column `T[·][k]` read contiguously.
    let mut x = [0.0f32; N];
    for (k, &uk) in u.iter().enumerate() {
        let col = &table[N * k..N * k + N];
        for (xi, &c) in x.iter_mut().zip(col) {
            *xi += uk * c;
        }
    }
    x
}

/// N-point DCT-IV from `table` (row-major), `k` ascending, one accumulator per output —
/// the pre-E-64 default, now the reference of [`dct4`] (tests).
#[cfg(test)]
fn dct4_rows<const N: usize>(u: &[f32; N], table: &[f32]) -> [f32; N] {
    let mut x = [0.0f32; N];
    for (i, xi) in x.iter_mut().enumerate() {
        let row = &table[N * i..N * i + N];
        let mut acc = 0.0f32;
        for (&uk, &c) in u.iter().zip(row) {
            acc += uk * c;
        }
        *xi = acc;
    }
    x
}

/// The fold of design 08 §3.4 for `n = 2N`: `u_k = −z[3N/2 + k] − z[3N/2 − 1 − k]`
/// (`k < N/2`), `u_k = z[k − N/2] − z[3N/2 − 1 − k]` (`k ≥ N/2`).
fn fold_mdct<const N: usize>(z: &[f32]) -> [f32; N] {
    let (h, t) = (N / 2, 3 * N / 2);
    core::array::from_fn(|k| {
        if k < h {
            -z[t + k] - z[t - 1 - k]
        } else {
            z[k - h] - z[t - 1 - k]
        }
    })
}

/// Fast unnormalised 36-point MDCT (same definition as `crate::hybrid::mdct36`).
pub fn mdct36_fast(z: &[f32; 36]) -> [f32; 18] {
    dct4::<18>(&fold_mdct::<18>(z), &DCT4_18)
}

/// Fast unnormalised 12-point MDCT (same definition as `crate::hybrid::mdct12`).
pub fn mdct12_fast(z: &[f32; 12]) -> [f32; 6] {
    dct4::<6>(&fold_mdct::<6>(z), &DCT4_6)
}

#[cfg(test)]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]
mod tests {
    extern crate std;
    use super::*;

    /// S-72 (design 20 §2.4–§2.5): the sized DCT-III equals the recursive one, and the
    /// swapped DCT-IV the row-major sum, bit for bit (random inputs of every scale, ±0);
    /// the DCT-IV tables are symmetric.
    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn s72_dct_sized_matches() {
        for (n, t) in [(18usize, &DCT4_18[..]), (6, &DCT4_6[..])] {
            for i in 0..n {
                for k in 0..n {
                    assert_eq!(
                        t[n * i + k].to_bits(),
                        t[n * k + i].to_bits(),
                        "{n} {i} {k}"
                    );
                }
            }
        }
        let mut st = 0x7272_u64;
        let mut rnd = || {
            st ^= st << 13;
            st ^= st >> 7;
            st ^= st << 17;
            let u = (st >> 40) as f32 / (1u64 << 24) as f32 - 0.5;
            u * [1e-6f32, 1.0, 3e3, 1e7][(st & 3) as usize]
        };
        for r in 0..20_000 {
            let mut v: [f32; 32] = core::array::from_fn(|_| rnd());
            if r % 97 == 0 {
                v[(r / 97) % 32] = -0.0;
            }
            let mut want = [0.0f32; 32];
            dct3(&v, &mut want);
            let got = dct3_32(&v);
            assert_eq!(got.map(f32::to_bits), want.map(f32::to_bits), "dct3 {r}");
            let u18: [f32; 18] = core::array::from_fn(|k| v[k]);
            let rowmajor = |u: &[f32], t: &[f32], n: usize| -> std::vec::Vec<u32> {
                (0..n)
                    .map(|i| {
                        let mut acc = 0.0f32;
                        for k in 0..n {
                            acc += u[k] * t[n * i + k];
                        }
                        acc.to_bits()
                    })
                    .collect()
            };
            assert_eq!(
                dct4::<18>(&u18, &DCT4_18).map(f32::to_bits).to_vec(),
                rowmajor(&u18, &DCT4_18, 18)
            );
            assert_eq!(
                dct4::<18>(&u18, &DCT4_18).map(f32::to_bits),
                dct4_rows::<18>(&u18, &DCT4_18).map(f32::to_bits)
            );
            let u6: [f32; 6] = core::array::from_fn(|k| v[20 + k]);
            assert_eq!(
                dct4::<6>(&u6, &DCT4_6).map(f32::to_bits).to_vec(),
                rowmajor(&u6, &DCT4_6, 6)
            );
            assert_eq!(
                dct4::<6>(&u6, &DCT4_6).map(f32::to_bits),
                dct4_rows::<6>(&u6, &DCT4_6).map(f32::to_bits)
            );
        }
    }
    use crate::hybrid::{mdct12, mdct36};

    /// xorshift64 in [−1, 1) (+ − × only).
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            ((self.0 >> 40) as f32) / ((1u64 << 23) as f32) - 1.0
        }
    }

    #[test]
    fn tables_match_f64() {
        for n in [32usize, 16, 8, 4, 2] {
            for i in 0..n / 2 {
                let e = 1.0
                    / (2.0 * (((2 * i + 1) as f64) * core::f64::consts::PI / (2 * n) as f64).cos());
                let got = f64::from(LEE[32 - n + i]);
                assert!((got - e).abs() <= e.abs() * 6e-8, "{n} {i} {got} {e}");
            }
        }
        for i in 0..18 {
            for k in 0..18 {
                let e = (core::f64::consts::PI / 18.0 * (k as f64 + 0.5) * (i as f64 + 0.5)).cos();
                assert!((f64::from(DCT4_18[18 * i + k]) - e).abs() < 1e-7);
            }
        }
        for i in 0..6 {
            for k in 0..6 {
                let e = (core::f64::consts::PI / 6.0 * (k as f64 + 0.5) * (i as f64 + 0.5)).cos();
                assert!((f64::from(DCT4_6[6 * i + k]) - e).abs() < 1e-7);
            }
        }
    }

    /// The fast forms compute the same transform as the slow ones (loose check; the
    /// tolerance tables are in `e09c_tests`).
    #[test]
    fn same_transform_as_slow() {
        let mut r = Rng(0x1234_5678_9abc_def1);
        for _ in 0..200 {
            let z: [f32; 36] = core::array::from_fn(|_| r.next());
            let (a, b) = (mdct36(&z), mdct36_fast(&z));
            for i in 0..18 {
                assert!((a[i] - b[i]).abs() < 1e-4, "{i} {} {}", a[i], b[i]);
            }
            let z: [f32; 12] = core::array::from_fn(|_| r.next());
            let (a, b) = (mdct12(&z), mdct12_fast(&z));
            for i in 0..6 {
                assert!((a[i] - b[i]).abs() < 1e-5, "{i}");
            }
            let y: [f32; 64] = core::array::from_fn(|_| r.next());
            let s = dct3_32(&fold_y(&y));
            for (i, &si) in s.iter().enumerate() {
                let mut e = 0.0f64;
                for (k, &yk) in y.iter().enumerate() {
                    let m = (2 * i as i64 + 1) * (k as i64 - 16);
                    e += f64::from(yk) * (m as f64 * core::f64::consts::PI / 64.0).cos();
                }
                assert!((f64::from(si) - e).abs() < 1e-4, "{i} {si} {e}");
            }
        }
    }
}
