//! Encoder MDCT windows with the TDAC normalisation folded in (design 08 §3.3, §7).
//!
//! The forward MDCT of 11172-3 p.96 followed by the decoder's IMDCT (which divides by
//! nothing) has a gain of 9 for long blocks and 3 for short blocks (design 04 appendix A).
//! The encoder therefore scales its windows by 1/9 and 1/3 so that `xr` comes out on the
//! decoder's scale. Each coefficient is computed in `f64` at compile time with a fixed
//! Taylor polynomial (`+ − × ÷` only, D-0012) and rounded to `f32` once, so the tables are
//! the same on every target.

/// `π` rounded to `f64`.
const PI: f64 = core::f64::consts::PI;

/// `cos x` for `0 ≤ x ≤ π/4`, 12-term Taylor series in Horner form (design 04 §7.2).
const fn cos_series(x: f64) -> f64 {
    let x2 = x * x;
    let mut r = 1.0f64;
    let mut n = 12u32;
    while n >= 1 {
        r = 1.0 - x2 / (((2 * n - 1) * (2 * n)) as f64) * r;
        n -= 1;
    }
    r
}

/// `sin x` for `0 ≤ x ≤ π/4`, 12-term Taylor series in Horner form (design 04 §7.2).
const fn sin_series(x: f64) -> f64 {
    let x2 = x * x;
    let mut r = 1.0f64;
    let mut n = 12u32;
    while n >= 1 {
        r = 1.0 - x2 / (((2 * n) * (2 * n + 1)) as f64) * r;
        n -= 1;
    }
    x * r
}

/// `cos(π m / 72)` in `f64` for any integer `m`, reduced to `[0, π/4]` by symmetry (the
/// same reduction as `core::mdct::cos72`, but without the `f32` rounding).
const fn cos72_f64(m: i32) -> f64 {
    let mut r = m.rem_euclid(144);
    if r > 72 {
        r = 144 - r;
    }
    let (r, sign) = if r > 36 { (72 - r, -1.0) } else { (r, 1.0) };
    let v = if r <= 18 {
        cos_series(PI * (r as f64) / 72.0)
    } else {
        sin_series(PI * ((36 - r) as f64) / 72.0)
    };
    sign * v
}

/// Long window of `block_type` row `b` (0 normal, 1 start, 2 = stop) at `i = 0..36` in `f64`
/// (11172-3 p.95–96, design 08 §3.2 table): the long sine is `sin(π/36 (i + ½)) =
/// cos(π (35 − 2i) / 72)`, the short slope `sin(π/12 (j + ½)) = cos(π (33 − 6j) / 72)`.
const fn long_window_f64(b: usize, i: usize) -> f64 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)] // i < 36
    let ii = i as i32;
    let sine = cos72_f64(35 - 2 * ii);
    match b {
        0 => sine,
        1 => {
            if i < 18 {
                sine
            } else if i < 24 {
                1.0
            } else if i < 30 {
                cos72_f64(33 - 6 * (ii - 18))
            } else {
                0.0
            }
        }
        _ => {
            if i < 6 {
                0.0
            } else if i < 12 {
                cos72_f64(33 - 6 * (ii - 6))
            } else if i < 18 {
                1.0
            } else {
                sine
            }
        }
    }
}

/// `WIN_LONG / 9` for block types 0, 1, 3 (rows 0, 1, 2), rounded to `f32` once
/// (design 08 §3.3).
pub const ENC_WIN_LONG: [[f32; 36]; 3] = {
    let mut t = [[0.0f32; 36]; 3];
    let mut b = 0;
    while b < 3 {
        let mut i = 0;
        while i < 36 {
            #[allow(clippy::cast_possible_truncation)] // the single f64 → f32 rounding
            let v = (long_window_f64(b, i) / 9.0) as f32;
            t[b][i] = v;
            i += 1;
        }
        b += 1;
    }
    t
};

/// `WIN_SHORT / 3`, rounded to `f32` once (design 08 §3.3). Short blocks (E-04).
pub const ENC_WIN_SHORT: [f32; 12] = {
    let mut t = [0.0f32; 12];
    let mut i = 0;
    while i < 12 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)] // i < 12
        let v = (cos72_f64(33 - 6 * i as i32) / 3.0) as f32;
        t[i] = v;
        i += 1;
    }
    t
};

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
    use super::*;
    use sori_mp3_core::mdct::{WIN_LONG, WIN_SHORT};

    fn ulps(a: f32, b: f32) -> u32 {
        if a == b {
            return 0;
        }
        assert_eq!(a.is_sign_negative(), b.is_sign_negative(), "{a} vs {b}");
        a.to_bits().abs_diff(b.to_bits())
    }

    /// Design 08 §8 ①: `ENC_WIN · 9 (3)` within 1 ulp of the decoder windows.
    #[test]
    fn encoder_windows_match_decoder_windows_scaled() {
        for b in 0..3 {
            for i in 0..36 {
                let e = ENC_WIN_LONG[b][i];
                let d = WIN_LONG[b][i];
                let back = (f64::from(e) * 9.0) as f32;
                assert!(ulps(back, d) <= 1, "long {b} {i}: {back} vs {d}");
                assert!(ulps(e, d / 9.0) <= 1, "long {b} {i}: {e} vs {}", d / 9.0);
            }
        }
        for i in 0..12 {
            let e = ENC_WIN_SHORT[i];
            let back = (f64::from(e) * 3.0) as f32;
            assert!(ulps(back, WIN_SHORT[i]) <= 1, "short {i}");
        }
    }

    #[test]
    fn exact_points() {
        // Flat parts of the start/stop windows and their zeros.
        assert_eq!(ENC_WIN_LONG[1][20], (1.0f64 / 9.0) as f32);
        assert_eq!(ENC_WIN_LONG[1][33], 0.0);
        assert_eq!(ENC_WIN_LONG[2][2], 0.0);
        assert_eq!(ENC_WIN_LONG[2][15], (1.0f64 / 9.0) as f32);
    }
}
