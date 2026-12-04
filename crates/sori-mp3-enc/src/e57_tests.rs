//! Task E-57 (enc wasm size, D-0353): the byte-identical rewrites against their old forms.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::many_single_char_names
)]

use crate::encoder::floor_mul_div;
use crate::vbr::round_tenth;

/// The u128 form of `round_tenth` before E-57 (reference).
fn round_tenth_u128(x: f64) -> f64 {
    if !(x.is_finite() && x > 0.0) {
        return 0.0;
    }
    let bits = x.to_bits();
    let ex = ((bits >> 52) & 0x7ff) as i32;
    let frac = bits & 0x000f_ffff_ffff_ffff;
    let (m, e) = if ex == 0 {
        (frac, -1074)
    } else {
        (frac | (1u64 << 52), ex - 1075)
    };
    if e >= 0 {
        return x;
    }
    let sh = e.unsigned_abs();
    if sh > 120 {
        return 0.0;
    }
    let num = 10u128 * u128::from(m);
    let c = num >> sh;
    let r = num - (c << sh);
    let half = 1u128 << (sh - 1);
    let c = if r > half || (r == half && c & 1 == 1) {
        c + 1
    } else {
        c
    };
    c as f64 / 10.0
}

/// Deterministic 64-bit generator.
fn next(s: &mut u64) -> u64 {
    *s ^= *s << 13;
    *s ^= *s >> 7;
    *s ^= *s << 17;
    *s
}

#[test]
fn round_tenth_matches_u128_form() {
    let mut s = 0x9e37_79b9_7f4a_7c15u64;
    let mut xs = alloc::vec![
        0.05,
        0.15,
        0.25,
        0.35,
        1.05,
        127.95,
        191.75,
        320.0,
        1e-9,
        1e-17,
        1e-18,
        1e-300,
        f64::MIN_POSITIVE,
        5e-324,
        9e14,
        4.5e15,
        1e300,
        0.0,
        -1.0
    ];
    // every exponent around the old and new cut-offs, random mantissas
    for ex in 900u64..1100 {
        for _ in 0..64 {
            xs.push(f64::from_bits((ex << 52) | (next(&mut s) >> 12)));
        }
    }
    for _ in 0..200_000 {
        xs.push(f64::from_bits(next(&mut s) >> 1));
    }
    for &x in &xs {
        assert_eq!(
            round_tenth(x).to_bits(),
            round_tenth_u128(x).to_bits(),
            "{x:e}"
        );
    }
}

#[test]
fn floor_mul_div_matches_u128_form() {
    let want = |n: u64, a: u64, b: u64| {
        u64::try_from(u128::from(n) * u128::from(a) / u128::from(b)).unwrap_or(u64::MAX)
    };
    let mut s = 0x2545_f491_4f6c_dd1du64;
    let mut cases = alloc::vec::Vec::new();
    for coeff in [72u64, 144] {
        for kbps in [8u64, 32, 64, 128, 160, 320, 448] {
            for b in [
                8_000u64, 11_025, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000,
            ] {
                let a = coeff * kbps * 1000;
                for n in [
                    0u64,
                    1,
                    2,
                    38,
                    1 << 20,
                    1 << 40,
                    u64::MAX / a,
                    u64::MAX / a + 1,
                ] {
                    cases.push((n, a, b));
                }
                cases.push((u64::MAX, a, b));
                cases.push((u64::MAX - 1, a, b));
                for _ in 0..200 {
                    cases.push((next(&mut s) >> (next(&mut s) % 64), a, b));
                }
            }
        }
    }
    for (n, a, b) in cases {
        assert_eq!(floor_mul_div(n, a, b), want(n, a, b), "n {n} a {a} b {b}");
    }
}
