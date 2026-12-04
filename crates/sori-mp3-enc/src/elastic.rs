//! S-76 (design 17 §10.20, C67·C68): item size elasticity of VBR V2–V4 from signal statistics,
//! and the high-band keep of sparse items — engineering sample behind `experiments`.
//!
//! C67: two statistics of the item's PCM (R-55 §1: the band-level spread and the active-frame
//! share) give a global offset `ΔL` of the step's noise target — sparse or mostly quiet items
//! code finer, even dense ones coarser — so the item-to-item kbps spread at one V moves towards
//! LAME's (D-0419 ③ (c)). Only the item's `L` moves (`Overrides::vbr_l`); no per-frame bit
//! budget, no PE (D-0151).
//!
//! C68: on a sparse item (spread `z` at or above a gate) the long-block masks of the bands
//! from `hf_hz` up are lowered by `2^{−h/1024}` so they stay coded (R-55 §2: the loss left at
//! matched size is 8–24 kHz).
//!
//! Task E-83 (D-0437): the module is in both builds — VBR V4's default takes C68 at
//! [`V4_EL`] ([`FeatAcc`] gives the statistics); C67 (`ΔL`) stays an experiment.

use sori_mp3_core::fmath::{cos_grid, exp10_f32, ln_f32, sqrt_f32};

/// `2^x`.
fn pow2(x: f32) -> f32 {
    exp10_f32(x * core::f32::consts::LOG10_2)
}

/// `⌈x⌉` of a non-negative `x`.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn ceil_pos(x: f32) -> usize {
    let t = x as usize;
    if (t as f32) < x {
        t + 1
    } else {
        t
    }
}

/// Round half away from zero.
#[allow(clippy::cast_possible_truncation)]
fn round_i(x: f32) -> i32 {
    if x >= 0.0 {
        (x + 0.5) as i32
    } else {
        -((-x + 0.5) as i32)
    }
}

/// Frame length of the statistics (power of two for the FFT).
pub const N: usize = 1024;
/// Hop of the statistics frames.
pub const HOP: usize = 512;
/// Active-frame threshold: frame RMS above −50 dBFS (amplitude `10^{−2.5}`).
pub const ACTIVE_RMS: f32 = 0.003_162_277_7;

/// The item statistics of C67.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ItemFeat {
    /// Median over active frames of the interquartile range (dB) of the fifteen 1/3-octave
    /// band levels 100 Hz–16 kHz (`0` when no frame is active).
    pub spread_db: f32,
    /// Share of frames whose RMS is above −50 dBFS.
    pub active: f32,
    /// Frames analysed.
    pub frames: u32,
}

/// The statistics' fixed tables — the Hann window and the FFT twiddles, the same values
/// `cos_grid` gives (task E-83: looked up instead of recomputed per frame; bit-identical,
/// test `e83_fft_tables`).
#[derive(Debug, Clone)]
struct Grid {
    /// `0.5 − 0.5·cos_grid(2i)`.
    hann: [f32; N],
    /// Per stage of half-length `h` (at offset `h − 1`): `cos_grid(m)` and
    /// `−cos_grid(512 − m)` of the butterfly `k < h`, `m = (1024/h)·k`.
    wr: [f32; N],
    wi: [f32; N],
}

impl Grid {
    #[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)] // indices < 1024
    fn new() -> alloc::boxed::Box<Self> {
        let mut g = alloc::boxed::Box::new(Self {
            hann: [0.0; N],
            wr: [0.0; N],
            wi: [0.0; N],
        });
        for i in 0..N {
            g.hann[i] = 0.5 - 0.5 * cos_grid(2 * i as i32);
        }
        let mut half = 1;
        while half < N {
            let step = 2048 / (2 * half) as i32;
            for k in 0..half {
                let m = step * k as i32;
                g.wr[half - 1 + k] = cos_grid(m);
                g.wi[half - 1 + k] = -cos_grid(512 - m);
            }
            half <<= 1;
        }
        g
    }
}

/// [`fft`] with the twiddles of `g` — the same operations on the same values, in slices
/// (no index checks).
fn fft_grid(re: &mut [f32; N], im: &mut [f32; N], g: &Grid) {
    let mut j = 0usize;
    for i in 1..N {
        let mut bit = N >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut half = 1;
    while half < N {
        let len = 2 * half;
        let (twr, twi) = (&g.wr[half - 1..len - 1], &g.wi[half - 1..len - 1]);
        for (cr, ci) in re.chunks_exact_mut(len).zip(im.chunks_exact_mut(len)) {
            let (ar, br) = cr.split_at_mut(half);
            let (ai, bi) = ci.split_at_mut(half);
            for (((((ar, ai), br), bi), &wr), &wi) in ar
                .iter_mut()
                .zip(ai.iter_mut())
                .zip(br.iter_mut())
                .zip(bi.iter_mut())
                .zip(twr)
                .zip(twi)
            {
                let (xr, xi) = (*br * wr - *bi * wi, *br * wi + *bi * wr);
                *br = *ar - xr;
                *bi = *ai - xi;
                *ar += xr;
                *ai += xi;
            }
        }
        half <<= 1;
    }
}

/// Test access to [`fft_grid`] with fresh tables.
#[cfg(test)]
pub(crate) fn fft_ref_grid(re: &mut [f32; N], im: &mut [f32; N]) {
    fft_grid(re, im, &Grid::new());
}

/// In-place radix-2 complex FFT of length [`N`] (twiddles from the exact cosine grid) — the
/// S-76 form, the reference of [`fft_grid`] (D-0006).
#[cfg(test)]
#[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)] // indices < 1024
pub(crate) fn fft(re: &mut [f32; N], im: &mut [f32; N]) {
    let mut j = 0usize;
    for i in 1..N {
        let mut bit = N >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= N {
        let step = 2048 / len as i32; // e^{−2πik/len} = cos_grid(2k·1024/len) …
        for start in (0..N).step_by(len) {
            for k in 0..len / 2 {
                let m = step * k as i32;
                let (wr, wi) = (cos_grid(m), -cos_grid(512 - m));
                let (a, b) = (start + k, start + k + len / 2);
                let (xr, xi) = (re[b] * wr - im[b] * wi, re[b] * wi + im[b] * wr);
                re[b] = re[a] - xr;
                im[b] = im[a] - xi;
                re[a] += xr;
                im[a] += xi;
            }
        }
        len <<= 1;
    }
}

/// Linear-interpolation percentile `p` of sorted `v` (numpy's default).
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn pct(v: &[f32], p: f32) -> f32 {
    let k = (v.len() - 1) as f32 * p;
    let i = k as usize;
    if i + 1 >= v.len() {
        v[v.len() - 1]
    } else {
        v[i] + (v[i + 1] - v[i]) * (k - i as f32)
    }
}

/// The 1/3-octave band edges of the statistics in FFT bins at `fs`: centres
/// `1000·2^{k/3}`, `k = −10…4`, edges centre·`2^{±1/6}`; bins `f` with `lo ≤ f < hi`.
#[allow(clippy::cast_precision_loss)]
fn band_edges(fs: u32) -> [(usize, usize); 15] {
    let bin_hz = fs as f32 / N as f32;
    let mut edges = [(0usize, 0usize); 15];
    for (k, e) in edges.iter_mut().enumerate() {
        let c = 1000.0 * pow2((k as f32 - 10.0) / 3.0);
        let lo = c * pow2(-1.0 / 6.0) / bin_hz;
        let hi = c * pow2(1.0 / 6.0) / bin_hz;
        // Bins f with lo ≤ f < hi (bin index = frequency / bin_hz).
        let first = ceil_pos(lo);
        let end = ceil_pos(hi).min(N / 2 + 1);
        *e = (first, end.max(first));
    }
    edges
}

/// One statistics frame of [`N`] channel-mean samples: the interquartile range (dB) of its
/// band levels, or `None` when its RMS is at or below [`ACTIVE_RMS`] (not active).
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap
)]
fn frame_spread(mono: &[f32], edges: &[(usize, usize); 15], g: &Grid) -> Option<f32> {
    let (mut re, mut im) = ([0f32; N], [0f32; N]);
    let mut ss = 0f64;
    for (i, &s) in mono.iter().take(N).enumerate() {
        ss += f64::from(s) * f64::from(s);
        // Hann: 0.5 − 0.5·cos(2πi/N) = 0.5 − 0.5·cos_grid(2i).
        re[i] = s * g.hann[i];
        im[i] = 0.0;
    }
    let rms = sqrt_f32((ss / N as f64) as f32);
    if rms <= ACTIVE_RMS {
        return None;
    }
    fft_grid(&mut re, &mut im, g);
    let mut lv = [0f32; 15];
    for (k, &(a, b)) in edges.iter().enumerate() {
        let mut p = 0f64;
        for i in a..b {
            p += f64::from(re[i] * re[i] + im[i] * im[i]);
        }
        // 10·log10(p + 1e-20)
        lv[k] = 4.342_944_8 * ln_f32((p + 1e-20) as f32);
    }
    // Task E-83: the encoder's small sort (E-57 — `core`'s sorts cost ≈ 10 KB of wasm); with
    // the total order the sorted slice is unique, so the S-76 values are unchanged.
    crate::sort::insertion_by(&mut lv, |a, b| a.total_cmp(b).is_lt());
    Some(pct(&lv, 0.75) - pct(&lv, 0.25))
}

/// [`pct`]`(sorted v, 0.5)` without sorting all of `v` (task E-83): the two order statistics
/// it reads, taken from a heap in the total order (the encoder's small heap, E-57) — the same
/// value (test `e83_median_sel`). `v` is left in heap order.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names // the names of `pct`
)]
pub(crate) fn median_sel(v: &mut [f32]) -> f32 {
    let lt = |a: &f32, b: &f32| a.total_cmp(b).is_lt();
    let k = (v.len() - 1) as f32 * 0.5;
    let i = k as usize;
    crate::sort::heapify_first(v, lt);
    let mut n = v.len();
    let mut x = 0.0;
    for _ in 0..=i {
        x = crate::sort::pop_first(v, &mut n, lt);
    }
    if i + 1 >= v.len() {
        return x;
    }
    let y = crate::sort::pop_first(v, &mut n, lt);
    x + (y - x) * (k - i as f32)
}

/// The statistics from the active frames' spreads and the frame counts.
#[allow(clippy::cast_precision_loss)]
fn feat_of(mut spreads: alloc::vec::Vec<f32>, active: u32, frames: u32) -> ItemFeat {
    let spread_db = if spreads.is_empty() {
        0.0
    } else {
        median_sel(&mut spreads)
    };
    ItemFeat {
        spread_db,
        active: active as f32 / frames.max(1) as f32,
        frames,
    }
}

/// The C67 statistics of interleaved `pcm` (`channels` 1 or 2, rate `fs`): the channel mean,
/// frames of `N` (1024) by `HOP` (512) with a Hann window, at most `max_samples` per channel from the
/// start (`None` = all — the streaming look-ahead takes the head). Deterministic `f32`.
///
/// Task E-83: the slow reference (D-0006) of [`FeatAcc`], which the encoder uses — the whole
/// input in memory, every frame from the slice.
#[cfg_attr(not(feature = "experiments"), allow(dead_code))]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
pub fn item_features(
    pcm: &[f32],
    channels: usize,
    fs: u32,
    max_samples: Option<usize>,
) -> ItemFeat {
    let ch = channels.max(1);
    let n = (pcm.len() / ch).min(max_samples.unwrap_or(usize::MAX));
    if n < N {
        return ItemFeat::default();
    }
    let edges = band_edges(fs);
    let frames = (n - N) / HOP;
    let mut spreads = alloc::vec::Vec::with_capacity(frames);
    let mut active = 0u32;
    let mut mono = [0f32; N];
    let grid = Grid::new();
    for f in 0..frames {
        for (i, m) in mono.iter_mut().enumerate() {
            let t = f * HOP + i;
            let mut s = 0f32;
            for c in 0..ch {
                s += pcm[t * ch + c];
            }
            *m = s / ch as f32;
        }
        if let Some(sp) = frame_spread(&mono, &edges, &grid) {
            active += 1;
            spreads.push(sp);
        }
    }
    feat_of(spreads, active, frames as u32)
}

/// Task E-83 (design 17 §10.20–§10.21): the C67 statistics of [`item_features`] gathered from
/// interleaved PCM pushed in pieces of any length — the same values as [`item_features`] of
/// the concatenation (test `e83_feat_acc_matches_reference`), holding one frame and a hop of
/// channel-mean samples plus one `f32` per active frame (not the input). Non-finite values
/// count as 0 (as the encoder codes them). Up to `max_samples` per channel (`None` = all).
#[derive(Debug, Clone)]
pub struct FeatAcc {
    ch: usize,
    edges: [(usize, usize); 15],
    grid: alloc::boxed::Box<Grid>,
    max_samples: usize,
    /// Samples per channel taken so far.
    seen: usize,
    /// The running sum of the current partial interleaved sample and its channels.
    part: (f32, usize),
    /// Channel-mean samples from the next frame's start on (at most [`N`] + [`HOP`]).
    mono: alloc::vec::Vec<f32>,
    spreads: alloc::vec::Vec<f32>,
    active: u32,
    frames: u32,
}

impl FeatAcc {
    /// An empty accumulator for `channels` at `fs` Hz.
    pub fn new(channels: usize, fs: u32, max_samples: Option<usize>) -> Self {
        Self {
            ch: channels.max(1),
            edges: band_edges(fs),
            grid: Grid::new(),
            max_samples: max_samples.unwrap_or(usize::MAX),
            seen: 0,
            part: (0.0, 0),
            mono: alloc::vec::Vec::with_capacity(N + HOP),
            spreads: alloc::vec::Vec::new(),
            active: 0,
            frames: 0,
        }
    }

    /// Whether `max_samples` per channel have been taken (later values are ignored).
    pub fn full(&self) -> bool {
        self.seen >= self.max_samples
    }

    /// Interleaved values still taken before [`Self::full`] (saturating).
    pub fn wants(&self) -> usize {
        self.max_samples
            .saturating_sub(self.seen)
            .saturating_mul(self.ch)
            .saturating_sub(self.part.1)
    }

    /// Samples per channel taken so far.
    #[cfg_attr(not(feature = "experiments"), allow(dead_code))]
    pub fn seen(&self) -> usize {
        self.seen
    }

    /// Take the next interleaved values.
    #[allow(clippy::cast_precision_loss)]
    pub fn push(&mut self, pcm: &[f32]) {
        let mut pcm = pcm;
        // A partial interleaved sample first, value by value.
        while self.part.1 != 0 && !pcm.is_empty() && !self.full() {
            self.take_value(pcm[0]);
            pcm = &pcm[1..];
        }
        // Whole samples: the channel sum in channel order from 0, as one value at a time.
        let whole = (pcm.len() / self.ch).min(self.max_samples.saturating_sub(self.seen));
        let (body, rest) = pcm.split_at(whole * self.ch);
        #[allow(clippy::cast_precision_loss)]
        let chs = self.ch as f32;
        for smp in body.chunks_exact(self.ch) {
            let mut s = 0f32;
            for &x in smp {
                s += if x.is_finite() { x } else { 0.0 };
            }
            self.take_mono(s / chs);
        }
        for &x in rest {
            if self.full() {
                return;
            }
            self.take_value(x);
        }
    }

    /// One interleaved value (the slow path of [`Self::push`]).
    #[allow(clippy::cast_precision_loss)]
    fn take_value(&mut self, x: f32) {
        self.part.0 += if x.is_finite() { x } else { 0.0 };
        self.part.1 += 1;
        if self.part.1 == self.ch {
            let m = self.part.0 / self.ch as f32;
            self.part = (0.0, 0);
            self.take_mono(m);
        }
    }

    /// One channel-mean sample; a frame is analysed once (f + 1)·HOP + N samples are in
    /// (`item_features`' count).
    fn take_mono(&mut self, m: f32) {
        self.mono.push(m);
        self.seen += 1;
        if self.mono.len() == N + HOP {
            if let Some(sp) = frame_spread(&self.mono, &self.edges, &self.grid) {
                self.active += 1;
                self.spreads.push(sp);
            }
            self.frames += 1;
            self.mono.copy_within(HOP.., 0);
            self.mono.truncate(N);
        }
    }

    /// The statistics of everything taken.
    pub fn finish(self) -> ItemFeat {
        if self.seen < N {
            return ItemFeat::default();
        }
        feat_of(self.spreads, self.active, self.frames)
    }
}

/// The corpus mean and spread of the statistics that standardise them (fixed constants —
/// T-174 lists, 44 items, `es/S-76/feat.tsv`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_field_names)] // thousandths, as named since S-76
pub struct Norm {
    /// Mean of `spread_db` in thousandths of a dB.
    pub mu_spread_m: i32,
    /// Standard deviation of `spread_db` (thousandths).
    pub sd_spread_m: i32,
    /// Mean of `active` (thousandths).
    pub mu_active_m: i32,
    /// Standard deviation of `active` (thousandths).
    pub sd_active_m: i32,
}

/// The standardisation of S-76's ES (`es/S-76/feat.tsv`: T-174 lists, 44 items, population SD).
pub const NORM_S76: Norm = Norm {
    mu_spread_m: 16_277,
    sd_spread_m: 8_667,
    mu_active_m: 897,
    sd_active_m: 190,
};

/// One C67·C68 setting of a step: `ΔL = −a·z_spread + b·z_active + d` (clamped to ±`DL_MAX`, 4096),
/// and the C68 tilt `h` (`0` = off) from `hf_hz` up on items with `z_spread ≥ gate_m/1000`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Elastic {
    /// `L` per unit `z` of the spread (sparser → finer).
    pub a: i32,
    /// `L` per unit `z` of the active share (busier → coarser).
    pub b: i32,
    /// Base shift of the step (the re-calibration of the mean size).
    pub d: i32,
    /// C68 tilt in `L` units (noise power 1/1024 octave); 0 off.
    pub h: u16,
    /// C68 lower band edge (Hz).
    pub hf_hz: u16,
    /// C68 gate on `z_spread` in thousandths (`i32::MIN` = every item).
    pub gate_m: i32,
    /// The standardisation.
    pub norm: Norm,
    /// Look-ahead limit in seconds (`0` = the whole input).
    pub look_s: u16,
}

/// Task E-83 (D-0437, T-177 Ⓖ — design 17 §10.21): VBR V4's default C68 — no C67 shift
/// (`a = b = d = 0`), `h` 1024 from 8 kHz on items with `z_spread ≥ −0.3`
/// (`--vbr-el 0:0:0:1024:8000:-0.3`). `look_s` 0: the whole input where the encoder has it.
pub const V4_EL: Elastic = Elastic {
    a: 0,
    b: 0,
    d: 0,
    h: 1024,
    hf_hz: 8000,
    gate_m: -300,
    norm: NORM_S76,
    look_s: 0,
};

/// Task E-83 (design 17 §10.20 '스트리밍', the candidate value): the look-ahead of the
/// streaming [`crate::Encoder`] — the first 10 s of the input decide C68 (an item of 10 s
/// or less is decided on all of it, as [`crate::encode`] does).
pub const V4_LOOK_S: u32 = 10;

/// Bound of `|ΔL|`.
pub const DL_MAX: i32 = 4096;

/// What [`Elastic::plan`] decided for an item.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Plan {
    /// The statistics.
    pub feat: ItemFeat,
    /// `z` of the spread and of the active share.
    pub z: (f32, f32),
    /// The item's `ΔL` (C67 + base shift).
    pub dl: i32,
    /// The C68 tilt applied (0 = none).
    pub h: u16,
}

impl Elastic {
    /// The item's plan from its statistics.
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    pub fn plan_of(&self, feat: ItemFeat) -> Plan {
        let z = |x: f32, mu: i32, sd: i32| (x * 1000.0 - mu as f32) / sd.max(1) as f32;
        let zs = z(feat.spread_db, self.norm.mu_spread_m, self.norm.sd_spread_m);
        let za = z(feat.active, self.norm.mu_active_m, self.norm.sd_active_m);
        let raw = -(self.a as f32) * zs + self.b as f32 * za;
        let dl = (round_i(raw) + self.d).clamp(-DL_MAX, DL_MAX);
        let h = if self.h > 0 && (self.gate_m == i32::MIN || zs * 1000.0 >= self.gate_m as f32) {
            self.h
        } else {
            0
        };
        Plan {
            feat,
            z: (zs, za),
            dl,
            h,
        }
    }

    /// The plan of interleaved `pcm`.
    #[cfg_attr(not(feature = "experiments"), allow(dead_code))]
    pub fn plan(&self, pcm: &[f32], channels: usize, fs: u32) -> Plan {
        let look = (self.look_s > 0).then(|| usize::from(self.look_s) * fs as usize);
        self.plan_of(item_features(pcm, channels, fs, look))
    }
}
