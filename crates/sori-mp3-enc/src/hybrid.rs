//! Forward hybrid filterbank (11172-3 §C.1.5.3.3 p.95–96, Figure C.8 p.97; design 08 §3):
//! frequency inversion → 36-point MDCT of each subband (long, start, stop blocks) or three
//! 12-point MDCTs (short blocks, E-04) → encoder alias butterfly (long-window blocks only).
//! Slow O(N²) reference (D-0006, [`Transform::Reference`]) and the DCT-IV fold of 08 §3.4
//! ([`Transform::Fast`], task E-09c, [`crate::xform`]). Mixed blocks are never produced
//! (D-0053 ③).

use sori_mp3_core::mdct::{alias_butterflies, cos72, imdct12_m, imdct36_m, AliasDirection};
use sori_mp3_core::BlockType;

use crate::window::{ENC_WIN_LONG, ENC_WIN_SHORT};
use crate::xform::{mdct12_fast, mdct36_fast, Transform};

/// Subband samples of one granule, slot-major: `sub[t][sb]`, `t = 0..18`.
pub type GranuleSubbands = [[f32; 32]; 18];

/// Per-channel state: the previous granule's subband samples (after inversion),
/// `prev[sb][t]`. Zero at the start, so block 0 sees "granule −1" as silence (08 §3.2).
#[derive(Debug, Clone, PartialEq)]
pub struct Hybrid {
    prev: [[f32; 18]; 32],
    transform: Transform,
    /// MDCTs computed by [`Hybrid::granule`] (tests: the NORM reuse of design 15 §2.1).
    #[cfg(test)]
    pub mdcts: u64,
}

impl Default for Hybrid {
    fn default() -> Self {
        Self::new()
    }
}

impl Hybrid {
    /// Zero state, reference MDCT (E-01; internal tests).
    pub const fn new() -> Self {
        Self::with(Transform::Reference)
    }

    /// Zero state running `transform` (E-09c).
    pub const fn with(transform: Transform) -> Self {
        Self {
            prev: [[0.0; 18]; 32],
            transform,
            #[cfg(test)]
            mdcts: 0,
        }
    }

    /// One granule of long (`block_type` 0) blocks: [`Hybrid::granule`] with
    /// [`BlockType::Normal`].
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn granule_long(&mut self, sub: &GranuleSubbands) -> [f32; 576] {
        self.granule(sub, BlockType::Normal)
    }

    /// One granule coded as block type `bt`: returns `xr[576]` on the decoder's scale in
    /// subband order (design 08 §3.3) — long/start/stop `xr[18·sb + i]` with the alias
    /// butterflies applied; short `xr[18·sb + 6·w + j]` (window `w` covers block slots
    /// `6 + 6w .. 17 + 6w`, no butterflies).
    #[allow(clippy::needless_range_loop)] // sb indexes prev, cur and xr
    pub fn granule(&mut self, sub: &GranuleSubbands, bt: BlockType) -> [f32; 576] {
        let cur = invert(sub);
        let row = match bt {
            BlockType::Normal => 0,
            BlockType::Start => 1,
            BlockType::Stop => 2,
            BlockType::Short => 3,
        };
        let mut xr = if row < 3 {
            long_mdct(&self.prev, &cur, row, self.transform)
        } else {
            let mut xr = [0.0f32; 576];
            for sb in 0..32 {
                for w in 0..3 {
                    let z: [f32; 12] = core::array::from_fn(|i| {
                        let k = i + 6 + 6 * w;
                        let v = if k < 18 {
                            self.prev[sb][k]
                        } else {
                            cur[sb][k - 18]
                        };
                        v * ENC_WIN_SHORT[i]
                    });
                    let at = 18 * sb + 6 * w;
                    let x = match self.transform {
                        Transform::Fast => mdct12_fast(&z),
                        Transform::Reference => mdct12(&z),
                    };
                    xr[at..at + 6].copy_from_slice(&x);
                }
            }
            xr
        };
        #[cfg(test)]
        {
            self.mdcts += 1;
        }
        self.prev = cur;
        if row < 3 {
            encoder_butterflies(&mut xr);
        }
        xr
    }

    /// Continue from the subband samples `sub` of the granule before the next one (only the
    /// overlap state) — the normal outer layer's look-ahead MDCTs on a copy (13 §2.2, E-07b).
    #[cfg(feature = "experiments")]
    pub(crate) fn set_prev(&mut self, sub: &GranuleSubbands) {
        self.prev = invert(sub);
    }

    /// [`Hybrid::granule`] of a NORM block whose pre-butterfly MDCT `x` was already computed
    /// by the MDCT-domain model from the same subband samples ([`norm_mdct_of`], design 15
    /// §2.1, D-0070 ①): only the state update and the butterflies — no second MDCT. The
    /// result is bit-identical to `granule(sub, BlockType::Normal)` (same function, same
    /// inputs; tested).
    pub fn granule_norm_from(&mut self, sub: &GranuleSubbands, x: &[f32; 576]) -> [f32; 576] {
        self.prev = invert(sub);
        let mut xr = *x;
        encoder_butterflies(&mut xr);
        xr
    }
}

/// [`Hybrid::granule`] without state: granule `cur` coded as `bt` after granule `prev`
/// (`None` = the stream start, silence). The normal outer layer (13 §2.2) builds candidate
/// MDCTs of queued granules this way — the coding `Hybrid` only advances at the final type.
/// Bit-identical to the stateful path (tested).
#[cfg_attr(not(test), allow(dead_code))] // wired by the normal outer layer (E-07b stage 2)
pub fn candidate(
    prev: Option<&GranuleSubbands>,
    cur: &GranuleSubbands,
    bt: BlockType,
    transform: Transform,
) -> [f32; 576] {
    let mut h = Hybrid::with(transform);
    if let Some(p) = prev {
        h.prev = invert(p);
    }
    h.granule(cur, bt)
}

/// Subband samples of one granule with the frequency inversion of 08 §3.1 (odd subbands,
/// odd slots; slots per granule are even, so the in-granule parity is the global one),
/// subband-major: `cur[sb][t]`.
pub fn invert(sub: &GranuleSubbands) -> [[f32; 18]; 32] {
    // Task E-56 ⓑ: built in place (no zero fill first).
    core::array::from_fn(|sb| {
        core::array::from_fn(|t| {
            let v = sub[t][sb];
            if sb % 2 == 1 && t % 2 == 1 {
                -v
            } else {
                v
            }
        })
    })
}

/// Long-window MDCT of window row `row` (0 normal, 1 start, 2 stop) over the previous and
/// current granule's inverted subband samples, before the butterflies: `x[18·sb + i]`.
fn long_mdct(
    prev: &[[f32; 18]; 32],
    cur: &[[f32; 18]; 32],
    row: usize,
    transform: Transform,
) -> [f32; 576] {
    let mut xr = [0.0f32; 576];
    for sb in 0..32 {
        let z: [f32; 36] = core::array::from_fn(|k| {
            let v = if k < 18 { prev[sb][k] } else { cur[sb][k - 18] };
            v * ENC_WIN_LONG[row][k]
        });
        let x = match transform {
            Transform::Fast => mdct36_fast(&z),
            Transform::Reference => mdct36(&z),
        };
        xr[18 * sb..18 * sb + 18].copy_from_slice(&x);
    }
    xr
}

/// The analysis MDCT of the MDCT-domain model (design 15 §2.1): NORM window, before the
/// butterflies, from inverted subband samples ([`invert`]) — the same arithmetic as the
/// coding MDCT of a NORM block of the same `transform`.
pub fn norm_mdct_of(
    prev: &[[f32; 18]; 32],
    cur: &[[f32; 18]; 32],
    transform: Transform,
) -> [f32; 576] {
    long_mdct(prev, cur, 0, transform)
}

/// Unnormalised 36-point MDCT `x_i = Σ_k z_k cos(π/72 (2k + 19)(2i + 1))`, `k` ascending
/// (11172-3 p.96; the transpose of the decoder's IMDCT matrix, design 08 §3.3).
pub fn mdct36(z: &[f32; 36]) -> [f32; 18] {
    let mut x = [0.0f32; 18];
    for (i, xi) in x.iter_mut().enumerate() {
        let mut acc = 0.0f32;
        for (k, &zk) in z.iter().enumerate() {
            acc += zk * cos72(imdct36_m(k, i));
        }
        *xi = acc;
    }
    x
}

/// Unnormalised 12-point MDCT `x_i = Σ_k z_k cos(π/24 (2k + 7)(2i + 1))`, `k` ascending
/// (11172-3 p.96, `n = 12`; the transpose of the decoder's short IMDCT, design 08 §3.3).
pub fn mdct12(z: &[f32; 12]) -> [f32; 6] {
    let mut x = [0.0f32; 6];
    for (i, xi) in x.iter_mut().enumerate() {
        let mut acc = 0.0f32;
        for (k, &zk) in z.iter().enumerate() {
            acc += zk * cos72(imdct12_m(k, i));
        }
        *xi = acc;
    }
    x
}

/// Encoder alias butterflies at all 31 subband boundaries (Figure C.8, design 08 §3.5):
/// the inverse rotation of the decoder's, from `core::mdct` (moved there by D-09,
/// D-0053 ⑦).
pub fn encoder_butterflies(xr: &mut [f32; 576]) {
    for sb in 1..32 {
        alias_butterflies(xr, sb, AliasDirection::Encoder);
    }
}
