//! MDCT tonality estimates of design 16 §1.2–§1.3 (task E-10b): the partition spectral
//! flatness (`sfm_mdct`, maps `flatness` and `johnston`) and the per-line log-energy
//! predictability (`pred_mdct`), shared by the fast model (design 15) and — through
//! [`IsoTone`] — the reference model (design 06), where they replace the FFT
//! unpredictability in `cb` of step e.
//!
//! - Energy: the analysis MDCT of 15 §2.1 (NORM window, before the butterflies) with the
//!   MDST estimate (`mdct2_plus_mdst_est`, 15 §2.2): the reference model always uses it
//!   (16 §1.2: the default when attached to it), `pred_mdct` always uses it (16 §1.3: the
//!   energy must not depend on the phase).
//! - Lines → partitions: the overlap weights `u_{j,p}` of 15 §3 ([`LineMap`]), the flatness
//!   windows of 15 §4.2.
//! - `pred_mdct`: `ℓ_t[j] = ln(E_t[j] + 10⁻⁶·mean E_t)`, `c_j = min(1, |ℓ_t − (2ℓ_{t−1} −
//!   ℓ_{t−2})| / D_ref)`, `D_ref = 1.6`; the first two granules of a stream give `c_j = 1`;
//!   `c̄_p = Σ u c E / Σ u E`. A silent granule (mean 0) has `ℓ = ln(f32::MIN_POSITIVE)` on
//!   every line (16 does not define the floor of an all-zero granule; this keeps `ℓ`
//!   finite).
//!
//! Sums are `f32`, lines then partitions ascending, no `mul_add`; `ln`/`10^x` are the core
//! kernels (D-0012). Source: design 16 §1, R-06 §4.1 (A1 Johnston 1988 SFM, energy
//! predictability), R-06a §5 (MDST estimate), design 15 §2–§4.

use alloc::vec;
use alloc::vec::Vec;

use sori_mp3_core::fmath::ln_f32;

use super::fast::{flatness_windows, mdst_energy, LineMap};
use super::flags::{Tonality, TonalityMap};
use super::tables::RateTables;
use crate::hybrid::{invert, norm_mdct_of, GranuleSubbands};
use crate::xform::Transform;

/// `D_ref` of `pred_mdct` (natural log, 16 §1.3): white noise gives `c̄ ≈ 0.76`.
pub const D_REF: f32 = 1.6;
/// `γ` of white noise under the MDST-estimate energy (χ²₂, 15 §2.2).
pub const GAMMA_MDST: f32 = 0.5615;
/// `−60 dB` of the A1 `α` scale (16 §1.2 `johnston`).
const JOHNSTON_DB: f32 = -60.0;

/// `ln(GM/AM)` of the window `v` (15 §4.2: `GM` floored at `10⁻⁶·AM`), formed as one
/// difference so a quiet window cannot underflow; `None` when `AM = 0`. The same operations
/// as the fast model's flatness since E-09a.
pub fn log_flatness(v: &[f32]) -> Option<f32> {
    #[allow(clippy::cast_precision_loss)] // ≤ 576
    let n = v.len() as f32;
    let mut sum = 0.0f32;
    for &x in v {
        sum += x;
    }
    let am = sum / n;
    if am > 0.0 {
        let fl = 1e-6 * am;
        let mut ls = 0.0f32;
        for &x in v {
            ls += ln_f32(x + fl);
        }
        Some(ls / n - ln_f32(am))
    } else {
        None
    }
}

/// `α_p` of the `johnston` map (16 §1.2) for each partition's window: `SFM′_dB = min(0,
/// 10·log10(GM/AM) − 10·log10 γ)`, `α = min(SFM′_dB/(−60), 1)`; 0 for a silent or empty
/// window.
pub fn johnston_alpha(e: &[f32], win: &[(u16, u16)], gamma: f32, out: &mut [f32]) {
    let ten_log_e = 10.0 * core::f32::consts::LOG10_E;
    let g_db = ten_log_e * ln_f32(gamma);
    for (o, &(lo, hi)) in out.iter_mut().zip(win) {
        let (lo, hi) = (usize::from(lo), usize::from(hi));
        *o = if hi < lo {
            0.0
        } else {
            match log_flatness(&e[lo..=hi]) {
                Some(x) => ((ten_log_e * x - g_db).min(0.0) / JOHNSTON_DB).min(1.0),
                None => 0.0,
            }
        };
    }
}

/// Log-energy history of one channel for `pred_mdct` (16 §1.3: 2 × 576 f32).
#[derive(Debug, Clone)]
pub struct PredHist {
    l1: Vec<f32>,
    l2: Vec<f32>,
    /// Granules seen, saturating at 2.
    seen: u8,
}

impl Default for PredHist {
    fn default() -> Self {
        Self {
            l1: vec![0.0; 576],
            l2: vec![0.0; 576],
            seen: 0,
        }
    }
}

impl PredHist {
    /// No history (a tonality other than `pred_mdct`: nothing allocated).
    pub fn none() -> Self {
        Self {
            l1: Vec::new(),
            l2: Vec::new(),
            seen: 0,
        }
    }

    /// Heap bytes.
    pub fn heap_bytes(&self) -> usize {
        4 * (self.l1.capacity() + self.l2.capacity())
    }

    /// `c̄_p` of the next granule (16 §1.3) from its line energies `e` (576): `c_j` per
    /// line into `cl`, then the `u_{j,p}`-weighted mean into `out` (1 where a partition has
    /// no energy). The history moves on by one granule.
    pub fn granule(&mut self, e: &[f32], map: &LineMap, cl: &mut [f32], out: &mut [f32]) {
        let mut sum = 0.0f32;
        for &x in e {
            sum += x;
        }
        #[allow(clippy::cast_precision_loss)] // 576
        let mean = sum / e.len() as f32;
        let fl = 1e-6 * mean;
        let warm = self.seen >= 2;
        for (j, (&x, c)) in e.iter().zip(cl.iter_mut()).enumerate() {
            let l = if mean > 0.0 {
                ln_f32(x + fl)
            } else {
                ln_f32(f32::MIN_POSITIVE)
            };
            *c = if warm {
                let d = (l - (2.0 * self.l1[j] - self.l2[j])).abs() / D_REF;
                if d.is_finite() {
                    d.min(1.0)
                } else {
                    1.0
                }
            } else {
                1.0
            };
            self.l2[j] = self.l1[j];
            self.l1[j] = l;
        }
        self.seen = self.seen.saturating_add(1).min(2);
        // `num` in `out`, `den` accumulated alongside: lines ascending.
        let mut den = [0.0f32; 64];
        out.fill(0.0);
        for (j, (&x, &c)) in e.iter().zip(cl.iter()).enumerate() {
            let p = usize::from(map.part[j]);
            let ce = c * x;
            if map.w0[j] != 0.0 {
                out[p] += map.w0[j] * ce;
                den[p] += map.w0[j] * x;
            }
            if map.w1[j] != 0.0 {
                out[p + 1] += map.w1[j] * ce;
                den[p + 1] += map.w1[j] * x;
            }
        }
        for (o, &d) in out.iter_mut().zip(&den) {
            *o = if d > 0.0 { (*o / d).min(1.0) } else { 1.0 };
        }
    }
}

/// Per-channel state of [`IsoTone`].
#[derive(Debug, Clone)]
struct IsoChan {
    /// Inverted subband samples of the last granule pushed.
    prev: [[f32; 18]; 32],
    /// Analysis MDCTs, slot `g mod 3`.
    x: [[f32; 576]; 3],
    /// PCM of the granules waiting for the model, slot `g mod 2`.
    pcm: [[f32; 576]; 2],
    pred: PredHist,
}

/// The MDCT tonality input of the reference model (16 §1.2–§1.3 attached to design 06):
/// the analysis MDCT of every granule, one granule of look-ahead for the MDST estimate, the
/// granule's PCM held until the model runs on it.
#[derive(Debug, Clone)]
pub struct IsoTone {
    /// `SfmMdct(..)` or `PredMdct`.
    pub tone: Tonality,
    /// Analysis MDCT implementation (the encoder's transform).
    pub transform: Transform,
    ch: Vec<IsoChan>,
    map: LineMap,
    win: Vec<(u16, u16)>,
    e: Vec<f32>,
    cl: Vec<f32>,
    /// `c̄_p` (or `α_p` with `johnston`) of the last [`IsoTone::compute`].
    pub c: Vec<f32>,
}

impl IsoTone {
    /// For the long partitions of `t`, `channels` channels; `tone` must not be `ChaosFft`.
    pub fn new(t: &RateTables, channels: usize, tone: Tonality) -> Self {
        let ratio = 1152.0 / 1024.0;
        Self {
            tone,
            transform: Transform::Reference,
            ch: (0..channels)
                .map(|_| IsoChan {
                    prev: [[0.0; 18]; 32],
                    x: [[0.0; 576]; 3],
                    pcm: [[0.0; 576]; 2],
                    pred: if tone == Tonality::PredMdct {
                        PredHist::default()
                    } else {
                        PredHist::none()
                    },
                })
                .collect(),
            map: LineMap::new(t.long, ratio, 576, true),
            win: flatness_windows(t.long, ratio, 576),
            e: vec![0.0; 576],
            cl: vec![0.0; if tone == Tonality::PredMdct { 576 } else { 0 }],
            c: vec![0.0; t.long.len()],
        }
    }

    /// Heap bytes.
    pub fn heap_bytes(&self) -> usize {
        let per: usize = self.ch.iter().map(|c| c.pred.heap_bytes()).sum();
        core::mem::size_of::<IsoChan>() * self.ch.capacity()
            + per
            + self.map.heap_bytes()
            + 4 * self.win.capacity()
            + 4 * (self.e.capacity() + self.cl.capacity() + self.c.capacity())
    }

    /// Granule `g` of channel `ch` arrives (granules in order from 0): its subband samples
    /// (analysis MDCT) and PCM.
    pub fn push(&mut self, ch: usize, g: u64, sub: &GranuleSubbands, pcm: &[f32; 576]) {
        let c = &mut self.ch[ch];
        let cur = invert(sub);
        #[allow(clippy::cast_possible_truncation)] // < 3
        let k = (g % 3) as usize;
        c.x[k] = norm_mdct_of(&c.prev, &cur, self.transform);
        c.prev = cur;
        c.pcm[(g % 2) as usize] = *pcm;
    }

    /// Tonality input of granule `g` (granule `g + 1` pushed) into [`IsoTone::c`]; returns
    /// the granule's PCM.
    pub fn compute(&mut self, ch: usize, g: u64) -> [f32; 576] {
        let c = &mut self.ch[ch];
        let at = |g: u64| -> usize {
            #[allow(clippy::cast_possible_truncation)] // < 3
            {
                (g % 3) as usize
            }
        };
        // Granule −1 is silence: a stack array, not a `.rodata` constant (E-57), filled only
        // on that branch.
        let zero;
        let xm = if g == 0 {
            zero = [0.0f32; 576];
            &zero
        } else {
            &c.x[at(g - 1)]
        };
        mdst_energy(xm, &c.x[at(g)], &c.x[at(g + 1)], &mut self.e);
        match self.tone {
            Tonality::PredMdct => c
                .pred
                .granule(&self.e, &self.map, &mut self.cl, &mut self.c),
            Tonality::SfmMdct(TonalityMap::Johnston) => {
                johnston_alpha(&self.e, &self.win, GAMMA_MDST, &mut self.c);
            }
            Tonality::SfmMdct(TonalityMap::Flatness) | Tonality::ChaosFft => {
                flatness_c(&self.e, &self.win, GAMMA_MDST, &mut self.c);
            }
        }
        c.pcm[(g % 2) as usize]
    }
}

/// `c̄_p = min(1, (GM/AM)/γ)` per partition window (15 §4.2, 16 §1.2 `flatness`); 1 for a
/// silent or empty window.
pub fn flatness_c(e: &[f32], win: &[(u16, u16)], gamma: f32, out: &mut [f32]) {
    for (o, &(lo, hi)) in out.iter_mut().zip(win) {
        let (lo, hi) = (usize::from(lo), usize::from(hi));
        *o = if hi < lo {
            1.0
        } else {
            match log_flatness(&e[lo..=hi]) {
                Some(x) => {
                    let r = sori_mp3_core::fmath::exp10_f32(x * core::f32::consts::LOG10_E);
                    (r / gamma).min(1.0)
                }
                None => 1.0,
            }
        };
    }
}
