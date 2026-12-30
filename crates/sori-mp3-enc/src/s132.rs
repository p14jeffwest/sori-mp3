//! S-132 (design 14 §2.4.28, D-0628): the M/S bit split by the side-energy share — R-75's
//! rule `Rs` (§5) as product-path code behind `experiments`.
//!
//! In an M/S granule the equal shares `b` of M and S become `b(1 + φ)` and `b(1 − φ)` with
//! `φ = a·max(0, 1 − r/c)` and `r = E_S / (E_M + E_S)`, the granule's own MDCT energy in the
//! scalefactor bands that start at 470 Hz or above (long or short, as R-75 measured it). S keeps
//! at least 125 bits and no unit passes 4095. Two constants (`a`, `c` in thousandths), no
//! iteration, no cost function, no perceptual entropy, nothing written to the stream, no frames
//! averaged (P-30 §5 ⑦–⑪). It replaces C98 (C98, C107 and C110 are off while it is on).

use sori_mp3_core::tables::{SFB_LONG, SFB_SHORT};

/// Largest `part2_3_length` (12 bits).
const MAX_PART23: u32 = 4095;
/// The smallest S unit budget the split leaves.
pub(crate) const S_FLOOR: u32 = 125;
/// The lowest band edge counted in `r` (Hz).
const FROM_HZ: u64 = 470;

/// First line (Huffman order, so the same index works for short blocks after
/// [`crate::rate::reorder_short`]) of the first band starting at [`FROM_HZ`] or above.
pub(crate) fn start_line(row: usize, fs: u32, short: bool) -> usize {
    let fs = u64::from(fs);
    if short {
        let e = &SFB_SHORT[row];
        let b = (0..e.len())
            .find(|&b| 3 * u64::from(e[b]) * fs >= FROM_HZ * 1152)
            .unwrap_or(e.len() - 1);
        3 * usize::from(e[b])
    } else {
        let e = &SFB_LONG[row];
        let b = (0..e.len())
            .find(|&b| u64::from(e[b]) * fs >= FROM_HZ * 1152)
            .unwrap_or(e.len() - 1);
        usize::from(e[b])
    }
}

/// Energy of `x` (Huffman order) from line `from` up.
pub(crate) fn energy(x: &[f32; 576], from: usize) -> f64 {
    x[from.min(576)..]
        .iter()
        .map(|&v| f64::from(v) * f64::from(v))
        .sum()
}

/// `φ` in thousandths, rounded to the nearest (as R-75's plan lines): `a·max(0, 1 − r/c)`.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0 ≤ φ ≤ a ≤ 1000
#[allow(clippy::float_cmp)] // an exact tie, as Python's `round`
pub(crate) fn phi_permille(em: f64, es: f64, strength: u16, knee: u16) -> u32 {
    let share = es / (em + es).max(1e-30);
    let phi = (f64::from(strength) * (1.0 - share * 1000.0 / f64::from(knee.max(1))).max(0.0))
        .min(1000.0);
    // nearest, ties to even (no `f64::round` in `no_std`; Python's `round` of R-75's plans)
    let near = (phi + 0.5) as u32;
    if near % 2 == 1 && f64::from(near) - phi == 0.5 {
        near - 1
    } else {
        near
    }
}

/// The M budget of an equal share `b` moved by `phi` thousandths, and the S budget kept for the
/// granule's second unit: `d = min(b·φ, b − 125)`; M `= min(b + d, remaining, 4095)`, S `= b − d`.
pub(crate) fn shares(b: u32, phi: u32, remaining: u32) -> (u32, u32) {
    let d = (b * phi / 1000).min(b.saturating_sub(S_FLOOR));
    ((b + d).min(remaining).min(MAX_PART23), b - d)
}

/// The S unit's budget: the share kept, no more than the frame has left or 4095.
pub(crate) fn s_budget(kept: u32, remaining: u32) -> u32 {
    kept.min(remaining).min(MAX_PART23)
}
