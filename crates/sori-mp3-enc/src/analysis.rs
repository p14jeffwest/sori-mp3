//! Analysis polyphase filterbank (11172-3 §C.1.3 p.67, Figure C.4; design 08 §2): the slow
//! reference form of E-01 ([`Transform::Reference`]) and the folded DCT-III form of 08 §2.3
//! ([`Transform::Fast`], task E-09c, [`crate::xform`]). Both share the window step.
//!
//! Window `C = D / 32` (D-0052 ①: Table C.1 equals `D / 32` in all 512 entries), matrix
//! `M[i][k] = cos((2i + 1)(k − 16) π / 64)` read from the decoder's grid
//! (`core::synth::ncoef`), so no encoder-only table is needed.

use sori_mp3_core::synth::{ncoef, D};

use crate::xform::{dct3_32, fold_y, Transform};

/// Analysis state of one channel: the last 512 input samples, newest at index 0.
#[derive(Debug, Clone, PartialEq)]
pub struct Analysis {
    x: [f32; 512],
    transform: Transform,
}

impl Default for Analysis {
    fn default() -> Self {
        Self::new()
    }
}

impl Analysis {
    /// Zero state, reference matrix (E-01; internal tests).
    pub const fn new() -> Self {
        Self::with(Transform::Reference)
    }

    /// Zero state running `transform` (E-09c).
    pub const fn with(transform: Transform) -> Self {
        Self {
            x: [0.0; 512],
            transform,
        }
    }

    /// One slot: shift in 32 new samples (`pcm[0]` oldest) and return the 32 subband
    /// samples (design 08 §2.1; the fast form folds `Y`, 08 §2.3). The reference sums run
    /// in the order of the original text: `Y[i]` over `j = 0..8`, `S[i]` over `k = 0..64`,
    /// both ascending (08 §7).
    pub fn slot(&mut self, pcm: &[f32; 32]) -> [f32; 32] {
        let y = self.window(pcm);
        match self.transform {
            Transform::Fast => dct3_32(&fold_y(&y)),
            Transform::Reference => matrix_reference(&y),
        }
    }

    /// Shift in 32 new samples and return the 64 windowed sums `Y` (design 08 §2.1, `j`
    /// ascending) — the step both transforms share.
    pub fn window(&mut self, pcm: &[f32; 32]) -> [f32; 64] {
        self.x.copy_within(0..480, 32);
        for (i, xi) in self.x[..32].iter_mut().enumerate() {
            *xi = pcm[31 - i];
        }
        let mut y = [0.0f32; 64];
        for (i, yi) in y.iter_mut().enumerate() {
            let mut acc = 0.0f32;
            for j in 0..8 {
                let n = i + 64 * j;
                acc += (D[n] / 32.0) * self.x[n];
            }
            *yi = acc;
        }
        y
    }
}

/// The reference matrix step `S[i] = Σ_{k=0}^{63} M[i][k] Y[k]`, `k` ascending (08 §2.1).
pub fn matrix_reference(y: &[f32; 64]) -> [f32; 32] {
    let mut s = [0.0f32; 32];
    for (i, si) in s.iter_mut().enumerate() {
        let mut acc = 0.0f32;
        for (k, &yk) in y.iter().enumerate() {
            acc += matrix(i, k) * yk;
        }
        *si = acc;
    }
    s
}

/// `M[i][k] = cos((2i + 1)(k − 16) π / 64)` from the decoder's `cos(π m / 64)` grid.
#[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)] // i < 32, k < 64
fn matrix(i: usize, k: usize) -> f32 {
    ncoef((2 * i as i32 + 1) * (k as i32 - 16))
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

    /// Design 08 §8 ①: the matrix equals the exact cosine (grid lookup within f32 rounding)
    /// and `C = D/32` is exact.
    #[test]
    fn matrix_is_the_cosine_grid() {
        for i in 0..32 {
            for k in 0..64 {
                let exact =
                    (((2 * i + 1) as f64) * (k as f64 - 16.0) * core::f64::consts::PI / 64.0).cos();
                assert!((f64::from(matrix(i, k)) - exact).abs() < 1e-7, "{i} {k}");
            }
        }
        for &d in &D {
            assert_eq!((d / 32.0) * 32.0, d);
        }
    }

    /// A DC input lands in subband 0 only (after the filter has filled).
    #[test]
    fn dc_goes_to_subband_zero() {
        let mut a = Analysis::new();
        let mut s = [0.0f32; 32];
        for _ in 0..20 {
            s = a.slot(&[0.5; 32]);
        }
        assert!(s[0].abs() > 0.1, "{}", s[0]);
        for &v in &s[1..] {
            assert!(v.abs() < 1e-3 * s[0].abs(), "{s:?}");
        }
    }
}
