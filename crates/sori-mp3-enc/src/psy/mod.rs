//! Psychoacoustic reference model (`model = iso`): ISO/IEC 11172-3 Annex D model 2 for
//! Layer III as fixed by design 06 §3 (steps a–n) with every R-06 flag at its base value
//! (06 §4) — task E-03b. Per granule and channel it gives the long scalefactor-band ratios
//! `thr/en` that become the rate control's band mask `M_b = ratio_b · E_b` (design 09 §5.1),
//! the short-window ratios, the perceptual entropy and the attack flag.
//!
//! - Input window positions (06 §3 a): the long FFT of granule `g` starts at PCM sample
//!   `576g − 752`, short window `w` at `576g − 560 + 192w` — centred on the MDCT blocks of
//!   the same granule, no look-ahead. [`Psy`] keeps the last 1328 samples of each channel.
//! - FFT on the 16-bit scale with `1/N` normalisation (06 §5.4), Hann window with the scale
//!   folded in; the real FFT of [`fft`].
//! - Unpredictability by the complex geometric extrapolation (D-0034 ①, D-0036): long lines
//!   0–5, then the second short window's lines 2–51, then 0.4.
//! - Spreading function of 06 §3 e (E1; LSF slopes 1.0/1.5), `rnorm` computed (E2), stored
//!   as sparse bands; built once per encoder in `f64` (06 §5.3).
//! - Pre-echo control as a rise limit `max(qthr, min(nbb, 2·nbb₋₁, 16·nbb₋₂))` (D-0051 ③).
//! - PE `−Σ lines·ln(thr/(eb+1))`, no clamp, `switch_pe = 1800` — **only** for the attack
//!   flag / block-type state machine (D-0030: never for bits, reservoir or gain).
//!
//! Arithmetic is `f32` in a fixed order with the deterministic kernels of
//! `sori_mp3_core::fmath` (D-0012). The slow `f64` reference of 06 §6.1 is the `reference`
//! module (feature `reference`).

// Short names follow the formulas of design 06 §3.
#![allow(clippy::many_single_char_names, clippy::similar_names)]

pub mod fast;
pub mod fft;
pub mod flags;
pub mod profile;
#[cfg(any(test, feature = "reference"))]
pub mod reference;
pub mod tables;
#[cfg(test)]
mod tests;
pub mod tone;

use alloc::vec;
use alloc::vec::Vec;

use sori_mp3_core::fmath::{cos_grid, exp10_f32, exp10_f64, ln_f32};
use sori_mp3_core::pow::sqrt_f64;

use fft::{real_fft, Cplx};
use tables::{Part, RateTables, Sfb};

/// `switch_pe` (11172-3 p.95).
pub const SWITCH_PE: f32 = 1800.0;
/// Tonality index constants `conv1`, `conv2` (p.80).
pub const CONV1: f32 = -0.299;
/// See [`CONV1`].
pub const CONV2: f32 = -0.43;
/// Tone-masking-noise SNR (dB, p.80).
pub const TMN: f32 = 29.0;
/// Noise-masking-tone SNR (dB, p.80).
pub const NMT: f32 = 6.0;
/// Pre-echo rise limits per block (p.81, D-0051 ③).
pub const RPELEV: f32 = 2.0;
/// See [`RPELEV`].
pub const RPELEV2: f32 = 16.0;
/// Long FFT length.
pub const LONG_N: usize = 1024;
/// Short FFT length.
pub const SHORT_N: usize = 256;
/// Samples kept per channel: `[576g − 752, 576g + 576)` while granule `g` is analysed.
pub const HIST: usize = 752 + 576;
/// Long scalefactor bands with a threshold (0..=20; band 21 copies band 20's ratio).
pub const LONG_SFB: usize = 21;
/// Short scalefactor bands with a threshold (0..=11).
pub const SHORT_SFB: usize = 12;
/// Lines whose unpredictability is a constant (06 §3 d).
const CW_REST: f32 = 0.4;

/// `sprdngf(i, j)` of design 06 §3 e (E1): masker Bark `i`, receiver Bark `j`; slopes
/// 1.5 up / 3.0 down (MPEG-1) or 1.0 / 1.5 (LSF, 06 §2.4). `f64` with the deterministic
/// kernels; values ≤ 1e-6 are 0.
pub fn sprdngf(i: f64, j: f64, lsf: bool) -> f64 {
    let (up, down) = if lsf { (1.0, 1.5) } else { (1.5, 3.0) };
    let tmpx = if j >= i { up * (j - i) } else { down * (j - i) };
    let t = tmpx - 0.5;
    let x = 8.0 * (t * t - 2.0 * t).min(0.0);
    let u = tmpx + 0.474;
    let tmpy = 15.811_389 + 7.5 * u - 17.5 * sqrt_f64(1.0 + u * u);
    if tmpy < -100.0 {
        return 0.0;
    }
    let v = exp10_f64((x + tmpy) / 10.0);
    if v > 1e-6 {
        v
    } else {
        0.0
    }
}

/// Spreading of one block length as sparse bands (06 §5.3): receiver `b` takes maskers
/// `lo[b] .. lo[b] + len` with weights `val[off[b] ..]`, summed in ascending `bb`.
#[derive(Debug, Clone)]
pub struct Spread {
    lo: Vec<u16>,
    off: Vec<u32>,
    val: Vec<f32>,
    /// `1 / Σ_bb sprdngf(bval[bb], bval[b])` (`f64` sum, one rounding; 06 §3 e, E2).
    pub rnorm: Vec<f32>,
}

impl Spread {
    /// Build from the partition table.
    #[allow(clippy::cast_possible_truncation)] // ≤ 64 partitions
    pub fn new(parts: &[Part], lsf: bool) -> Self {
        let n = parts.len();
        let mut lo = Vec::with_capacity(n);
        let mut off = Vec::with_capacity(n + 1);
        let mut val = Vec::new();
        let mut rnorm = Vec::with_capacity(n);
        for pb in parts {
            let j = f64::from(pb.bval);
            let s: Vec<f64> = parts
                .iter()
                .map(|pbb| sprdngf(f64::from(pbb.bval), j, lsf))
                .collect();
            let first = s.iter().position(|&v| v > 0.0).unwrap_or(0);
            let last = s.iter().rposition(|&v| v > 0.0).unwrap_or(0);
            lo.push(first as u16);
            off.push(val.len() as u32);
            let mut sum = 0.0f64;
            for &v in &s[first..=last] {
                val.push(v as f32);
                sum += v;
            }
            rnorm.push((1.0 / sum) as f32);
        }
        off.push(val.len() as u32);
        Self {
            lo,
            off,
            val,
            rnorm,
        }
    }

    /// `out[b] = Σ_bb e[bb] · s(bb, b)`, `bb` ascending.
    pub fn apply(&self, e: &[f32], out: &mut [f32]) {
        for (b, o) in out.iter_mut().enumerate() {
            let lo = usize::from(self.lo[b]);
            let vals = &self.val[self.off[b] as usize..self.off[b + 1] as usize];
            let mut acc = 0.0f32;
            for (k, &v) in vals.iter().enumerate() {
                acc += e[lo + k] * v;
            }
            *o = acc;
        }
    }

    /// Heap bytes of a spreading of `parts.len()` partitions with `nz` non-zero weights.
    fn heap_bytes(&self) -> usize {
        2 * self.lo.capacity()
            + 4 * (self.off.capacity() + self.val.capacity())
            + 4 * self.rnorm.capacity()
    }
}

/// Per sampling rate setup computed once (06 §5.3).
#[derive(Debug, Clone)]
pub struct Setup {
    /// Tables of the rate.
    pub t: &'static RateTables,
    win_l: Vec<f32>,
    win_s: Vec<f32>,
    /// Long spreading.
    pub sp_l: Spread,
    /// Short spreading.
    pub sp_s: Spread,
    /// Short SNR as a linear factor: `10^(snr/10)` (C.7) or the D.3 value itself.
    pub snr_s: Vec<f32>,
    /// Design 16 flags (E-10a) as per-partition values; the base model by default.
    pub fl: flags::Applied,
    /// `tonality = sfm_mdct` with the `johnston` map (16 §1.2, E-10b): `w.cb` holds `α·eb`
    /// and step f is replaced by `tb = (spread α·eb)/ecb`.
    pub johnston: bool,
    /// `qthr` (the table value, before the 16 §4 ATH offset) mapped to the long sfbs with
    /// the 06 §3 l weights — `Some` only with `hf_hole_fill` (14 §3.6, E-08d): then
    /// [`PsyOut::ath_ratio_l`] is filled.
    pub ath_sfb: Option<[f32; LONG_SFB]>,
    /// S-56 [`flags::PmCap`] with its partition range `lo..hi` (16 §1.3.1); `None` by
    /// default.
    pub pm_cap: Option<(flags::PmCap, usize, usize)>,
    /// S-58 [`flags::PmGate`] with its long-FFT line range `lo..hi` (16 §1.3.2); `None` by
    /// default.
    pub pm_gate: Option<(flags::PmGate, usize, usize)>,
    /// S-59 (16 §4.2.1): the ISO floor (long, short) when the attack guard asks for the
    /// unguarded ratios alongside; `None` by default.
    pub iso_floor: Option<(Vec<f32>, Vec<f32>)>,
    /// S-57 (11 §2.6.11): the high-band line ranges `[long_lo, long_hi, short_lo,
    /// short_hi)` whose spectral flatness [`PsyOut::hf_sfm`] reports; `None` by default.
    pub hf_sfm: Option<[usize; 4]>,
}

impl Setup {
    /// Heap bytes of the windows, SNR and spreading tables.
    pub fn heap_bytes(&self) -> usize {
        4 * (self.win_l.capacity() + self.win_s.capacity() + self.snr_s.capacity())
            + self.sp_l.heap_bytes()
            + self.sp_s.heap_bytes()
            + self.fl.heap_bytes()
    }

    /// Setup for `t`.
    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)] // n < 1024
    pub fn new(t: &'static RateTables) -> Self {
        // Hann window with the scale 32768/N folded in (06 §3 b): powers of two, exact.
        let hann = |n: usize, step: i32, scale: f64| -> f32 {
            ((0.5 - 0.5 * f64::from(cos_grid(step * (2 * n as i32 + 1)))) * scale) as f32
        };
        let win_l = (0..LONG_N).map(|n| hann(n, 1, 32.0)).collect();
        let win_s = (0..SHORT_N).map(|n| hann(n, 4, 128.0)).collect();
        let snr_s = t
            .short
            .iter()
            .map(|p| {
                if t.lsf {
                    p.snr
                } else {
                    exp10_f64(f64::from(p.snr) / 10.0) as f32
                }
            })
            .collect();
        Self {
            t,
            win_l,
            win_s,
            sp_l: Spread::new(t.long, t.lsf),
            sp_s: Spread::new(t.short, t.lsf),
            snr_s,
            fl: flags::Applied::new(t, flags::PsyFlags::BASE).unwrap_or_else(|| unreachable!()),
            johnston: false,
            ath_sfb: None,
            pm_cap: None,
            pm_gate: None,
            iso_floor: None,
            hf_sfm: None,
        }
    }

    /// Turn on [`PsyOut::ath_ratio_l`] (14 §3.6 `hf_hole_fill`, E-08d): the sfb-mapped
    /// table `qthr`, computed once.
    pub fn enable_ath_ratio(&mut self) {
        let q: Vec<f32> = self.t.long.iter().map(|p| p.qthr).collect();
        self.ath_sfb = Some(core::array::from_fn(|s| to_sfb(&self.t.long_sfb[s], &q)));
    }

    /// Apply the design 16 flags (E-10a); `false` (nothing changed) when a flag is on at an
    /// LSF rate.
    pub fn set_flags(&mut self, f: flags::PsyFlags) -> bool {
        match flags::Applied::new(self.t, f) {
            Some(a) => {
                self.fl = a;
                true
            }
            None => false,
        }
    }
}

/// History of one channel.
#[derive(Debug, Clone)]
struct State {
    /// PCM `[576g − 752, 576g + 576)`, sample 0 oldest.
    hist: Vec<f32>,
    /// Long spectra of the two previous granules, lines 0–5 (`t−1`, `t−2`).
    l1: [Cplx; 6],
    l2: [Cplx; 6],
    /// Previous granule's third short window, lines 0–51.
    s2: [Cplx; 52],
    /// `nbb` of the two previous granules before the rise limit (+∞ at the start).
    nbb1: Vec<f32>,
    nbb2: Vec<f32>,
    /// Partition energy `eb` of the previous granule (`temporal_post` only, else empty).
    eb1: Vec<f32>,
    /// S-58 (16 §1.3.2): the running mid-band tonality index (`None` before the first
    /// non-silent granule).
    ton: Option<f32>,
}

/// Intermediate values of the last analysed granule (06 §6.1: every step observable).
#[derive(Debug, Clone)]
pub struct Work {
    buf: Vec<f32>,
    z: Vec<Cplx>,
    /// Long spectrum (513 lines).
    pub xl: Vec<Cplx>,
    /// Short spectra (3 × 129 lines).
    pub xs: [Vec<Cplx>; 3],
    /// Unpredictability per long line.
    pub cw: Vec<f32>,
    /// Long partition energy.
    pub eb: Vec<f32>,
    /// Long weighted unpredictability.
    pub cb: Vec<f32>,
    /// Spread energy.
    pub ecb: Vec<f32>,
    /// Spread unpredictability.
    pub ct: Vec<f32>,
    /// Tonality index.
    pub tb: Vec<f32>,
    /// SNR (dB).
    pub snr: Vec<f32>,
    /// Threshold before the rise limit.
    pub nbb: Vec<f32>,
    /// Threshold.
    pub thr: Vec<f32>,
    /// Short partition energy per window.
    pub eb_s: [Vec<f32>; 3],
    /// Short spread energy per window.
    pub ecb_s: [Vec<f32>; 3],
    /// Short threshold per window.
    pub thr_s: [Vec<f32>; 3],
    /// Long threshold after `temporal_post` (empty when the flag is off).
    pub thr_post: Vec<f32>,
    /// S-56 [`flags::PmCap`]: the base model's weighted unpredictability `cb` and its
    /// spreading `ct` (empty without the cap).
    pub cb_n: Vec<f32>,
    /// See [`Work::cb_n`].
    pub ct_n: Vec<f32>,
    /// S-59: long thresholds on the ISO floor (empty without [`Setup::iso_floor`]).
    pub thr_iso: Vec<f32>,
    /// S-59: short thresholds on the ISO floor, one window at a time.
    pub thr_iso_s: Vec<f32>,
}

impl Work {
    /// Buffers for `nl` long and `ns` short partitions; `fft` adds the FFT buffers of the
    /// reference model (the MDCT-domain model of [`fast`] has none).
    pub(crate) fn new(nl: usize, ns: usize, fft: bool) -> Self {
        let v = |n: usize| vec![0.0f32; n];
        let c = |n: usize| vec![Cplx::default(); if fft { n } else { 0 }];
        Self {
            buf: v(if fft { LONG_N } else { 0 }),
            z: c(LONG_N / 2),
            xl: c(LONG_N / 2 + 1),
            xs: core::array::from_fn(|_| c(SHORT_N / 2 + 1)),
            cw: v(if fft { LONG_N / 2 + 1 } else { 0 }),
            eb: v(nl),
            cb: v(nl),
            ecb: v(nl),
            ct: v(nl),
            tb: v(nl),
            snr: v(nl),
            nbb: v(nl),
            thr: v(nl),
            eb_s: core::array::from_fn(|_| v(ns)),
            ecb_s: core::array::from_fn(|_| v(ns)),
            thr_s: core::array::from_fn(|_| v(ns)),
            thr_post: Vec::new(),
            cb_n: Vec::new(),
            ct_n: Vec::new(),
            thr_iso: Vec::new(),
            thr_iso_s: Vec::new(),
        }
    }

    /// Heap bytes of the buffers.
    pub(crate) fn heap_bytes(&self) -> usize {
        let f = |v: &Vec<f32>| 4 * v.capacity();
        let c = |v: &Vec<Cplx>| 8 * v.capacity();
        f(&self.buf)
            + c(&self.z)
            + c(&self.xl)
            + self.xs.iter().map(c).sum::<usize>()
            + [
                &self.cw,
                &self.eb,
                &self.cb,
                &self.ecb,
                &self.ct,
                &self.tb,
                &self.snr,
                &self.nbb,
                &self.thr,
                &self.cb_n,
                &self.ct_n,
                &self.thr_iso,
                &self.thr_iso_s,
                &self.thr_post,
            ]
            .iter()
            .map(|v| f(v))
            .sum::<usize>()
            + [&self.eb_s, &self.ecb_s, &self.thr_s]
                .iter()
                .map(|a| a.iter().map(f).sum::<usize>())
                .sum::<usize>()
    }
}

/// Output of one granule/channel (06 §1.2).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PsyOut {
    /// Long `thr/en` per sfb 0..=20, index 21 = index 20 (R-06 §4.8 `sfb21` base, 09 §5.1).
    pub ratio_l: [f32; 22],
    /// Long `en` per sfb.
    pub en_l: [f32; LONG_SFB],
    /// Long `thm` per sfb.
    pub thm_l: [f32; LONG_SFB],
    /// Short `thr/en` per window and sfb 0..=11, index 12 = index 11.
    pub ratio_s: [[f32; 13]; 3],
    /// Short `en`.
    pub en_s: [[f32; SHORT_SFB]; 3],
    /// Short `thm`.
    pub thm_s: [[f32; SHORT_SFB]; 3],
    /// Perceptual entropy of the long block — block switching only (D-0030).
    pub pe: f32,
    /// `pe > switch_pe` (06 §3 m `attack(g)`).
    pub attack: bool,
    /// Long ratios with `temporal_post` (16 §2.2; `None` when the flag is off): used instead
    /// of [`PsyOut::ratio_l`] when the previous coded granule is not SHORT.
    pub ratio_post: Option<[f32; 22]>,
    /// `qthr_b / en_b` per long sfb (14 §3.6, E-08d: the folded absolute threshold over the
    /// band energy, `∞` where `en_b = 0`; index 21 = ∞) — only with `hf_hole_fill`
    /// ([`Setup::ath_sfb`]), `None` otherwise.
    pub ath_ratio_l: Option<[f32; 22]>,
    /// S-59 (16 §4.2.1): long ratios on the ISO floor (no `ath_shape` cap) — only with
    /// [`Setup::iso_floor`].
    pub ratio_l_iso: Option<[f32; 22]>,
    /// S-59: short ratios on the ISO floor.
    pub ratio_s_iso: Option<[[f32; 13]; 3]>,
    /// S-57 (11 §2.6.11): the spectral flatness in dB (≤ 0) of the high band
    /// ([`Setup::hf_sfm`]) — `[long FFT, the short FFT with the most high-band energy]`;
    /// `None` without it.
    pub hf_sfm: Option<[f32; 2]>,
}

impl PsyOut {
    /// All zero.
    pub(crate) fn zero() -> Self {
        Self {
            ratio_l: [0.0; 22],
            en_l: [0.0; LONG_SFB],
            thm_l: [0.0; LONG_SFB],
            ratio_s: [[0.0; 13]; 3],
            en_s: [[0.0; SHORT_SFB]; 3],
            thm_s: [[0.0; SHORT_SFB]; 3],
            pe: 0.0,
            attack: false,
            ratio_post: None,
            ath_ratio_l: None,
            ratio_l_iso: None,
            ratio_s_iso: None,
            hf_sfm: None,
        }
    }
}

/// The reference psychoacoustic model for one encoder (all channels).
#[derive(Debug, Clone)]
pub struct Psy {
    /// Per-rate tables and windows.
    pub setup: Setup,
    ch: Vec<State>,
    /// Intermediate values of the last call.
    pub work: Work,
    /// MDCT tonality input (16 §1.2–§1.3, E-10b) when `tonality` is `sfm_mdct` or
    /// `pred_mdct`: then the model runs one granule late ([`Psy::granule_lagged`]).
    pub tone: Option<tone::IsoTone>,
    /// S-58 (tests): per channel-granule of the `pred_mdct` path, `(ι, ι̅, dense)`.
    #[cfg(test)]
    pub gate_log: Vec<(f32, f32, bool)>,
}

/// `c = |X − X̂| / (|X| + |X̂|)`, `X̂ = X₁² · conj(X₂) / |X₂|²` (06 §3 c–d, geometric
/// extrapolation). No prediction when `|X₂|² = 0`; an overflowing prediction counts as
/// fully unpredictable (`c = 1`, the limit for `|X̂| → ∞`).
fn unpred(x: Cplx, x1: Cplx, x2: Cplx) -> f32 {
    let m2 = x2.norm2();
    let (hr, hi) = if m2 == 0.0 {
        (0.0, 0.0)
    } else {
        let ar = x1.re * x1.re - x1.im * x1.im;
        let ai = 2.0 * x1.re * x1.im;
        (
            (ar * x2.re + ai * x2.im) / m2,
            (ai * x2.re - ar * x2.im) / m2,
        )
    };
    let (dr, di) = (x.re - hr, x.im - hi);
    let num = sqrt_cr(dr * dr + di * di);
    let den = sqrt_cr(x.norm2()) + sqrt_cr(hr * hr + hi * hi);
    let c = if den == 0.0 { 0.0 } else { num / den };
    if c.is_finite() {
        c
    } else {
        1.0
    }
}

/// E-67: seed of the `f64` reciprocal square root, `1.5·2⁵²·(1023 − σ)` with `σ = 0.0450466`
/// — the exponent-halving bit trick, first guess within ≈ 3.5 % of `1/√x`.
const RSQRT_SEED: u64 = 0x5fe6_eb3b_d314_e800;

/// Correctly rounded `√x` — the same definition as core `fmath::sqrt_f32` (checked to be the
/// IEEE square root for every `f32` bit pattern, E-67), so the bits are the same, computed
/// with fewer and cheaper steps (E-67, design 20 §2.7): the bit-trick seed of `1/√x` in
/// `f64`, three division-free Newton steps `y·(1.5 − ½x·y²)` (relative error ≈ 3.5e-2 →
/// 1.8e-3 → 5e-6 → 4e-11, far inside ½ ulp of `f32`), `√x = x·y` rounded to `f32`, then core's
/// last pick among `r` and its two neighbours by the exact `f64` rounding-interval ends
/// `(r ± ½ulp)²`. Negative input and NaN → `f32::NAN`, `±0` and `+∞` themselves (as core).
/// Checked against core for all 2³² bit patterns (`tests::e67_sqrt_matches_core`).
#[inline]
#[allow(clippy::cast_possible_truncation)] // the single f64 → f32 rounding
fn sqrt_cr(x: f32) -> f32 {
    if x.is_nan() || x < 0.0 {
        return f32::NAN;
    }
    if x == 0.0 || x == f32::INFINITY {
        return x;
    }
    let xd = f64::from(x);
    let h = 0.5 * xd;
    let mut y = f64::from_bits(RSQRT_SEED - (xd.to_bits() >> 1));
    y *= 1.5 - h * y * y;
    y *= 1.5 - h * y * y;
    y *= 1.5 - h * y * y;
    let mut r = (xd * y) as f32;
    // x > 0 finite: √x ∈ [2⁻⁷⁵, 2⁶⁴), so both neighbours are positive finite normals.
    let b = r.to_bits();
    let (p, n) = (f32::from_bits(b - 1), f32::from_bits(b + 1));
    let lo = 0.5 * (f64::from(p) + f64::from(r));
    if xd < lo * lo {
        r = p;
    } else {
        let hi = 0.5 * (f64::from(r) + f64::from(n));
        if xd > hi * hi {
            r = n;
        }
    }
    r
}

/// E-67: the largest `f32` ratio `cbb` with `tb = clamp(CONV1 + CONV2·ln cbb, 0, 1) = 1`
/// (≈ 0.048 75 ≈ e^−3.02); every `cbb` at or below it (and `cbb ≤ 0`) gives 1. Found by a
/// scan of all `f32`; `tests::e67_tb_matches_ln` checks it.
const CBB_TB_ONE: f32 = f32::from_bits(0x3d47_b435);
/// E-67: the smallest `f32` ratio with `tb = +0` (≈ 0.498 9 ≈ e^−0.695); every `cbb` at or
/// above it (to `+∞`) gives `+0`.
const CBB_TB_ZERO: f32 = f32::from_bits(0x3eff_6fe0);

/// Step f's tonality index from the ratio `cbb = ct/ecb` (06 §3 f): `1` for `cbb ≤ 0`, else
/// `clamp(CONV1 + CONV2·ln cbb, 0, 1)`. E-67: the exact `f32` ends of the clamped ranges
/// ([`CBB_TB_ONE`], [`CBB_TB_ZERO`]) skip the `ln` — the bits are those of the `ln` form for
/// all 2³² inputs (NaN falls through both tests to `ln`, as before).
#[inline]
fn tb_of_cbb(cbb: f32) -> f32 {
    if cbb <= CBB_TB_ONE {
        1.0
    } else if cbb >= CBB_TB_ZERO {
        0.0
    } else {
        (CONV1 + CONV2 * ln_f32(cbb)).clamp(0.0, 1.0)
    }
}

/// The E-66 form of [`tb_of_cbb`] (every `cbb` through `ln`), the reference of its test.
#[cfg(test)]
fn tb_of_cbb_ln(cbb: f32) -> f32 {
    if cbb <= 0.0 {
        1.0
    } else {
        (CONV1 + CONV2 * ln_f32(cbb)).clamp(0.0, 1.0)
    }
}

/// Partition → sfb (06 §3 l): `w1·v[bu] + Σ v[bu+1..bo] + w2·v[bo]`, `v[bo] = 0` past the
/// table (E13).
fn to_sfb(m: &Sfb, v: &[f32]) -> f32 {
    let (bu, bo) = (usize::from(m.bu), usize::from(m.bo));
    let mut acc = m.w1 * v[bu];
    for &x in &v[bu + 1..bo.min(v.len())] {
        acc += x;
    }
    acc + m.w2 * v.get(bo).copied().unwrap_or(0.0)
}

/// Map partition energies and thresholds onto sfbs: `(en, thm, ratio)` with
/// `ratio = 0` where `en = 0`.
fn map_sfb(sfb: &[Sfb], eb: &[f32], thr: &[f32], en: &mut [f32], thm: &mut [f32], r: &mut [f32]) {
    for (s, m) in sfb.iter().enumerate() {
        en[s] = to_sfb(m, eb);
        thm[s] = to_sfb(m, thr);
        r[s] = if en[s] == 0.0 { 0.0 } else { thm[s] / en[s] };
    }
}

impl Psy {
    /// Model for `rate` (one of the six encodable rates) and `channels` (1 or 2).
    pub fn new(rate: u32, channels: usize) -> Option<Self> {
        let t = tables::for_rate(rate)?;
        let setup = Setup::new(t);
        let (nl, ns) = (t.long.len(), t.short.len());
        let ch = (0..channels)
            .map(|_| State {
                hist: vec![0.0; HIST],
                l1: [Cplx::default(); 6],
                l2: [Cplx::default(); 6],
                s2: [Cplx::default(); 52],
                nbb1: vec![f32::INFINITY; nl],
                nbb2: vec![f32::INFINITY; nl],
                eb1: Vec::new(),
                ton: None,
            })
            .collect();
        let work = Work::new(nl, ns, true);
        Some(Self {
            setup,
            ch,
            work,
            tone: None,
            #[cfg(test)]
            gate_log: Vec::new(),
        })
    }

    /// Apply the design 16 flags (E-10a, before the first granule); `false` when a flag is on
    /// at an LSF rate (nothing changed).
    pub fn set_flags(&mut self, f: flags::PsyFlags) -> bool {
        if !self.setup.set_flags(f) {
            return false;
        }
        let post = !self.setup.fl.post.is_empty();
        let nl = self.setup.t.long.len();
        for c in &mut self.ch {
            c.eb1 = if post { vec![0.0; nl] } else { Vec::new() };
        }
        self.work.thr_post = if post { vec![0.0; nl] } else { Vec::new() };
        // 16 §1.2–§1.3: an MDCT tonality replaces the unpredictability.
        // D-0138 ①: no MDCT tonality without the `experiments` feature — except `pred_mdct`
        // (task E-33, the CBR 128 default).
        self.tone = match f.tonality.filter(|t| t.live()) {
            None | Some(flags::Tonality::ChaosFft) => None,
            Some(t) => Some(tone::IsoTone::new(self.setup.t, self.ch.len(), t)),
        };
        self.setup.johnston =
            f.tonality == Some(flags::Tonality::SfmMdct(flags::TonalityMap::Johnston));
        true
    }

    /// S-59 (16 §4.2.1): also output the ratios on the ISO floor ([`PsyOut::ratio_l_iso`],
    /// [`PsyOut::ratio_s_iso`]) for the `hf_cap` attack guard (call after
    /// [`Psy::set_flags`]).
    pub fn set_iso_floor(&mut self, alt: flags::AthShape) {
        let Some((l, sh)) = flags::iso_floor(self.setup.t, self.setup.fl.flags, alt) else {
            return;
        };
        self.work.thr_iso = vec![0.0; l.len()];
        self.work.thr_iso_s = vec![0.0; sh.len()];
        self.setup.iso_floor = Some((l, sh));
    }

    /// S-57 (11 §2.6.11): also output [`PsyOut::hf_sfm`] over 6 kHz ..= 16 kHz (the
    /// C29 `6k` band's lower edge; the top keeps the encoder's low-pass and the empty top
    /// lines out). `false` (nothing set) when the range holds fewer than 8 long lines.
    #[allow(clippy::cast_possible_truncation)] // line indices < 1024
    pub fn set_hf_sfm(&mut self) -> bool {
        if !crate::EXPERIMENTS {
            return false;
        }
        let fs = u64::from(self.setup.t.rate);
        let line = |hz: u64, n: u64, up: bool| -> usize {
            let v = hz * n;
            (if up { v.div_ceil(fs) } else { v / fs }).min(n / 2) as usize
        };
        let r = [
            line(6000, LONG_N as u64, true),
            line(16_000, LONG_N as u64, false) + 1,
            line(6000, SHORT_N as u64, true),
            line(16_000, SHORT_N as u64, false) + 1,
        ];
        if r[1] < r[0] + 8 || r[3] < r[2] + 2 {
            return false;
        }
        self.setup.hf_sfm = Some(r);
        true
    }

    /// S-56 (16 §1.3.1): bound the mid-band loosening of `pred_mdct` (call after
    /// [`Psy::set_flags`]). `false` (nothing changed) unless the tonality is `pred_mdct` and
    /// the value is valid. The base unpredictability is then computed alongside each granule.
    pub fn set_pm_cap(&mut self, cap: flags::PmCap) -> bool {
        if !cap.is_valid() || self.tone.as_ref().map(|t| t.tone) != Some(flags::Tonality::PredMdct)
        {
            return false;
        }
        let (lo, hi) = pm_cap_range(self.setup.t);
        self.setup.pm_cap = Some((cap, lo, hi));
        let nl = self.setup.t.long.len();
        self.work.cb_n = vec![0.0; nl];
        self.work.ct_n = vec![0.0; nl];
        true
    }

    /// S-58 (16 §1.3.2): gate `pred_mdct` by the mid-band tonality index (call after
    /// [`Psy::set_flags`]). `false` (nothing changed) unless the tonality is `pred_mdct` and
    /// the value is valid.
    #[allow(clippy::cast_possible_truncation)] // line indices < 1024
    pub fn set_pm_gate(&mut self, g: flags::PmGate) -> bool {
        if !g.is_valid() || self.tone.as_ref().map(|t| t.tone) != Some(flags::Tonality::PredMdct) {
            return false;
        }
        let fs = u64::from(self.setup.t.rate);
        let n = LONG_N as u64;
        let lo = (u64::from(flags::PM_GATE_LO_HZ) * n).div_ceil(fs) as usize;
        let hi = ((u64::from(flags::PM_GATE_HI_HZ) * n / fs) as usize).min(LONG_N / 2) + 1;
        if hi < lo + 8 {
            return false;
        }
        self.setup.pm_gate = Some((g, lo, hi));
        true
    }

    /// Granules of look-ahead the model needs: 1 with an MDCT tonality (MDST estimate,
    /// 16 §1.2–§1.3), else 0.
    pub fn lag(&self) -> usize {
        usize::from(self.tone.is_some())
    }

    /// With an MDCT tonality: granule `g` of channel `ch` arrives (in order from 0) — its
    /// subband samples and PCM. The model of granule `g − 1` can then run.
    pub fn push(
        &mut self,
        ch: usize,
        g: u64,
        sub: &crate::hybrid::GranuleSubbands,
        x: &[f32; 576],
    ) {
        if let Some(t) = self.tone.as_mut() {
            t.push(ch, g, sub, x);
        }
    }

    /// With an MDCT tonality: the model of granule `g` of channel `ch` (granule `g + 1`
    /// pushed, granules in order) — [`Psy::granule`] with the MDCT tonality in `cb`.
    pub fn granule_lagged(&mut self, ch: usize, g: u64) -> PsyOut {
        let Some(mut t) = self.tone.take() else {
            debug_assert!(false, "granule_lagged without an MDCT tonality");
            return PsyOut::zero();
        };
        let x = t.compute(ch, g);
        let out = self.granule_with(ch, &x, Some(&t.c));
        self.tone = Some(t);
        out
    }

    /// Heap bytes the model holds (fixed after [`Psy::new`]; `EncoderLimits::state_bytes`).
    pub fn heap_bytes(&self) -> usize {
        let s = &self.setup;
        let w = &self.work;
        let st: usize = self
            .ch
            .iter()
            .map(|c| {
                4 * (c.hist.capacity() + c.nbb1.capacity() + c.nbb2.capacity() + c.eb1.capacity())
            })
            .sum();
        let f = |v: &Vec<f32>| 4 * v.capacity();
        core::mem::size_of::<State>() * self.ch.capacity()
            + st
            + f(&s.win_l)
            + f(&s.win_s)
            + f(&s.snr_s)
            + s.sp_l.heap_bytes()
            + s.sp_s.heap_bytes()
            + s.fl.heap_bytes()
            + w.heap_bytes()
            + self.tone.as_ref().map_or(0, tone::IsoTone::heap_bytes)
    }

    /// Analyse the next granule of channel `ch`: `x` = its 576 new samples (finite, scale
    /// ±1). Steps a–l of design 06 §3.
    pub fn granule(&mut self, ch: usize, x: &[f32; 576]) -> PsyOut {
        self.granule_with(ch, x, None)
    }

    /// [`Psy::granule`] with `tone` = the per-partition noisiness index `c̄_p` (or `α_p`
    /// with `johnston`) of an MDCT tonality (16 §1, E-10b) in place of steps c–d:
    /// `cb[p] = c̄_p · eb[p]`.
    #[allow(clippy::too_many_lines)]
    fn granule_with(&mut self, ch: usize, x: &[f32; 576], tone: Option<&[f32]>) -> PsyOut {
        let s = &self.setup;
        let t = s.t;
        let st = &mut self.ch[ch];
        let w = &mut self.work;
        // a. history: [576g − 752, 576g + 576).
        st.hist.copy_within(576.., 0);
        st.hist[HIST - 576..].copy_from_slice(x);
        // b. windows and FFTs: long at 0, short w at 192 + 192w.
        for n in 0..LONG_N {
            w.buf[n] = st.hist[n] * s.win_l[n];
        }
        real_fft(&w.buf, &mut w.z, &mut w.xl);
        for (k, xs) in w.xs.iter_mut().enumerate() {
            let o = 192 + 192 * k;
            for n in 0..SHORT_N {
                w.buf[n] = st.hist[o + n] * s.win_s[n];
            }
            real_fft(&w.buf[..SHORT_N], &mut w.z[..SHORT_N / 2], xs);
        }
        // e (16 §1): partition energies with the MDCT tonality; c–d are skipped — except
        // with the S-56 cap (16 §1.3.1), which needs the base `cb` too (same `eb`).
        // S-58 (16 §1.3.2): a dense granule takes the base model below.
        let dense = match (tone, s.pm_gate.filter(|_| crate::EXPERIMENTS)) {
            (Some(_), Some((g, lo, hi))) => {
                let r = gate_dense(g, &w.xl[lo..hi], &mut st.ton);
                #[cfg(test)]
                self.gate_log.push((r.1, r.2, r.0));
                r.0
            }
            _ => false,
        };
        if let Some(cbar) = tone.filter(|_| !dense) {
            if s.pm_cap.is_some() || s.pm_gate.is_some() {
                unpred_cb(s, st, w);
            }
            if s.pm_cap.is_some() {
                w.cb_n.copy_from_slice(&w.cb);
            }
            let mut line = 0;
            for (b, p) in t.long.iter().enumerate() {
                let mut e = 0.0f32;
                for k in line..line + usize::from(p.lines) {
                    e += w.xl[k].norm2();
                }
                w.eb[b] = e;
                w.cb[b] = cbar[b] * e;
                line += usize::from(p.lines);
            }
        } else {
            unpred_cb(s, st, w);
            // S-58: the cap compares with the same base tonality — a no-op here.
            if dense && s.pm_cap.is_some() {
                w.cb_n.copy_from_slice(&w.cb);
            }
        }
        let mut out = long_tail(s, &mut st.nbb1, &mut st.nbb2, &mut st.eb1, w);
        // j. short thresholds (fixed SNR), then l.
        for k in 0..3 {
            let mut line = 0;
            for (b, p) in t.short.iter().enumerate() {
                let mut e = 0.0f32;
                for x in &w.xs[k][line..line + usize::from(p.lines)] {
                    e += x.norm2();
                }
                w.eb_s[k][b] = e;
                line += usize::from(p.lines);
            }
            short_tail(s, w, k, &mut out);
        }
        if let Some([a, b, c, d]) = s.hf_sfm.filter(|_| crate::EXPERIMENTS) {
            // The short window with the most high-band energy (the first on ties).
            let mut best = (0usize, -1.0f32);
            for (k, xs) in w.xs.iter().enumerate() {
                let e: f32 = xs[c..d].iter().map(|x| x.norm2()).sum();
                if e > best.1 {
                    best = (k, e);
                }
            }
            out.hf_sfm = Some([sfm_db(&w.xl[a..b]), sfm_db(&w.xs[best.0][c..d])]);
        }
        out
    }
}

/// S-57 (11 §2.6.11): spectral flatness `10·log₁₀(geometric / arithmetic mean)` of the line
/// powers in dB, ≤ 0 (0 = flat). Powers are floored at `10⁻⁶·mean` (−60 dB) so that empty
/// lines bound it; a silent range is 0 (flat — the guard does not act on it). Natural logs
/// in line order (f32 sum), one division at the end.
#[allow(clippy::cast_precision_loss)] // ≤ 513 lines
pub(crate) fn sfm_db(x: &[Cplx]) -> f32 {
    let n = x.len() as f32;
    let mean = x.iter().map(|v| v.norm2()).sum::<f32>() / n;
    if mean.is_nan() || mean <= 0.0 {
        return 0.0;
    }
    let floor = 1.0e-6 * mean;
    let lg: f32 = x.iter().map(|v| ln_f32(v.norm2().max(floor))).sum::<f32>() / n;
    ((lg - ln_f32(mean)) * (10.0 / core::f32::consts::LN_10)).min(0.0)
}

/// S-58 (16 §1.3.2): `(dense, ι, ι̅)` of one granule — `ι = 1 − SFM` of the line powers
/// `x` (linear flatness, powers floored at `10⁻¹⁰·mean`; natural logs in line order, f32),
/// `ι̅` the running mean in `ton` (updated here, starting from 1; a silent granule — `ι`
/// NaN — leaves it). Before any non-silent granule the gate keeps `pred_mdct` on.
pub(crate) fn gate_dense(g: flags::PmGate, x: &[Cplx], ton: &mut Option<f32>) -> (bool, f32, f32) {
    #[allow(clippy::cast_precision_loss)] // ≤ 513 lines
    let n = x.len() as f32;
    let mean = x.iter().map(|v| v.norm2()).sum::<f32>() / n;
    let idx = if mean > 0.0 {
        let floor = 1.0e-10 * mean;
        let lg = x.iter().map(|v| ln_f32(v.norm2().max(floor))).sum::<f32>() / n;
        // e^y = 10^(y / ln 10)
        1.0 - exp10_f32((lg - ln_f32(mean)) / core::f32::consts::LN_10).min(1.0)
    } else {
        f32::NAN
    };
    let (tau, smooth) = match g {
        flags::PmGate::Always => return (true, idx, idx),
        flags::PmGate::Index { tau, smooth } => (f32::from(tau) / 100.0, smooth),
    };
    if !idx.is_nan() {
        // The running mean starts from 1 (tonal): the model history is empty at the start.
        let m = ton.unwrap_or(1.0);
        *ton = Some(if smooth > 0 {
            m + (idx - m) / f32::from(1u16 << smooth)
        } else {
            idx
        });
    }
    let m = ton.unwrap_or(1.0);
    (m < tau, idx, m)
}

/// E-66 (design 20 §2.7): bit patterns of `exp10_f32(−(k/2)/10)` for `k = 0..=58` — the
/// long-partition SNR factor `10^(−snr/10)` on the ½-dB grid 0…29 dB. The SNR sits on the
/// grid in 76–86 % of the calls (`TMN`, `NMT` and the `minval` column: 3…24.5 dB in ½-dB
/// steps; `examples/e66-results/calls.tsv`). Checked against the core function for every `k`
/// (`tests::e66_snr_grid_matches_core`).
#[rustfmt::skip]
const SNR_HALF_DB: [u32; 59] = [
    0x3f80_0000, 0x3f64_2905, 0x3f4b_5918, 0x3f35_3bef, 0x3f21_866c, 0x3f0f_f59a,
    0x3f00_4dce, 0x3ee4_b3b6, 0x3ecb_d4b4, 0x3eb5_aa1a, 0x3ea1_e89b, 0x3e90_4d1c,
    0x3e80_9bcc, 0x3e65_3ebc, 0x3e4c_509b, 0x3e36_1887, 0x3e22_4b06, 0x3e10_a4d2,
    0x3e00_e9fa, 0x3de5_ca15, 0x3dcc_cccd, 0x3db6_8739, 0x3da2_adad, 0x3d90_fcc0,
    0x3d81_3855, 0x3d66_55c3, 0x3d4d_494c, 0x3d36_f62b, 0x3d23_1091, 0x3d11_54e0,
    0x3d01_86e2, 0x3ce6_e1c8, 0x3ccd_c613, 0x3cb7_6563, 0x3ca3_73ae, 0x3c91_ad39,
    0x3c81_d59f, 0x3c67_6e1e, 0x3c4e_4329, 0x3c37_d4dc, 0x3c23_d70a, 0x3c12_05c7,
    0x3c02_248c, 0x3be7_fac9, 0x3bce_c088, 0x3bb8_449c, 0x3ba4_3aa3, 0x3b92_5e8b,
    0x3b82_73a5, 0x3b68_87cd, 0x3b4f_3e37, 0x3b38_b4a0, 0x3b24_9e78, 0x3b12_b780,
    0x3b02_c2f1, 0x3ae9_1528, 0x3acf_bc32, 0x3ab9_24e8, 0x3aa5_0285,
];

/// `10^(−snr/10)` as `exp10_f32(−snr / 10.0)`, bit for bit: a table read when `snr` is a
/// grid point of [`SNR_HALF_DB`] (`2·snr` an integer `0..=58`; `−0` reads `k = 0`, the same
/// `1.0`), the core function otherwise (NaN and negative inputs included).
#[inline]
fn snr_factor(snr: f32) -> f32 {
    let h = snr * 2.0;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // saturating; checked
    let k = h as u32;
    #[allow(clippy::cast_precision_loss, clippy::float_cmp)] // k ≤ 58 when used; exact test
    match SNR_HALF_DB.get(k as usize) {
        Some(&b) if k as f32 == h => f32::from_bits(b),
        _ => exp10_f32(-snr / 10.0),
    }
}

/// Step f's tonality index of the base model (06 §3 f) from the spread `ct` and `ecb`.
fn base_tb(ct: f32, ecb: f32) -> f32 {
    if ecb == 0.0 {
        0.0
    } else {
        tb_of_cbb(ct / ecb)
    }
}

/// Partitions `lo..hi` of the S-56 cap band (16 §1.3.1): FFT-line centre `(2s + n − 1)·
/// f_s/2048` (lines `s .. s + n`, as 16 §2.1) in [`flags::PM_CAP_LO_HZ`],
/// [`flags::PM_CAP_HI_HZ`] (the partitions ascend in frequency).
pub fn pm_cap_range(t: &RateTables) -> (usize, usize) {
    let (mut lo, mut hi) = (usize::MAX, 0);
    let mut line = 0u64;
    for (b, p) in t.long.iter().enumerate() {
        let n = u64::from(p.lines);
        let c = (2 * line + n - 1) * u64::from(t.rate);
        if c >= 2048 * u64::from(flags::PM_CAP_LO_HZ) && c < 2048 * u64::from(flags::PM_CAP_HI_HZ) {
            lo = lo.min(b);
            hi = b + 1;
        }
        line += n;
    }
    (lo.min(hi), hi)
}

/// Steps c–d (unpredictability, `chaos_fft`) and e's `eb`, `cb` of the reference model.
fn unpred_cb(s: &Setup, st: &mut State, w: &mut Work) {
    let t = s.t;
    {
        // c–d. unpredictability.
        for k in 0..6 {
            w.cw[k] = unpred(w.xl[k], st.l1[k], st.l2[k]);
        }
        let mut cs = [0.0f32; 52];
        for (k, c) in cs.iter_mut().enumerate().skip(2) {
            *c = unpred(w.xs[1][k], w.xs[0][k], st.s2[k]);
        }
        for k in 6..206 {
            w.cw[k] = cs[(k + 2) / 4];
        }
        for c in &mut w.cw[206..] {
            *c = CW_REST;
        }
        st.l2 = st.l1;
        st.l1.copy_from_slice(&w.xl[..6]);
        st.s2.copy_from_slice(&w.xs[2][..52]);
        // e. partition energies, spreading.
        let mut line = 0;
        for (b, p) in t.long.iter().enumerate() {
            let (mut e, mut c) = (0.0f32, 0.0f32);
            for k in line..line + usize::from(p.lines) {
                let r2 = w.xl[k].norm2();
                e += r2;
                c += w.cw[k] * r2;
            }
            w.eb[b] = e;
            w.cb[b] = c;
            line += usize::from(p.lines);
        }
    }
}

/// Steps e (spreading of `w.eb`, `w.cb`) to l of the long block (06 §3), shared by both
/// models: tonality, SNR, threshold with the rise limit (`nbb1`, `nbb2` updated), PE and the
/// long sfb mapping. The short fields of the result are 0. Design 16 flags (E-10a): the
/// `ns_offset` factor after the `minval` max, the offset/capped ATH floor, and — with
/// `temporal_post` — a second ratio set from `eb1` (the previous granule's `eb`, then
/// replaced by this one's) after the PE.
pub(crate) fn long_tail(
    s: &Setup,
    nbb1: &mut [f32],
    nbb2: &mut [f32],
    eb1: &mut [f32],
    w: &mut Work,
) -> PsyOut {
    let t = s.t;
    let fl = &s.fl;
    s.sp_l.apply(&w.eb, &mut w.ecb);
    s.sp_l.apply(&w.cb, &mut w.ct);
    let cap = s.pm_cap;
    if cap.is_some() {
        s.sp_l.apply(&w.cb_n, &mut w.ct_n);
    }
    // f–i. tonality, SNR, threshold, rise limit.
    for (b, p) in t.long.iter().enumerate() {
        let mut tb = if w.ecb[b] == 0.0 {
            0.0
        } else if s.johnston {
            // 16 §1.2 `johnston`: the spreading-weighted mean of α (α ≤ 1).
            (w.ct[b] / w.ecb[b]).clamp(0.0, 1.0)
        } else {
            tb_of_cbb(w.ct[b] / w.ecb[b])
        };
        let mut snr = p.minval.max(tb * TMN + (1.0 - tb) * NMT);
        // S-56 (16 §1.3.1): bound the loosening against the base tonality in the mid band.
        if let Some((c, _, _)) = cap.filter(|&(_, lo, hi)| (lo..hi).contains(&b)) {
            let tb_n = base_tb(w.ct_n[b], w.ecb[b]);
            match c {
                flags::PmCap::TbFloor(d) => {
                    tb = tb.max(tb_n - f32::from(d) / 10.0);
                    snr = p.minval.max(tb * TMN + (1.0 - tb) * NMT);
                }
                flags::PmCap::NoiseCap(k) => {
                    let snr_n = p.minval.max(tb_n * TMN + (1.0 - tb_n) * NMT);
                    snr = snr.max(snr_n - f32::from(k));
                }
            }
        }
        let bc = snr_factor(snr);
        // 16 §5: the group factor after the minval max (1 without `ns_offset`).
        let nbb = w.ecb[b] * s.sp_l.rnorm[b] * bc * fl.ns_l[b];
        let lim = nbb.min(RPELEV * nbb1[b]).min(RPELEV2 * nbb2[b]);
        w.tb[b] = tb;
        w.snr[b] = snr;
        w.nbb[b] = nbb;
        // 16 §4: the floor is the offset/capped `qthr` (the table value by default).
        w.thr[b] = fl.qthr_l[b].max(lim);
        if let Some((iso, _)) = s.iso_floor.as_ref() {
            w.thr_iso[b] = iso[b].max(lim);
        }
        nbb2[b] = nbb1[b];
        nbb1[b] = nbb;
    }
    // k. perceptual entropy (block switching only).
    let mut pe = 0.0f32;
    for (b, p) in t.long.iter().enumerate() {
        pe -= f32::from(p.lines) * ln_f32(w.thr[b] / (w.eb[b] + 1.0));
    }
    let mut out = PsyOut {
        pe,
        attack: pe > SWITCH_PE,
        ..PsyOut::zero()
    };
    // l. partitions → sfb (long).
    map_sfb(
        t.long_sfb,
        &w.eb,
        &w.thr,
        &mut out.en_l,
        &mut out.thm_l,
        &mut out.ratio_l[..LONG_SFB],
    );
    // 16 §6.1 `sfb21_thr` (`ratio20` by default, 09 §5.1).
    out.ratio_l[21] = flags::sfb21_ratio(fl.s21_long, &w.eb, &w.thr, out.ratio_l[20]);
    out.ratio_l_iso = iso_long(s, w);
    // 14 §3.6 (E-08d): the hole judgement's `qthr/en` (ATH before the 16 §4 offset).
    if let Some(q) = s.ath_sfb.filter(|_| crate::EXPERIMENTS) {
        out.ath_ratio_l = Some(core::array::from_fn(|b| {
            if b < LONG_SFB && out.en_l[b] > 0.0 {
                q[b] / out.en_l[b]
            } else {
                f32::INFINITY
            }
        }));
    }
    // 16 §2.2: after the PE (k) — post-masking from the previous granule, raise only,
    // where the energy fell by more than 3 dB (D-0103 (b), D-0106 δ).
    if crate::EXPERIMENTS && !fl.post.is_empty() {
        for (b, p) in t.long.iter().enumerate() {
            w.thr_post[b] = flags::post_threshold(w.eb[b], eb1[b], p.qthr, w.thr[b], fl.post[b]);
        }
        eb1.copy_from_slice(&w.eb);
        let (mut en, mut thm, mut r) = ([0.0; LONG_SFB], [0.0; LONG_SFB], [0.0f32; 22]);
        map_sfb(
            t.long_sfb,
            &w.eb,
            &w.thr_post,
            &mut en,
            &mut thm,
            &mut r[..LONG_SFB],
        );
        r[21] = flags::sfb21_ratio(fl.s21_long, &w.eb, &w.thr_post, r[20]);
        out.ratio_post = Some(r);
    }
    out
}

/// 16 §4.2.1 (S-59): step l on the ISO-floor thresholds `w.thr_iso` (`None` without
/// [`Setup::iso_floor`]).
fn iso_long(s: &Setup, w: &Work) -> Option<[f32; 22]> {
    s.iso_floor.as_ref()?;
    let (mut en, mut thm, mut r) = ([0.0; LONG_SFB], [0.0; LONG_SFB], [0.0f32; 22]);
    map_sfb(
        s.t.long_sfb,
        &w.eb,
        &w.thr_iso,
        &mut en,
        &mut thm,
        &mut r[..LONG_SFB],
    );
    r[21] = flags::sfb21_ratio(s.fl.s21_long, &w.eb, &w.thr_iso, r[20]);
    Some(r)
}

/// Steps j and l of short window `k` from `w.eb_s[k]` (06 §3), shared by both models.
pub(crate) fn short_tail(s: &Setup, w: &mut Work, k: usize, out: &mut PsyOut) {
    let t = s.t;
    s.sp_s.apply(&w.eb_s[k], &mut w.ecb_s[k]);
    // 16 §4·§5: the offset/capped floor and the group factor (base values by default).
    for b in 0..t.short.len() {
        let nbb = w.ecb_s[k][b] * s.sp_s.rnorm[b] * s.snr_s[b] * s.fl.ns_s[b];
        w.thr_s[k][b] = s.fl.qthr_s[b].max(nbb);
    }
    map_sfb(
        t.short_sfb,
        &w.eb_s[k],
        &w.thr_s[k],
        &mut out.en_s[k],
        &mut out.thm_s[k],
        &mut out.ratio_s[k][..SHORT_SFB],
    );
    out.ratio_s[k][12] =
        flags::sfb21_ratio(s.fl.s21_short, &w.eb_s[k], &w.thr_s[k], out.ratio_s[k][11]);
    // 16 §4.2.1 (S-59): the same on the ISO floor.
    if let Some((_, iso)) = s.iso_floor.as_ref() {
        for (b, (thr, q)) in w.thr_iso_s.iter_mut().zip(iso).enumerate() {
            let nbb = w.ecb_s[k][b] * s.sp_s.rnorm[b] * s.snr_s[b] * s.fl.ns_s[b];
            *thr = q.max(nbb);
        }
        let (mut en, mut thm) = ([0.0; SHORT_SFB], [0.0; SHORT_SFB]);
        let r = out.ratio_s_iso.get_or_insert([[0.0; 13]; 3]);
        map_sfb(
            t.short_sfb,
            &w.eb_s[k],
            &w.thr_iso_s,
            &mut en,
            &mut thm,
            &mut r[k][..SHORT_SFB],
        );
        r[k][12] = flags::sfb21_ratio(s.fl.s21_short, &w.eb_s[k], &w.thr_iso_s, r[k][11]);
    }
}

/// Block type of the reference state machine (06 §3 m).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    /// Long (`block_type` 0).
    Norm,
    /// Long → short transition (1).
    Start,
    /// Short (2).
    Short,
    /// Short → long transition (3).
    Stop,
}

/// Figure C.7 state machine with one granule of delay and START insertion (06 §3 m, E10).
/// The encoder does not switch blocks before E-04; this only exposes the model's decision.
#[derive(Debug, Clone, Default)]
pub struct BlockSwitch {
    prev: Option<Block>,
}

impl BlockSwitch {
    /// Feed `attack(g)`; returns the final type of granule `g − 1` (`None` for `g = 0`).
    pub fn push(&mut self, attack: bool) -> Option<Block> {
        let mut prev = self.prev;
        let cur = if attack {
            prev = match prev {
                Some(Block::Norm) => Some(Block::Start),
                Some(Block::Stop) => Some(Block::Short),
                p => p,
            };
            Block::Short
        } else if matches!(prev, Some(Block::Short | Block::Start)) {
            Block::Stop
        } else {
            Block::Norm
        };
        self.prev = Some(cur);
        prev
    }
}
