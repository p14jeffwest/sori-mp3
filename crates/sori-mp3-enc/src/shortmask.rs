//! R-15 §3 experiment ③ (a3) `short_mask` (design 13 §7.1, S-26, D-0116 ②, task E-07a2):
//! the long-block mask folded onto the short (sfb, window) grid as a floor of the short
//! fixed-SNR mask (06 §3 j) of SHORT granules.
//!
//! In the ratio domain (`thr/en`): `ratio_fold(b_s) = Σ_l w(b_s, l)·ratio_long(l) / (3·(h − l))`
//! with `w(b_s, l)` the overlap in long lines of the short band's long-line span
//! `[3·lo, 3·hi)` with long sfb `l`; the short ratio becomes `min(ratio_short, ratio_fold)`
//! in all three windows (one long ratio per granule), so the mask
//! `min(ratio_short, ratio_fold)·E(b_s, w)` needs no long/short energy scale. Short sfb 12
//! folds long sfb 20 and 21 (21 = the `sfb21_thr` value, 16 §6.1). Block decisions are not
//! touched (R-15 §3 ③).

/// Short-block mask of SHORT granules ([`crate::Overrides::short_mask`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShortMask {
    /// The model's short fixed-SNR mask (06 §3 j) — the default.
    #[default]
    Iso,
    /// `min(iso short, long mask folded to (sfb, window))` (13 §7.1).
    LongFloor,
}

/// Fold table of 13 §7.1, `docs/design/tables/short-mask-fold.txt` (S-26), in the order of
/// [`sori_mp3_core::tables::sfb_table_index`] (`3·version + sample_rate_index`). Row of short
/// sfb `b_s`: `[total, first, w0, …, w5]` — `total = 3·(hi − lo) = Σ w`, `w_i` the overlap
/// with long sfb `first + i` (the overlapping long bands are consecutive; unused `w` = 0).
pub const SHORT_FOLD: [[[u8; 8]; 13]; 9] = [
    // 44.1 kHz
    [
        [12, 0, 4, 4, 4, 0, 0, 0],
        [12, 3, 4, 4, 4, 0, 0, 0],
        [12, 6, 6, 6, 0, 0, 0, 0],
        [12, 8, 8, 4, 0, 0, 0, 0],
        [18, 9, 4, 10, 4, 0, 0, 0],
        [24, 11, 8, 16, 0, 0, 0, 0],
        [30, 13, 20, 10, 0, 0, 0, 0],
        [36, 14, 14, 22, 0, 0, 0, 0],
        [42, 15, 6, 34, 2, 0, 0, 0],
        [54, 17, 40, 14, 0, 0, 0, 0],
        [66, 18, 36, 30, 0, 0, 0, 0],
        [90, 19, 24, 66, 0, 0, 0, 0],
        [168, 20, 10, 158, 0, 0, 0, 0],
    ],
    // 48 kHz
    [
        [12, 0, 4, 4, 4, 0, 0, 0],
        [12, 3, 4, 4, 4, 0, 0, 0],
        [12, 6, 6, 6, 0, 0, 0, 0],
        [12, 8, 6, 6, 0, 0, 0, 0],
        [18, 9, 2, 10, 6, 0, 0, 0],
        [18, 11, 6, 12, 0, 0, 0, 0],
        [30, 12, 4, 18, 8, 0, 0, 0],
        [36, 14, 14, 22, 0, 0, 0, 0],
        [42, 15, 6, 34, 2, 0, 0, 0],
        [48, 17, 38, 10, 0, 0, 0, 0],
        [60, 18, 36, 24, 0, 0, 0, 0],
        [78, 19, 30, 48, 0, 0, 0, 0],
        [198, 20, 6, 192, 0, 0, 0, 0],
    ],
    // 32 kHz
    [
        [12, 0, 4, 4, 4, 0, 0, 0],
        [12, 3, 4, 4, 4, 0, 0, 0],
        [12, 6, 6, 6, 0, 0, 0, 0],
        [12, 8, 8, 4, 0, 0, 0, 0],
        [18, 9, 6, 12, 0, 0, 0, 0],
        [24, 11, 16, 8, 0, 0, 0, 0],
        [36, 12, 12, 24, 0, 0, 0, 0],
        [48, 14, 30, 18, 0, 0, 0, 0],
        [60, 15, 20, 40, 0, 0, 0, 0],
        [78, 16, 6, 56, 16, 0, 0, 0],
        [102, 18, 52, 50, 0, 0, 0, 0],
        [126, 19, 34, 92, 0, 0, 0, 0],
        [36, 20, 10, 26, 0, 0, 0, 0],
    ],
    // 22.05 kHz
    [
        [12, 0, 6, 6, 0, 0, 0, 0],
        [12, 2, 6, 6, 0, 0, 0, 0],
        [12, 4, 6, 6, 0, 0, 0, 0],
        [18, 6, 8, 10, 0, 0, 0, 0],
        [18, 8, 12, 6, 0, 0, 0, 0],
        [24, 9, 8, 16, 0, 0, 0, 0],
        [30, 11, 20, 10, 0, 0, 0, 0],
        [42, 12, 14, 28, 0, 0, 0, 0],
        [54, 14, 32, 22, 0, 0, 0, 0],
        [78, 15, 16, 46, 16, 0, 0, 0],
        [96, 17, 36, 60, 0, 0, 0, 0],
        [126, 19, 68, 58, 0, 0, 0, 0],
        [54, 21, 54, 0, 0, 0, 0, 0],
    ],
    // 24 kHz
    [
        [12, 0, 6, 6, 0, 0, 0, 0],
        [12, 2, 6, 6, 0, 0, 0, 0],
        [12, 4, 6, 6, 0, 0, 0, 0],
        [18, 6, 8, 10, 0, 0, 0, 0],
        [24, 8, 12, 12, 0, 0, 0, 0],
        [30, 9, 2, 16, 12, 0, 0, 0],
        [36, 11, 6, 22, 8, 0, 0, 0],
        [42, 13, 18, 24, 0, 0, 0, 0],
        [54, 14, 8, 38, 8, 0, 0, 0],
        [72, 16, 38, 34, 0, 0, 0, 0],
        [96, 17, 20, 62, 14, 0, 0, 0],
        [132, 19, 56, 76, 0, 0, 0, 0],
        [36, 21, 36, 0, 0, 0, 0, 0],
    ],
    // 16 kHz
    [
        [12, 0, 6, 6, 0, 0, 0, 0],
        [12, 2, 6, 6, 0, 0, 0, 0],
        [12, 4, 6, 6, 0, 0, 0, 0],
        [18, 6, 8, 10, 0, 0, 0, 0],
        [24, 8, 12, 12, 0, 0, 0, 0],
        [30, 9, 2, 16, 12, 0, 0, 0],
        [36, 11, 8, 24, 4, 0, 0, 0],
        [42, 13, 24, 18, 0, 0, 0, 0],
        [54, 14, 14, 38, 2, 0, 0, 0],
        [72, 16, 44, 28, 0, 0, 0, 0],
        [90, 17, 24, 60, 6, 0, 0, 0],
        [120, 19, 62, 58, 0, 0, 0, 0],
        [54, 21, 54, 0, 0, 0, 0, 0],
    ],
    // 11.025 kHz
    [
        [12, 0, 6, 6, 0, 0, 0, 0],
        [12, 2, 6, 6, 0, 0, 0, 0],
        [12, 4, 6, 6, 0, 0, 0, 0],
        [18, 6, 8, 10, 0, 0, 0, 0],
        [24, 8, 12, 12, 0, 0, 0, 0],
        [30, 9, 2, 16, 12, 0, 0, 0],
        [36, 11, 8, 24, 4, 0, 0, 0],
        [42, 13, 24, 18, 0, 0, 0, 0],
        [54, 14, 14, 38, 2, 0, 0, 0],
        [72, 16, 44, 28, 0, 0, 0, 0],
        [90, 17, 24, 60, 6, 0, 0, 0],
        [120, 19, 62, 58, 0, 0, 0, 0],
        [54, 21, 54, 0, 0, 0, 0, 0],
    ],
    // 12 kHz
    [
        [12, 0, 6, 6, 0, 0, 0, 0],
        [12, 2, 6, 6, 0, 0, 0, 0],
        [12, 4, 6, 6, 0, 0, 0, 0],
        [18, 6, 8, 10, 0, 0, 0, 0],
        [24, 8, 12, 12, 0, 0, 0, 0],
        [30, 9, 2, 16, 12, 0, 0, 0],
        [36, 11, 8, 24, 4, 0, 0, 0],
        [42, 13, 24, 18, 0, 0, 0, 0],
        [54, 14, 14, 38, 2, 0, 0, 0],
        [72, 16, 44, 28, 0, 0, 0, 0],
        [90, 17, 24, 60, 6, 0, 0, 0],
        [120, 19, 62, 58, 0, 0, 0, 0],
        [54, 21, 54, 0, 0, 0, 0, 0],
    ],
    // 8 kHz
    [
        [24, 0, 12, 12, 0, 0, 0, 0],
        [24, 2, 12, 12, 0, 0, 0, 0],
        [24, 4, 12, 12, 0, 0, 0, 0],
        [36, 6, 16, 20, 0, 0, 0, 0],
        [48, 8, 24, 24, 0, 0, 0, 0],
        [60, 9, 4, 32, 24, 0, 0, 0],
        [72, 11, 16, 48, 8, 0, 0, 0],
        [84, 13, 48, 36, 0, 0, 0, 0],
        [108, 14, 28, 76, 4, 0, 0, 0],
        [6, 16, 6, 0, 0, 0, 0, 0],
        [6, 16, 6, 0, 0, 0, 0, 0],
        [6, 16, 6, 0, 0, 0, 0, 0],
        [78, 16, 68, 2, 2, 2, 2, 2],
    ],
];

/// `ratio_fold` of the 13 short sfbs from the long ratios `ratio_l` (22, index 21 = the
/// `sfb21_thr` value) for sfb table row `row`: integer weights, `f32` sum with `l`
/// ascending, one division.
pub fn fold(ratio_l: &[f32; 22], row: usize) -> [f32; 13] {
    let mut out = [0.0f32; 13];
    for (o, r) in out.iter_mut().zip(&SHORT_FOLD[row]) {
        let first = usize::from(r[1]);
        let mut sum = 0.0f32;
        for (i, &w) in r[2..].iter().enumerate() {
            if w != 0 {
                sum += f32::from(w) * ratio_l[first + i];
            }
        }
        *o = sum / f32::from(r[0]);
    }
    out
}

/// [`ShortMask::LongFloor`] on one SHORT granule/channel: `ratio_s[w][b] =
/// min(ratio_s[w][b], fold(ratio_l)[b])` for the three windows and short sfb 0..=12.
pub fn apply(ratio_s: &mut [[f32; 13]; 3], ratio_l: &[f32; 22], row: usize) {
    let f = fold(ratio_l, row);
    for win in ratio_s.iter_mut() {
        for (r, &v) in win.iter_mut().zip(&f) {
            *r = r.min(v);
        }
    }
}
