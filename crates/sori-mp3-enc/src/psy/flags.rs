//! Model flags of design 16: on the "floor and time" side (task E-10a) post-masking
//! (`temporal_post`, §2), ATH offset and high-frequency cap (`ath_offset_db`, `ath_shape`,
//! §4) and per-group SNR offsets (`ns_offset`, §5); the tonality estimate (`tonality`, §1)
//! and the sfb 21 threshold (`sfb21_thr`, §6.1) of task E-10b. All off by default (16 §0.2
//! base model): with [`PsyFlags::BASE`] the model output is bit-identical to the model
//! without flags.
//!
//! Order inside a granule (16 §0.1): `ns_offset` multiplies `nbb` after the `minval` max of
//! step g; the ATH floor of step i (long and short) is the offset/capped `qthr`; the PE of
//! step k uses the threshold right after the rise limit; `temporal_post` raises the long
//! threshold after that (a second ratio set — the encoder picks it when the previous coded
//! granule is not SHORT, 16 §2.2).
//!
//! The tables are `docs/design/tables/psy-flags-tables.txt` (rows `J`, `A`, `N`, `S`) as f32
//! literals — a unit test compares them. MPEG-1 rates only (D-0077: no LSF rows) — except
//! `ns_profile` (§5.1, task E-10d, module [`super::profile`]), which maps every model table
//! and is summed with `ns_offset` in dB before the one multiplication.

#![allow(clippy::excessive_precision, clippy::unreadable_literal)]

use alloc::vec;
use alloc::vec::Vec;

use sori_mp3_core::fmath::{exp10_f32, exp10_f64, ln_f32};

use super::profile;
use super::tables::RateTables;

/// Post-masking (16 §2, Jesteadt et al. via R-06 §4.3 A7 eq. 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TemporalPost {
    /// No post-masking (the base model).
    #[default]
    Off,
    /// `M = a (b′) (L_m − c)` dB from the previous granule's partition energy.
    Jesteadt,
}

/// Shape of the absolute threshold (16 §4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AthShape {
    /// The table `qthr` (the base model).
    #[default]
    Table,
    /// Partitions centred above 2 kHz get at most `n_p · q_min · 10^(H/10)` (`H` dB above the
    /// table's least per-line `qthr`).
    HfCap(u8),
}

/// How `sfm_mdct` turns the partition flatness into the tonality (16 §1.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TonalityMap {
    /// `c̄ = min(1, (GM/AM)/γ)` → `cb = c̄·eb` → step f of design 06 (the fast model's
    /// definition, D-0070 ⑤).
    #[default]
    Flatness,
    /// A1: `α = min(SFM′_dB/(−60), 1)` with `SFM′_dB = min(0, 10 log10(GM/AM) − 10 log10 γ)`;
    /// step f is skipped and `tb` is the spread `α`-weighted energy over `ecb`.
    Johnston,
}

/// S-56 (design 16 §1.3.1, experiment): a bound on how far `pred_mdct` loosens the mid band
/// (partitions centred in [`PM_CAP_LO_HZ`], [`PM_CAP_HI_HZ`]) against the base tonality
/// (FFT unpredictability, computed alongside). Only with `tonality = pred_mdct` on the
/// reference model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PmCap {
    /// (a) `tb = max(tb_P, tb_N − δ)`, `δ` in tenths (1 or 2).
    TbFloor(u8),
    /// (b) `snr = max(snr_P, snr_N − κ)` — the allowed noise of `pred_mdct` at most `κ` dB
    /// above the base model's, `κ` in dB (1 or 3).
    NoiseCap(u8),
}

impl PmCap {
    /// Whether the value is one of the S-56 ES arms (δ ∈ {0.1, 0.2}, κ ∈ {1, 3}).
    pub fn is_valid(self) -> bool {
        matches!(self, Self::TbFloor(1 | 2) | Self::NoiseCap(1 | 3))
    }
}

/// S-58 (16 §1.3.2): switch `pred_mdct` off where the signal is a dense mix — the granule's
/// mid-band tonality index `ι = 1 − SFM` (0.6–3 kHz lines of the long FFT, linear flatness)
/// or its running mean under `τ/100` takes the base model's FFT unpredictability for that
/// granule and channel. Only with `tonality = pred_mdct` on the reference model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PmGate {
    /// `ι̅ < τ/100` → base model; `smooth` = 0: `ι̅ = ι` of the granule, `k` ∈ {4, 5, 6}:
    /// the running mean `ι̅ ← ι̅ + (ι − ι̅)·2^{−k}` (past granules only).
    Index {
        /// `τ` in hundredths (80..=97).
        tau: u8,
        /// Running-mean weight exponent (0 = none).
        smooth: u8,
    },
    /// Reference arm: every granule takes the base model (`pred_mdct`'s model lag stays).
    Always,
}

impl PmGate {
    /// Whether the value is one of the S-58 ES values.
    pub fn is_valid(self) -> bool {
        match self {
            Self::Index { tau, smooth } => {
                (80..=97).contains(&tau) && matches!(smooth, 0 | 4 | 5 | 6)
            }
            Self::Always => true,
        }
    }
}

/// Lower edge (Hz, inclusive) of the [`PmGate`] index band (FFT line centre `k·f_s/1024`).
pub const PM_GATE_LO_HZ: u32 = 600;
/// Upper edge (Hz, inclusive) of the [`PmGate`] index band.
pub const PM_GATE_HI_HZ: u32 = 3000;

/// Lower edge (Hz, inclusive) of the [`PmCap`] band: partition centre `(2s + n − 1)·
/// f_s/2048` (FFT lines `s .. s + n`, 1024-point FFT — the line centre of 16 §2.1).
pub const PM_CAP_LO_HZ: u32 = 600;
/// Upper edge (Hz, exclusive) of the [`PmCap`] band.
pub const PM_CAP_HI_HZ: u32 = 3500;

/// How the model estimates the tonality of a partition (16 §1): the noisiness index that
/// replaces the unpredictability in `cb` of design 06 step e.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tonality {
    /// FFT unpredictability (06 c–d) — the reference model only (the fast model has no FFT).
    ChaosFft,
    /// Partition spectral flatness of the analysis MDCT energy (16 §1.2).
    SfmMdct(TonalityMap),
    /// Per-line log-energy predictability of the analysis MDCT + MDST estimate (16 §1.3).
    PredMdct,
}

impl Tonality {
    /// Whether the model runs this estimate in this build: every value with the
    /// `experiments` feature (D-0138 ①); without it only [`Tonality::PredMdct`] (task E-33:
    /// part of the CBR 128 default, D-0277).
    pub const fn live(self) -> bool {
        crate::EXPERIMENTS || matches!(self, Self::PredMdct)
    }
}

/// How the threshold of long sfb 21 (short sfb 12) is formed (16 §6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sfb21Thr {
    /// `ratio_21 = ratio_20` (the base model, 09 §5.1).
    #[default]
    Ratio20,
    /// From the partitions above sfb 20 (rows `S`); `ratio20` where there are none (32 kHz)
    /// or their energy is 0.
    Extrapolate,
}

/// Cost weight of long sfb 21 / short sfb 12 in the rate control (16 §6.2) — an encoder
/// setting the model carries through unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sfb21Weight {
    /// Weight 1 — the base model (16 §0.2) and the encoder before E-10b.
    #[default]
    One,
    /// The design 14 table value (D-0069): 0.5 when the cut lies inside sfb 21 (`b_max`
    /// = 21), else 1 (sfb 21 is all zero then).
    Table,
    /// `w21` in hundredths, 0..=100.
    Percent(u8),
    /// sfb 21 only at the `global_gain` step with `D = 0` (no band-zero point).
    Ignore,
}

/// The design 16 flags of tasks E-10a and E-10b.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PsyFlags {
    /// §2.
    pub temporal_post: TemporalPost,
    /// §4.1: integer dB, −12..=+6 (negative lowers the ATH = conservative).
    pub ath_offset_db: i8,
    /// §4.2.
    pub ath_shape: AthShape,
    /// §5: dB per group (long sfb 0–6 / 7–13 / 14–21 by frequency), −6..=+6; positive
    /// lowers the threshold (conservative).
    pub ns_offset: [i8; 3],
    /// §5.1 (E-10d): dB per long sfb 0..=21, −8..=+8, the resolved `ns_profile` row (all 0 =
    /// off); added to `ns_offset` per partition, clamped to ±8 and applied once. The only
    /// flag allowed at the LSF rates.
    pub ns_profile: [i8; 22],
    /// §1: `None` = the model's own estimate (16 §0.2: `chaos_fft` for the reference model,
    /// `sfm_mdct`·`flatness` for the fast one).
    pub tonality: Option<Tonality>,
    /// §6.1.
    pub sfb21_thr: Sfb21Thr,
}

impl PsyFlags {
    /// The base model (16 §0.2): everything off.
    pub const BASE: Self = Self {
        temporal_post: TemporalPost::Off,
        ath_offset_db: 0,
        ath_shape: AthShape::Table,
        ns_offset: [0; 3],
        ns_profile: [0; 22],
        tonality: None,
        sfb21_thr: Sfb21Thr::Ratio20,
    };

    /// Whether every flag is at its base value.
    pub fn is_base(&self) -> bool {
        *self == Self::BASE
    }

    /// Whether every flag other than `ns_profile` is at its base value — the flags the LSF
    /// rates accept (16 §5.1 maps the LSF tables; the other flags have MPEG-1 rows only).
    pub fn lsf_ok(&self) -> bool {
        Self {
            ns_profile: [0; 22],
            ..*self
        }
        .is_base()
    }

    /// Whether the values are in range (`ath_offset_db` −12..=6, `ns_offset` −6..=6,
    /// `ns_profile` −8..=8).
    pub fn in_range(&self) -> bool {
        (-12..=6).contains(&self.ath_offset_db)
            && self.ns_offset.iter().all(|o| (-6..=6).contains(o))
            && self.ns_profile.iter().all(|o| (-8..=8).contains(o))
    }
}

impl Default for PsyFlags {
    fn default() -> Self {
        Self::BASE
    }
}

/// Row `A`: `10^(k/10)` for `k = −12..=6` (16 §4.1; also the `ns_offset` factors).
pub const ATH_FACTOR: [f32; 19] = [
    0.0630957335,
    0.0794328228,
    0.100000001,
    0.125892535,
    0.158489317,
    0.199526235,
    0.251188636,
    0.316227764,
    0.398107171,
    0.501187205,
    0.630957365,
    0.794328213,
    1.0,
    1.25892544,
    1.58489323,
    1.99526227,
    2.51188636,
    3.1622777,
    3.98107171,
];

/// `A[k]` for `k` in −12..=6.
pub fn factor(k: i8) -> f32 {
    ATH_FACTOR[usize::try_from(i32::from(k) + 12).unwrap_or(12).min(18)]
}

/// Least per-line `qthr` (`min_p qthr_p / n_p`) of every MPEG-1 C.7 table, long and short
/// (16 §4.2 `q_min`; the same value in all six — a unit test recomputes it).
pub const Q_MIN: f32 = 0.009;

/// Source of the extrapolated sfb 21 / short sfb 12 threshold (16 §6.1): the remainder
/// `rem = 1 − w2` of partition `bo` (the last partition of sfb 20 / short sfb 11) plus the
/// partitions `bo + 1 .. bo + 1 + extra` above it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sfb21Src {
    /// Last partition of sfb 20 (short sfb 11).
    pub bo: u8,
    /// `1 − w2` of `bo`, as printed (3 decimals).
    pub rem: f32,
    /// Partitions above `bo`.
    pub extra: u8,
}

/// Rows `S` (long, `psy-flags-tables.txt`): 48 kHz partition 60 × 0.092 + 61, 44.1 kHz
/// 61 × 0.040 + 62; 32 kHz has none (sfb 20 reaches the end of the table).
pub const S_LONG_48: Sfb21Src = Sfb21Src {
    bo: 60,
    rem: 0.092,
    extra: 1,
};
/// See [`S_LONG_48`].
pub const S_LONG_44: Sfb21Src = Sfb21Src {
    bo: 61,
    rem: 0.040,
    extra: 1,
};
/// The same rule on the short C.8 table's last row (16 §6.1, short sfb 12; not in the text
/// file — a unit test recomputes it from the tables): 48 kHz partition 37 × 0.382; 44.1 and
/// 32 kHz have none (`w2` = 1 at the last partition).
pub const S_SHORT_48: Sfb21Src = Sfb21Src {
    bo: 37,
    rem: 0.382,
    extra: 0,
};

/// 15 dB rise cap of the post-masking threshold (16 §2.2 safeguard iii): `10^1.5`.
pub const POST_CAP: f32 = 31.6227766;

/// Fall margin δ = 3 dB of the post-masking offset condition (16 §2.2.1, D-0106):
/// `10^(−0.3)`. A partition counts as a masker offset only when `eb < eb1 · POST_FALL`.
#[allow(clippy::excessive_precision)]
pub const POST_FALL: f32 = 0.501_187_233_627_272_2;

/// Rows `J` per rate: `[a, b′, c]` of the 125 / 250 / 1000 / 4000 Hz rows, `b′ = b −
/// log10(576000/fs)`.
const J_ROWS_48: [[f32; 3]; 4] = [
    [0.14, 4.50382, 5.36],
    [0.334, 1.61782, 1.02],
    [0.372, 1.19882, 7.2],
    [0.351, 1.17282, 4.19],
];
const J_ROWS_44: [[f32; 3]; 4] = [
    [0.14, 4.46702, 5.36],
    [0.334, 1.58102, 1.02],
    [0.372, 1.16202, 7.2],
    [0.351, 1.13602, 4.19],
];
const J_ROWS_32: [[f32; 3]; 4] = [
    [0.14, 4.32773, 5.36],
    [0.334, 1.44173, 1.02],
    [0.372, 1.02273, 7.2],
    [0.351, 0.996727, 4.19],
];
/// Row of each long partition (log-nearest; 0 = 125 Hz … 3 = 4 kHz).
const J_IDX_48: [u8; 62] = [
    0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3,
    3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3,
];
/// Row of each long partition (log-nearest; 0 = 125 Hz … 3 = 4 kHz).
const J_IDX_44: [u8; 63] = [
    0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 3,
    3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3,
];
/// Row of each long partition (log-nearest; 0 = 125 Hz … 3 = 4 kHz).
const J_IDX_32: [u8; 59] = [
    0, 0, 0, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3,
    3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3,
];
/// `ns_offset` group of each partition (16 §5).
const N_LONG_48: [u8; 62] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
];
/// `ns_offset` group of each partition (16 §5).
const N_SHORT_48: [u8; 38] = [
    0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
    2, 2, 2, 2, 2, 2,
];
/// `ns_offset` group of each partition (16 §5).
const N_LONG_44: [u8; 63] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
];
/// `ns_offset` group of each partition (16 §5).
const N_SHORT_44: [u8; 39] = [
    0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
    2, 2, 2, 2, 2, 2, 2,
];
/// `ns_offset` group of each partition (16 §5).
const N_LONG_32: [u8; 59] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
];
/// `ns_offset` group of each partition (16 §5).
const N_SHORT_32: [u8; 42] = [
    0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2,
    2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
];

/// Flag tables of one rate (`None` for the LSF rates — 16 has no rows for them).
#[derive(Debug, Clone, Copy)]
pub struct RateRows {
    /// `[a, b′, c]` per Jesteadt row.
    pub j_rows: &'static [[f32; 3]; 4],
    /// Row per long partition.
    pub j_idx: &'static [u8],
    /// Group per long partition.
    pub n_long: &'static [u8],
    /// Group per short partition.
    pub n_short: &'static [u8],
}

/// Rows of `rate` (MPEG-1 only).
pub fn rows(rate: u32) -> Option<RateRows> {
    match rate {
        48_000 => Some(RateRows {
            j_rows: &J_ROWS_48,
            j_idx: &J_IDX_48,
            n_long: &N_LONG_48,
            n_short: &N_SHORT_48,
        }),
        44_100 => Some(RateRows {
            j_rows: &J_ROWS_44,
            j_idx: &J_IDX_44,
            n_long: &N_LONG_44,
            n_short: &N_SHORT_44,
        }),
        32_000 => Some(RateRows {
            j_rows: &J_ROWS_32,
            j_idx: &J_IDX_32,
            n_long: &N_LONG_32,
            n_short: &N_SHORT_32,
        }),
        _ => None,
    }
}

/// The flags turned into per-partition values for one rate (built once per encoder).
#[derive(Debug, Clone)]
pub struct Applied {
    /// The flags.
    pub flags: PsyFlags,
    /// Step i floor per long partition: `qthr · A[k]`, capped by `ath_shape`.
    pub qthr_l: Vec<f32>,
    /// Step j floor per short partition.
    pub qthr_s: Vec<f32>,
    /// `nbb` factor per long partition: `F[−clamp(o_s + o_g, −8, 8)]` (1 without
    /// `ns_offset`/`ns_profile`).
    pub ns_l: Vec<f32>,
    /// `nbb_s` factor per short partition.
    pub ns_s: Vec<f32>,
    /// `[a, b′, c]` per long partition when `temporal_post` is on.
    pub post: Vec<[f32; 3]>,
    /// sfb 21 extrapolation source (long), when `sfb21_thr = Extrapolate` and the rate has one.
    pub s21_long: Option<Sfb21Src>,
    /// Short sfb 12 extrapolation source.
    pub s21_short: Option<Sfb21Src>,
}

/// S-59 (design 16 §4.2.1): the floor an attack-guarded granule uses instead of the
/// `ath_shape` cap — the step i/j floor of `flags` with `ath_shape = alt` per long and short
/// partition (`Table`: the ISO floor `qthr · A[k]`; `HfCap(H)`: a softer cap, ES round 3).
pub fn iso_floor(t: &RateTables, flags: PsyFlags, alt: AthShape) -> Option<(Vec<f32>, Vec<f32>)> {
    Applied::new(
        t,
        PsyFlags {
            ath_shape: alt,
            ..flags
        },
    )
    .map(|a| (a.qthr_l, a.qthr_s))
}

/// Whether the partition starting at FFT line `start` with `n` lines, of an `nfft`-point FFT
/// at `rate`, has its centre `(start + (n − 1)/2) · fs/nfft` above 2 kHz (exact integers).
fn above_2k(start: usize, n: usize, nfft: usize, rate: u32) -> bool {
    let lhs = (2 * start + n - 1) as u64 * u64::from(rate);
    lhs > 4000 * nfft as u64
}

impl Applied {
    /// Values of `flags` for the tables `t`; `None` when a flag is on at a rate without
    /// rows (LSF).
    pub fn new(t: &RateTables, flags: PsyFlags) -> Option<Self> {
        let rr = rows(t.rate);
        if rr.is_none() && !flags.lsf_ok() {
            return None;
        }
        // D-0138 ①: `ns_profile` runs without the feature too (the `RateTable` 128 segment,
        // E-21), and so does the high-frequency cap since E-31 (the 160 segment's
        // `HfCap(10)`; an explicit `ath_shape` is still refused as an experiment value by
        // `Overrides::is_experiment`).
        let pm = profile::partition_map(t.rate);
        if pm.is_none() && flags.ns_profile != [0; 22] {
            return None;
        }
        let off = factor(flags.ath_offset_db);
        let cap = match flags.ath_shape {
            AthShape::Table => None,
            #[allow(clippy::cast_possible_truncation)]
            AthShape::HfCap(h) => Some((Q_MIN * exp10_f64(f64::from(h) / 10.0) as f32, h)),
        };
        let floor = |parts: &[super::tables::Part], nfft: usize| -> Vec<f32> {
            let mut start = 0;
            parts
                .iter()
                .map(|p| {
                    let n = usize::from(p.lines);
                    let mut q = p.qthr * off;
                    if let Some((c, _)) = cap {
                        if above_2k(start, n, nfft, t.rate) {
                            q = q.min(f32::from(p.lines) * c);
                        }
                    }
                    start += n;
                    q
                })
                .collect()
        };
        // 16 §5 / §5.1: `F[−clamp(o_s(p) + o_g(p), −8, 8)]` per partition — the two flags
        // add in dB and multiply once (F = A on −6..=6, so `ns_offset` alone is unchanged).
        let ns = |groups: Option<&[u8]>, map: Option<&[u8]>, n: usize| -> Vec<f32> {
            if flags.ns_offset == [0; 3] && flags.ns_profile == [0; 22] {
                return vec![1.0; n];
            }
            (0..n)
                .map(|p| {
                    let og = groups.map_or(0, |g| flags.ns_offset[usize::from(g[p])]);
                    let os = map.map_or(0, |m| flags.ns_profile[usize::from(m[p])]);
                    profile::f_factor(-profile::total(os, og))
                })
                .collect()
        };
        let post = match (flags.temporal_post, rr) {
            (TemporalPost::Jesteadt, Some(r)) if crate::EXPERIMENTS => {
                r.j_idx.iter().map(|&i| r.j_rows[usize::from(i)]).collect()
            }
            _ => Vec::new(),
        };
        let (s21_long, s21_short) = match (flags.sfb21_thr, t.rate) {
            _ if !crate::EXPERIMENTS => (None, None),
            (Sfb21Thr::Extrapolate, 48_000) => (Some(S_LONG_48), Some(S_SHORT_48)),
            (Sfb21Thr::Extrapolate, 44_100) => (Some(S_LONG_44), None),
            _ => (None, None),
        };
        Some(Self {
            flags,
            s21_long,
            s21_short,
            qthr_l: floor(t.long, 1024),
            qthr_s: floor(t.short, 256),
            ns_l: ns(rr.map(|r| r.n_long), pm.map(|m| m.0), t.long.len()),
            ns_s: ns(rr.map(|r| r.n_short), pm.map(|m| m.1), t.short.len()),
            post,
        })
    }

    /// Heap bytes.
    pub fn heap_bytes(&self) -> usize {
        4 * (self.qthr_l.capacity()
            + self.qthr_s.capacity()
            + self.ns_l.capacity()
            + self.ns_s.capacity())
            + 12 * self.post.capacity()
    }
}

/// Post-masked threshold of one long partition (16 §2.2): `eb1` = the previous granule's
/// partition energy (before spreading), `qthr` = the table value (before the ATH offset),
/// `thr` = the threshold after the rise limit, `j = [a, b′, c]`. Raises only, by at most
/// 15 dB. D-0103 (b) with D-0106 δ = 3 dB: only where the partition's energy fell by more
/// than 3 dB (`eb < eb1 · 10^(−0.3)`, a masker offset; equal does not count); elsewhere
/// the simultaneous threshold stays.
pub fn post_threshold(eb: f32, eb1: f32, qthr: f32, thr: f32, j: [f32; 3]) -> f32 {
    let [a, b, c] = j;
    // `fell` is false for a NaN energy too.
    let fell = eb < eb1 * POST_FALL;
    if !fell || eb1 <= 0.0 || qthr <= 0.0 || b <= 0.0 {
        return thr;
    }
    let lm = 10.0 * ln_f32(eb1 / qthr) * core::f32::consts::LOG10_E;
    if lm <= c {
        return thr;
    }
    let m = a * b * (lm - c);
    let tp = qthr * exp10_f32(m / 10.0);
    thr.max(tp.min(thr * POST_CAP))
}

/// `(en_21, thm_21)` of the extrapolated sfb 21 (16 §6.1): `rem·v[bo] + Σ v[bo+1..]` of the
/// partition energies `eb` and thresholds `thr`, partitions ascending.
pub fn sfb21_sums(src: Sfb21Src, eb: &[f32], thr: &[f32]) -> (f32, f32) {
    let bo = usize::from(src.bo);
    let (mut en, mut thm) = (src.rem * eb[bo], src.rem * thr[bo]);
    for p in bo + 1..=bo + usize::from(src.extra) {
        en += eb[p];
        thm += thr[p];
    }
    (en, thm)
}

/// `ratio_21` (16 §6.1): extrapolated from `src` when there is one and its energy is not 0,
/// else `ratio20`.
pub fn sfb21_ratio(src: Option<Sfb21Src>, eb: &[f32], thr: &[f32], ratio20: f32) -> f32 {
    match src.filter(|_| crate::EXPERIMENTS) {
        Some(s) => {
            let (en, thm) = sfb21_sums(s, eb, thr);
            if en > 0.0 {
                thm / en
            } else {
                ratio20
            }
        }
        None => ratio20,
    }
}
