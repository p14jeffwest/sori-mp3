//! Stream encoder (task E-03a, design 10): push/pull API, bit reservoir writing (10 §4) and
//! the Info/LAME tag frame with gapless delay/padding (10 §2, §5).
//!
//! Data flow: [`Encoder::push`] → interleaved input queue (one frame of samples) →
//! [`FrameEncoder::code_frame_outer`] with the outer layer's budget `B_f` (design 13 §1.3;
//! default `8·(slots + draw)`, 10 §4.4) → the frame goes to the
//! *pending* queue with its main data written at `main_data_begin = R` bytes before its own
//! slots (10 §4.2) → a frame is *confirmed* once no later frame can write into its slots
//! (10 §4.3) → [`Encoder::next_frame`] / [`Encoder::drain_into`].
//!
//! Everything happens per frame of samples, never per input piece, so the output does not
//! depend on how the PCM is split (10 §3.2). No PE anywhere (D-0030, 09 §7).

use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use sori_mp3_core::crc::layer3_frame_crc;
use sori_mp3_core::info::{
    crc16_lame_update, info_frame_header, sori_encoder_string, write_info_frame_fields, InfoFields,
};
use sori_mp3_core::{BitWriter, BlockType, SideInfo};

use crate::attack::OnsetRule;
use crate::bandwidth::{
    lame_lowpass_byte, recommended_sample_rate, BandHysteresis, Cutoff, SampleRateAdvice,
};
use crate::blocks::{AttackFlags, AttackStereo, OnsetGate};
#[cfg(feature = "experiments")]
use crate::encoder::Quantiser;
use crate::encoder::{frame_count, BlockMode, Config, FrameEncoder, CODEC_DELAY};
use crate::holefill::HfHoleFill;
use crate::hull::{HullGg1, HullShift, HullWiden, QuantSearch};
use crate::outer::{FrameInput, Outer, ShortBudgetWeight, ShortReservoirDraw};
use crate::psy::fast::{FastEnergy, PsyModel};
use crate::psy::flags::{AthShape, PsyFlags, Sfb21Thr, Sfb21Weight, TemporalPost, Tonality};
use crate::psy::profile::{NsProfile, NsRow};
use crate::rate::GgSearch;
use crate::rate::QuantShape;
#[cfg(feature = "resample")]
use sori_mp3_core::resample::Resampler;

/// Input values per converter call (bounds the scratch buffers; any size gives the same
/// bytes).
#[cfg(feature = "resample")]
const RS_CHUNK: usize = 8192;
#[cfg(feature = "experiments")]
use crate::rate::QuantShapeHi;
use crate::sfrepr::{ReprSet, SfRepr};
use crate::shortmask::ShortMask;
use crate::smooth::{SfCap, SfSmooth};
#[cfg(feature = "experiments")]
use crate::start::StartReservoir;
use crate::stereo::{MsMaskMono, MsStereo, MsThreshold};
use crate::xform::Transform;
use crate::EncodeError;

/// LAME `enc_delay` sori writes: decoder output lags the input by 1057 samples and gapless
/// decoders drop `enc_delay + 529` (D-0056 ②, design 10 §2.2).
pub const ENC_DELAY: u16 = 528;

/// Interleaved values a [`PullEncoder`] reads per call of its source.
const PULL_CHUNK: usize = 4096;

/// Rate control mode (design 10 §3). E-03a implements [`RateMode::Cbr`] only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateMode {
    /// Constant bitrate, `kbps` from the bitrate table of the MPEG version.
    Cbr {
        /// Bitrate in kbit/s.
        kbps: u16,
    },
    /// Average bitrate (design 17 §3, §10.7, task E-11c): a VBR stream whose noise target
    /// a slow integral keeps at the target over the active frames (the first 8 frames CBR
    /// at the smallest table bitrate ≥ the target). Tools, stream rate, version and band are
    /// those of CBR `⌊kbps⌋_tab` (17 §10.1 — `--abr 128` the 128 bundle, `--abr 96` the
    /// 32 kHz 96 one), r3 and S2's split off as for VBR. Any kbps with `8·N(i_min) ≤ R_t ≤
    /// 8·N(i_max)` on the stream (17 §3.3; else [`EncodeError::InvalidBitrate`]);
    /// [`Preset::Normal`] on the default gain path only (else
    /// [`EncodeError::Unsupported`]`(`[`Feature::Abr`]`)`).
    Abr {
        /// Target bitrate in kbit/s.
        kbps: u16,
    },
    /// Variable bitrate, quality 0 (best) ..= 9 (design 17 §10.5, task E-11a): every frame
    /// codes at the noise target of its step and takes the smallest bitrate index that
    /// holds it. [`Preset::Normal`] on the default gain path only. E-11b (17 §10.1–§10.3):
    /// tools, stream rate, version and band are those of CBR [`crate::SEG_V`]`[quality]`
    /// (the [`RateTable`] bundle, the 32 kHz / LSF half rate of [`RateSelect::Auto`]), with
    /// S2's budget split and r3's SHORT draw off; [`Preset::Fast`], the experiment
    /// paths (`Hull`, …), an LSF stream without the gain quantiser and
    /// [`InfoTagMode::Exact`] are [`EncodeError::Unsupported`]`(`[`Feature::VbrPath`]`)`.
    Vbr {
        /// Quality 0..=9.
        quality: u8,
    },
}

impl RateMode {
    /// `R_sel` of this mode for `channels` (design 17 §4: the CBR kbps or the ABR segment
    /// key `⌊target⌋_tab` — E-11c, 17 §10.1 — `crate::rate::r_sel`); `None` for VBR (the
    /// segment functions read [`Self::segment`]; task E-20).
    pub const fn r_sel(self, channels: u8) -> Option<u32> {
        match self {
            Self::Cbr { kbps } => Some(crate::rate::r_sel(kbps as u32, channels == 1)),
            Self::Abr { kbps } => Some(crate::rate::r_sel(
                crate::abr::seg_kbps(kbps) as u32,
                channels == 1,
            )),
            Self::Vbr { .. } => None,
        }
    }

    /// The segment key of design 17 §10.1 (task E-11b) as the CBR mode whose judgement
    /// functions (rate table bundle, stream rate, version, band, `ns_profile` row, α) this
    /// mode uses: CBR itself, ABR `⌊target⌋_tab` (E-11c, 17 §10.1), VBR step `v` the CBR
    /// [`crate::SEG_V`]`[v]`. The per-frame budget is not part of it.
    #[must_use]
    pub const fn segment(self) -> Self {
        match self {
            Self::Cbr { kbps } => Self::Cbr { kbps },
            Self::Abr { kbps } => Self::Cbr {
                kbps: crate::abr::seg_kbps(kbps),
            },
            Self::Vbr { quality } => Self::Cbr {
                kbps: crate::vbr::seg_kbps(quality),
            },
        }
    }

    /// The segment kbps of [`Self::segment`].
    pub const fn segment_kbps(self) -> u16 {
        match self.segment() {
            Self::Cbr { kbps } | Self::Abr { kbps } => kbps,
            Self::Vbr { quality } => crate::vbr::seg_kbps(quality),
        }
    }
}

/// Speed/quality preset (R-10 §6). Until E-05, `Normal` runs as `Fast` (reported by
/// [`EncoderStats::preset_effective`]). (`Best`, never implemented, was removed in E-76, D-0407.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    /// Fastest path.
    Fast,
    /// Default trade-off.
    Normal,
}

/// Stereo coding (design 12 §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StereoMode {
    /// Joint stereo allowed: the M/S decision of [`Overrides::ms_stereo`] (E-06a; its
    /// default [`MsStereo::MsRule`] since D-0172, `LrOnly` codes L/R with header
    /// `mode = 00`).
    Auto,
    /// Always left/right.
    LeftRight,
}

/// Info/LAME tag frame at the start of the stream (design 10 §5.4, D-0079 ①).
///
/// No default path leaves a placeholder frame that is never overwritten: the default
/// [`InfoTagMode::Auto`] writes no tag in the streaming [`Encoder`] / [`PullEncoder`] and a
/// complete Info/LAME frame in [`encode_to_vec`], which knows the length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InfoTagMode {
    /// Default ([`EncoderConfig::cbr`]). [`Encoder`] and [`PullEncoder`]: same as
    /// [`InfoTagMode::None`]. [`encode_to_vec`]: a complete Info/LAME frame (gapless).
    Auto,
    /// A same-length `"Info"` frame with no fields; after [`Encoder::flush`], overwrite the
    /// first bytes of the output with [`Encoder::info_frame`] (10 §5.2).
    ///
    /// **Overwrite it.** Left as is, our decoder skips it, but ffmpeg 6.x plays a field-less
    /// `"Info"` frame as one silent audio frame (1152 / 576 samples) and trims nothing.
    Placeholder,
    /// The input length per channel is known: the complete tag (music CRC 0) is written
    /// right away (10 §5.3). CBR only.
    Exact {
        /// Samples per channel the caller will push.
        total_samples: u64,
    },
    /// No tag frame: no gapless information (10 §2.4).
    None,
}

/// Experiment switches (R-10 §3). Construct with `Overrides::default()` and set fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Overrides {
    /// Use the temporary flat mask (`SNR_flat = 15 dB` in every band, 09 §5.1, D-0055 ⑦)
    /// instead of the psychoacoustic reference model (E-03b). Default `false`; for the
    /// X2 model on/off comparison (R-10 §8).
    pub flat_mask: bool,
    /// Code every block long (`block_type` 0). Overrides [`Overrides::block_switching`]
    /// (kept for the E-04/T-17 on/off comparisons; the same bytes as
    /// `block_switching = false`). Default `false`.
    pub long_blocks_only: bool,
    /// Block switching on: attack detector + greedy window state machine (design 11, E-04).
    /// Default `true` — on again since D-0126 ③ (task E-04g: T-33 met D-0090 ②'s
    /// non-inferiority at 64/96/128 kbps with the (b2) gate at G = 15, so the default also
    /// sets [`Overrides::attack_pre_gate_db`] `= Some(15)`); it was off from D-0090 ① (E-04f)
    /// until then. `false` gives the former default's bytes (every block long). Ignored when
    /// [`Overrides::long_blocks_only`] is set or a [`Overrides::block_sequence`] is given.
    pub block_switching: bool,
    /// Injected block types, one per granule in coding order (both channels share one type,
    /// D-0032 ③) — R-15 §3 ① oracle measurements, design 11 §8 ⑤. Takes precedence over
    /// [`Overrides::block_switching`]; [`Overrides::long_blocks_only`] still wins.
    ///
    /// Only `Short` entries matter: the sequence is fixed up into a valid window sequence
    /// by the greedy rule of design 11 §4.1 ([`blocks::fixed_block`] — `Start` before and
    /// `Stop` after each `Short` run, a single long granule between two runs becomes
    /// `Short`), so a valid sequence is coded unchanged. Granules past the end of the
    /// sequence are long (after a closing `Stop`); entries past the end of the stream are
    /// ignored. [`blocks::coded_block_types`] reads the types back from a stream (e.g. the
    /// detector's choice with block switching on).
    ///
    /// `'static` keeps [`EncoderConfig`] `Copy`: use a `static` or leak a `Vec`
    /// (`Vec::leak`) in measurement code. Default `None`.
    ///
    /// [`blocks::fixed_block`]: crate::blocks::fixed_block
    /// [`blocks::coded_block_types`]: crate::blocks::coded_block_types
    pub block_sequence: Option<&'static [BlockType]>,
    /// No lowpass at all (design 14 §2 cut off): code the full band up to Nyquist —
    /// ablation and measurements only (E-08a). Default `false`. Overrides
    /// [`EncoderConfig::lowpass_hz`]; the LAME tag lowpass byte is then 0.
    pub no_lowpass: bool,
    /// `global_gain` search (E-05a): [`GgSearch::Smallest`] (09 §5.3, the default) or the
    /// fast preset's [`GgSearch::Fast`] (R-14 §5, tolerance stop — output differs).
    pub gg_search: GgSearch,
    /// Quantisation search (E-05b): [`QuantSearch::Gain`] (per granule/channel, 09 §5 —
    /// the default) or the normal preset's [`QuantSearch::Hull`] (09 §6: band hulls, one
    /// frame λ, exact region/table choice, `scfsi`; [`Overrides::gg_search`] is then not
    /// used). Experiment until the X4 measurement (D-0088 ②). With block switching on,
    /// short blocks are hulled per `(short sfb, window)` band (09 §6.8, 11 §7.4).
    pub quant_search: QuantSearch,
    /// Window shift of [`QuantSearch::Hull`]'s candidates (design 09 §6.1.1, E-05c):
    /// [`HullShift::Zero`] (the default, D-0109) or the other experiment candidates;
    /// [`HullShift::Centered`] reproduces E-05b. No effect with [`QuantSearch::Gain`].
    pub hull_shift: HullShift,
    /// The `K` widening of [`QuantSearch::Hull`] in a frame that took no hull edge under
    /// budget (design 09 §6.3.1, E-05e): [`HullWiden::Legacy`] (the default — the rule as
    /// before), [`HullWiden::NoWidenAtZero`] or [`HullWiden::FineAtZero`]. Experiment until
    /// X4. No effect with [`QuantSearch::Gain`].
    pub hull_widen: HullWiden,
    /// Start gain `gg1` of [`QuantSearch::Hull`]'s units (design 09 §6.1, D-0122 — T-29
    /// finding C): [`HullGg1::Search`] (the default since D-0147 ③ — window centre at the
    /// 09 §5.3 search), [`HullGg1::Log`] (the default before) or [`HullGg1::Linear`] (the
    /// hull bytes before D-0122). No effect with [`QuantSearch::Gain`].
    pub hull_gg1: HullGg1,
    /// Boundary-zone hysteresis of [`QuantSearch::Hull`] (design 14 §3.2, §3.2.1; E-08b,
    /// E-08c): [`BandHysteresis::Off`] (pure cost — the default, D-0111),
    /// [`BandHysteresis::Default`] (`ε_on` 0.05, `ε_off` 0.02, hold 4 long granules),
    /// [`BandHysteresis::Audible`] (hold `⌈f_s/1152⌉` granules after audible flips only, no
    /// back-and-forth inside a frame) or [`BandHysteresis::Smoothed`] (4-granule mean);
    /// with `experiments` also `AudibleRelease { release_db }` (14 §3.2.2, E-08e —
    /// `release_db` ∈ {6, 10}, else `Feature::BandReleaseRange`). Experiment until 14 §7.3 ③. No effect with [`QuantSearch::Gain`] (14 §4).
    pub band_hysteresis: BandHysteresis,
    /// S channel one band lower (design 14 §3.4, E-08b): 0 (the default, D-0111 ②) or 1 —
    /// in M/S frames of [`QuantSearch::Hull`] the S boundary zone is `[b_max−3, b_max−1]`
    /// and S's long `b_max` band is coded zero. Other values are refused
    /// ([`Feature::SBandOffsetRange`]). No effect with [`QuantSearch::Gain`] or L/R frames.
    pub s_band_offset: u8,
    /// Psychoacoustic model of the band mask (design 15, E-09a): [`PsyModel::Iso`] (the
    /// default, D-0083) or the MDCT-domain [`PsyModel::Fast`].
    pub psy_model: PsyModel,
    /// Energy estimate of [`PsyModel::Fast`] (default [`FastEnergy::Mdct2Avg2`], D-0070 ②).
    pub fast_energy: FastEnergy,
    /// Analysis filterbank and MDCT (task E-09c): [`Transform::Fast`] (folded DCT forms of
    /// design 08 §2.3·§3.4 — the default since D-0096 ②) or [`Transform::Reference`] (the
    /// O(N²) forms of E-01, which reproduce the bytes of the encoder before E-09c).
    pub transform: Transform,
    /// M/S stereo (design 12 §2–§3, §6; E-06a): [`MsStereo::MsRule`] (the default since
    /// D-0172, task E-06f — M/S by the fast rule of 12 §3.2), [`MsStereo::LrOnly`] (L/R,
    /// header `mode = 00`; the default before D-0172), or the experiments M/S
    /// [`MsStereo::MsAlways`] / by the hull floors [`MsStereo::MsHull`]. With M/S every frame
    /// of a two-channel stream has `mode = 01` (joint) and `mode_extension` `10` (M/S) or
    /// `00`. Only with [`StereoMode::Auto`]; mono input is unaffected.
    pub ms_stereo: MsStereo,
    /// M·S masks (design 12 §2.3–§2.4): [`MsThreshold::MinLr`] (the default);
    /// [`MsThreshold::J1Mld`] is refused ([`Feature::MsJ1Mld`]) until it is implemented.
    pub ms_threshold: MsThreshold,
    /// L = R inputs under `min_lr` (design 12 §2.3.1, E-05e): [`MsMaskMono::Off`] (the
    /// default) or [`MsMaskMono::Reassign`] — per band, a side (S or M) with energy at or
    /// under `m = min(M_L, M_R)` is coded zero and the other side's mask becomes `2m − E`.
    /// Only on the [`QuantSearch::Hull`] path (it fixes that path's candidate sets); no
    /// effect with [`QuantSearch::Gain`] or [`MsStereo::LrOnly`]. Experiment until X7.
    pub ms_mask_mono: MsMaskMono,
    /// Post-masking (design 16 §2, E-10a): [`TemporalPost::Off`] (the default) or
    /// [`TemporalPost::Jesteadt`]. Experiment until X14; MPEG-1 rates only.
    pub temporal_post: TemporalPost,
    /// ATH offset in integer dB (16 §4.1): −12..=+6, default 0; negative lowers the absolute
    /// threshold (conservative). Out of range: [`Feature::PsyFlagRange`]. −6 in the
    /// [`RateTable`] 128 segment (E-21) while left at 0.
    pub ath_offset_db: i8,
    /// ATH shape (16 §4.2): [`AthShape::Table`] (the default) or [`AthShape::HfCap`].
    pub ath_shape: AthShape,
    /// SNR offsets in dB of the groups long sfb 0–6 / 7–13 / 14–21 (16 §5): −6..=+6 each,
    /// default `[0, 0, 0]`; positive lowers the threshold (conservative).
    pub ns_offset: [i8; 3],
    /// Noise-target profile over the 22 long sfbs (design 16 §5.1, E-10d — U1 of R-16 §6.2):
    /// [`NsProfile::Off`] (the default) or [`NsProfile::Table`] with the initial table
    /// `o^(0)` at full ([`crate::NsScale::Full`], P1) or half ([`crate::NsScale::Half`], P½) scale. The
    /// row is picked once from the per-channel bitrate (CBR bitrate / ABR target × 2 /
    /// channels; VBR → row 128). Added to `ns_offset` in dB and clamped to ±8. Experiment
    /// until X14/X15; allowed at every encodable rate (LSF too). `Table(Full)` in the
    /// [`RateTable`] 128 segment (E-21) while left at `Off`.
    pub ns_profile: NsProfile,
    /// Tonality estimate (design 16 §1, E-10b): `None` (the default) = the model's own —
    /// FFT unpredictability for [`PsyModel::Iso`], MDCT flatness for [`PsyModel::Fast`]
    /// (16 §0.2); or [`Tonality::SfmMdct`] / [`Tonality::PredMdct`] (the reference model
    /// then waits one granule for the MDST estimate). [`Tonality::ChaosFft`] with the fast
    /// model is refused ([`Feature::ChaosFftFast`] — it has no FFT). Experiment until X14;
    /// MPEG-1 rates only.
    pub tonality: Option<Tonality>,
    /// sfb 21 threshold (16 §6.1): [`Sfb21Thr::Ratio20`] (the default) or
    /// [`Sfb21Thr::Extrapolate`]. MPEG-1 rates only.
    pub sfb21_thr: Sfb21Thr,
    /// sfb 21 cost weight in the rate control (16 §6.2): [`Sfb21Weight::One`] (the default —
    /// 16 §0.2's base model) or the design 14 table value, a weight in hundredths (≤ 100,
    /// else [`Feature::PsyFlagRange`]) or `Ignore`. Matters only where the cut lies inside
    /// sfb 21 (44.1 kHz ≥ 160 kbps stereo). Experiment until X17; MPEG-1 rates only.
    pub sfb21_weight: Sfb21Weight,
    /// Attack-detector gate (b1) (design 11 §2.6.1, E-04b): rise threshold `α` in dB of the
    /// candidate test and the score `z` — 10 (the default), 13 or 16; other values are
    /// refused ([`Feature::AttackGateRange`]). Only with block switching on.
    pub attack_alpha_db: u8,
    /// Gate (b2) (11 §2.6.2): an attack counts only if the unweighted slot energy of the
    /// 10 ms after its onset exceeds that of the 9 ms before (1 ms + 3 slots earlier) by
    /// `G` dB — `None` (off), `Some(15)` (the default since D-0126 ③, E-04g — T-27's value,
    /// D-0110) or `Some(20)`; other values are refused ([`Feature::AttackGateRange`]). Only
    /// with block switching on.
    pub attack_pre_gate_db: Option<u8>,
    /// Gate (b3) (11 §2.6.3): SHORT runs of at most `K` blocks — `None` (off, the default)
    /// or `Some(2)`.
    pub attack_run_cap: Option<u8>,
    /// Gate (b4) (11 §2.6.4): how the two channels' needs combine — [`AttackStereo::Or`]
    /// (the default, D-0032 ③) or [`AttackStereo::Both`]. No effect on mono.
    pub attack_stereo: AttackStereo,
    /// Onset refinement rule (11 §2.6.5, D-0084 ②): [`OnsetRule::FluxMax`] (the default) or
    /// [`OnsetRule::HalfMax`] — experiment flag.
    pub attack_onset: OnsetRule,
    /// Gate (b5) (11 §2.6.9, D-0104/D-0106): [`OnsetGate::Off`] (the default),
    /// [`OnsetGate::NoPeOnly`] (drop attacks only the `ΔPE` term made) or
    /// [`OnsetGate::RequireOnset`] (an attack needs an onset). Only with block switching on.
    pub attack_onset_gate: OnsetGate,
    /// Outer-layer budget rule (design 13, E-07a): [`Outer::Draw`] (the default — design
    /// 10 §4.4's draw) or the fast preset's [`Outer::FastV1`] (13 §7: V1-style curve on the
    /// `R0` demand). Experiment until X10 (a). [`Outer::Normal`] (13 §4–§5, E-07b) needs
    /// [`QuantSearch::Hull`] ([`Feature::OuterNormalGain`]); experiment until X10 (b).
    /// MPEG-1 rates only ([`Feature::OuterLsf`]).
    pub outer: Outer,
    /// R-15 §3 ③ (a1): weight of SHORT granules in a frame's split among granule/channel
    /// units — [`ShortBudgetWeight::W1_0`] (the default, equal split), `W1_5`, `W2_0`.
    /// [`QuantSearch::Gain`] only (the hull path splits by one frame λ:
    /// [`Feature::ShortWeightHull`]). No effect without SHORT granules.
    pub short_budget_weight: ShortBudgetWeight,
    /// R-15 §3 ③ (a2): reservoir draw of frames with a SHORT granule —
    /// [`ShortReservoirDraw::Current`] (the default) or [`ShortReservoirDraw::Half`] (up to
    /// half the reservoir; the overflow floor stays), or [`ShortReservoirDraw::Rule`]
    /// (design 10 §4.8, S-45: by block type with a cap and a repayment; [`Outer::Draw`] and
    /// [`QuantSearch::Gain`] only, CBR — else `Feature::ShortDrawRule`). An explicit `Rule`
    /// needs the `experiments` feature; the [`RateTable`] 128 segment fills in
    /// `Rule { 4, 4, 0, 1, keep 0, target }` (S-45 r3, E-22) while left at `Current`.
    pub short_reservoir_draw: ShortReservoirDraw,
    /// Scalefactor representation (design 09 §6.5.1, E-05d): [`SfRepr::Rule`] (the default —
    /// the `scalefac_scale`/`preflag` rules of 09 §5.2·§5.4) or [`SfRepr::Bits`] (the
    /// `(scalefac_scale, preflag)` with the fewest part 2 + part 3 bits for the same steps,
    /// both quantisation searches; with [`Preset::Fast`] only the two scales). Experiment
    /// until the U3 measurement (R-16 §6.2, D-0114 ①). MPEG-1 rates only
    /// ([`Feature::SfReprLsf`]). `Bits` in the [`RateTable`] 128 segment (E-21) while left
    /// at `Rule`.
    pub sf_repr: SfRepr,
    /// R-15 §3 ③ (a3) (design 13 §7.1, E-07a2): short mask of SHORT granules —
    /// [`ShortMask::Iso`] (the default, the model's fixed-SNR short mask) or
    /// [`ShortMask::LongFloor`] (`min(iso short, long mask folded to (sfb, window))`). Both
    /// models, every sample rate; no effect without SHORT granules or without a model.
    /// Experiment until R-15 §3 ③ (a3).
    pub short_mask: ShortMask,
    /// Pass-band hole filling (design 14 §3.6, U2 of R-16 §6.2; task E-08d):
    /// [`HfHoleFill::Off`] (the default) or [`HfHoleFill::On`] with `t_db` ∈ {0, 6, 12}
    /// (other values: [`Feature::HoleFillRange`]). Long granules of both quantisation
    /// searches; accepted but without effect at the MPEG-2 LSF rates (no scalefactors and
    /// no model there yet) and with a flat mask. Experiment until the 14 §7.5 measurement.
    pub hf_hole_fill: HfHoleFill,
    /// Granule-1 scalefactor smoothing toward granule 0 for `scfsi` (design 09 §6.5.2, U3b;
    /// task E-05h): [`SfSmooth::Off`] (the default), [`SfSmooth::Equal`] or
    /// [`SfSmooth::Scfsi`] with `margin_tenths` ∈ {5, 30} (other values:
    /// [`Feature::SfSmoothRange`]). Both quantisation searches, MPEG-1 only
    /// ([`Feature::SfSmoothLsf`]). Experiment until the 09 §6.5.4 measurement.
    /// `Scfsi { margin_tenths: 30 }` in the [`RateTable`] 128 segment (E-21) while left at
    /// `Off`.
    pub sf_smooth: SfSmooth,
    /// Scalefactor-cap handling of the closed-form start (design 09 §6.5.3, U3b ②; task
    /// E-05h): [`SfCap::Clamp`] (the default) or [`SfCap::Lower`] with `max_units` ∈ {2, 15}
    /// (other values: [`Feature::SfSmoothRange`]). Long granules of both searches, MPEG-1
    /// only ([`Feature::SfSmoothLsf`]). Experiment until the 09 §6.5.4 measurement.
    pub sf_cap: SfCap,
    /// Quantiser (measurement only, R-CR-F1 §4 V14 — D-0154 ④; task E-05j):
    /// [`Quantiser::Iso`] (the default, 09 §5) or [`Quantiser::Flat`] (scalefactors 0, the
    /// gain alone, 09 §4 — no model). Only with the `experiments` feature.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub quantiser: Quantiser,
    /// File-start reservoir policy (design 10 §4.7, S-31; task E-05k):
    /// [`StartReservoir::Off`] (the default), `FloorDefer`, `DrawRamp { half_secs }` or
    /// `Both { half_secs }` (`half_secs` ∈ {1, 2}: [`Feature::StartReservoirRange`]). The
    /// ramp needs [`Outer::Draw`] ([`Feature::StartReservoirOuter`]). CBR only. Only with
    /// the `experiments` feature.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub start_reservoir: StartReservoir,
    /// Shaping strength of the closed-form scalefactors (design 09 §6.10, C14; tasks E-14,
    /// E-06f): [`QuantShape::Auto`] (the default since D-0172 — α ½ where 09 §6.10 allows
    /// it, α 1 bytes elsewhere without an error), [`QuantShape::Mask`] (`α = 1`, 09 §5.2,
    /// the default before D-0172) or [`QuantShape::HALF`] (`Partial { eighths: 4 }`).
    /// An explicit value other than `Auto`/`Mask` needs [`QuantSearch::Gain`] with the `Iso`
    /// quantiser at an MPEG-1 rate and `sf_cap = Clamp` ([`Feature::QuantShapeLsf`],
    /// [`Feature::QuantShapeCombo`]). The `experiments` feature adds [`QuantShape::None`]
    /// (`α = 0`) and `Partial { eighths ∈ 1..=7 }` (others: [`Feature::QuantShapeRange`]).
    pub quant_shape: QuantShape,
    /// Shaping strength per band group (design 09 §6.10.1, C23; task E-14b): `None` (the
    /// default) or `Some(QuantShapeHi { lo, hi, b_hi })` — long sfb `< b_hi` with `α =
    /// lo/8`, the rest with `hi/8` (short bands split at the same frequency). `lo`, `hi` ∈
    /// 0..=8, `b_hi` ∈ 1..=20 (others: [`Feature::QuantShapeHiRange`]); only with
    /// `quant_shape = Mask` ([`Feature::QuantShapeBoth`]), and the rest as `quant_shape`
    /// ([`Feature::QuantShapeLsf`], [`Feature::QuantShapeCombo`]). Only with the
    /// `experiments` feature.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub quant_shape_hi: Option<QuantShapeHi>,
    /// G1 of design 12 §3.2.1 (S-36, task E-06h): [`crate::GainMsMask::Ignore`] (the
    /// default — `ms_mask_mono` is read by the hull path only) or `Apply` (the gain search's
    /// M/S frames also take 12 §2.3.1/§2.3.1.1). Only with [`QuantSearch::Gain`]
    /// ([`Feature::GainMsCombo`]); no effect with `ms_mask_mono = Off` or `LrOnly`. Only
    /// with the `experiments` feature.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub gain_ms_mask: crate::stereo::GainMsMask,
    /// S1 of design 12 §3.2.1 (R-CR-Q4 C5, task E-06h): `None` (the default) or the
    /// C5 shift of each M/S granule's S share to M (`phi_max_pct` ∈ {15, 33, 50}, others
    /// [`Feature::MsBitShiftRange`]). Not with `gain_ms_split = Audible`
    /// ([`Feature::GainMsSplitBoth`]); only with [`QuantSearch::Gain`]. Only with the
    /// `experiments` feature.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub ms_bit_shift: Option<crate::stereo::MsBitShift>,
    /// S2 of design 12 §3.2.1 (S-36, S-39, task E-06h): `Equal` (the default, 09 §4),
    /// `Audible` (M/S frames split by audible lines, with the `w = 0` special form) or
    /// `AudibleCapped` (v2, E-19). Only with [`QuantSearch::Gain`] (`Feature::GainMsCombo`).
    /// An explicit value needs the `experiments` feature; the [`RateTable`] fills in
    /// `AudibleCapped` in its S2 segment (D-0221, task E-23) while left at `Equal`.
    pub gain_ms_split: crate::stereo::GainMsSplit,
    /// L1 of design 19 §3 (S-41, task E-16): [`crate::LsfQuant::Flat`] (the default — the
    /// E-01 flat quantiser at the LSF rates) or `Gain` (the MPEG-1 gain path with the LSF
    /// model tables and LSF `scalefac_compress`; `quant_shape = Auto` then gives α ½, L2).
    /// `Gain` needs [`QuantSearch::Gain`], the `Iso` quantiser and `hf_hole_fill = Off`
    /// ([`Feature::LsfQuantCombo`]). Not read at the MPEG-1 rates. `GainLowRate` (19
    /// §8.10, task E-20: `Gain` at `R_sel ≤ 64`, else `Flat`) is in both builds and the
    /// [`RateTable`]'s stereo 48·64 LSF and mono 32 half-rate default (D-0227, D-0238);
    /// `Gain` needs the `experiments` feature.
    pub lsf_quant: crate::LsfQuant,
    /// L3 of design 19 §3 (task E-16): [`crate::LsfLowpass::Table`] (the default) or
    /// `NyquistPct(p)` — the table cut lowered to `min(f_c, p·f_s/200)` at the LSF rates
    /// (`p` ∈ 70..=100, others [`Feature::LsfLowpassRange`]). Only with the table cut
    /// (`lowpass_hz = None`, `no_lowpass = false`); not read at the MPEG-1 rates. Only with
    /// the `experiments` feature.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub lsf_lowpass: crate::LsfLowpass,
    /// C24 of design 09 §6.12.2 (S-42, task E-17): `None` (the default) or
    /// `Some(OverflowGuard { tau_e })` — before the gain search, the bands whose predicted
    /// noise excess at `ĝ = gg0 + Δ_prev` is over `tau_e` (∈ 1..=12, others
    /// [`Feature::OverflowGuardRange`]) get their scalefactors raised once. Only where 09
    /// §6.10 allows α (an MPEG-1 rate, [`QuantSearch::Gain`], the `Iso` quantiser,
    /// `sf_cap = Clamp`, no `quant_shape_hi` — else [`Feature::OverflowGuardCombo`]). Only
    /// with the `experiments` feature.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub overflow_guard: Option<crate::OverflowGuard>,
    /// C38 of design 14 §3.2.3 (S-54): the 'band off' floor of the high M bands — `None`
    /// (the default) or `Some(BandFloor { theta_half, delta_db })`: on long granules of the
    /// M unit (M/S frames) or both units (L/R frames), while the reservoir is at least half
    /// full, a band of sfb 17–20 that the closed-form start zeroed but whose SMR is at least
    /// −Δ dB is kept at the step of a noise target `θ·E_b`. `delta_db` other than 20 / 30:
    /// [`Feature::BandFloor`]; only where 09 §6.10 allows α (as `overflow_guard`). Only with
    /// the `experiments` feature.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub band_floor: Option<crate::BandFloor>,
    /// Tasks E-94·E-94b (R-57 ②, D-0484, D-0487, D-0266 ② form): every stream's long
    /// granules take the Huffman region split of fewest bits of the 128 (the same values,
    /// fewer bits — `crate::huffman::refine_regions`); `true` keeps design 08 §5.3's fixed
    /// rule (the bytes of main before E-94b). Default `false`; both builds, not an experiment
    /// value.
    pub no_region_search: bool,
    /// S-56 (design 16 §1.3.1): a bound on how far `tonality = pred_mdct` loosens the mid
    /// band (partitions centred in 600–3500 Hz) against the base tonality — `None` (the
    /// default) or `Some(PmCap::TbFloor(δ×10 ∈ {1, 2}))` / `Some(PmCap::NoiseCap(κ dB ∈ {1,
    /// 3}))`. Other values, another tonality or the fast model: `Feature::PmCap`. An
    /// explicit value needs `experiments` ([`Overrides::is_experiment`]); task E-33 (D-0277):
    /// the CBR 128 default fills `TbFloor(2)` through [`RateTable::Auto`] in both builds.
    #[doc(hidden)]
    pub pm_cap: Option<crate::PmCap>,
    /// S-58 (design 16 §1.3.2): switch `pred_mdct` off in dense-mix granules — `None` (the
    /// default) or `Some(PmGate)`. Needs `pred_mdct` (explicit or the rate table's) on the
    /// reference model; others: [`Feature::PmGate`]. Only with the `experiments` feature.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub pm_gate: Option<crate::PmGate>,
    /// 12 §3.2.3 C49 (S-61): what S2 (`gain_ms_split` weighted, the effective value after
    /// the rate table) weighs a unit by — `Lines` (the default), `Depth(2|3)`, `Demand`.
    /// Others, or without a weighted split: [`Feature::MsSideShare`].
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub ms_split_weight: crate::stereo::MsSplitWeight,
    /// 12 §3.2.3 C50 (S-61): the M unit's mask raise in dB on long sfb 18–20 of M/S frames
    /// — 0 (the default), 3 or 6. Others: [`Feature::MsSideShare`].
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub ms_hf_margin_db: u8,
    /// S-59 (design 16 §4.2.1): the `hf_cap` attack guard — `None` (the default) or
    /// `Some(n)`, `n ∈ 0..=2`: a START/SHORT/STOP granule and the granules within `n` of one
    /// take the ISO absolute threshold instead of the `ath_shape` cap (a no-op without a
    /// cap); `Some(3)` SHORT granules only, `Some(4)` START/STOP only (ES round 2). Other `n`,
    /// the fast model or `temporal_post`: `Feature::HfCapGuard`. An explicit value needs
    /// `experiments` ([`Overrides::is_experiment`]); task E-36 (D-0290): the CBR 192 default
    /// fills `Some(0)` through [`RateTable::Auto`] in both builds.
    #[doc(hidden)]
    pub hf_cap_attack_guard: Option<u8>,
    /// S-59 ES round 3: the guarded granules' floor — 0 (the default) the ISO table, else
    /// `HfCap(H)`, `H ∈ {15, 20}` (a softer cap). Only with a guard; others:
    /// [`Feature::HfCapGuard`].
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub hf_cap_attack_guard_h: u8,
    /// S-57 (design 11 §2.6.11): the C29 tonal guard — `None` (the default) or
    /// `Some(HfTonalGuard { kind, db })`. Needs C29 (`attack_pre_gate_hf`, explicit or the
    /// rate table's) and, for the flatness kinds, the reference model; others:
    /// [`Feature::HfTonalGuard`].
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub attack_hf_tonal_guard: Option<crate::blocks::HfTonalGuard>,
    /// C39 of design 09 §6.13.1 (S-55): the gain–scalefactor shift `Δ` ∈ 0..=6 (0 = off) —
    /// long granules start the gain search from `(gg0 − Δ, sf_b − ⌊Δ/g⌋)`. Other values or
    /// outside the α combinations: `Feature::BandFloor`. An explicit value other than 0
    /// needs `experiments` ([`Overrides::is_experiment`]); task E-31 (D-0264): the CBR 160
    /// stereo default fills 4 through [`RateTable::Auto`] in both builds.
    #[doc(hidden)]
    pub gg_shift: u8,
    /// C40 of design 09 §6.13.2 (S-55): energy-matched rounding of long sfb 13–20, `θ` in
    /// tenths of a dB — 0 = off, 5 or 10. Other values or outside the α combinations:
    /// `Feature::BandFloor`. An explicit value other than 0 needs `experiments`
    /// ([`Overrides::is_experiment`]); task E-33 (D-0277): the CBR 128 default fills 10
    /// through [`RateTable::Auto`] in both builds — [`Overrides::no_energy_match`] turns it
    /// off.
    #[doc(hidden)]
    pub energy_match: u8,
    /// No C40 at all (D-0266 ②: C40 stays one setting away from off): the CBR 128 default
    /// does not fill [`Overrides::energy_match`] and an explicit value is ignored. Default
    /// `false`; both builds, not an experiment value (like [`Overrides::no_lowpass`]).
    pub no_energy_match: bool,
    /// C28 of design 09 §6.10.3 (S-47): the shaping of SHORT granules — `None` (the
    /// default: the same α as long, [`Overrides::quant_shape`]) or `Some(shape)` with
    /// `shape` ∈ {`Mask`, `None` (α 0), `Partial { eighths ∈ 1..=7 }`} (`Auto` and other
    /// eighths: [`Feature::QuantShapeRange`]). Only where 09 §6.10 allows α (else
    /// [`Feature::QuantShapeCombo`] / [`Feature::QuantShapeLsf`]). Only with the
    /// `experiments` feature.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub quant_shape_short: Option<QuantShape>,
    /// C30 ① of design 11 §3.1 (S-50): the spill of an attack to the next block asks
    /// `j ≥ J_PM + 6` (a STOP window's zero head) instead of `j ≥ J_PM`. `false` = today.
    /// Only with the `experiments` feature.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub attack_cover_stop: bool,
    /// C30 ② of design 11 §7.2.1 (S-50): SHORT `subblock_gain` from the windows' noise
    /// targets instead of their energies. `false` = today. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub sbg_target: bool,
    /// C30 ②b of design 11 §7.2.1 (S-50, ES rounds 2–3): `subblock_gain` steps (12 dB each,
    /// −2..=3) added to the SHORT windows before the loudest one ("온셋 앞 창") on top of
    /// the window-gain rule, the result clamped to 0..=7 (negative = coarser). 0 = the
    /// default. Out of range: [`Feature::QuantShapeRange`]. An explicit value needs the
    /// `experiments` feature; the [`RateTable`] 96 segment fills in −1 (E-26) while left at 0.
    pub sbg_pre_boost: i8,
    /// C31 of design 10 §4.8.7 (S-51): the draw strength gate of the 10 §4.8 rule in dB —
    /// 0 = off (today), 20 / 25 / 30 = a run of non-NORMAL frames draws only when one of its
    /// granules' (b2) ratio (full band, or the C29 high band when on) exceeds it. Other
    /// values, or a value without a `Rule` draw: [`Feature::ShortDrawRule`]. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub short_draw_gate_db: u8,
    /// C34 (a) of design 10 §4.8.8 (S-52): the START granule's weight in the 10 §4.8 rule in
    /// eighths of a SHORT granule — 0 = today, 1..=8 (other values:
    /// [`Feature::ShortDrawRule`]). Without a `Rule` draw (after the rate table) it does
    /// nothing. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub short_draw_start: u8,
    /// C34 (b) of design 11 §3.2 (S-52, "`attack_run_cap = 1`"): the spill of an attack to the
    /// next block asks `j ≥ 12` — an onset in the granule's first two thirds ends the run
    /// with a STOP. `false` = today. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub attack_run_onset: bool,
    /// C29 of design 11 §2.6.10 (S-47): the high-band OR leg of the (b2) pre-gate —
    /// `None` (the default) or `Some(PreGateHf { band, db })` (`db` ∈ {15, 20}, else
    /// [`Feature::AttackGateRange`]). No effect while `attack_pre_gate_db` is off. An
    /// explicit value needs the `experiments` feature; the [`RateTable`] 128 segment fills
    /// in `Some(PreGateHf { Above6k, 15 })` (E-22) while left at `None`.
    pub attack_pre_gate_hf: Option<crate::blocks::PreGateHf>,
    /// Defaults by bitrate segment (design 09 §6.11.2, D-0193 ② "비트레이트별 채택"; task
    /// E-21): [`RateTable::Auto`] (the default) or [`RateTable::Off`] (one set of defaults
    /// at every rate — the bytes before E-21). See [`RateTable`] for the segments and how
    /// explicit values take precedence.
    pub rate_table: RateTable,
    /// The calibration knob of design 17 §10.9 (task E-11b): `Some(L)` replaces the noise
    /// target `L_v` of the VBR step with `L` (1/1024 octave of noise power); `None` (the
    /// default) = `L_V[v]`. No effect on CBR. Only with `experiments`; not an experiment
    /// value for the VBR path check (it is the value the calibration task sweeps).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub vbr_l: Option<i32>,
    /// 17 §10.12 C44 (S-60): the reference of the VBR gain — `Max` (the default, today's
    /// bytes), `Quantile(75)`, `EnergyMean` or `Loop(t)`, `t ∈ 1..=8`. VBR/ABR only; like
    /// `vbr_l` not an experiment value for the VBR path check. Others: [`Feature::VbrRef`].
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub vbr_ref: crate::VbrRef,
    /// Task E-37 (counterfactual): the caps of the `Loop(t)` move — coarser `≤ coarse ∈ 0..=2`,
    /// finer `≤ fine ∈ 1..=2`; the default `{2, 2}` is S-60's loop (same bytes). Needs
    /// `vbr_ref = Loop(_)`; others: [`Feature::VbrRef`].
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub vbr_ref_cap: crate::LoopCap,
    /// S-62 (17 §10.12.1): the C44 loop's dense-mix guard — `None` (the default) or
    /// `Some(DenseGuard { lo, sep })`. Needs `vbr_ref = Loop(_)` on a VBR stream (not ABR);
    /// others: [`Feature::VbrRef`].
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub vbr_ref_dense: Option<crate::DenseGuard>,
    /// 17 §10.13 C45 (S-60): `ΔL ∈ {0, 384, 768}` for the SHORT granules and the STOP after
    /// them (VBR/ABR only; 0 the default). Others: [`Feature::VbrRef`].
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub vbr_short_dl: u16,
    /// Task E-38 (counterfactual of C43, D-0294 ③): `ΔL_mono` — added to the VBR step's
    /// noise target `L` (after `vbr_l`) of a **mono** stream only; 0 (the default) = the
    /// step's mono column `L_V_MONO[v]` (task E-44: V6 −495; task E-48: V7 −495; others 0), a value other than
    /// 0 takes the column's place. VBR only, `|ΔL| ≤ 4096`; others: [`Feature::VbrRef`].
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub vbr_l_mono: i32,
    /// Task E-38 (counterfactual of C43): a **mono** VBR stream takes the segment key of
    /// the table before E-35 (`crate::vbr::SEG_V_E34`: V4 → 112, V6 → 80); stereo keeps
    /// [`crate::SEG_V`]. `false` (the default) = today. VBR only; others: [`Feature::VbrRef`].
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub vbr_mono_seg_old: bool,
    /// S-63 (design 17 §10.15 (가), C52): the segment key of VBR **V1** — 0 (the default) =
    /// [`crate::SEG_V`] (160), 192 = the 192 key (band row, B4·S2·C29 of 192). VBR only;
    /// others: `Feature::VbrRef`. Task E-52: both builds (the V1 two-pass default sets it
    /// on its own copy, [`encode_to_vec`]); a caller's own value needs `experiments`.
    #[doc(hidden)]
    pub vbr_seg_v1: u16,
    /// S-63 (17 §10.15 (나)): a VBR stream whose segment key is 192 takes T-123 `dhgr`'s
    /// C39 + C41 + g0 (not C46 — a CBR reservoir rule, 17 §10.3). `false` (the default) =
    /// today. Needs that key (V1 with `vbr_seg_v1 = 192`); others: `Feature::VbrRef`.
    /// Task E-52: both builds, as `vbr_seg_v1`.
    #[doc(hidden)]
    pub vbr_dhgr: bool,
    /// S-65 (design 17 §10.17, C48b): the per-frame `L` schedule of the quality-assured
    /// VBR's second pass — `None` (the default) = today. VBR only (not ABR), a valid
    /// schedule; others: [`Feature::VbrRef`].
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub vbr_l_schedule: Option<crate::vbr::LSchedule>,
    /// S-64 (design 17 §10.16, C43-G2): a stereo VBR stream's `L` moves by the M/S rule's
    /// share — `None` (the default) = today. VBR **V6** only (17 §10.16: V4's stereo share
    /// is on hold, D-0310 ③); others: [`Feature::VbrRef`].
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub vbr_l_ms_slope: Option<crate::vbr::MsSlope>,
    /// S-64 side cell (R-40 G4): a VBR stream leaves out the C29 fill of its segment
    /// (`attack_pre_gate_hf` stays off). `false` (the default) = today. VBR only; others:
    /// [`Feature::VbrRef`].
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub vbr_c29_off: bool,
    /// ABR control diagnosis knobs (task E-34, D-0280 ③): the integral gain `K`, the λ₀
    /// window and the start schedule of design 17 §3.2·§3.4 — see `crate::AbrKnobs`. The
    /// default is the E-11c control. No effect on CBR/VBR; a value out of range is
    /// `Feature::AbrKnobRange`. Not an experiment value for the ABR path check (the
    /// diagnosis sweeps it). Task E-42 (D-0306 ①): the field exists in both builds — the ABR
    /// 96·192 segment fills w4 (`ABR_W4_KNOBS`) through [`RateTable::Auto`] while it holds
    /// the default ([`Overrides::no_abr_w4`] keeps it out); a value other than the default
    /// needs `experiments` (D-0138 ①).
    #[doc(hidden)]
    pub abr_knobs: crate::abr::AbrKnobs,
    /// Task E-40 ① (counterfactual of C40's cut of the SHORT draw, D-0300 ③): no C40 in
    /// any granule of a frame that holds a non-NORMAL granule (START, SHORT or STOP — the
    /// bits C40 would add there go to the frame's later granules or the reservoir as
    /// without C40). `false` (the default) = today; no effect without C40.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub em_off_switch: bool,
    /// Task E-40 ②: the 10 §4.8 SHORT draw (r3 `Rule`) reads `q + e` instead of `q` — `e`
    /// the bytes C40 took from the reservoir, as if they had been saved (`q + e ≤ Q_max`);
    /// the drawn budget stays within `8·(q + S)`. 0 (the default) = today; 1 = `e` counts
    /// C40's bytes since the last SHORT-class frame (reset by its draw); 2 = `e` is the
    /// shadow reservoir gap — every C40 byte so far, kept across draws, less what a draw
    /// could not take (the `8·(q + S)` clamp) and capped at `Q_max − q`. No effect without
    /// C40 or without a `Rule` draw; other values: [`Feature::BandFloor`].
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub em_draw_floor: u8,
    /// Task E-40 ③ (a guard form, not a counterfactual): no C40 in a frame when SHORT
    /// granules make up at least this many percent of the granules of the last
    /// `crate::encoder::EM_DENSE_FRAMES` frames (this one included) — block types only, no
    /// PE (D-0030). 0 (the default) = off; 1..=50, others: [`Feature::BandFloor`].
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub em_dense_gate: u8,
    /// Task E-40 ④ (a guard form): no C40 in a frame whose reservoir at the start `q` is
    /// below `⌊Q_max·g/8⌋` — C40 takes no slack until the reservoir holds that much (the
    /// stream start and after deep draws). Inputs `q`, `Q_max` only (D-0030). 0 (the
    /// default) = off; 1..=8, others: `Feature::BandFloor`. Task E-43 (D-0310): the field
    /// exists in both builds — the CBR 96 default fills 1 (T-138 G1a) through
    /// [`RateTable::Auto`] ([`Overrides::no_96_bundle`] keeps it out); an explicit value
    /// other than 0 needs `experiments` (D-0138 ①).
    #[doc(hidden)]
    pub em_resv_gate: u8,
    /// Task E-43 (D-0266 ② form: the default stays one setting away from off): the CBR 96
    /// segment does not fill T-138 G1a (PDG — Ⓟ+a2, C39, C40 — and the C40 reservoir gate);
    /// the bytes of T-138 Ⓝ (`96-n`). Default `false`; both builds, not an experiment value.
    pub no_96_bundle: bool,
    /// Task E-44 (D-0307 ④·D-0316; the D-0266 ② form): VBR keeps the noise targets before
    /// E-44 ([`crate::vbr::L_V_E43`]: V6 −2219 and no mono column `L_V_MONO`) — the V6
    /// bytes of main after E-43 (T-135 Ⓝ) — since E-47 it also leaves out V6's C44 row
    /// ([`Self::no_v6_c44`]), so the promise holds. Other steps, CBR and ABR are unchanged
    /// either way. Default `false`; both builds, not an experiment value.
    pub no_v6_mono_column: bool,
    /// Task E-48 (C53, R-43 A96, D-0321 ⑤·D-0323; the D-0266 ② form): VBR V7 keeps its
    /// segment key before E-48 ([`crate::vbr::SEG_V7_OFF`] 64 — LSF 24 kHz, 11.3 kHz band)
    /// and noise target ([`crate::vbr::L_V_E47`]`[7]`) — the V7 bytes of main before E-48.
    /// Other steps, CBR and ABR are unchanged either way. Default `false`; both builds, not
    /// an experiment value.
    pub no_v7_seg96: bool,
    /// Task E-47 (D-0321 ②; the D-0266 ② form): VBR **V4** leaves out its C44 default
    /// (`crate::vbr::C44_V` row 4 — T-145 `c1`, the loop with caps 1/2 + C45 768 and its
    /// calibrated `L`) — the V4 bytes of main after E-44. Default `false`; both builds, not
    /// an experiment value.
    pub no_v4_c44: bool,
    /// Task E-47 (D-0316 ③): VBR **V6** leaves out its C44 default (`crate::vbr::C44_V`
    /// row 6 — T-140 `cd40`, the loop + C45 768 + the dense guard `lo:40` and its calibrated
    /// `L`) — the V6 bytes of main after E-44 (the mono column stays). Default `false`; both
    /// builds, not an experiment value.
    pub no_v6_c44: bool,
    /// Task E-49 (D-0324 ③·D-0326·D-0328; the D-0266 ② form): a mono CBR stream does not take
    /// the stereo bundle of its key in `MONO_BUNDLE_KEY` (mono 64 → 128, 80 → 160, 96 → 192
    /// without ATH −6 and PDG96, 112 → 128) — the mono 64·80·96·112 bytes of main before E-49 (T-147/T-148 Ⓝ). Other rates, stereo,
    /// ABR and VBR are unchanged either way. Default `false`; both builds, not an experiment
    /// value.
    pub no_mono_bundle_key: bool,
    /// Task E-51 (D-0335 ④·D-0341; the D-0266 ② form): VBR V3·V4·V7·V8·V9 leave out their
    /// [`crate::vbr::VBR_T155`] row (key, C44 knobs, `L`, mono column, V9's stereo lowpass) —
    /// the bytes of those steps on main before E-51 (V3·V4 on the 128 key, V4 with its
    /// `crate::vbr::C44_V` row). V0–V2, V5, V6, CBR and ABR are unchanged either way.
    /// Default `false`; both builds, not an experiment value.
    pub no_vbr_t155: bool,
    /// Task E-55 (D-0349 ②·D-0350; the D-0266 ② form): VBR **V5** leaves out its
    /// [`crate::vbr::VBR_T155`] row (T-158 `F″`: cd40 knobs, `L` −2895, mono column −495, kbps
    /// floor guard `ρ` 2 %) — the V5 bytes of main before E-55. Other steps, CBR and ABR are
    /// unchanged either way. Default `false`; both builds, not an experiment value.
    pub no_v5_t158: bool,
    /// Task E-39 (D-0291 ③·D-0294 ④, ES): ABR `N` takes [`RateTable::Auto`]'s fills of the
    /// CBR rate `crate::abr::inherit_kbps``(N)` — the nearest of {96, 128, 160, 192, 256},
    /// ties down — including the caller-mode rows (C39·C41·g0 at 160/192, `d33pg` and C33's
    /// band at 128, `CMpA` at 256), on an MPEG-1 stream (32/44.1/48 kHz) only. Left out:
    /// the CBR slot/reservoir rules (r3, C46) and S2's budget split (the caller's values
    /// stay; VBR/ABR reset them anyway, 17 §10.3). The stream rate, the band table row, the
    /// `ns_profile` row and `R_sel` stay on ABR's own key `⌊N⌋_tab`. `false` (the default)
    /// = the E-11c bytes; no effect on CBR/VBR. Not an experiment value for the ABR path
    /// check (as [`Overrides::abr_knobs`]). Task E-42 (D-0306 ①): the field exists in both
    /// builds — the ABR 96·192 segment fills `true` through [`RateTable::Auto`]
    /// ([`Overrides::no_abr_inherit`] keeps it out); an explicit `true` elsewhere needs
    /// `experiments` (D-0138 ①).
    #[doc(hidden)]
    pub abr_inherit_segment: bool,
    /// Task E-42 (D-0266 ② form: the default stays one setting away from off): the ABR
    /// 96·192 segment does not fill [`Overrides::abr_inherit_segment`] (the E-11c fills of
    /// ABR's own key). Default `false`; both builds, not an experiment value.
    pub no_abr_inherit: bool,
    /// Task E-42 (D-0266 ② form): the ABR 96·192 segment does not fill
    /// [`Overrides::abr_knobs`] (the E-11c control). Default `false`; both builds, not an
    /// experiment value.
    pub no_abr_w4: bool,
    /// Task E-50 (D-0322 ②, D-0266 ② form): the ABR 128·160 segment fills none of its
    /// `ABR_SEG_FILL` row — no inheritance, the E-11c knobs, no G2 guard (the pre-E-50
    /// bytes). Default `false`; both builds, not an experiment value.
    pub no_abr_d2_128_160: bool,
    /// Task E-62 (C65, D-0369, D-0266 ② form): the ABR 128 row does not take its M/S
    /// correlation rule (`ABR128_MS_CORR`) — the ABR 128 bytes of main before E-62. Other
    /// rates, CBR and VBR are unchanged either way. Default `false`; both builds, not an
    /// experiment value.
    pub no_abr_ms_corr: bool,
    /// Task E-73 (C65, D-0396, D-0266 ② form): the CBR 128 row does not take its M/S
    /// correlation rule and guards (`CBR_MS_CORR`) — the CBR 128 bytes of main before E-73.
    /// Other rates, ABR and VBR are unchanged either way. Default `false`; both builds, not an
    /// experiment value.
    pub no_cbr_ms_corr: bool,
    /// Task E-52 (C52 `G10`, D-0336·D-0344, D-0266 ② form): VBR V1 in [`encode_to_vec`] codes
    /// once — the AD first pass alone (the pre-E-52 bytes) — instead of the first pass, the
    /// item `L` from its rate ([`crate::gk_v1_item_l`]) and the second pass at that `L`.
    /// Default `false`; both builds, not an experiment value. The streaming [`Encoder`]
    /// always codes once (it does not keep the input), as with this switch on.
    pub no_vbr_v1_gk: bool,
    /// Task E-83 (T-177 Ⓖ, D-0437, D-0266 ② form): VBR V4 keeps the T-155 row alone (the
    /// bytes of main before E-83) instead of its default bundle — one-pass G-k
    /// ([`crate::vbr::GK_V4`]) and the C68 high-band keep ([`crate::elastic::V4_EL`]) at the
    /// base `L` [`crate::vbr::GK_V4_L_PRIME`]. Default `false`; both builds, not an experiment
    /// value. No effect on other steps, ABR, CBR or LSF streams.
    pub no_vbr_v4_gk: bool,
    /// Task E-89 (C70, D-0469, D-0266 ② form): CBR 256 and VBR V2 keep main's bytes before
    /// E-89 instead of their default sfb 21 noise target and start-gain pull
    /// (`HF21_DEFAULT`). Default `false`; both builds, not an experiment value. No effect on
    /// other rates, steps, ABR or LSF streams.
    pub no_hf21: bool,
    /// Task E-90 (C71, D-0470, D-0266 ② form): CBR 112 and 128 keep main's bytes before E-90
    /// instead of their default near-threshold rescue of sfb 17–20 (`RESCUE_DEFAULT`).
    /// Default `false`; both builds, not an experiment value. No effect on other rates, VBR,
    /// ABR or LSF streams.
    pub no_rescue: bool,
    /// Task E-91 (D-0471, D-0266 ② form): VBR V2 keeps main's bytes before E-91 instead of its
    /// default all3 bundle (`v2_all3_engaged`: one-pass G-k [`crate::vbr::GK_V2`] at
    /// `L′` [`crate::vbr::GK_V2_L_PRIME`], the C72 reservoir hold [`crate::vbr::V2_HOLD`] and
    /// the C71 rescue of `RESCUE_DEFAULT`'s values). Default `false`; both builds, not an
    /// experiment value. No effect on other steps, CBR, ABR or LSF streams (V2's C70 of
    /// `HF21_DEFAULT` has its own switch).
    pub no_v2_all3: bool,
    /// Task E-93 (C74, D-0475, D-0266 ② form): VBR V0, V2 and V4 keep main's bytes before
    /// E-93 instead of their default high-band hold (`HF_KEEP_DEFAULT`). Default `false`;
    /// both builds, not an experiment value. No effect on other steps, CBR, ABR or LSF streams.
    pub no_hf_keep: bool,
    /// Task E-95 (C102, D-0513, D-0266 ② form): VBR V2 keeps main's bytes before E-95 instead
    /// of its default SHORT-granule noise target (`V2_SHORT_DL`). Default `false`; both
    /// builds, not an experiment value. No effect on other steps, CBR, ABR or LSF streams.
    pub no_short_dl: bool,
    /// Task E-96 (QC, D-0560, D-0266 ② form): CBR 320 keeps main's bytes before E-96 instead
    /// of its default attack and high-band bundle (`C320_QC`). Default `false`; both builds,
    /// not an experiment value. No effect on other rates, VBR, ABR, mono or LSF streams.
    pub no_c320_qc: bool,
    /// Task E-97 (`s40`, D-0633, D-0266 ② form): CBR 320 keeps main's bytes before E-97 (the
    /// `C320_QC` default alone) instead of its bit-split and band bundle (`C320_S40`).
    /// Default `false`; both builds, not an experiment value. [`Self::no_c320_qc`] turns it off
    /// too (the bytes before E-96). No effect on other rates, VBR, ABR, mono or LSF streams.
    pub no_c320_s40: bool,
    /// Task E-60 (C66 N50, D-0359, D-0266 ② form): the V1 G-k first pass codes the whole item
    /// and the second replays its small model tape (E-59, the bytes of main before E-60)
    /// instead of the light first pass ([`crate::GK_V1_LIGHT_F`] % of the item in segments of
    /// at most [`crate::GK_V1_LIGHT_S`] s, `k̂` → the item `L` at [`crate::GK_V1_L_PRIME_F`]).
    /// Default `false`; both builds, not an experiment value. No effect off the V1 G-k path.
    pub no_v1_light: bool,
    /// Task E-70 (C66 `short@12`, D-0389, D-0266 ② form): the V1 light first pass runs on
    /// every item — the N50 bytes of main before E-70 — instead of only on items of at least
    /// [`crate::GK_V1_SHORT_S`] s (shorter items take the whole-item first pass and its small
    /// tape, the [`Overrides::no_v1_light`] bytes). Default `false`; both builds, not an
    /// experiment value. No effect with `no_v1_light` or off the V1 G-k path.
    pub no_v1_short_guard: bool,
    /// Task E-41 ① (counterfactual of C51 at 128·160, D-0306 ②): the cells of
    /// [`Overrides::abr_inherit_segment`]'s fill **not** to inherit — a bit set of
    /// [`crate::abr::inherit_cell`]. An excluded cell keeps the value the ABR stream has with
    /// the knob off (its own `⌊N⌋_tab` fill), not the CBR default. 0 (the default) = every
    /// cell inherited (the E-39 bytes); [`crate::abr::inherit_cell::ALL`] = the knob-off
    /// bytes. No effect without `abr_inherit_segment`; bits outside `ALL`:
    /// [`Feature::AbrKnobRange`].
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub abr_inherit_exclude: u16,
    /// Task E-41 ② (rate counterfactual, D-0306 ②): every ABR frame is coded as the λ₀ CBR
    /// frame at `i_cbr` — the smallest bitrate index at or above the target (`N` itself on a
    /// table rate), no padding, with the reservoir — so the stream takes the CBR frame
    /// budgets of that rate while the rest (the inherited bundle, ABR's own fills and
    /// 17 §10.3 resets, the Xing tag) stays. `false` (the default) = the E-11c control.
    /// ABR only; no effect on CBR/VBR.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub abr_cbr_budget: bool,
    /// Task E-41 ②′ (rate counterfactual on the ABR path itself, D-0306 ②): the ABR
    /// control's target `R_t` is `N·p/1000` while everything keyed on `N` stays — the
    /// inherited bundle (`inherit_kbps(N)`), the segment key, the λ₀ CBR index, the tag. The
    /// measurement tunes `p` per item until the file is the CBR file's size (unlike moving
    /// `N`, which moves the bundle — T-137 (ⅱ)). 0 (the default) and 1000 = the E-11c
    /// control; 500..=2000, others: [`Feature::AbrKnobRange`]. ABR only.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub abr_target_permille: u16,
    /// Task E-45 (a)·(c) (counterfactual of the 'ABR path' share, D-0308): on an ABR stream
    /// (with [`Overrides::abr_inherit_segment`]: of the inherited rate), keep the CBR value of the 17 §10.3
    /// resets named by the bits of [`crate::abr::keep_reset`] — `R3` the SHORT draw (r3,
    /// C46 at 192), `S2` S2's budget split — instead of resetting them. The SHORT draw is a
    /// CBR outer-layer rule, so it acts only on the λ₀ CBR frames: the `R3` bit is also
    /// counterfactual (c) ('the λ₀ frames take the SHORT draw'). Without the inheritance it
    /// keeps ABR's own-key fill (r3/S2 at 128·160 stereo too). 0 (the default) = the E-11c/
    /// E-39 bytes. ABR only; bits outside `ALL`:
    /// [`Feature::AbrKnobRange`].
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub abr_keep_reset: u8,
    /// Task E-45 G1 (rate guard prototype, D-0308; block type and frame number only, no PE —
    /// D-0030): in the first `W + M` frames of the stream (`W` the λ₀ frames of
    /// [`Overrides::abr_knobs`], `M` this value) an active ABR VBR frame whose noise-target
    /// pass fits below `i_cbr`'s slots is coded again as a CBR frame at `i_cbr` (the frame's
    /// bitrate index ≥ `i_cbr`). 0 (the default) = off; 1..=64, others:
    /// [`Feature::AbrKnobRange`]. ABR only.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub abr_guard_head: u8,
    /// Task E-45 G2: an ABR VBR frame holding a SHORT granule is coded at `L_f − 384·d` (`d`
    /// global-gain steps finer), `d` this value. 0 (the default) = off; 1..=4, others:
    /// `Feature::AbrKnobRange`. ABR only. Task E-50 (D-0322 ②): the field exists in both
    /// builds — the ABR 128·160 segment fills `d = 2` through [`RateTable::Auto`] while it
    /// holds 0 (`ABR_SEG_FILL`; [`Overrides::no_abr_d2_128_160`] keeps it out); a value other
    /// than 0 needs `experiments` (D-0138 ①).
    #[doc(hidden)]
    pub abr_guard_short: u8,
    /// Task E-45 G3: inside the start schedule's boost window (the first `N` controlled
    /// active frames of [`Overrides::abr_knobs`]), while the running active rate is more
    /// than `e_min` below the target, a frame's error enters the integral as `min(e, 0)` (`L`
    /// cannot rise) — `e_min` this value in percent. 0 (the default) = off; 1..=100,
    /// others: [`Feature::AbrKnobRange`]. ABR only.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub abr_guard_emin: u8,
}

/// Defaults that depend on the bitrate segment (design 09 §6.11.2; task E-21).
///
/// [`RateTable::Auto`] fills the segment's values into the fields that are still at their
/// [`Overrides::DEFAULT`] value; a field set to any other value keeps it. Today one segment
/// is measured (D-0211 ②, T-75 B4 128 +3.2 [+2.1, +4.2]): **[`Preset::Normal`], CBR
/// 128 kbit/s at a 44.1 or 48 kHz stream rate with two channels** takes
/// - [`Overrides::sf_smooth`] = [`SfSmooth::Scfsi`]` { margin_tenths: 30 }`,
/// - [`Overrides::sf_repr`] = [`SfRepr::Bits`],
/// - [`Overrides::ns_profile`] = [`NsProfile::Table`]`(`[`crate::NsScale::Full`]`)`,
/// - [`Overrides::ath_offset_db`] = −6;
///
/// and, on the [`Outer::Draw`] outer layer (D-0216 ④, T-77 ② branch, task E-22),
/// - [`Overrides::short_reservoir_draw`] = [`ShortReservoirDraw::Rule`]` { ρ 4, κ 4, stop 0,
///   σ 1, keep 0, target }` (S-45 r3, design 10 §4.8),
/// - [`Overrides::attack_pre_gate_hf`] = `Some(PreGateHf { HfBand::Above6k, 15 })` (C29,
///   design 11 §2.6.10).
///
/// The S2 segment (D-0221 ④, T-73 ⑦ "R1 v2", task E-23) — [`Preset::Normal`], CBR **128 or
/// 64** at a 44.1 or 48 kHz stream rate (64 therefore only with the input rate kept, e.g.
/// [`RateSelect::Input`]) with two channels, on the [`Outer::Draw`] outer layer — takes
/// - [`Overrides::ms_stereo`] = [`MsStereo::MsAlways`],
/// - [`Overrides::gain_ms_split`] = [`crate::GainMsSplit::AudibleCapped`] (not while an
///   explicit S1 `ms_bit_shift` is set — the two splits refuse each other).
///
/// The 96 segment (D-0229, T-82 ④, task E-25) — [`Preset::Normal`], CBR **96**, two
/// channels, a 44.1 or 48 kHz input with the default output rate [`RateSelect::Auto`], the
/// gain search on the [`Outer::Draw`] outer layer — is coded at a **32 kHz** stream rate
/// (MPEG-1, the built-in resampler; [`EncoderConfig::stream_sample_rate`]) and takes the B4
/// values above and the S2 values above; since T-88 Ⓑ² (D-0237, task E-26) also the r3 /
/// C29 values above, [`Overrides::sbg_pre_boost`] = −1 (C30 ②b) and a 15 100 Hz lowpass
/// ([`EncoderConfig::lowpass_hz`], while `None` and without `no_lowpass`). An explicit
/// output rate ([`RateSelect::Input`], [`RateSelect::Fixed`], [`RateSelect::Recommended`]) is
/// outside it.
///
/// The mono 32 segment (D-0238, T-87 ⓗL, task E-27) — [`Preset::Normal`], CBR **32**, one
/// channel, a 44.1 or 48 kHz input with the default output rate [`RateSelect::Auto`], the
/// gain search on the [`Outer::Draw`] outer layer — is coded at **half** the input rate
/// (22.05/24 kHz, MPEG-2 LSF, the built-in resampler) and takes
/// [`Overrides::lsf_quant`] = [`crate::LsfQuant::GainLowRate`] (not with an explicit
/// `hf_hole_fill`). An explicit output rate is outside it.
///
/// The 192 segment (D-0290, T-123 `dhgr`, task E-36) — [`Preset::Normal`], CBR **192** (the
/// caller's mode), a 44.1 or 48 kHz stream, one or two channels — takes C39
/// ([`Overrides::gg_shift`] = 4), C41 ([`Overrides::ath_shape`] = `HfCap(10)`), the S-59
/// attack guard ([`Overrides::hf_cap_attack_guard`] = `Some(0)`) and, on the [`Outer::Draw`]
/// outer layer, C46 ([`Overrides::short_reservoir_draw`] = `Rule { 6, 4, 0, 1, keep 0,
/// target }` in place of r3); stereo 192 keeps the rest of the 128 row above.
///
/// Every other configuration (the fast preset, other mono bitrates, other bitrates, 32 kHz, the LSF rates,
/// ABR, VBR, and the experiment quantisation paths — `Hull`, `IsoLoop`, the flat quantiser)
/// keeps
/// [`Overrides::DEFAULT`] (D-0204: only the measured range). A field holding its
/// `DEFAULT` value cannot be told from an unset one, so to code `SfRepr::Rule` (or any other
/// `DEFAULT` value of these fields) inside the segment, set [`RateTable::Off`] and name the
/// others explicitly. The values are filled before the experiment check: the segment's
/// values need no `experiments` feature there, an explicit one still does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum RateTable {
    /// The measured segments' values (09 §6.11.2) — the default.
    #[default]
    Auto,
    /// [`Overrides::DEFAULT`] at every rate (the bytes before E-21).
    Off,
}

/// The B4 bundle of the 128 segment (D-0211 ②, T-75 `b4` branch flags `--sf-smooth
/// scfsi:30 --sf-repr bits --ns-profile full --ath-offset -6`).
const B4_SF_SMOOTH: SfSmooth = SfSmooth::Scfsi { margin_tenths: 30 };
const B4_SF_REPR: SfRepr = SfRepr::Bits;
const B4_NS_PROFILE: NsProfile = NsProfile::Table(crate::NsScale::Full);
const B4_ATH_OFFSET_DB: i8 = -6;

/// The 128 segment's C27 r3 + C29 `6k:15` (D-0216 ④, T-77 ② branch flags
/// `--short-reservoir-draw rule:4,4,0,1 --attack-pre-gate-hf 6k:15`; task E-22).
const R3_SHORT_DRAW: ShortReservoirDraw = ShortReservoirDraw::Rule(crate::ShortDrawRule {
    rho: 4,
    cap: 4,
    stop: 0,
    repay: 1,
    keep: 0,
    target: true,
});
const C29_PRE_GATE_HF: Option<crate::blocks::PreGateHf> = Some(crate::blocks::PreGateHf {
    band: crate::HfBand::Above6k,
    db: 15,
});

/// The 96 segment's C30 ②b `subblock_gain` pre-window step (T-88 Ⓑ² flag
/// `--sbg-pre-boost -1`, D-0237; task E-26): one step (12 dB) coarser before the loudest
/// SHORT window.
const S32_SBG_PRE_BOOST: i8 = -1;

/// The 96 segment's lowpass (T-88 Ⓑ² flag `--lowpass hz:15100`, C32 of R-29, D-0237; task
/// E-26), filled into [`EncoderConfig::lowpass_hz`] while it is `None`. Not a change of the
/// design 14 table's 32 kHz 96 row: that row still serves the explicit 32 kHz output rates
/// and 32 kHz inputs, which T-88 did not measure.
const S32_LOWPASS_HZ: u32 = 15_100;

/// The S2 segment's T-73 ⑦ "R1 v2" (D-0221 ③④, flags `--gain-ms-split audible-capped
/// --ms always`; task E-23).
const S2_GAIN_MS_SPLIT: crate::stereo::GainMsSplit = crate::stereo::GainMsSplit::AudibleCapped;
const S2_MS_STEREO: MsStereo = MsStereo::MsAlways;

/// Whether `(preset, mode, stream rate, channels)` is the measured S2 segment (D-0221 ④):
/// [`Preset::Normal`], CBR 128 or 64 at an MPEG-1 44.1/48 kHz stream rate (64 only with the
/// input rate kept — the default output of stereo 64 is E-18's LSF half rate), two channels;
/// E-28 (D-0243): and 160·192, where T-91 Ⓒ measured the whole 128 bundle ([`in_b4_segment`]).
const fn in_s2_segment(preset: Preset, mode: RateMode, fs: u32, channels: u8) -> bool {
    matches!(preset, Preset::Normal)
        && matches!(
            mode,
            RateMode::Cbr {
                kbps: 128 | 160 | 192 | 64
            }
        )
        && (fs == 44_100 || fs == 48_000)
        && channels == 2
}

/// Whether `(preset, mode, channels)` with the default output rate's half-rate decision
/// (`lsf_half`: [`RateSelect::Auto`] took a 44.1/48 kHz input to 22.05/24 kHz, MPEG-2 LSF)
/// is the S2 segment's LSF part measured by T-79 (D-0226, task E-24): [`Preset::Normal`],
/// CBR 64, two channels. 48 kbit/s is not in it (T-79: mean below 3, a cumulative
/// candidate).
const fn in_s2_lsf_segment(preset: Preset, mode: RateMode, channels: u8, lsf_half: bool) -> bool {
    lsf_half
        && matches!(preset, Preset::Normal)
        && matches!(mode, RateMode::Cbr { kbps: 64 })
        && channels == 2
}

/// Whether `(preset, mode, stream rate, channels)` with the default output rate's 32 kHz
/// decision (`auto_resampled`: [`RateSelect::Auto`] took a 44.1/48 kHz input to 32 kHz,
/// [`s32_stream_rate`]) is the 96 segment measured by T-82 ④ (D-0229, task E-25):
/// [`Preset::Normal`], CBR 96, two channels.
const fn in_s32_segment(
    preset: Preset,
    mode: RateMode,
    fs: u32,
    channels: u8,
    auto_resampled: bool,
) -> bool {
    auto_resampled
        && fs == S32_RATE
        && matches!(preset, Preset::Normal)
        && matches!(mode, RateMode::Cbr { kbps: 96 })
        && channels == 2
}

/// The LSF stereo segment's quantiser of ⑧ (D-0227, T-81 flag `--lsf-quant gain-low-rate`;
/// task E-20): L1 + α ½ at `R_sel ≤ 64` (19 §8.10).
const LSF_V2_QUANT: crate::LsfQuant = crate::LsfQuant::GainLowRate;

/// Whether `(preset, mode, channels)` with the default output rate's half-rate decision is
/// the LSF stereo segment of ⑧ measured by T-81 (D-0227, task E-20): [`Preset::Normal`], CBR
/// 64 or 48, two channels, `lsf_half` (a 44.1/48 kHz input taken to 22.05/24 kHz).
const fn in_lsf_v2_segment(preset: Preset, mode: RateMode, channels: u8, lsf_half: bool) -> bool {
    lsf_half
        && matches!(preset, Preset::Normal)
        && matches!(mode, RateMode::Cbr { kbps: 64 | 48 })
        && channels == 2
}

/// Whether `(preset, mode, channels)` with the default output rate's half-rate decision
/// (`auto_half`: [`RateSelect::Auto`] took a 44.1/48 kHz input to 22.05/24 kHz) is the mono
/// 32 segment measured by T-87 ⓗL (D-0238, task E-27): [`Preset::Normal`], CBR 32, one
/// channel.
const fn in_m32_segment(preset: Preset, mode: RateMode, channels: u8, auto_half: bool) -> bool {
    auto_half
        && matches!(preset, Preset::Normal)
        && matches!(mode, RateMode::Cbr { kbps: 32 })
        && channels == 1
}

/// Whether `(preset, mode, stream rate, channels)` is the measured B4 segment (D-0211 ②, the
/// 09 §6.11.2 `기본` row = [`Preset::Normal`]): CBR 128 ∧ MPEG-1 44.1/48 kHz ∧ two channels.
/// E-28 (D-0243): CBR 160 and 192 take the same row — T-91 Ⓒ (`--rate-table off` + B4 + r3 +
/// C29 + S2 v2/`MsAlways`, α ½ being `Auto`'s own `k` from 128 up) passed rule A at both on
/// stereo 44.1/48 kHz; mono 160·192 (T-91: 2f 100 either way) and 224…320 stay outside.
const fn in_b4_segment(preset: Preset, mode: RateMode, fs: u32, channels: u8) -> bool {
    matches!(preset, Preset::Normal)
        && matches!(
            mode,
            RateMode::Cbr {
                kbps: 128 | 160 | 192
            }
        )
        && (fs == 44_100 || fs == 48_000)
        && channels == 2
}

/// Whether `(preset, mode, stream rate, channels)` is the B4-only high segment (task E-29,
/// D-0249·D-0251): [`Preset::Normal`] ∧ CBR 256·320 ∧ MPEG-1 44.1/48 kHz ∧ two channels.
/// T-94's `B` branch (B4's four values alone) passed the ceiling rule there; r3, C29 and
/// S2 v2 (the rest of the 128 bundle) are *not* part of it (T-98 diagnosis pending), so this
/// predicate is kept apart from [`in_b4_segment`], which also gates r3/C29 and S2.
const fn in_b4_hi_segment(preset: Preset, mode: RateMode, fs: u32, channels: u8) -> bool {
    matches!(preset, Preset::Normal)
        && matches!(mode, RateMode::Cbr { kbps: 256 | 320 })
        && (fs == 44_100 || fs == 48_000)
        && channels == 2
}

/// C39 of 09 §6.13.1 on the 160 segment (task E-31, D-0264; T-106 `d160` = `--gg-shift 4`).
const C39_GG_SHIFT: u8 = 4;
/// C41 on the 160 segment (task E-31, D-0264; T-107 `h` = `--ath-shape hf-cap:10`).
const C41_ATH_SHAPE: AthShape = AthShape::HfCap(10);

/// Whether `(preset, caller's mode, stream rate, channels)` is the C39 + C41 segment (task
/// E-31, D-0249·D-0264): [`Preset::Normal`] ∧ CBR 160 ∧ MPEG-1 44.1/48 kHz ∧ two channels.
/// T-106 (160 D) and T-107 (160 H) each passed the ceiling judgement against E-28's default
/// there. `mode` is the caller's — a VBR step whose segment key is 160 (V1·V2) is not in it.
const fn in_c39_c41_segment(preset: Preset, mode: RateMode, fs: u32, channels: u8) -> bool {
    matches!(preset, Preset::Normal)
        && matches!(mode, RateMode::Cbr { kbps: 160 })
        && (fs == 44_100 || fs == 48_000)
        && channels == 2
}

/// The 256 stereo segment's ATH offset (task E-30, D-0263 ②: T-104 `CMpA` = B4 with
/// `--ath-offset -12` in place of B4's −6).
const CM256_ATH_OFFSET_DB: i8 = -12;
/// The 256 stereo segment's M/S choice (T-104 `CMpA` flag `--ms always`; task E-30).
const CM256_MS_STEREO: MsStereo = MsStereo::MsAlways;
/// C41 on the 256 stereo segment (task E-32, D-0267 ③: T-110 `h5` = `--ath-shape hf-cap:5`
/// on E-30's default; `hf-cap:10` there is on hold).
const CM256_ATH_SHAPE: AthShape = AthShape::HfCap(5);

/// Whether `(preset, mode, stream rate, channels)` is T-104's CM′+A12 segment (task E-30,
/// D-0249·D-0263): [`Preset::Normal`] ∧ CBR 256 ∧ MPEG-1 44.1/48 kHz ∧ two channels — the 256
/// half of [`in_b4_hi_segment`]. There B4 takes ATH −12, and r3 (without C29) and `MsAlways`
/// are added on the `Draw` outer layer; 320 stays B4 alone (T-101 CM on hold). `mode` is the
/// caller's own (not [`RateMode::segment`]): T-104 measured CBR, so ABR/VBR keep E-29's row.
/// E-32 (D-0267): C41 `HfCap(5)` is added there too, on any outer layer.
const fn in_cm256_segment(preset: Preset, mode: RateMode, fs: u32, channels: u8) -> bool {
    matches!(preset, Preset::Normal)
        && matches!(mode, RateMode::Cbr { kbps: 256 })
        && (fs == 44_100 || fs == 48_000)
        && channels == 2
}

/// The 128 segment's C39 (task E-33, D-0277; T-112 `128-d33pg` flag `--gg-shift 4`).
const D33PG_GG_SHIFT: u8 = 4;
/// The 128 segment's Ⓟ tonality (T-112 `128-d33pg` flag `--tonality pred-mdct`; task E-33).
const D33PG_TONALITY: Tonality = Tonality::PredMdct;
/// The 128 segment's a2 cap (T-112 `128-d33pg` flag `--pm-cap tb:0.2`; task E-33).
const D33PG_PM_CAP: crate::PmCap = crate::PmCap::TbFloor(2);
/// The 128 segment's C40 `θ` (T-112 `128-d33pg` flag `--energy-match 1`, tenths of a dB;
/// task E-33). D-0266 ②: [`Overrides::no_energy_match`] keeps it out.
const D33PG_ENERGY_MATCH: u8 = 10;
/// The 128 segment's C33 lowpass (T-112 `128-d33pg` flag `--lowpass hz:17000`; task E-33),
/// filled into [`EncoderConfig::lowpass_hz`] while it is `None` and without `no_lowpass`.
const D33PG_LOWPASS_HZ: u32 = 17_000;

/// Whether `(preset, caller's mode, stream rate, channels)` is T-112's `128-d33pg` segment
/// (task E-33, D-0277 rule D): [`Preset::Normal`] ∧ CBR 128 ∧ MPEG-1 44.1/48 kHz ∧ one or
/// two channels (T-112's 44 items hold both). `mode` is the caller's own: ABR/VBR whose
/// segment key is 128 (VBR V3) stay as they were.
const fn in_d33pg_segment(preset: Preset, mode: RateMode, fs: u32, channels: u8) -> bool {
    matches!(preset, Preset::Normal)
        && matches!(mode, RateMode::Cbr { kbps: 128 })
        && (fs == 44_100 || fs == 48_000)
        && (channels == 1 || channels == 2)
}

/// The 192 segment's C39 (task E-36, D-0290; T-123 `dhgr` flag `--gg-shift 4`).
const DHGR_GG_SHIFT: u8 = 4;
/// The 192 segment's C41 (T-123 `dhgr` flag `--ath-shape hf-cap:10`; task E-36).
const DHGR_ATH_SHAPE: AthShape = AthShape::HfCap(10);
/// The 192 segment's S-59 attack guard g0 (T-123 `dhgr` flag `--hf-cap-attack-guard n0`,
/// design 16 §4.2.1; task E-36).
const DHGR_HF_CAP_GUARD: u8 = 0;
/// The 192 segment's C46 SHORT draw (T-121 / T-123 `dhgr` flag `--short-reservoir-draw
/// rule:6,4,0,1`, design 10 §4.8; task E-36) — r3 with `ρ` 6.
const DHGR_SHORT_DRAW: ShortReservoirDraw = ShortReservoirDraw::Rule(crate::ShortDrawRule {
    rho: 6,
    cap: 4,
    stop: 0,
    repay: 1,
    keep: 0,
    target: true,
});

/// Whether `(preset, caller's mode, stream rate, channels)` is T-123's `dhgr` segment (task
/// E-36, D-0290 — the D-0249 ceiling judgement passed on the 24 public items, stereo and
/// mono): [`Preset::Normal`] ∧ CBR 192 ∧ MPEG-1 44.1/48 kHz ∧ one or two channels. `mode` is
/// the caller's own: ABR/VBR whose segment key is 192 stay as they were.
const fn in_dhgr_segment(preset: Preset, mode: RateMode, fs: u32, channels: u8) -> bool {
    matches!(preset, Preset::Normal)
        && matches!(mode, RateMode::Cbr { kbps: 192 })
        && (fs == 44_100 || fs == 48_000)
        && (channels == 1 || channels == 2)
}

/// The 96 segment's C39 (task E-43, D-0310; T-138 `96-g1a` = T-112 PDG flag `--gg-shift 4`).
const PDG96_GG_SHIFT: u8 = 4;
/// The 96 segment's Ⓟ tonality (T-138 `96-g1a` flag `--tonality pred-mdct`; task E-43).
const PDG96_TONALITY: Tonality = Tonality::PredMdct;
/// The 96 segment's a2 cap (T-138 `96-g1a` flag `--pm-cap tb:0.2`; task E-43).
const PDG96_PM_CAP: crate::PmCap = crate::PmCap::TbFloor(2);
/// The 96 segment's C40 `θ` (T-138 `96-g1a` flag `--energy-match 1`, tenths of a dB; task
/// E-43).
const PDG96_ENERGY_MATCH: u8 = 10;
/// The 96 segment's C40 reservoir gate (T-138 G1a flag `--em-resv-gate 1`: no C40 in a frame
/// starting with `q < ⌊Q_max/8⌋`, E-40 ④; task E-43).
const PDG96_EM_RESV_GATE: u8 = 1;

/// Whether `(preset, caller's mode, stream rate, channels)` is T-138's `96-g1a` segment
/// (task E-43, D-0307 ③·D-0310 — rule D passed on the 44 items, stereo and mono):
/// [`Preset::Normal`] ∧ CBR 96 (the caller's own mode) ∧ either two channels on the 32 kHz
/// stream [`RateSelect::Auto`] took from a 44.1/48 kHz input ([`in_s32_segment`],
/// `s32_stream_rate`: the `Draw` outer layer), or one channel on a 44.1/48 kHz stream (the
/// default output rate keeps a mono input's rate at 96 — T-138's four mono items). ABR whose
/// inherited CBR rate is 96 (E-42) and VBR whose segment key is 96 stay as they were (not
/// measured, D-0193); a stereo 44.1/48 kHz stream (an explicit output rate), a native 32 kHz
/// input and the LSF streams are not in it either.
const fn in_pdg96_segment(
    preset: Preset,
    mode: RateMode,
    fs: u32,
    channels: u8,
    auto_resampled: bool,
) -> bool {
    let mono = matches!(preset, Preset::Normal)
        && matches!(mode, RateMode::Cbr { kbps: 96 })
        && channels == 1
        && (fs == 44_100 || fs == 48_000);
    mono || in_s32_segment(preset, mode, fs, channels, auto_resampled)
}

/// The ABR 96·192 segment's control (task E-42, D-0306 ①; T-137 `aiw4` flag `--abr-knobs
/// 32:4:256:8` = T-128 w4): `K = 1/32`, λ₀ from 4 CBR frames, start schedule `m = 8` over 256
/// active frames (design 17 §3.2·§3.4).
pub(crate) const ABR_W4_KNOBS: crate::abr::AbrKnobs = crate::abr::AbrKnobs {
    k_1024: 32,
    lambda0_frames: 4,
    boost_frames: 256,
    boost_gain: 8,
};

/// Task E-46 (D-0316 ②): the lowest ABR target of the 96·192 segment ([`in_abr_w4_segment`]);
/// below it (T-141: ABR 80·88 stereo, mono 64 — w4 over-spends the target) ABR keeps the
/// pre-E-42 path (no inheritance, E-11c knobs).
pub(crate) const ABR_W4_MIN_KBPS: u16 = 96;

/// One row of [`ABR_SEG_FILL`]: what an ABR stream whose inherited rate
/// ([`crate::abr::inherit_kbps`]) is `rate` fills through [`RateTable::Auto`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AbrSegFill {
    /// The inherited CBR rate (kbit/s) the row keys on.
    pub rate: u16,
    /// [`Overrides::abr_inherit_segment`] on (E-39's inheritance).
    pub inherit: bool,
    /// [`Overrides::abr_knobs`] = [`ABR_W4_KNOBS`].
    pub w4: bool,
    /// [`Overrides::abr_guard_short`]'s `d` (0 = no G2 guard).
    pub guard_short: u8,
    /// Task E-62 (C65, D-0369): the M/S correlation rule ([`Config::ms_corr`], design 12
    /// §3.2.4) — `None` = none. Off switch [`Overrides::no_abr_ms_corr`].
    pub ms_corr: Option<crate::stereo::MsCorr>,
}

/// Task E-62 (C65 branch A, T-164 `--ms-corr x:10:10`, D-0369): the ABR 128 row's M/S
/// correlation rule — measure `max(ρ̄_n, ρ̄_h)`, `t` 0.10, `h` 0.10, entry run 1.
pub(crate) const ABR128_MS_CORR: crate::stereo::MsCorr = crate::stereo::MsCorr {
    measure: crate::stereo::CorrMeasure::Joint,
    t: 10,
    h: 10,
    k: 1,
};

/// The ABR defaults rate by rate — the one table (task E-50, D-0322 ②; E-42 D-0306 ①):
///
/// | inherited rate | `N` (≥ 96)   | fill | measured | off switch |
/// |---|---|---|---|---|
/// | 96  | 96 ..= 112  | inheritance + w4 | T-137 `aiw4` | [`Overrides::no_abr_inherit`]·[`Overrides::no_abr_w4`] |
/// | 128 | 113 ..= 144 | inheritance + w4 + G2 `d = 2` + M/S correlation [`ABR128_MS_CORR`] | T-146 `d2`, T-164 A | [`Overrides::no_abr_d2_128_160`]; the rule [`Overrides::no_abr_ms_corr`] |
/// | 160 | 145 ..= 176 | inheritance + w4 + G2 `d = 2` | T-146 `d2` | [`Overrides::no_abr_d2_128_160`] |
/// | 192 | 177 ..= 224 | inheritance + w4 | T-137 `aiw4` | [`Overrides::no_abr_inherit`]·[`Overrides::no_abr_w4`] |
///
/// A rate not in the table (256) fills nothing. The streams are those of
/// [`in_abr_w4_segment`].
pub(crate) const ABR_SEG_FILL: [AbrSegFill; 4] = [
    AbrSegFill {
        rate: 96,
        inherit: true,
        w4: true,
        guard_short: 0,
        ms_corr: None,
    },
    AbrSegFill {
        rate: 128,
        inherit: true,
        w4: true,
        guard_short: 2,
        ms_corr: Some(ABR128_MS_CORR),
    },
    AbrSegFill {
        rate: 160,
        inherit: true,
        w4: true,
        guard_short: 2,
        ms_corr: None,
    },
    AbrSegFill {
        rate: 192,
        inherit: true,
        w4: true,
        guard_short: 0,
        ms_corr: None,
    },
];

/// The [`ABR_SEG_FILL`] row of inherited rate `rate`, if any.
pub(crate) const fn abr_seg_fill(rate: u16) -> Option<AbrSegFill> {
    let mut i = 0;
    while i < ABR_SEG_FILL.len() {
        if ABR_SEG_FILL[i].rate == rate {
            return Some(ABR_SEG_FILL[i]);
        }
        i += 1;
    }
    None
}

/// One row of [`CBR_MS_CORR`] (task E-73): a CBR rate's M/S correlation rule and its guards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CbrMsCorr {
    /// The caller's CBR rate (kbit/s).
    pub kbps: u16,
    /// [`Config::ms_corr`].
    pub rule: crate::stereo::MsCorr,
    /// [`Config::ms_guard`] ([`crate::stereo::ms_guard`] bits).
    pub guard: u8,
    /// [`Config::ms_diffuse`].
    pub diffuse: Option<crate::stereo::diffuse::Guard>,
}

/// Task E-73 (C65, D-0396 — T-171 branch Ⓕ = S-75 `f14`): the CBR M/S correlation defaults,
/// the one table of where they are on. A row applies to a stream that is all of
///
/// | condition | value | why |
/// |---|---|---|
/// | preset | [`Preset::Normal`] | the measured preset |
/// | rate | the caller's CBR `kbps` of the row (ABR/VBR whose key is 128 stay as they were) | T-171 cell 128 |
/// | stream | MPEG-1 44.1/48 kHz | the sets' rates (T-171 55 + B) |
/// | channels | 2, [`StereoMode::Auto`], the frames' M/S decision S2's [`MsStereo::MsAlways`] fill at 128 (the caller's [`Overrides::ms_stereo`] at its default — an explicit decision is kept) | the measured path |
///
/// with [`RateTable::Auto`] on the measured quantisation path; off switch
/// [`Overrides::no_cbr_ms_corr`].
///
/// | kbps | rule | guard | diffuse | measured |
/// |---|---|---|---|---|
/// | 128 | `x:20:10` (`max(ρ̄_n, ρ̄_h)`, `t` 0.20, `h` 0.10, `k` 1) | `short,trans,near` | `sfm ≥ 0.139` | S-73 `gblk`, S-75 `f14`, T-171 Ⓕ |
pub(crate) const CBR_MS_CORR: [CbrMsCorr; 1] = [CbrMsCorr {
    kbps: 128,
    rule: crate::stereo::MsCorr {
        measure: crate::stereo::CorrMeasure::Joint,
        t: 20,
        h: 10,
        k: 1,
    },
    guard: crate::stereo::ms_guard::SHORT
        | crate::stereo::ms_guard::TRANS
        | crate::stereo::ms_guard::NEAR,
    diffuse: Some(crate::stereo::diffuse::Guard {
        terms: [
            // Feature 6 = the band-density flatness (`Feat::get`), `≥ 0.139`.
            crate::stereo::diffuse::Term {
                feat: 6,
                ge: true,
                milli: 139,
            },
            crate::stereo::diffuse::Term {
                feat: 0,
                ge: true,
                milli: 0,
            },
        ],
        n: 1,
    }),
}];

#[cfg(test)]
impl CbrMsCorr {
    /// `(rule, guard, diffuse)` as [`Config`] holds them.
    pub fn parts(
        self,
    ) -> (
        Option<crate::stereo::MsCorr>,
        u8,
        Option<crate::stereo::diffuse::Guard>,
    ) {
        (Some(self.rule), self.guard, self.diffuse)
    }
}

/// The [`CBR_MS_CORR`] row of a stream: `preset`, the caller's `mode`, stream rate `fs`,
/// `channels` and whether the frames' M/S decision is the table's [`MsStereo::MsAlways`]
/// fill (`ms_always`); `None` elsewhere.
pub(crate) const fn cbr_ms_corr(
    preset: Preset,
    mode: RateMode,
    fs: u32,
    channels: u8,
    ms_always: bool,
) -> Option<CbrMsCorr> {
    let RateMode::Cbr { kbps } = mode else {
        return None;
    };
    if !matches!(preset, Preset::Normal)
        || !(fs == 44_100 || fs == 48_000)
        || channels != 2
        || !ms_always
    {
        return None;
    }
    let mut i = 0;
    while i < CBR_MS_CORR.len() {
        if CBR_MS_CORR[i].kbps == kbps {
            return Some(CBR_MS_CORR[i]);
        }
        i += 1;
    }
    None
}

/// One row of [`MONO_BUNDLE_KEY`] (task E-49).
#[derive(Clone, Copy)]
pub(crate) struct MonoKey {
    /// The mono nominal CBR kbps.
    pub kbps: u16,
    /// The stereo CBR kbps whose [`RateTable::Auto`] bundle the mono stream takes (`R_eff`).
    pub r_eff: u16,
    /// Whether the bundle's ATH offset (B4's −6 dB) is taken; `false` keeps the caller's
    /// (the m96 exception cell, T-151 A = S192 less `--ath-offset -6`).
    pub ath: bool,
}

/// Task E-49 (C54 of R-43, D-0324 ③·D-0325 ③·D-0326·D-0328·D-0331): the mono CBR bundle key
/// — row = mono nominal kbps → the stereo CBR kbps `R_eff` whose [`RateTable::Auto`] bundle
/// the mono stream takes. Mono 80 → 160 (T-148 `m80-r`, the 2·R bundle); mono 64 → 128
/// (T-148 `m64-r`, Sm-128) and mono 112 → 128 (T-149 `g`, the 128 bundle — not 2·R = 224,
/// which has no bundle, D-0325); mono 96 → 192 without B4's ATH offset (T-151 A = R-44
/// `r-ath`, D-0331), and with it PDG96 (E-43's mono 96 fill) is left out. The stereo bundle
/// less its two-channel parts (S2's `MsAlways` and budget split, which have no meaning on one
/// channel); C33's 128 lowpass is keyed on the caller's own mode and so is not filled (R-43
/// Sm-128 measured without it). A new row is one line.
pub(crate) const MONO_BUNDLE_KEY: [MonoKey; 4] = [
    MonoKey {
        kbps: 64,
        r_eff: 128,
        ath: true,
    },
    MonoKey {
        kbps: 80,
        r_eff: 160,
        ath: true,
    },
    MonoKey {
        kbps: 96,
        r_eff: 192,
        ath: false,
    },
    MonoKey {
        kbps: 112,
        r_eff: 128,
        ath: true,
    },
];

/// The [`MONO_BUNDLE_KEY`] row of a mono CBR stream: [`Preset::Normal`] ∧ CBR (the caller's
/// own mode — an ABR stream inheriting one of these rates and VBR stay as they were) ∧ one
/// channel ∧ an MPEG-1 44.1/48 kHz stream; `None` elsewhere.
const fn mono_bundle_key(preset: Preset, mode: RateMode, fs: u32, channels: u8) -> Option<MonoKey> {
    let RateMode::Cbr { kbps } = mode else {
        return None;
    };
    if !matches!(preset, Preset::Normal) || channels != 1 || !(fs == 44_100 || fs == 48_000) {
        return None;
    }
    let mut i = 0;
    while i < MONO_BUNDLE_KEY.len() {
        if MONO_BUNDLE_KEY[i].kbps == kbps {
            return Some(MONO_BUNDLE_KEY[i]);
        }
        i += 1;
    }
    None
}

/// `k` is [`crate::abr::AbrKnobs::DEFAULT`] (a `const` comparison).
const fn abr_knobs_default(k: crate::abr::AbrKnobs) -> bool {
    let d = crate::abr::AbrKnobs::DEFAULT;
    k.k_1024 == d.k_1024
        && k.lambda0_frames == d.lambda0_frames
        && k.boost_frames == d.boost_frames
        && k.boost_gain == d.boost_gain
}

/// The ABR 96·192 segment (task E-42, D-0306 ①: T-137's rate-by-rate adoption of `aiw4`):
/// [`Preset::Normal`] ABR `N` whose inherited rate [`crate::abr::inherit_kbps`]`(N)` is 96
/// or 192 and `N ≥ 96` (`N` in 96 ..= 112 or 177 ..= 224 — task E-46, D-0316 ②: T-141's
/// side verdict 'narrow' for `N < 96`, ABR 80·88 stereo and mono 64, which keep the pre-E-42
/// path), on the streams T-137 measured — a 44.1/48 kHz stream
/// (mono and stereo), or the default output rate's 32 kHz stream (stereo ABR 96 ..= 111 from
/// a 44.1/48 kHz input, E-25's `s32_stream_rate`). A native 32 kHz stream and the LSF
/// streams (no inheritance there, E-39) are not measured: no change. Keyed on the caller's
/// ABR mode (the caller's channels do not matter; both were measured).
///
/// Task E-50 (D-0322 ②): the segment now holds every [`ABR_SEG_FILL`] rate — 96·128·160·192
/// (`N` in 96 ..= 224); this returns that row (its off switches are read by
/// [`Overrides::fill_abr_w4`]).
const fn in_abr_w4_segment(
    preset: Preset,
    mode: RateMode,
    fs: u32,
    resampled: bool,
) -> Option<AbrSegFill> {
    let RateMode::Abr { kbps } = mode else {
        return None;
    };
    if !matches!(preset, Preset::Normal)
        || kbps < ABR_W4_MIN_KBPS
        || !(fs == 44_100 || fs == 48_000 || (fs == S32_RATE && resampled))
    {
        return None;
    }
    abr_seg_fill(crate::abr::inherit_kbps(kbps))
}

impl Overrides {
    /// Every switch at its default (the same as `EncoderConfig::cbr(..).overrides`).
    pub const DEFAULT: Self = Self {
        flat_mask: false,
        long_blocks_only: false,
        block_switching: true,
        block_sequence: None,
        no_lowpass: false,
        gg_search: GgSearch::Smallest,
        quant_search: QuantSearch::Gain,
        hull_shift: HullShift::Zero,
        hull_widen: HullWiden::Legacy,
        hull_gg1: HullGg1::Search,
        band_hysteresis: BandHysteresis::Off,
        s_band_offset: 0,
        psy_model: PsyModel::Iso,
        fast_energy: FastEnergy::Mdct2Avg2,
        transform: Transform::Fast,
        ms_stereo: MsStereo::MsRule,
        ms_threshold: MsThreshold::MinLr,
        ms_mask_mono: MsMaskMono::Off,
        attack_alpha_db: 10,
        attack_pre_gate_db: Some(15),
        attack_run_cap: None,
        attack_stereo: AttackStereo::Or,
        attack_onset: OnsetRule::FluxMax,
        attack_onset_gate: OnsetGate::Off,
        temporal_post: TemporalPost::Off,
        ath_offset_db: 0,
        ath_shape: AthShape::Table,
        ns_offset: [0; 3],
        ns_profile: NsProfile::Off,
        tonality: None,
        sfb21_thr: Sfb21Thr::Ratio20,
        sfb21_weight: Sfb21Weight::One,
        outer: Outer::Draw,
        short_budget_weight: ShortBudgetWeight::W1_0,
        short_reservoir_draw: ShortReservoirDraw::Current,
        sf_repr: SfRepr::Rule,
        short_mask: ShortMask::Iso,
        hf_hole_fill: HfHoleFill::Off,
        sf_smooth: SfSmooth::Off,
        sf_cap: SfCap::Clamp,
        #[cfg(feature = "experiments")]
        quantiser: Quantiser::Iso,
        #[cfg(feature = "experiments")]
        start_reservoir: StartReservoir::Off,
        quant_shape: QuantShape::Auto,
        #[cfg(feature = "experiments")]
        quant_shape_hi: None,
        #[cfg(feature = "experiments")]
        gain_ms_mask: crate::stereo::GainMsMask::Ignore,
        #[cfg(feature = "experiments")]
        ms_bit_shift: None,
        gain_ms_split: crate::stereo::GainMsSplit::Equal,
        lsf_quant: crate::LsfQuant::Flat,
        #[cfg(feature = "experiments")]
        lsf_lowpass: crate::LsfLowpass::Table,
        #[cfg(feature = "experiments")]
        overflow_guard: None,
        #[cfg(feature = "experiments")]
        band_floor: None,
        no_region_search: false,
        pm_cap: None,
        #[cfg(feature = "experiments")]
        pm_gate: None,
        #[cfg(feature = "experiments")]
        ms_split_weight: crate::stereo::MsSplitWeight::Lines,
        #[cfg(feature = "experiments")]
        ms_hf_margin_db: 0,
        hf_cap_attack_guard: None,
        #[cfg(feature = "experiments")]
        hf_cap_attack_guard_h: 0,
        #[cfg(feature = "experiments")]
        attack_hf_tonal_guard: None,
        gg_shift: 0,
        energy_match: 0,
        no_energy_match: false,
        #[cfg(feature = "experiments")]
        quant_shape_short: None,
        #[cfg(feature = "experiments")]
        attack_cover_stop: false,
        #[cfg(feature = "experiments")]
        sbg_target: false,
        sbg_pre_boost: 0,
        #[cfg(feature = "experiments")]
        short_draw_gate_db: 0,
        #[cfg(feature = "experiments")]
        short_draw_start: 0,
        #[cfg(feature = "experiments")]
        attack_run_onset: false,
        attack_pre_gate_hf: None,
        rate_table: RateTable::Auto,
        #[cfg(feature = "experiments")]
        vbr_l: None,
        #[cfg(feature = "experiments")]
        vbr_ref: crate::VbrRef::Max,
        #[cfg(feature = "experiments")]
        vbr_ref_cap: crate::LoopCap::DEFAULT,
        #[cfg(feature = "experiments")]
        vbr_ref_dense: None,
        #[cfg(feature = "experiments")]
        vbr_short_dl: 0,
        #[cfg(feature = "experiments")]
        vbr_l_mono: 0,
        #[cfg(feature = "experiments")]
        vbr_mono_seg_old: false,
        vbr_seg_v1: 0,
        vbr_dhgr: false,
        #[cfg(feature = "experiments")]
        vbr_l_schedule: None,
        #[cfg(feature = "experiments")]
        vbr_l_ms_slope: None,
        #[cfg(feature = "experiments")]
        vbr_c29_off: false,
        abr_knobs: crate::abr::AbrKnobs::DEFAULT,
        #[cfg(feature = "experiments")]
        em_off_switch: false,
        #[cfg(feature = "experiments")]
        em_draw_floor: 0,
        #[cfg(feature = "experiments")]
        em_dense_gate: 0,
        em_resv_gate: 0,
        no_96_bundle: false,
        no_v6_mono_column: false,
        no_v7_seg96: false,
        no_v4_c44: false,
        no_v6_c44: false,
        no_mono_bundle_key: false,
        no_vbr_t155: false,
        no_v5_t158: false,
        abr_inherit_segment: false,
        no_abr_inherit: false,
        no_abr_w4: false,
        no_abr_d2_128_160: false,
        no_abr_ms_corr: false,
        no_cbr_ms_corr: false,
        no_vbr_v1_gk: false,
        no_vbr_v4_gk: false,
        no_hf21: false,
        no_rescue: false,
        no_v2_all3: false,
        no_hf_keep: false,
        no_short_dl: false,
        no_c320_qc: false,
        no_c320_s40: false,
        no_v1_light: false,
        no_v1_short_guard: false,
        #[cfg(feature = "experiments")]
        abr_inherit_exclude: 0,
        #[cfg(feature = "experiments")]
        abr_cbr_budget: false,
        #[cfg(feature = "experiments")]
        abr_target_permille: 0,
        #[cfg(feature = "experiments")]
        abr_keep_reset: 0,
        #[cfg(feature = "experiments")]
        abr_guard_head: 0,
        abr_guard_short: 0,
        #[cfg(feature = "experiments")]
        abr_guard_emin: 0,
    };

    /// Whether the quantisation path is the one T-75 measured (the gain search with the
    /// `Iso` quantiser): the experiment paths (`Hull`, `IsoLoop`, the flat quantiser) keep
    /// their own values, so the table never turns a valid experiment configuration into a
    /// refused one (`IsoLoop` takes no `sf_repr`/`sf_smooth`).
    const fn on_measured_path(&self) -> bool {
        #[cfg(feature = "experiments")]
        if matches!(self.quantiser, Quantiser::Flat) {
            return false;
        }
        matches!(self.quant_search, QuantSearch::Gain)
    }

    /// These overrides with [`RateTable::Auto`]'s segment values filled into the fields still
    /// at their [`Overrides::DEFAULT`] value (task E-21); unchanged outside a segment or with
    /// [`RateTable::Off`]. `auto_resampled`: the stream rate `fs` is [`RateSelect::Auto`]'s
    /// choice for a 44.1/48 kHz input other than the input rate — the LSF half rate (E-24)
    /// or 32 kHz (E-25). `joint_stereo`: [`StereoMode::Auto`] — the LSF segments (E-24, E-20)
    /// were measured with joint stereo allowed only; the 32 kHz segment (E-25) does not ask.
    ///
    /// E-11b (design 17 §10.1–§10.3): `mode` is read through its segment key
    /// ([`RateMode::segment`]) — a VBR step takes the bundle of CBR `SEG_V[v]` — except the
    /// two values whose meaning changes in VBR: S2's budget split (no budget to split; every
    /// channel codes at the same noise target) and r3's SHORT draw (a CBR slot/reservoir
    /// rule) are not filled.
    ///
    /// E-39 (ES): with [`Overrides::abr_inherit_segment`], an ABR stream on an MPEG-1 rate
    /// is filled as CBR [`crate::abr::inherit_kbps`] (the caller-mode rows too), keeping the
    /// caller's SHORT draw and S2 split ([`Self::fill_mode`]).
    #[must_use]
    pub(crate) fn with_rate_table(
        self,
        preset: Preset,
        mode: RateMode,
        fs: u32,
        channels: u8,
        auto_resampled: bool,
        joint_stereo: bool,
    ) -> Self {
        let this = self.fill_abr_w4(preset, mode, fs, auto_resampled);
        let fill = this.fill_mode(mode, fs);
        let key = match mono_bundle_key(preset, mode, fs, channels) {
            Some(k) if !this.no_mono_bundle_key => Some(k),
            _ => None,
        };
        let mut o = match key {
            // E-49: a mono CBR stream on a key row takes the stereo bundle of `R_eff`, read as
            // two channels, then gives back S2's two-channel values (M/S choice and split) and,
            // on the m96 exception row, the ATH offset.
            Some(k) => {
                let r = RateMode::Cbr { kbps: k.r_eff };
                let mut f = this.fill_rate_table(preset, r, fs, 2, auto_resampled, joint_stereo);
                f.ms_stereo = this.ms_stereo;
                f.gain_ms_split = this.gain_ms_split;
                if !k.ath {
                    f.ath_offset_db = this.ath_offset_db;
                }
                f
            }
            None => this.fill_rate_table(preset, fill, fs, channels, auto_resampled, joint_stereo),
        };
        // E-43 (D-0310): T-138 G1a on the CBR 96 segment, keyed on the caller's own mode so
        // an ABR stream inheriting CBR 96's fills (E-42) keeps E-42's bytes. E-49 (D-0331):
        // not on mono 96 with its key row (T-151 A has PDG96 off).
        if o.rate_table == RateTable::Auto
            && o.on_measured_path()
            && !o.no_96_bundle
            && key.is_none()
            && in_pdg96_segment(preset, mode, fs, channels, auto_resampled)
        {
            o.fill_pdg96();
        }
        o.fill_vbr_dhgr(preset, mode, fs, channels);
        // S-64 side cell (R-40 G4): a VBR stream without its segment's C29 fill.
        #[cfg(feature = "experiments")]
        if o.vbr_c29_off && matches!(mode, RateMode::Vbr { .. }) {
            o.attack_pre_gate_hf = self.attack_pre_gate_hf;
        }
        if fill != mode {
            // E-39: r3/C46 (a CBR slot/reservoir rule) and S2's split (a CBR budget split)
            // are left out — 17 §10.3 resets them for VBR/ABR anyway.
            #[cfg(feature = "experiments")]
            let keep = self.abr_keep_reset;
            #[cfg(not(feature = "experiments"))]
            let keep = 0u8;
            // E-45 (a): a kept reset takes the inherited CBR value.
            if keep & crate::abr::keep_reset::R3 == 0 {
                o.short_reservoir_draw = self.short_reservoir_draw;
            }
            if keep & crate::abr::keep_reset::S2 == 0 {
                o.gain_ms_split = self.gain_ms_split;
            }
            // E-41 ①: the excluded cells take the knob-off fill (ABR's own key).
            #[cfg(feature = "experiments")]
            if self.abr_inherit_exclude != 0 {
                let own =
                    self.fill_rate_table(preset, mode, fs, channels, auto_resampled, joint_stereo);
                o = o.exclude_cells(own, self.abr_inherit_exclude);
            }
        }
        o
    }

    /// E-42 (D-0306 ①): the ABR 96·192 segment ([`in_abr_w4_segment`]) takes T-137 `aiw4` —
    /// [`Overrides::abr_inherit_segment`] on and [`Overrides::abr_knobs`] = [`ABR_W4_KNOBS`],
    /// each only while it holds its default and its `no_*` switch is off; nothing elsewhere or
    /// with [`RateTable::Off`] / off the measured path.
    #[must_use]
    const fn fill_abr_w4(
        mut self,
        preset: Preset,
        mode: RateMode,
        fs: u32,
        resampled: bool,
    ) -> Self {
        if !matches!(self.rate_table, RateTable::Auto) || !self.on_measured_path() {
            return self;
        }
        let Some(row) = in_abr_w4_segment(preset, mode, fs, resampled) else {
            return self;
        };
        // E-50: the 128·160 rows (G2) have one off switch for the whole row; the 96·192 rows
        // keep E-42's two.
        let (no_inherit, no_w4) = if row.guard_short != 0 {
            (self.no_abr_d2_128_160, self.no_abr_d2_128_160)
        } else {
            (self.no_abr_inherit, self.no_abr_w4)
        };
        if row.inherit && !self.abr_inherit_segment && !no_inherit {
            self.abr_inherit_segment = true;
        }
        if row.w4 && abr_knobs_default(self.abr_knobs) && !no_w4 {
            self.abr_knobs = ABR_W4_KNOBS;
        }
        if row.guard_short != 0 && self.abr_guard_short == 0 && !self.no_abr_d2_128_160 {
            self.abr_guard_short = row.guard_short;
        }
        self
    }

    /// E-41 ①: `self` (the inherited fill) with the cells of `mask`
    /// ([`crate::abr::inherit_cell`]) taken from `own` (the knob-off fill). With `REST` the
    /// result starts from `own` and only the named cells *not* in `mask` stay inherited.
    #[cfg(feature = "experiments")]
    fn exclude_cells(self, own: Self, mask: u16) -> Self {
        use crate::abr::inherit_cell as c;
        let src = |cell: u16| if mask & cell != 0 { &own } else { &self };
        let mut r = if mask & c::REST != 0 { own } else { self };
        r.gg_shift = src(c::C39).gg_shift;
        r.ath_shape = src(c::C41).ath_shape;
        r.energy_match = src(c::C40).energy_match;
        r.tonality = src(c::PA2).tonality;
        r.pm_cap = src(c::PA2).pm_cap;
        r.hf_cap_attack_guard = src(c::G0).hf_cap_attack_guard;
        r.ath_offset_db = src(c::ATH).ath_offset_db;
        r.ms_stereo = src(c::MS).ms_stereo;
        r
    }

    /// E-41 ①: whether `cell` of an inheriting ABR stream is excluded (always `false`
    /// without `experiments`).
    #[allow(clippy::unused_self)] // reads the knob with the feature only
    const fn inherit_excluded(&self, cell: u16) -> bool {
        #[cfg(feature = "experiments")]
        let m = self.abr_inherit_exclude;
        #[cfg(not(feature = "experiments"))]
        let m = 0u16;
        m & cell != 0
    }

    /// The mode whose [`RateTable::Auto`] fills apply to a `mode` stream at `fs`: `mode`
    /// itself, except an ABR stream with [`Overrides::abr_inherit_segment`] on an MPEG-1 rate
    /// (32/44.1/48 kHz), which takes CBR [`crate::abr::inherit_kbps`] (task E-39). The LSF
    /// streams keep ABR's own key (their 48·64 rows are not in the inherited set).
    pub(crate) const fn fill_mode(&self, mode: RateMode, fs: u32) -> RateMode {
        if let RateMode::Abr { kbps } = mode {
            if self.abr_inherit_segment && fs >= S32_RATE {
                return RateMode::Cbr {
                    kbps: crate::abr::inherit_kbps(kbps),
                };
            }
        }
        mode
    }

    /// [`Self::with_rate_table`] for the mode the fills read.
    fn fill_rate_table(
        mut self,
        preset: Preset,
        mode: RateMode,
        fs: u32,
        channels: u8,
        auto_resampled: bool,
        joint_stereo: bool,
    ) -> Self {
        if self.rate_table != RateTable::Auto || !self.on_measured_path() {
            return self;
        }
        let vbr = matches!(mode, RateMode::Vbr { .. });
        // E-30: keyed on the caller's own mode (CBR 256 only), before the segment key.
        let cm256 = in_cm256_segment(preset, mode, fs, channels);
        let d = Self::DEFAULT;
        // E-31 (D-0264): C39 + C41 on the 160 segment, keyed on the caller's mode (VBR V1·V2
        // share the 160 key but stay as they were). C39 only where its own check accepts it
        // (the 09 §6.10 α combinations: `sf_cap = Clamp`, no `quant_shape_hi`; the measured
        // path already holds `Gain` and the `Iso` quantiser), so the fill never turns a valid
        // configuration into a refused one. Neither is a `Draw`-only rule: `FastV1` takes them
        // too (E-29's B4 precedent).
        if in_c39_c41_segment(preset, mode, fs, channels) {
            #[cfg(feature = "experiments")]
            let hi = self.quant_shape_hi.is_some();
            #[cfg(not(feature = "experiments"))]
            let hi = false;
            if self.gg_shift == d.gg_shift && matches!(self.sf_cap, SfCap::Clamp) && !hi {
                self.gg_shift = C39_GG_SHIFT;
            }
            if self.ath_shape == d.ath_shape {
                self.ath_shape = C41_ATH_SHAPE;
            }
        }
        // E-32 (D-0267): C41 `HfCap(5)` on the 256 segment, keyed on the caller's mode like the
        // rest of E-30's row (ABR/VBR unchanged). Any outer layer (E-31's C41 precedent).
        if cm256 && self.ath_shape == d.ath_shape {
            self.ath_shape = CM256_ATH_SHAPE;
        }
        // E-33 (D-0277): T-112 `128-d33pg` = C39 + Ⓟ+a2 + C40 (+ C33's lowpass, filled by
        // `EncoderConfig::validate`) on the 128 segment, stereo and mono, keyed on the
        // caller's mode, any outer layer (E-31's precedent).
        if in_d33pg_segment(preset, mode, fs, channels) {
            self.fill_d33pg();
        }
        // E-36 (D-0290): T-123 `dhgr` = DH (C39 + C41) + g0 + C46 `rule:6,4,0,1` on the 192
        // segment, stereo and mono, keyed on the caller's mode. The rule is filled here, before
        // the B4 row below would fill r3 (the row's `Draw` condition is the same).
        if in_dhgr_segment(preset, mode, fs, channels) {
            self.fill_dhgr();
        }
        let mode = seg_of(mode, channels, &self);
        // E-24/E-20: the LSF half rate with joint stereo allowed (the measured LSF segments).
        let lsf_half = auto_resampled && fs < S32_RATE && joint_stereo;
        // E-20 (D-0227): ⑧'s LSF quantiser on the stereo 48·64 LSF segment T-81 measured
        // (`Draw` outer layer; not with an explicit hole fill, which L1 refuses).
        let v8_seg = in_lsf_v2_segment(preset, mode, channels, lsf_half)
            && matches!(self.outer, Outer::Draw);
        if v8_seg && self.lsf_quant == d.lsf_quant && matches!(self.hf_hole_fill, HfHoleFill::Off) {
            self.lsf_quant = LSF_V2_QUANT;
        }
        // E-27 (D-0238): T-87 ⓗL's LSF quantiser on the mono 32 half-rate stream
        // (`m32_stream_rate` already asked for the measured path and the `Draw` outer layer;
        // not with an explicit hole fill, which L1 refuses — that keeps ⓗ's flat quantiser).
        if in_m32_segment(preset, mode, channels, auto_resampled && fs < S32_RATE)
            && self.lsf_quant == d.lsf_quant
            && matches!(self.hf_hole_fill, HfHoleFill::Off)
        {
            self.lsf_quant = LSF_V2_QUANT;
        }
        // E-24 (D-0226): T-79 measured the 64 LSF path with its flat quantiser; E-20: T-81
        // measured 48·64 with `GainLowRate` (an explicit `Gain` is not measured — no fill).
        let lsf_s2 = match self.lsf_quant {
            crate::LsfQuant::Flat => in_s2_lsf_segment(preset, mode, channels, lsf_half),
            crate::LsfQuant::GainLowRate => v8_seg,
            crate::LsfQuant::Gain => false,
        };
        // E-23 (D-0221 ④): the S2 segment (128, and 64 while the stream stays MPEG-1) on the
        // `Draw` outer layer T-73 measured; E-24 (D-0226): and stereo 64 on the default
        // output rate's LSF half rate, measured by T-79; E-20: and 48 with ⑧ (T-81).
        // E-25 (D-0229): 96 on the default output rate's 32 kHz stream, measured by T-82 ④
        // (B4 + S2; `s32_stream_rate` already asked for the `Draw` outer layer).
        let s32 = in_s32_segment(preset, mode, fs, channels, auto_resampled);
        let s2 = in_s2_segment(preset, mode, fs, channels) || lsf_s2 || s32;
        if s2 && matches!(self.outer, Outer::Draw) {
            if self.ms_stereo == d.ms_stereo {
                self.ms_stereo = S2_MS_STEREO;
            }
            // S1 takes no S2 (`GainMsSplitBoth`): an explicit S1 keeps its configuration valid.
            #[cfg(feature = "experiments")]
            let s1 = self.ms_bit_shift.is_some();
            #[cfg(not(feature = "experiments"))]
            let s1 = false;
            if self.gain_ms_split == d.gain_ms_split && !s1 && !vbr {
                self.gain_ms_split = S2_GAIN_MS_SPLIT;
            }
        }
        let b4 = in_b4_segment(preset, mode, fs, channels);
        // E-29 (D-0249·D-0251): 256·320 take B4's four values only (no r3/C29/S2 below).
        let b4_hi = in_b4_hi_segment(preset, mode, fs, channels);
        if !b4 && !s32 && !b4_hi {
            return self;
        }
        if self.sf_smooth == d.sf_smooth {
            self.sf_smooth = B4_SF_SMOOTH;
        }
        if self.sf_repr == d.sf_repr {
            self.sf_repr = B4_SF_REPR;
        }
        if self.ns_profile == d.ns_profile {
            self.ns_profile = B4_NS_PROFILE;
        }
        if self.ath_offset_db == d.ath_offset_db {
            // E-30 (D-0263): T-104 `CMpA` at 256 replaces B4's −6 by −12 (any outer layer,
            // like the rest of B4 — E-29's `FastV1` precedent).
            self.ath_offset_db = if cm256 {
                CM256_ATH_OFFSET_DB
            } else {
                B4_ATH_OFFSET_DB
            };
        }
        // E-22 (D-0216 ④): the T-77 ② branch was measured on the `Draw` outer layer only
        // (the rule refuses the others), at 128 (T-82 ④ has no r3/C29); E-28 (D-0243): and
        // at 160·192 (T-91 Ⓒ). E-26 (D-0237): and at 96 on the 32 kHz stream with C30 ②b,
        // measured by T-88 Ⓑ² (the lowpass part of Ⓑ² is `EncoderConfig::lowpass_hz`,
        // filled by `EncoderConfig::validate`).
        if (b4 || s32) && matches!(self.outer, Outer::Draw) {
            if self.short_reservoir_draw == d.short_reservoir_draw && !vbr {
                self.short_reservoir_draw = R3_SHORT_DRAW;
            }
            if self.attack_pre_gate_hf == d.attack_pre_gate_hf {
                self.attack_pre_gate_hf = C29_PRE_GATE_HF;
            }
        }
        // E-30 (D-0263): T-104 `CMpA` at 256 = B4 (ATH −12 above) + r3 + `MsAlways` on the
        // `Draw` outer layer T-104 measured — not C29 (`brass-trumpet` loss, S-57) and not S2's
        // split (`gain_ms_split` stays `Equal`: CM′ has no `--gain-ms-split`).
        if cm256 && matches!(self.outer, Outer::Draw) {
            if self.short_reservoir_draw == d.short_reservoir_draw {
                self.short_reservoir_draw = R3_SHORT_DRAW;
            }
            if self.ms_stereo == d.ms_stereo {
                self.ms_stereo = CM256_MS_STEREO;
            }
        }
        if s32 && matches!(self.outer, Outer::Draw) && self.sbg_pre_boost == d.sbg_pre_boost {
            self.sbg_pre_boost = S32_SBG_PRE_BOOST;
        }
        self
    }

    /// E-33: the 128 segment's C39, Ⓟ+a2 and C40, each only where its own check accepts it
    /// so the fill never turns a valid configuration into a refused one — C39·C40 on the
    /// α combinations (`sf_cap = Clamp`, no `quant_shape_hi`; E-31's condition), Ⓟ on the
    /// reference model with no other tonality named, a2 only with Ⓟ.
    fn fill_d33pg(&mut self) {
        let d = Self::DEFAULT;
        #[cfg(feature = "experiments")]
        let hi = self.quant_shape_hi.is_some();
        #[cfg(not(feature = "experiments"))]
        let hi = false;
        let alpha = matches!(self.sf_cap, SfCap::Clamp) && !hi;
        if self.gg_shift == d.gg_shift && alpha {
            self.gg_shift = D33PG_GG_SHIFT;
        }
        let iso = matches!(self.psy_model, PsyModel::Iso);
        if self.tonality.is_none() && iso {
            self.tonality = Some(D33PG_TONALITY);
        }
        if self.pm_cap.is_none() && iso && self.tonality == Some(Tonality::PredMdct) {
            self.pm_cap = Some(D33PG_PM_CAP);
        }
        if self.energy_match == d.energy_match && alpha && !self.no_energy_match {
            self.energy_match = D33PG_ENERGY_MATCH;
        }
    }

    /// E-36: the 192 segment's C39, C41, g0 and C46, each only where its own check accepts it
    /// so the fill never turns a valid configuration into a refused one — C39 on the α
    /// combinations (E-31's condition), C41 on any outer layer (E-31's precedent), g0 on the
    /// reference model without `temporal_post` (S-59's check), the rule on the `Draw` outer
    /// layer (10 §4.8; the B4 row's r3 condition).
    /// S-63 (17 §10.15 (나)): `dhgr` on a VBR stream keyed 192 with the knob on (on the
    /// measured path with the table, like the other fills), without C46 (a CBR slot/reservoir
    /// rule; 17 §10.3 leaves the VBR SHORT bits to `L`). After the table's fills: the B4 row
    /// does not touch C39·C41·g0.
    fn fill_vbr_dhgr(&mut self, preset: Preset, mode: RateMode, fs: u32, channels: u8) {
        if self.vbr_dhgr
            && self.rate_table == RateTable::Auto
            && self.on_measured_path()
            && matches!(mode, RateMode::Vbr { .. })
            && matches!(preset, Preset::Normal)
            && (fs == 44_100 || fs == 48_000)
            && matches!(seg_of(mode, channels, self), RateMode::Cbr { kbps: 192 })
        {
            let draw = self.short_reservoir_draw;
            self.fill_dhgr();
            self.short_reservoir_draw = draw;
        }
    }

    fn fill_dhgr(&mut self) {
        let d = Self::DEFAULT;
        #[cfg(feature = "experiments")]
        let hi = self.quant_shape_hi.is_some();
        #[cfg(not(feature = "experiments"))]
        let hi = false;
        if self.gg_shift == d.gg_shift && matches!(self.sf_cap, SfCap::Clamp) && !hi {
            self.gg_shift = DHGR_GG_SHIFT;
        }
        if self.ath_shape == d.ath_shape {
            self.ath_shape = DHGR_ATH_SHAPE;
        }
        if self.hf_cap_attack_guard.is_none()
            && matches!(self.psy_model, PsyModel::Iso)
            && matches!(self.temporal_post, TemporalPost::Off)
        {
            self.hf_cap_attack_guard = Some(DHGR_HF_CAP_GUARD);
        }
        if self.short_reservoir_draw == d.short_reservoir_draw && matches!(self.outer, Outer::Draw)
        {
            self.short_reservoir_draw = DHGR_SHORT_DRAW;
        }
    }

    /// E-43: the 96 segment's T-138 G1a — C39, Ⓟ+a2 and C40 (E-33's conditions, each only
    /// where its own check accepts it) and the C40 reservoir gate, the gate only where C40 is
    /// on (a no-op otherwise; with [`Overrides::no_energy_match`] neither).
    fn fill_pdg96(&mut self) {
        let d = Self::DEFAULT;
        #[cfg(feature = "experiments")]
        let hi = self.quant_shape_hi.is_some();
        #[cfg(not(feature = "experiments"))]
        let hi = false;
        let alpha = matches!(self.sf_cap, SfCap::Clamp) && !hi;
        if self.gg_shift == d.gg_shift && alpha {
            self.gg_shift = PDG96_GG_SHIFT;
        }
        let iso = matches!(self.psy_model, PsyModel::Iso);
        if self.tonality.is_none() && iso {
            self.tonality = Some(PDG96_TONALITY);
        }
        if self.pm_cap.is_none() && iso && self.tonality == Some(Tonality::PredMdct) {
            self.pm_cap = Some(PDG96_PM_CAP);
        }
        if self.energy_match == d.energy_match && alpha && !self.no_energy_match {
            self.energy_match = PDG96_ENERGY_MATCH;
        }
        if self.em_resv_gate == d.em_resv_gate && self.energy_match != 0 && !self.no_energy_match {
            self.em_resv_gate = PDG96_EM_RESV_GATE;
        }
    }

    /// Whether any field holds an experiment value: a branch kept for measurements but not
    /// adopted as a default (D-0138 ①, task E-13a `## 결과` table with the decisions). Those
    /// need the `experiments` feature. Not experiments: the defaults, the diagnostic
    /// switches (`flat_mask`, `long_blocks_only`, `block_switching`, `block_sequence`,
    /// `no_lowpass`), the reference transform (D-0006), the numeric flags that only change
    /// a value on the default path (`attack_alpha_db`, `attack_pre_gate_db`,
    /// `ath_offset_db`, `ns_offset`, `s_band_offset`) and fields that only matter on an
    /// experiment path (`hull_*`, `band_hysteresis`, `ms_threshold`, `fast_energy`).
    pub const fn is_experiment(&self) -> bool {
        !matches!(self.quant_search, QuantSearch::Gain)
            || !matches!(self.gg_search, GgSearch::Smallest)
            || !matches!(self.psy_model, PsyModel::Iso)
            || !matches!(self.ms_stereo, MsStereo::LrOnly | MsStereo::MsRule)
            || self.quant_shape.is_experiment()
            || !matches!(self.ms_mask_mono, MsMaskMono::Off)
            || !matches!(self.temporal_post, TemporalPost::Off)
            || !matches!(self.ath_shape, AthShape::Table)
            || !matches!(self.ns_profile, NsProfile::Off)
            || self.tonality.is_some()
            || !matches!(self.sfb21_thr, Sfb21Thr::Ratio20)
            || !matches!(self.sfb21_weight, Sfb21Weight::One)
            || self.attack_run_cap.is_some()
            || !matches!(self.attack_stereo, AttackStereo::Or)
            || !matches!(self.attack_onset, OnsetRule::FluxMax)
            || !matches!(self.attack_onset_gate, OnsetGate::Off)
            || !matches!(self.outer, Outer::Draw)
            || !matches!(self.short_budget_weight, ShortBudgetWeight::W1_0)
            || !matches!(self.short_reservoir_draw, ShortReservoirDraw::Current)
            || !matches!(self.sf_repr, SfRepr::Rule)
            || !matches!(self.short_mask, ShortMask::Iso)
            || !matches!(self.hf_hole_fill, HfHoleFill::Off)
            || !matches!(self.sf_smooth, SfSmooth::Off)
            || !matches!(self.sf_cap, SfCap::Clamp)
            || self.attack_pre_gate_hf.is_some()
            || self.sbg_pre_boost != 0
            || !matches!(self.gain_ms_split, crate::stereo::GainMsSplit::Equal)
            || matches!(self.lsf_quant, crate::LsfQuant::Gain)
            || self.gg_shift != 0
            || self.pm_cap.is_some()
            || self.energy_match != 0
            || self.hf_cap_attack_guard.is_some()
            || self.quantiser_experiment()
    }

    /// [`Overrides::quantiser`] other than `Iso`, [`Overrides::start_reservoir`] other
    /// than `Off`, a [`Overrides::quant_shape_hi`], the 12 §3.2.1 flags or the 19 §3 L3 LSF
    /// lowpass off their defaults (the fields exist with the feature only).
    #[cfg(feature = "experiments")]
    const fn quantiser_experiment(&self) -> bool {
        !matches!(self.quantiser, Quantiser::Iso)
            || !matches!(self.start_reservoir, StartReservoir::Off)
            || self.quant_shape_hi.is_some()
            || !matches!(self.gain_ms_mask, crate::stereo::GainMsMask::Ignore)
            || self.ms_bit_shift.is_some()
            || !matches!(self.lsf_lowpass, crate::LsfLowpass::Table)
            || self.overflow_guard.is_some()
            || self.band_floor.is_some()
            || !matches!(self.ms_split_weight, crate::stereo::MsSplitWeight::Lines)
            || self.ms_hf_margin_db != 0
            || self.hf_cap_attack_guard_h != 0
            || self.attack_hf_tonal_guard.is_some()
            || self.pm_gate.is_some()
            || self.quant_shape_short.is_some()
            || self.attack_cover_stop
            || self.sbg_target
            || self.short_draw_gate_db != 0
            || self.short_draw_start != 0
            || self.attack_run_onset
    }

    #[cfg(not(feature = "experiments"))]
    #[allow(clippy::unused_self)]
    const fn quantiser_experiment(&self) -> bool {
        false
    }

    /// The gate flags as the frame coder takes them.
    fn attack_flags(&self) -> AttackFlags {
        AttackFlags {
            alpha_db: self.attack_alpha_db,
            pre_gate_db: self.attack_pre_gate_db,
            run_cap: self.attack_run_cap,
            stereo: self.attack_stereo,
            onset: self.attack_onset,
            onset_gate: self.attack_onset_gate,
            pre_gate_hf: self.attack_pre_gate_hf,
            #[cfg(feature = "experiments")]
            cover_stop: self.attack_cover_stop,
            #[cfg(not(feature = "experiments"))]
            cover_stop: false,
            #[cfg(feature = "experiments")]
            run_onset: self.attack_run_onset,
            #[cfg(not(feature = "experiments"))]
            run_onset: false,
        }
    }
}

impl Default for Overrides {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// A feature this stage of the encoder does not implement yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Feature {
    /// [`RateMode::Abr`] (E-11).
    Abr,
    /// [`RateMode::Vbr`] (E-11; implemented by E-11a — kept for compatibility).
    Vbr,
    /// [`RateMode::Vbr`] outside the E-11a path: [`Preset::Fast`], experiment overrides
    /// (`Hull`, other outer layers, …), an LSF stream without the gain quantiser, or
    /// [`InfoTagMode::Exact`] (the byte count and TOC are not known in advance, 17 §5.3).
    VbrPath,
    /// [`InfoTagMode::Exact`] whose byte count does not fit the 32-bit tag field.
    ExactTagTooLarge,
    /// [`MsThreshold::J1Mld`] (design 12 §2.4).
    MsJ1Mld,
    /// A design 16 flag value out of range ([`Overrides::ath_offset_db`] −12..=6,
    /// [`Overrides::ns_offset`] −6..=6).
    PsyFlagRange,
    /// A design 16 flag at an MPEG-2 LSF rate (16 has rows for 32/44.1/48 kHz only).
    PsyFlagsLsf,
    /// An attack gate flag value design 11 §2.6 does not define
    /// ([`Overrides::attack_alpha_db`], `attack_pre_gate_db`, `attack_run_cap`).
    AttackGateRange,
    /// [`Overrides::s_band_offset`] other than 0 or 1 (design 14 §3.4).
    SBandOffsetRange,
    /// [`Tonality::ChaosFft`] with [`PsyModel::Fast`] (design 16 §1.1: no FFT there).
    ChaosFftFast,
    /// [`Outer::FastV1`] or [`Outer::Normal`] at an MPEG-2 LSF rate (`FastV1`'s demand `R0`
    /// is the 09 §5.2 initial step and `Normal` plans on the 09 §6 hulls, neither of which
    /// the LSF quantiser has yet).
    OuterLsf,
    /// [`Outer::Normal`] with [`QuantSearch::Gain`] (design 13 §5, D-0149 ②: the normal
    /// preset needs the hulls and `λ` of [`QuantSearch::Hull`]).
    OuterNormalGain,
    /// [`Overrides::short_budget_weight`] other than 1 with [`QuantSearch::Hull`] (one frame
    /// λ, no per-granule shares).
    ShortWeightHull,
    /// [`SfRepr::Bits`] at an MPEG-2 LSF rate: the LSF quantiser sends no scalefactors yet,
    /// and LSF's `preflag` is tied to `scalefac_compress` ≥ 500 with its own `nr_of_sfb`
    /// tables (09 §6.5.1 leaves it to the LSF encoding task).
    SfReprLsf,
    /// [`HfHoleFill::On`] with `t_db` other than 0, 6 or 12 (design 14 §3.6).
    HoleFillRange,
    /// [`SfSmooth::Scfsi`] with `margin_tenths` other than 5 or 30, or [`SfCap::Lower`] with
    /// `max_units` other than 2 or 15 (design 09 §6.5.2–§6.5.3).
    SfSmoothRange,
    /// [`SfSmooth`] other than `Off` or [`SfCap`] other than `Clamp` at an MPEG-2 LSF rate:
    /// LSF has no `scfsi`, and its quantiser sends no scalefactors yet (09 §6.5.2 조합 규칙).
    SfSmoothLsf,
    /// An [`Overrides`] experiment value (one no measurement has adopted) in a build without
    /// the `experiments` feature (D-0138 ①; [`Overrides::is_experiment`] lists them).
    Experiments,
    /// `QuantSearch::IsoLoop` at an MPEG-2 LSF rate (design 09 §6.9: Annex C of 11172-3).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    IsoLoopLsf,
    /// `QuantSearch::IsoLoop` with `Quantiser::Flat` (09 §6.9).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    IsoLoopFlat,
    /// `QuantSearch::IsoLoop` with a non-default flag of the gain quantiser (`sf_repr`,
    /// `sf_smooth`, `sf_cap`, `hf_hole_fill`, `gg_search` — 09 §6.9 조합).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    IsoLoopFlags,
    /// `StartReservoir` ramp length other than 1 or 2 half seconds (10 §4.7).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    StartReservoirRange,
    /// `StartReservoir::DrawRamp`/`Both` with an outer layer other than `Draw` (10 §4.7:
    /// `FastV1` and `Normal` plan their own reservoir).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    StartReservoirOuter,
    /// `ShortReservoirDraw::Rule` with an outer layer other than `Draw`, a quantisation
    /// search other than `Gain`, or a rule value out of range (10 §4.8: `FastV1` and
    /// `Normal` plan their own reservoir; `Hull`/`IsoLoop` take no targeted split).
    ShortDrawRule,
    /// `BandHysteresis::AudibleRelease` with `release_db` other than 6 or 10 (14 §3.2.2).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    BandReleaseRange,
    /// `QuantShape::Partial` with `eighths` outside `1..=7` (09 §6.10, D-0164 ②).
    QuantShapeRange,
    /// `QuantShape` other than `Mask` at an MPEG-2 LSF rate (09 §6.10: the LSF quantiser
    /// sends no scalefactors yet).
    QuantShapeLsf,
    /// `QuantShape` other than `Mask` with `QuantSearch::Hull`/`IsoLoop`, `Quantiser::Flat`
    /// or `SfCap::Lower` (09 §6.10 조합 규칙).
    QuantShapeCombo,
    /// `MsMaskMono::ReassignGated` with `tau_db ∉ {10, 20, …, 60}` (12 §2.3.1.1).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    MsGateRange,
    /// `QuantShapeHi` with `lo`/`hi` over 8 or `b_hi` outside `1..=20` (09 §6.10.1).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    QuantShapeHiRange,
    /// `quant_shape_hi` together with a `quant_shape` other than `Mask` (09 §6.10.1: one
    /// meaning per measurement branch).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    QuantShapeBoth,
    /// `MsBitShift` with `phi_max_pct ∉ {15, 33, 50}` (12 §3.2.1 S1).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    MsBitShiftRange,
    /// `ms_bit_shift` together with `gain_ms_split = Audible` (12 §3.2.1: one split rule).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    GainMsSplitBoth,
    /// `gain_ms_mask`, `ms_bit_shift` or `gain_ms_split` off their defaults with a
    /// quantisation search other than `Gain` (12 §3.2.1 조합).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    GainMsCombo,
    /// `LsfQuant::Gain`/`GainLowRate` at an MPEG-2 LSF rate with a quantisation search other
    /// than `Gain`, the flat quantiser or `hf_hole_fill` (design 19 §3.1 L1 조합).
    LsfQuantCombo,
    /// `LsfLowpass::NyquistPct(p)` with `p` outside 70..=100 (design 19 §3.1 L3).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    LsfLowpassRange,
    /// `OverflowGuard` with `tau_e` outside 1..=12 (design 09 §6.12.2 C24).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    OverflowGuardRange,
    /// `overflow_guard` outside the 09 §6.10 α combinations: an LSF rate, `Hull`/`IsoLoop`,
    /// the flat quantiser, `sf_cap = Lower` or `quant_shape_hi` (design 09 §6.12.2 조합).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    OverflowGuardCombo,
    /// `BandFloor` with `delta_db` other than 20 / 30 (14 §3.2.3 C38), `gg_shift` > 6 or
    /// `energy_match` ∉ {0, 5, 10} (09 §6.13 C39·C40), at an LSF rate or outside the
    /// 09 §6.10 α combinations.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    BandFloor,
    /// `PmCap` outside δ ∈ {0.1, 0.2} / κ ∈ {1, 3}, or without `tonality = pred_mdct` on
    /// the reference model (design 16 §1.3.1, S-56).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    PmCap,
    /// `pm_gate` outside its values or without `pred_mdct` on the reference model (design
    /// 16 §1.3.2, S-58).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    PmGate,
    /// `ms_split_weight` / `ms_hf_margin_db` outside their values, or C49 without a weighted
    /// S2 split (design 12 §3.2.3, S-61).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    MsSideShare,
    /// `vbr_ref` / `vbr_short_dl` outside their values or without VBR/ABR (design 17
    /// §10.12–§10.13, S-60).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    VbrRef,
    /// The M/S correlation rule (design 12 §3.2.4, S-71) outside its values or set after the
    /// first push.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    MsCorr,
    /// `hf_cap_attack_guard` above 4, with the fast model or with `temporal_post` (design
    /// 16 §4.2.1, S-59).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    HfCapGuard,
    /// `attack_hf_tonal_guard` outside its values, without C29 or with the fast model
    /// (design 11 §2.6.11, S-57).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    HfTonalGuard,
    /// [`RateSelect::Fixed`] / [`RateSelect::Recommended`] that needs resampling, in a build
    /// without the `resample` feature (design 18 §2).
    Resample,
    /// `Overrides::abr_knobs` out of range (task E-34: `1024·K` and the λ₀ frames 1…1024,
    /// the start gain 1…64).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    AbrKnobRange,
}

impl fmt::Display for Feature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Abr => "ABR",
            Self::Vbr => "VBR",
            Self::VbrPath => "VBR on this path (E-11a: normal preset, default gain path)",
            Self::ExactTagTooLarge => "exact Info tag over 4 GiB",
            Self::MsJ1Mld => "M/S threshold J1 MLD",
            Self::PsyFlagRange => "psychoacoustic flag value out of range",
            Self::PsyFlagsLsf => "psychoacoustic flags at an MPEG-2 LSF rate",
            Self::AttackGateRange => "attack gate flag value",
            Self::SBandOffsetRange => "S band offset other than 0 or 1",
            Self::ChaosFftFast => "FFT tonality with the fast psychoacoustic model",
            Self::OuterLsf => "fast V1 or normal outer layer at an MPEG-2 LSF rate",
            Self::OuterNormalGain => "normal outer layer with the gain quantisation search",
            Self::ShortWeightHull => "SHORT budget weight with the hull quantisation search",
            Self::SfReprLsf => "scalefactor representation by bits at an MPEG-2 LSF rate",
            Self::HoleFillRange => "hole-fill threshold other than 0, 6 or 12 dB",
            Self::SfSmoothRange => "scfsi smoothing margin or scalefactor-cap shift out of range",
            Self::SfSmoothLsf => "scfsi smoothing or scalefactor-cap shift at an MPEG-2 LSF rate",
            Self::Experiments => "experiment override without the `experiments` feature",
            #[cfg(feature = "experiments")]
            Self::IsoLoopLsf => "ISO Annex C loops at an MPEG-2 LSF rate",
            #[cfg(feature = "experiments")]
            Self::IsoLoopFlat => "ISO Annex C loops with the flat quantiser",
            #[cfg(feature = "experiments")]
            Self::IsoLoopFlags => "ISO Annex C loops with a gain-quantiser flag",
            #[cfg(feature = "experiments")]
            Self::StartReservoirRange => "file-start reservoir ramp other than 0.5 or 1 s",
            #[cfg(feature = "experiments")]
            Self::StartReservoirOuter => {
                "file-start reservoir ramp with an outer layer other than Draw"
            }
            Self::ShortDrawRule => {
                "SHORT draw rule with an outer layer other than Draw, a search other than Gain \
                 or a value out of range"
            }
            #[cfg(feature = "experiments")]
            Self::BandReleaseRange => "boundary-band release threshold other than 6 or 10 dB",
            Self::QuantShapeRange => "quantisation shape eighths outside 1..=7",
            Self::QuantShapeLsf => "quantisation shape at an MPEG-2 LSF rate",
            Self::QuantShapeCombo => {
                "quantisation shape with the hull or ISO search, the flat quantiser or the \
                 scalefactor-cap shift"
            }
            #[cfg(feature = "experiments")]
            Self::MsGateRange => "M/S granule gate threshold other than 10, 20, …, 60 dB",
            #[cfg(feature = "experiments")]
            Self::QuantShapeHiRange => {
                "band-group quantisation shape eighths over 8 or edge outside 1..=20"
            }
            #[cfg(feature = "experiments")]
            Self::QuantShapeBoth => "band-group and single quantisation shape together",
            #[cfg(feature = "experiments")]
            Self::MsBitShiftRange => "M/S bit shift φ_max other than 15, 33 or 50 %",
            #[cfg(feature = "experiments")]
            Self::GainMsSplitBoth => "M/S bit shift with the audible-lines split",
            #[cfg(feature = "experiments")]
            Self::GainMsCombo => "gain-search M/S flags with another quantisation search",
            Self::LsfQuantCombo => {
                "LSF gain path with another quantisation search, the flat quantiser or hole \
                 filling"
            }
            #[cfg(feature = "experiments")]
            Self::LsfLowpassRange => "LSF lowpass percentage outside 70..=100",
            #[cfg(feature = "experiments")]
            Self::OverflowGuardRange => "overflow guard threshold outside 1..=12",
            #[cfg(feature = "experiments")]
            Self::BandFloor => {
                "band floor / gg shift / energy match out of range, at an LSF rate or outside the α combinations"
            }
            #[cfg(feature = "experiments")]
            Self::MsSideShare => "S share knobs outside their values or C49 without a weighted split",
            #[cfg(feature = "experiments")]
            Self::VbrRef => "VBR reference / SHORT offset outside its values or without VBR/ABR",
            #[cfg(feature = "experiments")]
            Self::HfCapGuard => "hf-cap attack guard outside 0..=4 or with the fast model / temporal post",
            #[cfg(feature = "experiments")]
            Self::HfTonalGuard => "C29 tonal guard outside its values, without C29 or with the fast model",
            #[cfg(feature = "experiments")]
            Self::PmCap => "pred-mdct cap outside its values or without pred-mdct on the ISO model",
            #[cfg(feature = "experiments")]
            Self::PmGate => "pred-mdct gate outside its values or without pred-mdct on the ISO model",
            #[cfg(feature = "experiments")]
            Self::OverflowGuardCombo => {
                "overflow guard at an LSF rate, with another quantisation search, the flat \
                 quantiser, the lowered scalefactor cap or band-group shaping"
            }
            Self::Resample => "resampling without the `resample` feature",
            #[cfg(feature = "experiments")]
            Self::AbrKnobRange => "ABR knob out of range",
            #[cfg(feature = "experiments")]
            Self::MsCorr => "M/S correlation rule outside its values or set after the first push",
        })
    }
}

/// `Auto`'s shaping where 09 §6.10 allows α: the 09 §6.12.1 table on `R_sel` (E-17) — of
/// the header bitrate (CBR), or of the VBR step's segment key (E-11b, 17 §10.3: α fixed
/// at the segment value).
fn auto_shape(cfg: &Config) -> QuantShape {
    let kbps = match (cfg.vbr, cfg.abr) {
        (Some(v), _) => crate::vbr::seg_kbps_cfg(v, cfg),
        // E-11c (17 §10.1): ABR on its segment key.
        (None, Some(t)) => crate::abr::seg_kbps(t),
        (None, None) => cfg.header.bitrate_kbps().unwrap_or(0),
    };
    crate::rate::auto_quant_shape(
        u32::from(kbps),
        cfg.channels == 1,
        cfg.header.version.is_lsf(),
    )
}

/// Stream (MP3) sample rate choice (design 18 §6 ①, task E-15).
///
/// `Fixed` and `Recommended` resample inside the encoder with
/// `sori_mp3_core::resample::Resampler` when the chosen rate differs from
/// [`EncoderConfig::sample_rate`]; that needs the `resample` feature (on by default),
/// otherwise [`EncodeError::Unsupported`]`(`[`Feature::Resample`]`)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RateSelect {
    /// No resampling: stream rate = `sample_rate` (the bytes before E-15; CLI `--keep-rate`).
    Input,
    /// This MPEG-1/2 rate (one of the six sori rates); the same as the input passes through.
    Fixed(u32),
    /// The rate of [`recommended_sample_rate`]`(base(sample_rate), kbps, channels)`
    /// (18 §6 ②; the C12 fixed-rule slot). `base` maps a non-MP3 input rate to its family's
    /// rate (96 k → 48 k, 88.2 k → 44.1 k, 11.025 k → 22.05 k, 8 k → 16 k, …).
    Recommended,
    /// Default of [`EncoderConfig::cbr`] (D-0204, task E-18): the measured part of
    /// `Recommended` only. Stereo at 44.1 / 48 kHz with an LSF bitrate of at most
    /// 64 kbit/s (`R_eff ≤ 32`) → half the rate (22.05 / 24 kHz, MPEG-2 LSF); the 96
    /// segment of [`RateTable`] (stereo CBR 96 at 44.1 / 48 kHz, [`Preset::Normal`], the
    /// measured quantisation path; D-0229, task E-25) → 32 kHz (MPEG-1); mono CBR 32 at
    /// 44.1 / 48 kHz on the same conditions ([`Preset::Normal`], [`RateTable::Auto`], the
    /// measured path; D-0238, task E-27) → half the rate (22.05 / 24 kHz, MPEG-2 LSF, with
    /// [`crate::LsfQuant::GainLowRate`]); VBR and ABR take the row of their segment key
    /// ([`RateMode::segment`], E-11b); everything else (other mono bitrates, other stereo
    /// bitrates above 64, other input rates) keeps the input rate
    /// like [`RateSelect::Input`]. Without the `resample` feature it is always `Input` (the
    /// default path never fails for a missing feature).
    Auto,
}

/// Stream rate of [`RateSelect::Auto`] (D-0204): the half rate only on the measured rows
/// (T-62: stereo 44.1/48 kHz at ≤ 64 kbit/s), otherwise the input rate.
fn auto_stream_rate(input: u32, channels: u8, mode: RateMode) -> u32 {
    if !cfg!(feature = "resample") || channels != 2 {
        return input;
    }
    // E-11b (17 §10.2): VBR takes the row of its segment key `SEG_V[v]`.
    let kbps = mode.segment_kbps();
    // R_eff = kbps for stereo; the bitrate must exist at the LSF rate.
    if kbps > 64 || !crate::bandwidth::LSF_KBPS.contains(&kbps) {
        return input;
    }
    match input {
        44_100 => 22_050,
        48_000 => 24_000,
        // 32 kHz → 16 kHz and non-MP3 input rates are not measured rows (D-0204).
        _ => input,
    }
}

/// The ABR controller of `c` (`None` unless ABR): the E-11c control with the E-34 knobs and,
/// with `experiments`, the E-41 counterfactuals (② every frame a λ₀ CBR frame, ②′ the
/// scaled target).
fn abr_state(c: &Config) -> Option<crate::abr::AbrState> {
    let n = c.abr?;
    #[allow(unused_mut)] // set only with `experiments`
    let mut a = crate::abr::AbrState::with_knobs(&c.header, n, c.abr_knobs);
    #[cfg(feature = "experiments")]
    {
        a.cbr_only = c.abr_cbr_budget;
        a.set_guards(c.abr_guard_head, c.abr_guard_emin);
        if c.abr_target_permille != 0 {
            a.scale_target(&c.header, n, c.abr_target_permille);
        }
    }
    Some(a)
}

/// The segment key of `mode` for `channels` ([`RateMode::segment`], design 17 §10.1). With
/// the task E-38 counterfactual `vbr_mono_seg_old` a mono VBR stream takes the table before
/// E-35 ([`crate::vbr::SEG_V_E34`]); with the task E-48 off path `no_v7_seg96` V7 takes
/// [`crate::vbr::SEG_V7_OFF`]; a step without its task E-51 [`crate::vbr::VBR_T155`] row in
/// force takes [`crate::vbr::SEG_V_E50`]; otherwise `mode.segment()`. Every reader of a VBR segment key
/// that has the overrides goes through here (or [`crate::vbr::seg_kbps_cfg`]).
#[cfg_attr(not(feature = "experiments"), allow(unused_variables))]
fn seg_of(mode: RateMode, channels: u8, o: &Overrides) -> RateMode {
    if let RateMode::Vbr { quality } = mode {
        if crate::vbr::v7_off(quality, o.no_v7_seg96) {
            return RateMode::Cbr {
                kbps: crate::vbr::SEG_V7_OFF,
            };
        }
    }
    if let RateMode::Vbr { quality } = mode {
        // S-63 (17 §10.15 (가)): V1 on the 192 key (E-52: both builds).
        if quality == 1 && o.vbr_seg_v1 == 192 {
            return RateMode::Cbr { kbps: 192 };
        }
    }
    #[cfg(feature = "experiments")]
    if let RateMode::Vbr { quality } = mode {
        if o.vbr_mono_seg_old && channels == 1 {
            return RateMode::Cbr {
                kbps: crate::vbr::SEG_V_E34[usize::from(quality.min(9))],
            };
        }
    }
    // Task E-51: a step whose T-155 row is off keeps its key before E-51.
    if let RateMode::Vbr { quality } = mode {
        let i = usize::from(quality.min(9));
        if crate::vbr::VBR_T155[i].is_some() && crate::vbr::t155_row(quality, o).is_none() {
            return RateMode::Cbr {
                kbps: crate::vbr::SEG_V_E50[i],
            };
        }
    }
    mode.segment()
}

/// Stream rate of the 96 segment (D-0229, T-82 ④, task E-25).
const S32_RATE: u32 = 32_000;

/// Stream rate of [`RateSelect::Auto`] on the 96 segment (D-0229, T-82 ④, task E-25):
/// 32 kHz for [`Preset::Normal`] CBR 96 stereo from a 44.1/48 kHz input, on the measured
/// path ([`RateTable::Auto`], the gain search, the [`Outer::Draw`] outer layer); `None`
/// elsewhere (and without the `resample` feature).
fn s32_stream_rate(c: &EncoderConfig) -> Option<u32> {
    let o = &c.overrides;
    let on = cfg!(feature = "resample")
        && matches!(c.preset, Preset::Normal)
        && matches!(seg_of(c.mode, c.channels, o), RateMode::Cbr { kbps: 96 })
        && c.channels == 2
        && matches!(c.sample_rate, 44_100 | 48_000)
        && o.rate_table == RateTable::Auto
        && o.on_measured_path()
        && matches!(o.outer, Outer::Draw);
    on.then_some(S32_RATE)
}

/// Stream rate of [`RateSelect::Auto`] on the mono 32 segment (D-0238, T-87 ⓗL, task E-27):
/// half the input rate (22.05/24 kHz, MPEG-2 LSF) for [`Preset::Normal`] CBR 32 mono from a
/// 44.1/48 kHz input, on the measured path ([`RateTable::Auto`], the gain search, the
/// [`Outer::Draw`] outer layer); `None` elsewhere (and without the `resample` feature).
fn m32_stream_rate(c: &EncoderConfig) -> Option<u32> {
    let o = &c.overrides;
    let on = cfg!(feature = "resample")
        && matches!(c.preset, Preset::Normal)
        && matches!(seg_of(c.mode, c.channels, o), RateMode::Cbr { kbps: 32 })
        && c.channels == 1
        && matches!(c.sample_rate, 44_100 | 48_000)
        && o.rate_table == RateTable::Auto
        && o.on_measured_path()
        && matches!(o.outer, Outer::Draw);
    on.then_some(c.sample_rate / 2)
}

/// The six rates the encoder writes (D-0053 ⑪: no MPEG-2.5).
const SORI_RATES: [u32; 6] = [48_000, 44_100, 32_000, 24_000, 22_050, 16_000];

/// Input rate range when resampling (18 §5, §6 ①).
fn resample_input_ok(input: u32, stream: u32) -> bool {
    (4_000..=384_000).contains(&input) && u64::from(input) <= 12 * u64::from(stream)
}

/// Family base rate of `f` (18 §6 ②): `f` itself for a sori rate; above 48 kHz 44.1 k for
/// multiples of 11 025 Hz, else 48 k; below 48 kHz the smallest family rate `≥ f`
/// (44.1 family: 22.05/44.1; 48 family: 16/24/32/48), else 48 k.
fn rate_base(f: u32) -> u32 {
    if SORI_RATES.contains(&f) {
        return f;
    }
    let family44 = f % 11_025 == 0;
    if f > 48_000 {
        return if family44 { 44_100 } else { 48_000 };
    }
    let family: &[u32] = if family44 {
        &[22_050, 44_100]
    } else {
        &[16_000, 24_000, 32_000, 48_000]
    };
    family.iter().copied().find(|&r| r >= f).unwrap_or(48_000)
}

/// Encoder settings (design 10 §3). No `Default`: sample rate, channels and bitrate are the
/// caller's choice — start from [`EncoderConfig::cbr`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderConfig {
    /// Input PCM rate. With [`RateSelect::Input`]: 32000 | 44100 | 48000 (MPEG-1) or
    /// 16000 | 22050 | 24000 (MPEG-2 LSF); when resampling, 4000..=384000 with
    /// `sample_rate ≤ 12 ×` the stream rate.
    pub sample_rate: u32,
    /// 1 or 2.
    pub channels: u8,
    /// Rate control.
    pub mode: RateMode,
    /// Speed/quality preset.
    pub preset: Preset,
    /// Stereo coding.
    pub stereo: StereoMode,
    /// Tag frame.
    pub info_tag: InfoTagMode,
    /// CRC-protected frames (design 08 §6.3).
    pub crc: bool,
    /// Header copyright bit.
    pub copyright: bool,
    /// Header original bit (default true, D-0053 ⑥).
    pub original: bool,
    /// Lowpass (design 14 §2.2): `None` = the upper-limit table row of
    /// `(sample_rate, channels, kbps)`; `Some(f)` = cut at `f` Hz with the table's rounding
    /// (sfb boundary below long sfb 21, line-level inside it), `f ≥ sample_rate / 2` = no cut.
    pub lowpass_hz: Option<u32>,
    /// Experiment switches.
    pub overrides: Overrides,
    /// Stream (MP3) sample rate (design 18 §6). Default [`RateSelect::Auto`] (D-0204).
    pub output_rate: RateSelect,
}

impl EncoderConfig {
    /// CBR at `kbps` with every other field at its default: preset `Normal`, stereo `Auto`,
    /// Info tag `Auto` (none when streaming, complete in [`encode_to_vec`]), no CRC,
    /// original, table lowpass, stream rate [`RateSelect::Auto`] (stereo ≤ 64 kbit/s at
    /// 44.1 / 48 kHz is coded at half the rate, D-0204; [`RateSelect::Input`] keeps it).
    pub const fn cbr(sample_rate: u32, channels: u8, kbps: u16) -> Self {
        Self {
            sample_rate,
            channels,
            mode: RateMode::Cbr { kbps },
            preset: Preset::Normal,
            stereo: StereoMode::Auto,
            info_tag: InfoTagMode::Auto,
            crc: false,
            copyright: false,
            original: true,
            lowpass_hz: None,
            overrides: Overrides::DEFAULT,
            output_rate: RateSelect::Auto,
        }
    }

    /// This configuration with [`EncoderConfig::output_rate`] = `rate` (e.g.
    /// `EncoderConfig::cbr(44_100, 2, 64).with_output_rate(RateSelect::Input)` keeps the input
    /// rate where the default [`RateSelect::Auto`] would halve it).
    #[must_use]
    pub const fn with_output_rate(mut self, rate: RateSelect) -> Self {
        self.output_rate = rate;
        self
    }

    /// The stream (MP3) sample rate of this configuration (design 18 §6 ①②): checks the
    /// rates and, when it differs from `sample_rate`, that resampling is built in.
    ///
    /// # Errors
    /// [`EncodeError::InvalidSampleRate`] for a stream rate that is not an MPEG-1/2 rate or an
    /// input rate outside the resampler's range; [`EncodeError::Unsupported`]
    /// `(`[`Feature::Resample`]`)` without the `resample` feature.
    pub fn stream_sample_rate(&self) -> Result<u32, EncodeError> {
        let input = self.sample_rate;
        let stream = match self.output_rate {
            RateSelect::Input => input,
            RateSelect::Auto => s32_stream_rate(self)
                .or_else(|| m32_stream_rate(self))
                .unwrap_or_else(|| {
                    let seg = seg_of(self.mode, self.channels, &self.overrides);
                    auto_stream_rate(input, self.channels, seg)
                }),
            RateSelect::Fixed(hz) => {
                if !SORI_RATES.contains(&hz) {
                    return Err(EncodeError::InvalidSampleRate(hz));
                }
                hz
            }
            RateSelect::Recommended => {
                if !(4_000..=384_000).contains(&input) {
                    return Err(EncodeError::InvalidSampleRate(input));
                }
                let base = rate_base(input);
                match self.mode {
                    RateMode::Cbr { kbps } | RateMode::Abr { kbps } => {
                        recommended_sample_rate(base, kbps, self.channels).sample_rate
                    }
                    // VBR has no nominal rate yet (17 §4, E-11): stay at the base rate.
                    RateMode::Vbr { .. } => base,
                }
            }
        };
        if stream != input {
            if !resample_input_ok(input, stream) {
                return Err(EncodeError::InvalidSampleRate(input));
            }
            if !cfg!(feature = "resample") {
                return Err(EncodeError::Unsupported(Feature::Resample));
            }
        }
        Ok(stream)
    }

    /// `ns_profile` row of this configuration (design 16 §5.1): the CBR bitrate or the ABR
    /// target per channel; VBR has no target and takes row 128. Fixed for the stream.
    pub(crate) fn ns_row(&self) -> NsRow {
        // E-11b (17 §10.3): VBR takes the row of its segment key, fixed for the stream.
        NsRow::of(
            seg_of(self.mode, self.channels, &self.overrides).segment_kbps(),
            self.channels,
        )
    }

    /// Validate (design 10 §3.1: every configuration error is found here) and build the
    /// frame coder configuration. [`RateTable::Auto`]'s segment values are filled in first
    /// (task E-21); the experiment check reads the caller's overrides.
    pub(crate) fn validate(&self) -> Result<Config, EncodeError> {
        self.validate_as(self.validate_experiment_flag())
    }

    /// Whether the caller's overrides hold an experiment value (the flag of
    /// [`Self::validate`]).
    pub(crate) fn validate_experiment_flag(&self) -> bool {
        // E-42: the ABR knob fields exist in both builds (the 96·192 segment fills them); a
        // caller's own value needs the feature (D-0138 ①) but stays allowed on the ABR path
        // with it (E-34, E-39).
        // E-50: and the G2 guard (the 128·160 segment fills it).
        let abr_explicit = self.overrides.abr_inherit_segment
            || !abr_knobs_default(self.overrides.abr_knobs)
            || self.overrides.abr_guard_short != 0;
        // E-43: likewise the C40 reservoir gate (the 96 segment fills it).
        let gate_explicit = self.overrides.em_resv_gate != 0;
        // E-52: likewise V1's 192 key and `dhgr` (the two-pass default sets them on its copy,
        // [`Self::validate_as`]).
        let ad_explicit = self.overrides.vbr_seg_v1 != 0 || self.overrides.vbr_dhgr;
        self.overrides.is_experiment()
            || (!crate::EXPERIMENTS && (abr_explicit || gate_explicit || ad_explicit))
    }

    /// [`Self::validate`] with `experiment` given — E-52's two-pass V1 validates its AD copy
    /// (`vbr_seg_v1` 192, `vbr_dhgr`) with the caller's own flag.
    pub(crate) fn validate_as(&self, experiment: bool) -> Result<Config, EncodeError> {
        let mut c = *self;
        // A bad stream rate is reported by `validate_filled` itself.
        if let Ok(fs) = self.stream_sample_rate() {
            // E-24/E-25: the default output rate's own resampling decision (LSF half rate,
            // `auto_stream_rate`; 32 kHz, `s32_stream_rate`). E-20: the LSF segments also ask
            // for joint stereo — T-79/T-81 measured `StereoMode::Auto` only (with `LeftRight`
            // the E-24 values change no byte; ⑧'s quantiser would).
            let auto_resampled =
                matches!(self.output_rate, RateSelect::Auto) && fs != self.sample_rate;
            let joint_stereo = matches!(self.stereo, StereoMode::Auto);
            c.overrides = self.overrides.with_rate_table(
                self.preset,
                self.mode,
                fs,
                self.channels,
                auto_resampled,
                joint_stereo,
            );
            // E-26 (D-0237): T-88 Ⓑ²'s 15.1 kHz band on the 96 segment's 32 kHz stream
            // (the same path conditions as the overrides' fill; an explicit cut wins).
            let o = &self.overrides;
            // E-39: an inheriting ABR stream reads the fills of its CBR rate (E-42: the
            // filled overrides — the ABR 96·192 segment inherits by default).
            let fill = c.overrides.fill_mode(self.mode, fs);
            // E-41 ①: with `REST` excluded the 32 kHz band reads ABR's own key.
            let fill_rest = if o.inherit_excluded(crate::abr::inherit_cell::REST) {
                self.mode
            } else {
                fill
            };
            if in_s32_segment(
                self.preset,
                seg_of(fill_rest, self.channels, &self.overrides),
                fs,
                self.channels,
                auto_resampled,
            ) && o.rate_table == RateTable::Auto
                && o.on_measured_path()
                && matches!(o.outer, Outer::Draw)
                && self.lowpass_hz.is_none()
                && !o.no_lowpass
            {
                c.lowpass_hz = Some(S32_LOWPASS_HZ);
            }
            // E-33 (D-0277): T-112 `128-d33pg`'s C33 band on the 128 segment (the same path
            // conditions as the overrides' fill, any outer layer; an explicit cut wins).
            if in_d33pg_segment(self.preset, fill, fs, self.channels)
                && !(fill != self.mode && o.inherit_excluded(crate::abr::inherit_cell::C33))
                && o.rate_table == RateTable::Auto
                && o.on_measured_path()
                && self.lowpass_hz.is_none()
                && !o.no_lowpass
            {
                c.lowpass_hz = Some(D33PG_LOWPASS_HZ);
            }
        }
        // Task E-51 (C58, D-0341): V9's T-155 row cuts a **stereo** stream at 11.25 kHz as an
        // explicit `lowpass_hz` would (T-155 `v9-c1lp11`); mono keeps its band row. An
        // explicit cut or `no_lowpass` wins.
        if let RateMode::Vbr { quality } = self.mode {
            let o = &self.overrides;
            if let Some(f) = crate::vbr::t155_row(quality, o).and_then(|r| r.stereo_lowpass_hz) {
                if self.channels == 2 && self.lowpass_hz.is_none() && !o.no_lowpass {
                    c.lowpass_hz = Some(f);
                }
            }
        }
        // Task E-97 (S-131): CBR 320 `s40`'s band at the stream rate (an explicit cut wins).
        if let Ok(fs) = self.stream_sample_rate() {
            if let Some(f) = c320_s40_lowpass(self, fs) {
                c.lowpass_hz = Some(f);
            }
        }
        // E-73: the caller left the M/S decision to the table (`CBR_MS_CORR`'s condition).
        let ms_filled = self.overrides.ms_stereo == Overrides::DEFAULT.ms_stereo;
        c.validate_filled(experiment, ms_filled)
    }

    /// [`Self::validate`] after the rate table; `experiment` = the caller's overrides hold an
    /// experiment value; `ms_filled` = the caller's [`Overrides::ms_stereo`] was its default
    /// (the table's value is in force — task E-73).
    #[allow(clippy::too_many_lines)] // one flat list of checks and field copies
    fn validate_filled(&self, experiment: bool, ms_filled: bool) -> Result<Config, EncodeError> {
        if !(1..=2).contains(&self.channels) {
            return Err(EncodeError::InvalidChannels(self.channels));
        }
        // Design 18 §6: everything below is about the stream rate.
        let fs = self.stream_sample_rate()?;
        let version = crate::encoder::mpeg_version(fs)?;
        let kbps = match self.mode {
            RateMode::Cbr { kbps } => kbps,
            RateMode::Abr { kbps } => {
                // 17 §3.3 (E-11c): the target must be reachable on the stream —
                // `8·N(i_min) ≤ R_t ≤ 8·N(i_max)`.
                let top = crate::vbr::kbps_max(version.is_lsf());
                let probe = Config::new(self.channels, fs, top)?;
                if !crate::abr::target_ok(&probe.header, kbps) {
                    return Err(EncodeError::InvalidBitrate { kbps, version });
                }
                top
            }
            RateMode::Vbr { quality } => {
                if quality > 9 {
                    return Err(EncodeError::InvalidQuality(quality));
                }
                // 17 §10.5 (E-11a): the header carries the largest index (buffer sizes);
                // every frame picks its own.
                crate::vbr::kbps_max(version.is_lsf())
            }
        };
        let mut cfg = Config::new(self.channels, fs, kbps)?;
        if let RateMode::Vbr { quality } = self.mode {
            cfg.vbr = Some(quality);
            cfg.no_v6_mono_column = self.overrides.no_v6_mono_column;
            cfg.no_v7_seg96 = self.overrides.no_v7_seg96;
            cfg.vbr_seg_v1 = self.overrides.vbr_seg_v1;
            let o = &self.overrides;
            cfg.vbr_t155 = crate::vbr::t155_row(quality, o).is_some();
            #[cfg(feature = "experiments")]
            {
                cfg.vbr_l = self.overrides.vbr_l;
                cfg.vbr_mono_seg_old = self.overrides.vbr_mono_seg_old;
            }
            // E-11b (17 §10.6): the band of the segment key's table row (a version's
            // bitrate — `SEG_V` holds no 320/LSF-only value; the row exists at both).
            let seg = seg_of(self.mode, self.channels, &self.overrides).segment_kbps();
            cfg.cut =
                crate::bandwidth::table_cutoff(fs, self.channels, seg).unwrap_or(Cutoff::NONE);
        }
        if let RateMode::Abr { kbps } = self.mode {
            // E-11c (17 §10.1, §10.6): the band of the segment key `⌊kbps⌋_tab`, as VBR.
            cfg.abr = Some(kbps);
            // E-34: the diagnosis knobs (default = the E-11c control; E-42: w4 on the ABR
            // 96·192 segment, filled by the rate table in both builds; a caller's own value
            // needs the feature — refused below without it).
            #[cfg(feature = "experiments")]
            {
                if !self.overrides.abr_knobs.valid() {
                    return Err(EncodeError::Unsupported(Feature::AbrKnobRange));
                }
                // E-41: the cell set and the CBR-budget counterfactual.
                if self.overrides.abr_inherit_exclude & !crate::abr::inherit_cell::ALL != 0 {
                    return Err(EncodeError::Unsupported(Feature::AbrKnobRange));
                }
                cfg.abr_cbr_budget = self.overrides.abr_cbr_budget;
                let p = self.overrides.abr_target_permille;
                if p != 0 && !(500..=2000).contains(&p) {
                    return Err(EncodeError::Unsupported(Feature::AbrKnobRange));
                }
                cfg.abr_target_permille = p;
                // E-45: the reset counterfactual and the rate guards.
                let o = &self.overrides;
                if o.abr_keep_reset & !crate::abr::keep_reset::ALL != 0
                    || o.abr_guard_head > 64
                    || o.abr_guard_emin > 100
                {
                    return Err(EncodeError::Unsupported(Feature::AbrKnobRange));
                }
                cfg.abr_guard_head = o.abr_guard_head;
                cfg.abr_guard_emin = o.abr_guard_emin;
            }
            // E-45 G2 (E-50: both builds; the 128·160 segment fills `d = 2`, a caller's own
            // value needs the feature — refused below without it).
            // (Without the feature a caller's value is refused as an experiment below; the
            // fill is 2.)
            #[cfg(feature = "experiments")]
            if self.overrides.abr_guard_short > 4 {
                return Err(EncodeError::Unsupported(Feature::AbrKnobRange));
            }
            cfg.abr_guard_short = self.overrides.abr_guard_short;
            cfg.abr_knobs = self.overrides.abr_knobs;
            // E-62 (C65, D-0369): the row's M/S correlation rule — the row's stream conditions
            // (`in_abr_w4_segment`, as `fill_abr_w4`) with its own off switch. It acts on
            // two-channel M/S frames only, so a mono stream codes as without it.
            let o = &self.overrides;
            if o.rate_table == RateTable::Auto && o.on_measured_path() && !o.no_abr_ms_corr {
                let resampled =
                    matches!(self.output_rate, RateSelect::Auto) && fs != self.sample_rate;
                if let Some(row) = in_abr_w4_segment(self.preset, self.mode, fs, resampled) {
                    cfg.ms_corr = row.ms_corr;
                }
            }
            cfg.cut = crate::bandwidth::table_cutoff(fs, self.channels, self.mode.segment_kbps())
                .unwrap_or(Cutoff::NONE);
        }
        // D-0138 ①: experiment values need the feature (after the rate checks above, so a
        // bad rate still reports itself first).
        if !crate::EXPERIMENTS && experiment {
            return Err(EncodeError::Unsupported(Feature::Experiments));
        }
        if let Some(f) = self.lowpass_hz {
            // `validate` checked the sample rate already.
            cfg.cut = Cutoff::from_hz(fs, f).unwrap_or(Cutoff::NONE);
        }
        if self.overrides.no_lowpass {
            cfg.cut = Cutoff::NONE;
        }
        // 19 §3.1 L3 (E-16): range at every rate; the cut only at the LSF rates on the table
        // row (an explicit `lowpass_hz` or `no_lowpass` is the caller's own cut).
        #[cfg(feature = "experiments")]
        {
            let l = self.overrides.lsf_lowpass;
            if !l.is_valid() {
                return Err(EncodeError::Unsupported(Feature::LsfLowpassRange));
            }
            if version.is_lsf() && self.lowpass_hz.is_none() && !self.overrides.no_lowpass {
                cfg.cut = crate::lsf::lowpass_cut(fs, cfg.cut, l);
            }
        }
        cfg.lowpass_tag = if self.overrides.no_lowpass {
            0
        } else {
            lame_lowpass_byte(fs, cfg.cut)
        };
        cfg.header.crc_protected = self.crc;
        cfg.header.copyright = self.copyright;
        cfg.header.original = self.original;
        if self.overrides.flat_mask {
            cfg.mask = crate::encoder::MaskSource::Flat;
        }
        // D-0126 ③: block switching on unless asked otherwise (task E-04g; off from D-0090 ①).
        cfg.blocks = if self.overrides.long_blocks_only {
            BlockMode::Long
        } else if let Some(seq) = self.overrides.block_sequence {
            BlockMode::Forced(seq)
        } else if self.overrides.block_switching {
            BlockMode::Auto
        } else {
            BlockMode::Long
        };
        cfg.gg_search = self.overrides.gg_search;
        cfg.quant_search = self.overrides.quant_search;
        cfg.hull_shift = self.overrides.hull_shift;
        cfg.hull_widen = self.overrides.hull_widen;
        cfg.hull_gg1 = self.overrides.hull_gg1;
        // 12 §2.3.1.1: `ReassignGated { tau_db ∈ {10, 20, …, 60} }`.
        #[cfg(feature = "experiments")]
        if !self.overrides.ms_mask_mono.is_valid() {
            return Err(EncodeError::Unsupported(Feature::MsGateRange));
        }
        cfg.ms_mask_mono = self.overrides.ms_mask_mono;
        cfg.band_hysteresis = self.overrides.band_hysteresis;
        // 14 §3.2.2: `AudibleRelease { release_db ∈ {6, 10} }` (on every quantisation search,
        // as the other values — `Gain` ignores them, 14 §3.2.1 "Gain·Hull").
        #[cfg(feature = "experiments")]
        if !self.overrides.band_hysteresis.is_valid() {
            return Err(EncodeError::Unsupported(Feature::BandReleaseRange));
        }
        if self.overrides.s_band_offset > 1 {
            return Err(EncodeError::Unsupported(Feature::SBandOffsetRange));
        }
        cfg.s_band_offset = self.overrides.s_band_offset;
        cfg.psy_model = self.overrides.psy_model;
        cfg.fast_energy = self.overrides.fast_energy;
        cfg.transform = self.overrides.transform;
        // Design 16 flags (E-10a): base values unless asked; MPEG-1 rates only.
        let o = &self.overrides;
        let flags = PsyFlags {
            temporal_post: o.temporal_post,
            ath_offset_db: o.ath_offset_db,
            ath_shape: o.ath_shape,
            ns_offset: o.ns_offset,
            ns_profile: o.ns_profile.values(self.ns_row()),
            tonality: o.tonality,
            sfb21_thr: o.sfb21_thr,
        };
        let weight_ok = !matches!(o.sfb21_weight, Sfb21Weight::Percent(p) if p > 100);
        if !flags.in_range() || !weight_ok {
            return Err(EncodeError::Unsupported(Feature::PsyFlagRange));
        }
        if (!flags.lsf_ok() || o.sfb21_weight != Sfb21Weight::One) && cfg.header.version.is_lsf() {
            return Err(EncodeError::Unsupported(Feature::PsyFlagsLsf));
        }
        if o.tonality == Some(Tonality::ChaosFft) && o.psy_model == PsyModel::Fast {
            return Err(EncodeError::Unsupported(Feature::ChaosFftFast));
        }
        cfg.psy_flags = flags;
        cfg.sfb21_weight = o.sfb21_weight;
        // 16 §1.3.1 (S-56): the cap bounds `pred_mdct` of the reference model only. E-33:
        // without the feature an explicit cap is an experiment value, so only the 128
        // segment's fill (with `pred_mdct` on the reference model) reaches here.
        #[cfg(not(feature = "experiments"))]
        {
            cfg.pm_cap = o.pm_cap;
        }
        #[cfg(feature = "experiments")]
        if let Some(c) = o.pm_cap {
            if !c.is_valid()
                || o.tonality != Some(Tonality::PredMdct)
                || o.psy_model != PsyModel::Iso
            {
                return Err(EncodeError::Unsupported(Feature::PmCap));
            }
            cfg.pm_cap = Some(c);
        }
        // 16 §1.3.2 (S-58): the gate switches `pred_mdct` of the reference model only.
        #[cfg(feature = "experiments")]
        if let Some(g) = o.pm_gate {
            if !g.is_valid()
                || o.tonality != Some(Tonality::PredMdct)
                || o.psy_model != PsyModel::Iso
            {
                return Err(EncodeError::Unsupported(Feature::PmGate));
            }
            cfg.pm_gate = Some(g);
        }
        // 17 §10.12–§10.13 (S-60): VBR/ABR knobs.
        #[cfg(feature = "experiments")]
        if o.vbr_ref != crate::VbrRef::Max || o.vbr_short_dl != 0 {
            let vbr = matches!(self.mode, RateMode::Vbr { .. } | RateMode::Abr { .. });
            if !vbr || !o.vbr_ref.is_valid() || !matches!(o.vbr_short_dl, 0 | 384 | 768) {
                return Err(EncodeError::Unsupported(Feature::VbrRef));
            }
            cfg.vbr_ref = o.vbr_ref;
            cfg.vbr_short_dl = o.vbr_short_dl;
        }
        // S-63 (17 §10.15): V1 on the 192 key, `dhgr` on a VBR 192 key (VBR only).
        if o.vbr_seg_v1 != 0 || o.vbr_dhgr {
            let key192 = matches!(
                seg_of(self.mode, self.channels, o),
                RateMode::Cbr { kbps: 192 }
            );
            if !matches!(self.mode, RateMode::Vbr { .. })
                || !matches!(o.vbr_seg_v1, 0 | 192)
                || (o.vbr_dhgr && !key192)
            {
                // E-52: without the feature only the two-pass default's own copy gets here.
                #[cfg(feature = "experiments")]
                return Err(EncodeError::Unsupported(Feature::VbrRef));
                #[cfg(not(feature = "experiments"))]
                return Err(EncodeError::Unsupported(Feature::Experiments));
            }
        }
        // S-65 (17 §10.17): the second pass's per-frame `L` schedule (VBR only).
        #[cfg(feature = "experiments")]
        if let Some(s) = o.vbr_l_schedule {
            if !matches!(self.mode, RateMode::Vbr { .. }) || !s.is_valid() {
                return Err(EncodeError::Unsupported(Feature::VbrRef));
            }
            cfg.vbr_l_schedule = Some(s);
        }
        // S-64 (17 §10.16): the M/S-share slope (VBR V6 only) and the G4 side cell (VBR).
        #[cfg(feature = "experiments")]
        if let Some(g) = o.vbr_l_ms_slope {
            if !matches!(self.mode, RateMode::Vbr { quality: 6 }) || !g.is_valid() {
                return Err(EncodeError::Unsupported(Feature::VbrRef));
            }
            cfg.vbr_l_ms_slope = Some(g);
        }

        #[cfg(feature = "experiments")]
        if o.vbr_c29_off && !matches!(self.mode, RateMode::Vbr { .. }) {
            return Err(EncodeError::Unsupported(Feature::VbrRef));
        }
        // Task E-38: the mono counterfactuals of C43 (VBR only; default 0 / false).
        #[cfg(feature = "experiments")]
        if o.vbr_l_mono != 0 || o.vbr_mono_seg_old {
            if !matches!(self.mode, RateMode::Vbr { .. }) || o.vbr_l_mono.unsigned_abs() > 4096 {
                return Err(EncodeError::Unsupported(Feature::VbrRef));
            }
            cfg.vbr_l_mono = o.vbr_l_mono;
        }
        // Task E-37: the loop's caps (a counterfactual of C44 `Loop`; default ±2).
        #[cfg(feature = "experiments")]
        if o.vbr_ref_cap != crate::LoopCap::DEFAULT {
            if !matches!(o.vbr_ref, crate::VbrRef::Loop(_)) || !o.vbr_ref_cap.is_valid() {
                return Err(EncodeError::Unsupported(Feature::VbrRef));
            }
            cfg.vbr_ref_cap = o.vbr_ref_cap;
        }
        // S-62 (17 §10.12.1): the loop's dense-mix guard (VBR only — ABR moves `L` per frame).
        #[cfg(feature = "experiments")]
        if let Some(g) = o.vbr_ref_dense {
            if !matches!(o.vbr_ref, crate::VbrRef::Loop(_))
                || !matches!(self.mode, RateMode::Vbr { .. })
                || !g.is_valid()
            {
                return Err(EncodeError::Unsupported(Feature::VbrRef));
            }
            cfg.vbr_ref_dense = Some(g);
        }
        // Task E-47 (D-0316 ③·D-0321 ②): the C44 default of VBR V4·V6 — the step's
        // `C44_V` row (reference, caps, dense guard, C45 and the calibrated `L`) on an
        // MPEG-1 stream (where T-140/T-145 measured it), unless its off switch is set or
        // the caller gave C44 values of its own (`experiments`).
        // Task E-51 (D-0341): a step's T-155 row brings its own knobs (on every version —
        // T-155 measured V8·V9 on their LSF streams) in place of the C44 row, unless the
        // caller gave C44 values of its own.
        if let (RateMode::Vbr { quality }, true) = (self.mode, cfg.vbr_t155) {
            let own = cfg.vbr_ref != crate::rate::VbrRef::Max
                || cfg.vbr_ref_cap != crate::rate::LoopCap::DEFAULT
                || cfg.vbr_ref_dense.is_some()
                || cfg.vbr_short_dl != 0;
            if let (false, Some(row)) = (own, crate::vbr::VBR_T155[usize::from(quality.min(9))]) {
                cfg.vbr_ref = row.knobs.reference;
                cfg.vbr_ref_cap = row.knobs.cap;
                cfg.vbr_ref_dense = row.knobs.dense;
                cfg.vbr_short_dl = row.knobs.short_dl;
                // Task E-55 (S-68, 17 §10.12.2): the row's kbps floor guard goes with its knobs.
                cfg.vbr_kf = row.kbps_floor;
            }
        }
        if let (RateMode::Vbr { quality }, false) = (self.mode, cfg.vbr_t155) {
            let off = match quality {
                4 => o.no_v4_c44,
                // E-44's off path keeps its promise (the V6 bytes after E-43): no C44 row.
                6 => o.no_v6_c44 || o.no_v6_mono_column,
                _ => true,
            };
            let own = cfg.vbr_ref != crate::rate::VbrRef::Max
                || cfg.vbr_ref_cap != crate::rate::LoopCap::DEFAULT
                || cfg.vbr_ref_dense.is_some()
                || cfg.vbr_short_dl != 0;
            if let (false, false, false, Some(row)) = (
                off,
                own,
                version.is_lsf(),
                crate::vbr::C44_V[usize::from(quality.min(9))],
            ) {
                cfg.vbr_ref = row.reference;
                cfg.vbr_ref_cap = row.cap;
                cfg.vbr_ref_dense = row.dense;
                cfg.vbr_short_dl = row.short_dl;
                cfg.vbr_c44 = true;
            }
        }
        // 16 §4.2.1 (S-59): the guard swaps in the reference model's ISO-floor ratios (both
        // builds since E-36: the 192 segment's g0). Without the feature only the filled
        // `Some(0)` gets here (an explicit value is an experiment), which the fill already
        // checked against the model and `temporal_post`.
        #[cfg(not(feature = "experiments"))]
        {
            cfg.hf_cap_guard = o.hf_cap_attack_guard;
        }
        #[cfg(feature = "experiments")]
        if let Some(n) = o.hf_cap_attack_guard {
            if n > 4
                || o.psy_model != PsyModel::Iso
                || !matches!(o.temporal_post, TemporalPost::Off)
            {
                return Err(EncodeError::Unsupported(Feature::HfCapGuard));
            }
            cfg.hf_cap_guard = Some(n);
        }
        // 11 §2.6.11 (S-57): the guard reads the reference model's FFTs and gates C29.
        #[cfg(feature = "experiments")]
        if let Some(gd) = o.attack_hf_tonal_guard {
            if !gd.is_valid()
                || o.attack_pre_gate_hf.is_none()
                || (gd.needs_sfm() && o.psy_model != PsyModel::Iso)
            {
                return Err(EncodeError::Unsupported(Feature::HfTonalGuard));
            }
            cfg.hf_tonal_guard = Some(gd);
        }
        #[cfg(feature = "experiments")]
        if o.hf_cap_attack_guard_h != 0 {
            if o.hf_cap_attack_guard.is_none() || !matches!(o.hf_cap_attack_guard_h, 15 | 20) {
                return Err(EncodeError::Unsupported(Feature::HfCapGuard));
            }
            cfg.hf_cap_guard_h = o.hf_cap_attack_guard_h;
        }
        if self.overrides.ms_threshold == MsThreshold::J1Mld {
            return Err(EncodeError::Unsupported(Feature::MsJ1Mld));
        }
        let attack = self.overrides.attack_flags();
        if !attack.is_valid() {
            return Err(EncodeError::Unsupported(Feature::AttackGateRange));
        }
        cfg.attack = attack;
        // Tasks E-94·E-94b: the Huffman region search (every stream; values unchanged).
        cfg.region_search = !self.overrides.no_region_search;
        self.outer_flags(&mut cfg)?;
        // Design 12 §6: joint stereo in every frame of the M/S branches (the Info frame
        // copies this header's mode).
        if self.channels == 2
            && self.stereo == StereoMode::Auto
            && self.overrides.ms_stereo != MsStereo::LrOnly
        {
            cfg.ms = self.overrides.ms_stereo;
            cfg.header.mode = sori_mp3_core::ChannelMode::JointStereo;
        }
        // E-73 (C65, D-0396): the CBR row's M/S correlation rule and guards ([`CBR_MS_CORR`]
        // — its conditions; `cfg.ms` is S2's `MsAlways` only on two channels with joint stereo,
        // and the caller's own decision, `MsAlways` included, is kept).
        let o = &self.overrides;
        if o.rate_table == RateTable::Auto && o.on_measured_path() && !o.no_cbr_ms_corr {
            let always = ms_filled && cfg.ms == MsStereo::MsAlways;
            if let Some(row) = cbr_ms_corr(self.preset, self.mode, fs, self.channels, always) {
                cfg.ms_corr = Some(row.rule);
                cfg.ms_guard = row.guard;
                cfg.ms_diffuse = row.diffuse;
            }
        }
        if cfg.variable() {
            // 17 §10.3 (E-11b): the two values whose meaning changes in VBR, whatever was
            // asked — S2's budget split (every channel codes at the same noise target) and
            // r3's SHORT draw (a CBR slot/reservoir rule; the `Current` decisions). Task E-45
            // (a): an inheriting ABR stream may keep either (`abr_keep_reset`).
            #[cfg(feature = "experiments")]
            let keep = if cfg.abr.is_some() {
                self.overrides.abr_keep_reset
            } else {
                0
            };
            #[cfg(not(feature = "experiments"))]
            let keep = 0u8;
            if keep & crate::abr::keep_reset::S2 == 0 {
                cfg.gain_ms_split = crate::stereo::GainMsSplit::Equal;
            }
            if keep & crate::abr::keep_reset::R3 == 0 {
                cfg.short_draw = ShortReservoirDraw::Current;
            }
        }
        if cfg.vbr.is_some() && !self.vbr_path_ok(&cfg, experiment) {
            return Err(EncodeError::Unsupported(Feature::VbrPath));
        }
        // E-11c: ABR codes VBR frames — the same path (the fast preset's constant λ₀ curve of
        // 17 §3.4 waits for the fast VBR path, which E-11a left out).
        if cfg.abr.is_some() && !self.vbr_path_ok(&cfg, experiment) {
            return Err(EncodeError::Unsupported(Feature::Abr));
        }
        Ok(cfg)
    }

    /// Whether a VBR configuration is on the E-11a path (17 §10.8): [`Preset::Normal`], no
    /// experiment value, the gain search with the `Draw` outer layer and the ISO quantiser
    /// (MPEG-1, or LSF with the gain quantiser), and a tag mode that does not need the
    /// length in advance.
    fn vbr_path_ok(&self, cfg: &Config, experiment: bool) -> bool {
        let o = &self.overrides;
        self.preset == Preset::Normal
            && !experiment
            && o.quant_search == QuantSearch::Gain
            && matches!(o.outer, Outer::Draw)
            && cfg.rate == crate::encoder::Quantiser::Iso
            && (!cfg.header.version.is_lsf() || cfg.lsf_gain())
            && !matches!(self.info_tag, InfoTagMode::Exact { .. })
    }
}

/// 10 §4.8.7 C31 and §4.8.8 C34 (a) (S-51, S-52): extensions of a `Rule` draw (the
/// effective one, after the rate table).
#[cfg(feature = "experiments")]
fn draw_extensions(o: &Overrides, cfg: &mut Config) -> Result<(), EncodeError> {
    // 10 §4.8.7 (S-51, C31): only on top of a `Rule` draw (the effective one, after the
    // rate table).
    if o.short_draw_gate_db != 0 {
        let db = o.short_draw_gate_db;
        if crate::attack::draw_gate_of_db(db).is_none()
            || !matches!(cfg.short_draw, ShortReservoirDraw::Rule(_))
        {
            return Err(EncodeError::Unsupported(Feature::ShortDrawRule));
        }
        cfg.short_draw_gate = db;
    }
    // 10 §4.8.8 (S-52, C34 (a)): acts only on a `Rule` draw — a stream without one (e.g.
    // mono 128, outside the rate table's rule) keeps its bytes.
    if o.short_draw_start > 8 {
        return Err(EncodeError::Unsupported(Feature::ShortDrawRule));
    }
    if matches!(cfg.short_draw, ShortReservoirDraw::Rule(_)) {
        cfg.short_draw_start = o.short_draw_start;
    }
    Ok(())
}

impl EncoderConfig {
    /// Design 13 / R-15 §3 ③ flags (E-07a) into `cfg`.
    fn outer_flags(&self, cfg: &mut Config) -> Result<(), EncodeError> {
        let o = &self.overrides;
        if o.outer != Outer::Draw && cfg.header.version.is_lsf() {
            return Err(EncodeError::Unsupported(Feature::OuterLsf));
        }
        // 13 §5 (D-0149 ②): the normal preset plans on the 09 §6 hulls and λ.
        if o.outer == Outer::Normal && o.quant_search != QuantSearch::Hull {
            return Err(EncodeError::Unsupported(Feature::OuterNormalGain));
        }
        if o.short_budget_weight != ShortBudgetWeight::W1_0 && o.quant_search == QuantSearch::Hull {
            return Err(EncodeError::Unsupported(Feature::ShortWeightHull));
        }
        if o.sf_repr != SfRepr::Rule && cfg.header.version.is_lsf() {
            return Err(EncodeError::Unsupported(Feature::SfReprLsf));
        }
        cfg.sf_repr = match o.sf_repr {
            SfRepr::Rule => None,
            // 09 §6.5.1: the fast preset's reduced set (two scales, the rule's `preflag`).
            SfRepr::Bits if self.preset == Preset::Fast => Some(ReprSet::Scales),
            SfRepr::Bits => Some(ReprSet::Full),
        };
        cfg.outer = o.outer;
        cfg.short_weight = o.short_budget_weight;
        // 10 §4.8 (S-45, 정식 판 E-22): the rule rides on the `Draw` outer layer and the gain
        // search only (the targeted split is the gain search's unit weights; `Hull` and
        // `IsoLoop` take the frame sum only — 10 §4.8.3); ranges as the CLI. CBR only:
        // ABR/VBR are refused before this.
        if let ShortReservoirDraw::Rule(r) = o.short_reservoir_draw {
            if o.outer != Outer::Draw
                || o.quant_search != QuantSearch::Gain
                || r.rho > 8
                || r.cap > 16
                || r.stop > 8
                || r.repay > 16
                || r.keep > 8
            {
                return Err(EncodeError::Unsupported(Feature::ShortDrawRule));
            }
        }
        cfg.short_draw = o.short_reservoir_draw;
        cfg.short_mask = o.short_mask;
        if !o.hf_hole_fill.is_valid() {
            return Err(EncodeError::Unsupported(Feature::HoleFillRange));
        }
        cfg.hole_fill = o.hf_hole_fill;
        // 09 §6.5.4 거절 rows: range first, then LSF (no scfsi, no scalefactors there yet).
        if !o.sf_smooth.is_valid() || !o.sf_cap.is_valid() {
            return Err(EncodeError::Unsupported(Feature::SfSmoothRange));
        }
        if (o.sf_smooth != SfSmooth::Off || o.sf_cap != SfCap::Clamp) && cfg.header.version.is_lsf()
        {
            return Err(EncodeError::Unsupported(Feature::SfSmoothLsf));
        }
        cfg.sf_smooth = o.sf_smooth;
        cfg.sf_cap = o.sf_cap;
        #[cfg(feature = "experiments")]
        self.iso_flags(cfg)?;
        self.lsf_flags(cfg)?;
        // Without `experiments` only the rate table's `AudibleCapped` (gain search, E-23) or
        // `Equal` gets here; the combination checks are in `iso_flags`.
        #[cfg(not(feature = "experiments"))]
        {
            cfg.gain_ms_split = self.overrides.gain_ms_split;
        }
        cfg.quant_shape = self.quant_shape(cfg)?;
        // 09 §6.10.3 (S-47, C28): range, then the α combinations of 09 §6.10.
        #[cfg(feature = "experiments")]
        if let Some(q) = self.overrides.quant_shape_short {
            let k = match q {
                QuantShape::Auto => None,
                _ => q.eighths(),
            }
            .ok_or(EncodeError::Unsupported(Feature::QuantShapeRange))?;
            if cfg.header.version.is_lsf() {
                return Err(EncodeError::Unsupported(Feature::QuantShapeLsf));
            }
            if !self.shape_allowed(cfg) {
                return Err(EncodeError::Unsupported(Feature::QuantShapeCombo));
            }
            cfg.quant_shape_short = Some(k);
        }
        // 11 §7.2.1 (S-50, C30 ② / ②b): short blocks only, any quantiser path. ②b is the
        // 96 segment's default (E-26), so it is read in every build.
        if !(-2..=3).contains(&self.overrides.sbg_pre_boost) {
            return Err(EncodeError::Unsupported(Feature::QuantShapeRange));
        }
        cfg.sbg_pre_boost = self.overrides.sbg_pre_boost;
        #[cfg(feature = "experiments")]
        {
            cfg.sbg_target = self.overrides.sbg_target;
        }
        #[cfg(feature = "experiments")]
        draw_extensions(&self.overrides, cfg)?;
        // 09 §6.12.2 플래그와 조합 (E-17): range, then the α combinations of 09 §6.10.
        #[cfg(feature = "experiments")]
        if let Some(og) = self.overrides.overflow_guard {
            if !og.is_valid() {
                return Err(EncodeError::Unsupported(Feature::OverflowGuardRange));
            }
            if cfg.header.version.is_lsf() || !self.shape_allowed(cfg) {
                return Err(EncodeError::Unsupported(Feature::OverflowGuardCombo));
            }
            cfg.overflow_guard = Some(og);
        }
        self.high_band_flags(cfg)?;
        // D-0266 ②: C40 one setting away from off.
        if self.overrides.no_energy_match {
            cfg.energy_match = 0;
            cfg.em_resv_gate = 0;
        }
        Ok(())
    }

    /// E-31: without the feature an explicit C39 value is refused as an experiment
    /// (`is_experiment`), so `gg_shift` holds 0 or the 160/128 segment's fill, which
    /// `with_rate_table` only makes where the checks of the feature build would accept it
    /// (MPEG-1, the α combinations). E-33: and `energy_match` holds 0 or the 128 segment's
    /// fill (the same conditions).
    #[cfg(not(feature = "experiments"))]
    #[allow(clippy::unnecessary_wraps)] // the same signature as the feature build's
    fn high_band_flags(&self, cfg: &mut Config) -> Result<(), EncodeError> {
        cfg.gg_shift = self.overrides.gg_shift;
        cfg.energy_match = self.overrides.energy_match;
        // E-43: 0 or the 96 segment's fill (an explicit value is an experiment).
        cfg.em_resv_gate = self.overrides.em_resv_gate;
        Ok(())
    }

    /// 14 §3.2.3 C38 (S-54) and 09 §6.13 C39·C40 (S-55): the high-band experiment
    /// flags — ranges, then the α combinations (as C24).
    #[cfg(feature = "experiments")]
    fn high_band_flags(&self, cfg: &mut Config) -> Result<(), EncodeError> {
        // 14 §3.2.3 (S-54, C38): range, then the α combinations (as C24).
        if let Some(f) = self.overrides.band_floor {
            if !f.is_valid() || cfg.header.version.is_lsf() || !self.shape_allowed(cfg) {
                return Err(EncodeError::Unsupported(Feature::BandFloor));
            }
            cfg.band_floor = Some(f);
        }
        // 09 §6.13 (S-55, C39·C40): ranges, then the α combinations (as C24).
        {
            let o = &self.overrides;
            if o.gg_shift != 0 || o.energy_match != 0 {
                if o.gg_shift > 6
                    || !matches!(o.energy_match, 0 | 5 | 10)
                    || cfg.header.version.is_lsf()
                    || !self.shape_allowed(cfg)
                {
                    return Err(EncodeError::Unsupported(Feature::BandFloor));
                }
                cfg.gg_shift = o.gg_shift;
                cfg.energy_match = o.energy_match;
            }
            // Task E-40: C40's SHORT-draw counterfactuals (no-ops without C40).
            if o.em_draw_floor > 2 || o.em_dense_gate > 50 || o.em_resv_gate > 8 {
                return Err(EncodeError::Unsupported(Feature::BandFloor));
            }
            cfg.em_off_switch = o.em_off_switch;
            cfg.em_draw_floor = o.em_draw_floor;
            cfg.em_dense_gate = o.em_dense_gate;
            cfg.em_resv_gate = o.em_resv_gate;
        }
        Ok(())
    }

    /// 09 §6.10 조합 규칙 (E-14) and the default of D-0172 ③ (E-06f): whether α may be other
    /// than 1 here — an MPEG-1 rate, [`QuantSearch::Gain`], the `Iso` quantiser,
    /// `sf_cap = Clamp` and no `quant_shape_hi`.
    fn shape_allowed(&self, cfg: &Config) -> bool {
        let o = &self.overrides;
        #[cfg(feature = "experiments")]
        if o.quantiser == Quantiser::Flat || o.quant_shape_hi.is_some() {
            return false;
        }
        (!cfg.header.version.is_lsf() || cfg.lsf_gain())
            && o.quant_search == QuantSearch::Gain
            && o.sf_cap == SfCap::Clamp
    }

    /// The `quant_shape` the frame coder runs: `Auto` → α ½ where [`Self::shape_allowed`],
    /// else `Mask` (no error, D-0172 ③); an explicit value other than `Mask` is checked as
    /// before (range, then LSF, then the other quantisers — `quant_shape_hi` is checked in
    /// `iso_flags` first).
    fn quant_shape(&self, cfg: &Config) -> Result<QuantShape, EncodeError> {
        let q = self.overrides.quant_shape;
        match q {
            QuantShape::Auto if self.shape_allowed(cfg) => Ok(auto_shape(cfg)),
            QuantShape::Auto | QuantShape::Mask => Ok(QuantShape::Mask),
            _ if !q.is_valid() => Err(EncodeError::Unsupported(Feature::QuantShapeRange)),
            _ if cfg.header.version.is_lsf() && !cfg.lsf_gain() => {
                Err(EncodeError::Unsupported(Feature::QuantShapeLsf))
            }
            _ if !self.shape_allowed(cfg) => {
                Err(EncodeError::Unsupported(Feature::QuantShapeCombo))
            }
            _ => Ok(q),
        }
    }

    /// 09 §6.9 조합 (E-05j): `IsoLoop` takes no gain-quantiser flag, no LSF rate and not the
    /// flat quantiser; [`Overrides::quantiser`] into `cfg`.
    #[cfg(feature = "experiments")]
    fn iso_flags(&self, cfg: &mut Config) -> Result<(), EncodeError> {
        let o = &self.overrides;
        if matches!(o.quant_search, QuantSearch::IsoLoop(_)) {
            if cfg.header.version.is_lsf() {
                return Err(EncodeError::Unsupported(Feature::IsoLoopLsf));
            }
            if o.quantiser == Quantiser::Flat {
                return Err(EncodeError::Unsupported(Feature::IsoLoopFlat));
            }
            if o.sf_repr != SfRepr::Rule
                || o.sf_smooth != SfSmooth::Off
                || o.sf_cap != SfCap::Clamp
                || o.hf_hole_fill != HfHoleFill::Off
                || o.gg_search != GgSearch::Smallest
            {
                return Err(EncodeError::Unsupported(Feature::IsoLoopFlags));
            }
        }
        cfg.rate = o.quantiser;
        // 10 §4.7 플래그: range first, then the ramp's outer layer.
        if !o.start_reservoir.is_valid() {
            return Err(EncodeError::Unsupported(Feature::StartReservoirRange));
        }
        if o.start_reservoir.ramp().is_some() && o.outer != Outer::Draw {
            return Err(EncodeError::Unsupported(Feature::StartReservoirOuter));
        }
        cfg.start = o.start_reservoir;
        // 09 §6.10.1 플래그와 조합 (E-14b): range, then the other shape, then as above.
        if let Some(h) = o.quant_shape_hi {
            if !h.is_valid() {
                return Err(EncodeError::Unsupported(Feature::QuantShapeHiRange));
            }
            if !matches!(o.quant_shape, QuantShape::Mask | QuantShape::Auto) {
                return Err(EncodeError::Unsupported(Feature::QuantShapeBoth));
            }
            if cfg.header.version.is_lsf() {
                return Err(EncodeError::Unsupported(Feature::QuantShapeLsf));
            }
            if o.quant_search != QuantSearch::Gain
                || o.quantiser == Quantiser::Flat
                || o.sf_cap != SfCap::Clamp
            {
                return Err(EncodeError::Unsupported(Feature::QuantShapeCombo));
            }
        }
        cfg.quant_shape_hi = o.quant_shape_hi;
        // 12 §3.2.1 조합 (E-06h): range, then the two split rules, then the search.
        if o.ms_bit_shift.is_some_and(|m| !m.is_valid()) {
            return Err(EncodeError::Unsupported(Feature::MsBitShiftRange));
        }
        if o.ms_bit_shift.is_some() && o.gain_ms_split != crate::stereo::GainMsSplit::Equal {
            return Err(EncodeError::Unsupported(Feature::GainMsSplitBoth));
        }
        let gain_ms = o.gain_ms_mask != crate::stereo::GainMsMask::Ignore
            || o.ms_bit_shift.is_some()
            || o.gain_ms_split != crate::stereo::GainMsSplit::Equal;
        if gain_ms && o.quant_search != QuantSearch::Gain {
            return Err(EncodeError::Unsupported(Feature::GainMsCombo));
        }
        cfg.gain_ms_mask = o.gain_ms_mask;
        cfg.ms_bit_shift = o.ms_bit_shift;
        cfg.gain_ms_split = o.gain_ms_split;
        // 12 §3.2.3 C49·C50 (S-61).
        if o.ms_split_weight != crate::stereo::MsSplitWeight::Lines
            && (!o.ms_split_weight.is_valid() || !o.gain_ms_split.weighted())
        {
            return Err(EncodeError::Unsupported(Feature::MsSideShare));
        }
        if !matches!(o.ms_hf_margin_db, 0 | 3 | 6) {
            return Err(EncodeError::Unsupported(Feature::MsSideShare));
        }
        cfg.ms_split_weight = o.ms_split_weight;
        cfg.ms_hf_margin_db = o.ms_hf_margin_db;
        Ok(())
    }

    /// 19 §3.1 L1 조합 (E-16) and the per-stream resolution of `GainLowRate` (19 §8.10, 정식
    /// 판 E-20 — the S-44 bytes): only at the LSF rates (not read at MPEG-1). Intensity
    /// stereo (also refused by 19) is not implemented (E-06b), so it cannot be on. Runs right
    /// after `iso_flags` (the check order of the prototype, which ended `iso_flags`).
    fn lsf_flags(&self, cfg: &mut Config) -> Result<(), EncodeError> {
        let o = &self.overrides;
        // D-0253 ① (E-11b): VBR/ABR on an LSF segment stream whose bundle quantiser is the
        // flat one (no noise target to aim at — V8, `SEG_V[8]` = 56) runs the gain
        // quantiser, resolved like CBR's `GainLowRate` on the segment key (17 §10.3 '뜻이
        // 바뀜'). CBR keeps `Flat`.
        let target_mode = matches!(self.mode, RateMode::Vbr { .. } | RateMode::Abr { .. });
        let lsf_quant = if target_mode && o.lsf_quant == crate::LsfQuant::Flat {
            crate::LsfQuant::GainLowRate
        } else {
            o.lsf_quant
        };
        if !cfg.header.version.is_lsf() || lsf_quant == crate::LsfQuant::Flat {
            return Ok(());
        }
        #[cfg(feature = "experiments")]
        let iso = o.quantiser == Quantiser::Iso;
        #[cfg(not(feature = "experiments"))]
        let iso = true;
        if o.quant_search != QuantSearch::Gain || !iso || o.hf_hole_fill != HfHoleFill::Off {
            return Err(EncodeError::Unsupported(Feature::LsfQuantCombo));
        }
        // E-11b (17 §10.1): VBR resolves on its segment key.
        let r = seg_of(self.mode, self.channels, &self.overrides).segment_kbps();
        cfg.lsf_quant =
            lsf_quant.resolve(Some(crate::rate::r_sel(u32::from(r), self.channels == 1)));
        Ok(())
    }
}

/// Values known from the configuration alone (design 10 §7; for the Gopang internal test).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderLimits {
    /// Longest frame, tag frame included.
    pub frame_bytes_max: usize,
    /// Most bytes waiting in the pending queue (frames whose slots a later frame may still
    /// fill; 10 §4.3): `max_begin + frame_bytes_max + (m − 1)·overhead`, `m` the most pending
    /// frames.
    pub max_pending_bytes: usize,
    /// Most samples per channel pushed after a sample before its frame is confirmed:
    /// one frame of input plus the frames a pending frame waits for.
    pub input_lag_samples: usize,
    /// Fixed state of an [`Encoder`] for this configuration (struct + buffers it reserves).
    pub state_bytes: usize,
    /// Growth per frame (VBR/ABR TOC; 0 for CBR).
    pub toc_bytes_per_frame: usize,
    /// LAME `enc_delay` written to the tag (528).
    pub enc_delay: u16,
    /// Sample rate of the MP3 stream (design 18 §6 ⑥: the [`RateSelect`] outcome). The
    /// sample counts above are in stream samples.
    pub stream_sample_rate: u32,
}

/// Progress counters (design 10 §7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderStats {
    /// Audio frames coded so far.
    pub frames: u64,
    /// Bytes confirmed so far (tag frame included).
    pub bytes: u64,
    /// Samples per channel pushed so far (a trailing partial interleaved sample counts).
    pub samples_in: u64,
    /// Non-finite input values replaced by 0.
    pub nonfinite_samples: u64,
    /// Largest `main_data_begin` written.
    pub reservoir_max: u16,
    /// Largest pending-queue size seen, bytes.
    pub pending_bytes_max: usize,
    /// The preset actually running (`Normal` runs as `Fast` until E-05).
    pub preset_effective: Preset,
    /// Frames coded M/S (design 12 §3.1; 0 unless [`Overrides::ms_stereo`] is set).
    pub ms_frames: u64,
    /// M/S ↔ L/R changes between frames (12 §3.1 `ms_switches`).
    pub ms_switches: u64,
    /// C24 diagnostic counters (09 §6.12.5 ⑨, E-17; all 0 without `overflow_guard`). Only
    /// with the `experiments` feature.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub overflow_guard: crate::GuardStats,
    /// S-64 (17 §10.16): stereo frames the shadow M/S rule judged and those it took M/S
    /// (both 0 without `vbr_l_ms_slope`). Only with the `experiments` feature.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub ms_rule: (u64, u64),
    /// S-67 (17 §10.19): VBR frames coded with the G-k tilt and the sum of their `ΔL_f`
    /// (both 0 without `Encoder::set_vbr_gk`). Only with the `experiments` feature.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub vbr_gk: (u64, i64),
    /// S-78 (17 §10.22): attack frames of the G-k attack guard and the frames whose `ΔL_f` it
    /// raised (both 0 without `Encoder::set_vbr_gk_attack`). Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub vbr_gk_att: (u64, u64),
    /// S-79 (14 §2.4): long granules the sfb 21 start-gain pull moved (0 without
    /// `Encoder::set_hf21`). Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub hf21_pulls: u64,
    /// S-80 (14 §3.2.4, measurement only): the sfb 17–20 hole census `[active, coded,
    /// zero_init, zero_capped, zero_gain]` (zeros without `Encoder::set_hole_census`).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub hole_census: [u64; 5],
    /// S-83 (14 §3.2.5, measurement only): the long sfb 17–21 on/off census, per band
    /// `[active, coded, zero_init, zero_capped, zero_gain, on→off, off→on, zero_init near]`
    /// (zeros without `Encoder::set_flip_census`).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub flip_census: [[u64; 8]; 5],
    /// S-83 (14 §3.2.5): the hold — bands kept by the start, granules pulled, floor lines
    /// (zeros off). Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub keep_hits: [u64; 3],
    /// S-80 (14 §3.2.4, C71): band·granule slots the near-threshold rescue lowered (0 off).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub rescue_hits: u64,
    /// S-82 (14 §2.4.2·§3.2.4.2): C70 pulls skipped by `hold`, `near`, `afford`, `lam0_off`,
    /// and the reach applications (zeros off). Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub hf21_skips: [u64; 5],
    /// S-87 (14 §2.4.5, C78): granules whose C70 target and pull the attack window left out
    /// (0 off). Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub hf21_att_skips: u64,
    /// S-90 (C81): units whose gain the mask-target floor raised, and the bits that freed
    /// (`(0, 0)` off). Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub eff_floor: (u64, u64),
    /// S-68 (17 §10.12.2): the kbps floor guard — bits the C44 loop took off (1/16 bit), the
    /// frames' coded bits, frames, long units capped (all 0 without
    /// `Encoder::set_vbr_kbps_floor`). Only with the `experiments` feature.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub vbr_kf: (i64, u64, u64, u64),
    /// S2 counters (12 §3.2.1 v2, E-19: weighted M/S granules and capped ones; all 0 with
    /// `gain_ms_split = Equal`). Read in both builds (E-23: the S2 segment default).
    pub gain_ms: crate::GainMsStats,
    /// Design 10 §4.8.3 side metrics (E-22): SHORT and STOP granules, bytes the SHORT draw
    /// rule drew and saved, its largest debt (drawn/saved/debt 0 without the rule).
    pub short_draw: crate::DrawStats,
    /// VBR frames coded in the capped branch of design 17 §10.5 (the largest index plus the
    /// reservoir did not hold the noise target; the CBR gain search coded them); 0 for CBR.
    pub vbr_capped: u64,
    /// S-81 (17 §10.23): Σ `main_data_begin` of the VBR frames (bytes). Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub vbr_mdb_sum: u64,
    /// Mean bitrate of the audio frames coded so far, bit/s (VBR and ABR; 0 for CBR — its
    /// rate is the setting).
    pub file_bps: u32,
    /// ABR (design 17 §3.3, task E-11c): mean bitrate of the **active** frames (the ones
    /// the control counts — the target), bit/s; 0 otherwise.
    pub abr_active_bps: u32,
    /// ABR: frames whose accumulator update hit `±A_max` (17 §3.2; 0 otherwise).
    pub abr_clamped: u64,
}

/// One coded frame (tests, E-07a measurements).
#[cfg(test)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct FrameRec {
    /// Reservoir at the frame start (`main_data_begin`), bytes.
    pub q: u32,
    /// `B_f`, bits.
    pub budget: u32,
    /// Main data bytes used.
    pub used: u32,
    /// Slots `S_f`, bytes.
    pub slots: u32,
    /// Some granule is SHORT.
    pub short: bool,
    /// Inner layer `λ*` (0 for the gain search).
    pub lambda: f32,
}

/// [`Encoder::code_variable`]'s result.
struct VarCoded {
    /// `B_f`, bits.
    budget: u32,
    /// Coded in the capped branch (17 §10.5).
    capped: bool,
    /// The bitrate index when fixed (ABR λ₀ CBR frame), else the smallest that holds it.
    fixed: Option<u8>,
    /// ABR λ₀ samples `L_eq` and their count.
    leq: ([i32; 4], usize),
    /// ABR activity (17 §3.3).
    active: bool,
}

/// A frame waiting for later frames' main data to end in its slots.
#[derive(Debug, Clone, Copy)]
struct Pending {
    /// Frame length in bytes.
    len: usize,
    /// Global slot-stream offset just past this frame's slots.
    slot_end: u64,
}

/// Streaming MP3 encoder (design 10 §3): push PCM, take frames, flush at the end.
pub struct Encoder {
    cfg: Config,
    info_tag: InfoTagMode,
    preset_effective: Preset,
    coder: FrameEncoder,
    /// Interleaved input of the frame being collected.
    input: Vec<f32>,
    /// Interleaved values per frame.
    block: usize,
    values_in: u64,
    nonfinite: u64,
    frames: u64,
    flushed: bool,
    /// Task E-83: VBR V4's C68 look-ahead — the input held back until its statistics decide
    /// the high-band keep (`None` once decided, or off the V4 bundle).
    look: Option<Look>,

    /// Reservoir `R` (bytes of slots after the last main data, design 10 §4.1).
    reservoir: usize,
    /// S-81 (design 17 §10.23, C72): the VBR reservoir hold (`None` off). Task E-91: both
    /// builds — VBR V2's default ([`crate::vbr::V2_HOLD`]) or the experiment `set_vbr_hold`.
    /// `pub(crate)` for the task E-92 test (P-12 §5 ⑤: C72 changes only the frame lengths).
    pub(crate) vbr_hold: Option<crate::vbr::ReservoirHold>,
    /// S-81: Σ `main_data_begin` over the VBR frames (bytes), for the mean level.
    #[cfg(feature = "experiments")]
    mdb_sum: u64,
    /// Slot bytes of all audio frames so far.
    slot_total: u64,
    /// Bytes of the pending frames, concatenated.
    pend: Vec<u8>,
    pend_frames: VecDeque<Pending>,

    /// Confirmed bytes not yet handed out (from `out_head`), and their frame lengths.
    out: Vec<u8>,
    out_head: usize,
    out_frames: VecDeque<usize>,

    tag_len: usize,
    /// Complete tag frame after flush (Placeholder / Exact).
    tag: Option<Vec<u8>>,
    audio_bytes: u64,
    music_crc: u16,
    bytes_out: u64,
    /// E-54 ①: the [`encode_to_vec`] first pass — frames are coded and their lengths
    /// counted (`bytes_out`), no frame bytes are written.
    count_only: bool,
    reservoir_max: u16,
    pending_max: usize,

    /// Use the reservoir (tests compare with the E-02 placement `main_data_begin = 0`).
    pub(crate) use_reservoir: bool,
    /// Draw from the reservoir (design 10 §4.4). Off: budgets as without reservoir while the
    /// main data is still placed by `main_data_begin` (tests: identical quantisation).
    pub(crate) use_draw: bool,
    /// Reservoir bytes lost to the `main_data_begin` limit (tests, E-05a: unused budget the
    /// next frame cannot reach).
    #[cfg(test)]
    pub(crate) discarded: u64,
    /// Audio frames of the stream, known after [`Encoder::flush`] (13 §9.1: the last frame).
    total: Option<u64>,
    /// 13 §10.1 ② reservoir invariant violations (tests; also `debug_assert`).
    #[cfg(test)]
    pub(crate) violations: u64,
    /// Per coded frame (tests, E-07a measurements).
    #[cfg(test)]
    pub(crate) frame_log: Vec<FrameRec>,
    /// VBR frame index record for the TOC (design 17 §5.2; only with a tag).
    vbr_log: crate::vbr::IndexLog,
    /// VBR frames coded in the capped branch (17 §10.5).
    vbr_capped: u64,
    /// Bytes of the coded audio frames of a VBR/ABR stream (the mean bitrate).
    var_bytes: u64,
    /// ABR controller (design 17 §3, §10.7, task E-11c).
    abr: Option<crate::abr::AbrState>,
    /// `L_eq` trace of the CBR-coded units (task E-34 hook; `None` = off).
    #[cfg(feature = "experiments")]
    leq_log: Option<Vec<crate::abr::LeqRec>>,
    /// Task E-63 per-frame trace (`None` = off).
    #[cfg(feature = "experiments")]
    e63_log: Option<Vec<crate::e63::E63Frame>>,
    /// Task E-63 ABR step tape (`None` = the controller's own steps).
    #[cfg(feature = "experiments")]
    abr_tape: Option<crate::e63::AbrTape>,
    /// Input-rate converter when the stream rate differs from the input (design 18 §6 ③).
    #[cfg(feature = "resample")]
    resampler: Option<Resampler>,
    /// Converter scratch: finite input values, converter output (reused).
    #[cfg(feature = "resample")]
    rs_in: Vec<f32>,
    #[cfg(feature = "resample")]
    rs_out: Vec<f32>,
}

impl fmt::Debug for Encoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Encoder")
            .field("stats", &self.stats())
            .finish_non_exhaustive()
    }
}

impl Encoder {
    /// A new encoder. Every configuration error is reported here (design 10 §3.1); after
    /// `Ok`, only call-order errors remain.
    ///
    /// # Errors
    /// [`EncodeError`] for an invalid or not yet supported configuration.
    pub fn new(cfg: EncoderConfig) -> Result<Self, EncodeError> {
        let c = cfg.validate()?;
        Self::with_config(cfg, c)
    }

    /// [`Encoder::new`] with block mode `blocks` (tests: forced block sequences, 11 §8 ⑤).
    #[cfg(test)]
    pub(crate) fn with_blocks(cfg: EncoderConfig, blocks: BlockMode) -> Result<Self, EncodeError> {
        let mut c = cfg.validate()?;
        c.blocks = blocks;
        Self::with_config(cfg, c)
    }

    /// Task E-52: [`Encoder::new`] with the second pass's item `L` of VBR V1 (17 §10.18).
    fn with_item_l(cfg: EncoderConfig, l: i32, experiment: bool) -> Result<Self, EncodeError> {
        let mut c = cfg.validate_as(experiment)?;
        c.vbr_l_item = Some(l);
        Self::with_config(cfg, c)
    }

    #[allow(clippy::too_many_lines)] // one field list; E-83 added the V4 bundle
    fn with_config(cfg: EncoderConfig, c: Config) -> Result<Self, EncodeError> {
        // Task E-83 (T-177 Ⓖ): VBR V4's bundle — the base `L′` before the frame coder reads
        // the configuration's scale.
        let v4 = gk_v4_engaged(&cfg, &c);
        // Task E-91 (T-182 Ⓥ2): VBR V2's all3 bundle — its base `L′` likewise.
        let v2 = v2_all3_engaged(&cfg, &c);
        let mut c = c;
        if v4 {
            c.vbr_l_item = Some(crate::vbr::GK_V4_L_PRIME);
        }
        if v2 {
            c.vbr_l_item = Some(crate::vbr::GK_V2_L_PRIME);
        }
        let lim = limits_of(&c);
        let spf = c.samples_per_frame();
        let block = spf * c.channels;
        let (_, tag_len) = info_frame_header(&c.header, false, false)
            .map_err(|_| EncodeError::Unsupported(Feature::ExactTagTooLarge))?;
        let mut enc = Self {
            cfg: c,
            // Streaming: `Auto` writes no tag (D-0079 ①).
            info_tag: match cfg.info_tag {
                InfoTagMode::Auto => InfoTagMode::None,
                m => m,
            },
            preset_effective: Preset::Fast,
            coder: FrameEncoder::new(c),
            input: Vec::with_capacity(block),
            block,
            values_in: 0,
            look: None,
            nonfinite: 0,
            frames: 0,
            flushed: false,
            reservoir: 0,
            vbr_hold: None,
            #[cfg(feature = "experiments")]
            mdb_sum: 0,
            slot_total: 0,
            pend: Vec::with_capacity(lim.max_pending_bytes),
            pend_frames: VecDeque::with_capacity(pending_frames_max(&c) + 1),
            out: Vec::with_capacity(4 * lim.frame_bytes_max),
            out_head: 0,
            out_frames: VecDeque::with_capacity(8),
            tag_len: 0,
            tag: None,
            audio_bytes: 0,
            music_crc: 0,
            bytes_out: 0,
            count_only: false,
            reservoir_max: 0,
            pending_max: 0,
            use_reservoir: true,
            use_draw: true,
            #[cfg(test)]
            discarded: 0,
            total: None,
            #[cfg(test)]
            violations: 0,
            #[cfg(test)]
            frame_log: Vec::new(),
            vbr_log: crate::vbr::IndexLog::default(),
            vbr_capped: 0,
            var_bytes: 0,
            abr: abr_state(&c),
            #[cfg(feature = "experiments")]
            leq_log: None,
            #[cfg(feature = "experiments")]
            e63_log: None,
            #[cfg(feature = "experiments")]
            abr_tape: None,
            #[cfg(feature = "resample")]
            resampler: None,
            #[cfg(feature = "resample")]
            rs_in: Vec::new(),
            #[cfg(feature = "resample")]
            rs_out: Vec::new(),
        };
        if v4 {
            enc.coder.vbr_gk_tilt = Some(crate::vbr::GK_V4);
            enc.look = Some(Look::new(&cfg));
        }
        // Task E-89 (C70, T-180): CBR 256's and VBR V2's sfb 21 default.
        // Task E-92 (T-183 Ⓖ192): CBR 192's row also carries the S-82 `near` guard.
        if let Some((h, g)) = hf21_default(&cfg, &c) {
            enc.coder.hf21 = Some(h);
            enc.coder.hf21_guard = g;
        }
        // Task E-90 (C71, T-181): CBR 112's and 128's near-threshold rescue default; task E-92
        // (T-183 Ⓡ112): CBR 112's also the S-82 reach.
        if let Some((r, reach)) = rescue_default(&cfg, &c) {
            enc.coder.rescue = Some(r);
            enc.coder.reach = reach;
        }
        // Task E-93 (C74, T-184 Ⓚ): VBR V0's, V2's and V4's high-band hold.
        enc.coder.hf_keep = hf_keep_default(&cfg, &c);
        // Task E-95 (C102, T-192 Ⓒv): VBR V2's SHORT-granule noise target `ΔL`.
        if v2_short_dl_engaged(&cfg, &c) {
            enc.coder.am_dl = V2_SHORT_DL;
        }
        // Task E-96 (QC, T-194/T-195): CBR 320's attack and high-band bundle.
        if c320_qc_engaged(&cfg, &c) {
            let q = C320_QC;
            enc.coder.s111_edge = Some(q.edge_db);
            enc.coder.s113_depth = q.edge_depth_db;
            enc.coder.s109_scale0 = true;
            enc.coder.s114_guard = q.scale0_guard;
            for d in &mut enc.coder.detector {
                d.set_gate_back(q.gate_back);
            }
            enc.coder.s98 = Some((q.s_delta, q.s_share));
            // `:r` — the S (and M) preparations made once (the same bytes).
            enc.coder.s105_reuse = true;
            enc.coder.s105_guard = Some(q.lr_guard);
            enc.coder.s107_cap = Some(q.move_cap);
        }
        // Task E-97 (`s40`, T-207): CBR 320's bit-split bundle on top of QC — the S-123 ⓑ cut
        // with the S-125 rest, M/S without the `ρ` conditions, the (b2) gate at 12 dB, the C112
        // change draw and the S-132 side-energy split (C98 off, as its setter does). The band
        // (`C320_S40.lowpass_hz`) is filled into the configuration ([`c320_s40_lowpass`]).
        if c320_s40_engaged(&cfg, &c) {
            let s = C320_S40;
            enc.coder.s123 = Some((
                true,
                crate::s123::Margins {
                    lo: s.gg_lo,
                    hi: s.gg_hi,
                    keep_scale: false,
                },
            ));
            enc.coder.s125_rest = Some(s.gg_rest_db);
            enc.coder.ms_rho = crate::stereo::RhoRule {
                on: None,
                off: None,
            };
            if let Some(d) = enc.coder.decider_mut() {
                d.set_pre_gate(crate::attack::libm_free_db(s.b2_gate_db));
            }
            enc.coder.s108 = Some(crate::encoder::S108Need {
                usual: 0,
                cap: s.draw_cap,
                keep: s.draw_keep,
                refill: s.draw_refill,
                repay: s.draw_repay,
                rise: Some(crate::encoder::RiseTable {
                    edges: s.rise_edges,
                    bits: s.rise_bits,
                }),
            });
            enc.coder.s132 = Some(s.side_split);
            enc.coder.s98 = None;
        }
        // Task E-91 (T-182 Ⓥ2): VBR V2's all3 — one-pass G-k, the C72 hold, C71 (the CBR rows'
        // values; C70 stays [`HF21_DEFAULT`]'s).
        if v2 {
            enc.coder.vbr_gk_tilt = Some(crate::vbr::GK_V2);
            enc.vbr_hold = Some(crate::vbr::V2_HOLD);
            // The rescue values only (V2 takes no reach — T-182 Ⓥ2 had none).
            let (_, lo, delta, snr, hold, _) = RESCUE_DEFAULT[0];
            enc.coder.rescue = crate::bandwidth::Rescue::new(lo, delta, snr, hold);
        }
        #[cfg(feature = "resample")]
        {
            let stream = c.header.sample_rate_hz();
            if cfg.sample_rate != stream {
                // `validate` checked the range and the ratio (18 §5).
                let r = Resampler::new(cfg.sample_rate, stream, cfg.channels)
                    .map_err(|_| EncodeError::InvalidSampleRate(cfg.sample_rate))?;
                enc.rs_in.reserve(RS_CHUNK);
                enc.resampler = Some(r);
            }
        }
        match cfg.info_tag {
            InfoTagMode::Auto | InfoTagMode::None => {}
            InfoTagMode::Placeholder if c.variable() => {
                // 17 §5.1: the smallest index that holds Xing + TOC (+ VBR quality) + LAME.
                let frame = crate::vbr::placeholder(&c.header, c.vbr.is_some())
                    .ok_or(EncodeError::Unsupported(Feature::ExactTagTooLarge))?;
                enc.tag_len = frame.len();
                enc.emit_tag(&frame);
            }
            InfoTagMode::Placeholder => {
                let mut frame = vec![0u8; tag_len];
                let (h, _) = info_frame_header(&c.header, false, false)
                    .map_err(|_| EncodeError::Unsupported(Feature::ExactTagTooLarge))?;
                frame[..4].copy_from_slice(&h.to_bytes());
                let x = h.main_data_offset();
                frame[x..x + 4].copy_from_slice(b"Info");
                enc.tag_len = tag_len;
                enc.emit_tag(&frame);
            }
            InfoTagMode::Exact { total_samples } => {
                let mut frame = vec![0u8; tag_len];
                let n = enc.stream_len(total_samples);
                enc.write_tag(n, 0, &mut frame)
                    .ok_or(EncodeError::Unsupported(Feature::ExactTagTooLarge))?;
                enc.tag_len = tag_len;
                enc.emit_tag(&frame);
            }
        }
        Ok(enc)
    }

    /// Sample-rate advice for `bitrate_kbps` and `channels` at input rate `input_rate`
    /// (design 14 §6, D-0049 ②, D-0069 ④⑤): information only — resampling is the
    /// caller's policy. Input rates that are not MPEG-1/2 rates give
    /// [`crate::RateReason::UnsupportedInput`]. Pure; no allocation.
    pub fn recommended_sample_rate(
        input_rate: u32,
        bitrate_kbps: u16,
        channels: u8,
    ) -> SampleRateAdvice {
        recommended_sample_rate(input_rate, bitrate_kbps, channels)
    }

    /// Configuration-only values (design 10 §7).
    ///
    /// # Errors
    /// The same as [`Encoder::new`].
    pub fn limits(cfg: &EncoderConfig) -> Result<EncoderLimits, EncodeError> {
        Ok(limits_of(&cfg.validate()?))
    }

    /// Push interleaved PCM (`[-1, 1]` scale). Any length: a partial interleaved sample is
    /// completed by the next push. Non-finite values are coded as 0 and counted; values
    /// outside `[-1, 1]` are not clipped (the decoded output may then overflow).
    ///
    /// # Errors
    /// [`EncodeError::PushAfterFlush`].
    pub fn push(&mut self, pcm: &[f32]) -> Result<(), EncodeError> {
        self.push_with(pcm, same)
    }

    /// Push interleaved 16-bit PCM: exactly [`Encoder::push`] of `x / 32768`.
    ///
    /// # Errors
    /// [`EncodeError::PushAfterFlush`].
    pub fn push_i16(&mut self, pcm: &[i16]) -> Result<(), EncodeError> {
        self.push_with(pcm, |v| f32::from(v) / 32768.0)
    }

    fn push_with<T: Copy>(
        &mut self,
        pcm: &[T],
        conv: impl Fn(T) -> f32,
    ) -> Result<(), EncodeError> {
        if self.flushed {
            return Err(EncodeError::PushAfterFlush);
        }
        if let Some(look) = self.look.as_mut() {
            // Task E-83: hold the input back (finite, as coded) until the look-ahead is full.
            let take = look.acc.wants().min(pcm.len());
            let start = look.buf.len();
            for &x in &pcm[..take] {
                let v = conv(x);
                look.buf.push(if v.is_finite() {
                    v
                } else {
                    self.nonfinite += 1;
                    0.0
                });
            }
            look.acc.push(&look.buf[start..]);
            if !look.acc.full() {
                return Ok(());
            }
            self.look_decide()?;
            return self.push_with(&pcm[take..], conv);
        }
        #[cfg(feature = "resample")]
        if self.resampler.is_some() {
            // 18 §6 ③⑤: non-finite values become 0 (counted per input value) before the
            // converter; its output is finite. Chunked: the converter is chunk-independent.
            for part in pcm.chunks(RS_CHUNK) {
                self.rs_in.clear();
                for &x in part {
                    let v = conv(x);
                    self.rs_in.push(if v.is_finite() {
                        v
                    } else {
                        self.nonfinite += 1;
                        0.0
                    });
                }
                self.rs_out.clear();
                if let Some(r) = self.resampler.as_mut() {
                    r.push(&self.rs_in, &mut self.rs_out);
                }
                self.feed_resampled();
            }
            return Ok(());
        }
        for &x in pcm {
            let v = conv(x);
            let v = if v.is_finite() {
                v
            } else {
                self.nonfinite += 1;
                0.0
            };
            self.input.push(v);
            if self.input.len() == self.block {
                self.encode_input_frame();
            }
        }
        self.values_in += pcm.len() as u64;
        Ok(())
    }

    /// Feed the converter output `rs_out` (whole interleaved frames, finite) to the frame
    /// collector — the same path as [`Encoder::push`] at the stream rate.
    #[cfg(feature = "resample")]
    fn feed_resampled(&mut self) {
        let out = core::mem::take(&mut self.rs_out);
        for &v in &out {
            self.input.push(v);
            if self.input.len() == self.block {
                self.encode_input_frame();
            }
        }
        self.values_in += out.len() as u64;
        self.rs_out = out;
    }

    /// Stream samples per channel from `input` samples per channel (design 18 §6 ④:
    /// `⌈input·out/in⌉` when resampling).
    #[cfg_attr(not(feature = "resample"), allow(clippy::unused_self))]
    fn stream_len(&self, input: u64) -> u64 {
        #[cfg(feature = "resample")]
        if let Some(r) = &self.resampler {
            return r.output_len(input);
        }
        input
    }

    /// Input samples per channel pushed so far (after flush: including a zero-completed
    /// trailing partial sample).
    fn input_len(&self) -> u64 {
        #[cfg(feature = "resample")]
        if let Some(r) = &self.resampler {
            return r.frames_in();
        }
        self.samples_in()
    }

    /// End of input: pad with zeros to `F·spf` samples (design 10 §2.3), code the remaining
    /// frames, confirm every pending frame and complete the tag. A second call does nothing.
    ///
    /// # Errors
    /// [`EncodeError::SampleCountMismatch`] in [`InfoTagMode::Exact`] when the pushed length
    /// differs; the audio is still complete and [`Encoder::info_frame`] gives the corrected
    /// tag.
    pub fn flush(&mut self) -> Result<(), EncodeError> {
        if self.flushed {
            return Ok(());
        }
        // Task E-83: an input shorter than the look-ahead is decided on all of it.
        self.look_decide()?;
        #[cfg(feature = "resample")]
        if let Some(r) = self.resampler.as_mut() {
            self.rs_out.clear();
            r.finish(&mut self.rs_out);
            self.feed_resampled();
        }
        self.flushed = true;
        let n = self.samples_in();
        let total = frame_count_u64(n, self.cfg.samples_per_frame());
        self.total = Some(total);
        self.coder.finish();
        while self.coder.fed_frames() < total {
            self.input.resize(self.block, 0.0);
            self.encode_input_frame();
        }
        // Look-ahead past the last frame: silent granules (design 11 §4.2, §5).
        while self.frames < total {
            if self.coder.ready() {
                self.code_ready_frame();
            } else {
                self.coder.feed_zero_granule();
            }
        }
        while !self.pend_frames.is_empty() {
            self.confirm_front();
        }
        debug_assert!(self.cfg.variable() || self.audio_bytes == self.cfg.bytes_of_frames(total));
        if !matches!(self.info_tag, InfoTagMode::None) {
            let mut frame = vec![0u8; self.tag_len];
            if self.write_tag(n, self.music_crc, &mut frame).is_some() {
                self.tag = Some(frame);
            }
        }
        match self.info_tag {
            // 18 §6 ④: the promise is in input samples.
            InfoTagMode::Exact { total_samples } if total_samples != self.input_len() => {
                Err(EncodeError::SampleCountMismatch {
                    expected: total_samples,
                    got: self.input_len(),
                })
            }
            _ => Ok(()),
        }
    }

    /// Next confirmed frame (tag frame first, then audio frames in file order); `None` when
    /// none is ready yet.
    pub fn next_frame(&mut self) -> Option<&[u8]> {
        if self.out_head == self.out.len() {
            self.out.clear();
            self.out_head = 0;
        } else if self.out_head >= 4096 && 2 * self.out_head >= self.out.len() {
            self.out.drain(..self.out_head);
            self.out_head = 0;
        }
        let len = self.out_frames.pop_front()?;
        let start = self.out_head;
        self.out_head += len;
        self.out.get(start..start + len)
    }

    /// Drop every confirmed frame (the tag frame of a count-only pass).
    fn drop_output(&mut self) {
        self.out.clear();
        self.out_head = 0;
        self.out_frames.clear();
    }

    /// Append every confirmed frame to `out`; returns the number of bytes appended.
    pub fn drain_into(&mut self, out: &mut Vec<u8>) -> usize {
        let n = self.out.len() - self.out_head;
        out.extend_from_slice(&self.out[self.out_head..]);
        self.out.clear();
        self.out_head = 0;
        self.out_frames.clear();
        n
    }

    /// After [`Encoder::flush`]: the complete tag frame (same length as the stream's first
    /// frame), to overwrite the first bytes of the output. `None` before flush, with
    /// [`InfoTagMode::None`], or when the stream is too large for the 32-bit byte field.
    pub fn info_frame(&self) -> Option<&[u8]> {
        self.tag.as_deref()
    }

    /// S-81 (design 17 §10.23, C72): the VBR reservoir hold — each frame takes the smallest
    /// index that leaves at least `min(level, q + fill)` reservoir bytes, else the plain index.
    /// Call before the first [`Self::push`] on a VBR stream with a valid hold, else
    /// [`Feature::VbrRef`]. Only with `experiments`. Task E-91: replaces VBR V2's default
    /// ([`crate::vbr::V2_HOLD`]).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_vbr_hold(&mut self, h: crate::vbr::ReservoirHold) -> Result<(), EncodeError> {
        if self.cfg.vbr.is_none() || self.cfg.abr.is_some() || !h.is_valid() || self.pushed() {
            return Err(EncodeError::Unsupported(Feature::VbrRef));
        }
        self.vbr_hold = Some(h);
        Ok(())
    }

    /// S-67 (design 17 §10.19, C61): tilt this VBR stream's `L` by the item's own rate (G-k
    /// in one pass, or its two-pass form). Call before the first [`Self::push`]; VBR only (not
    /// ABR) and a valid tilt, else [`Feature::VbrRef`]. Kept out of [`Overrides`] so the
    /// configuration stays small (it is passed by value). Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_vbr_gk(&mut self, g: crate::vbr::GkTilt) -> Result<(), EncodeError> {
        if self.cfg.vbr.is_none() || self.cfg.abr.is_some() || !g.is_valid() || self.pushed() {
            return Err(EncodeError::Unsupported(Feature::VbrRef));
        }
        self.coder.vbr_gk_tilt = Some(g);
        // Task E-83: an arm that sets its own tilt also sets its own C68 (`set_vbr_hf_keep`,
        // or none) — V4's default look-ahead stands down, as before E-83.
        self.look = None;
        Ok(())
    }

    /// S-78 (design 17 §10.22, C69): the G-k attack guard — on a frame whose running SHORT
    /// granule share has reached `θ`, the G-k offset is held at or above the guard's floor.
    /// Call after [`Self::set_vbr_gk`] and before the first [`Self::push`]; a valid guard, else
    /// [`Feature::VbrRef`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_vbr_gk_attack(&mut self, a: crate::vbr::GkAttack) -> Result<(), EncodeError> {
        if self.coder.vbr_gk_tilt.is_none() || !a.is_valid() || self.values_in != 0 {
            return Err(EncodeError::Unsupported(Feature::VbrRef));
        }
        self.coder.vbr_gk_att = Some(a);
        Ok(())
    }

    /// S-71 (design 12 §3.2.4, C65): the M/S correlation rule on this stream — frames whose
    /// granules all have a low L/R correlation are coded L/R where the M/S decision chose M/S
    /// (the gain search; not the hull floors' frames). Call before the first [`Self::push`];
    /// a valid rule, else [`Feature::MsCorr`]. Only with `experiments`.
    ///
    /// Task E-73: the rule replaces the stream's whole default (the CBR 128 row's rule and
    /// guards, [`CBR_MS_CORR`]) — its guards are cleared, so an arm sets its own with
    /// [`Self::set_ms_guard`] / [`Self::set_ms_diffuse`] after this, as before E-73.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_ms_corr(&mut self, r: crate::stereo::MsCorr) -> Result<(), EncodeError> {
        if !r.is_valid() || self.pushed() {
            return Err(EncodeError::Unsupported(Feature::MsCorr));
        }
        self.coder.ms_corr = Some(r);
        self.coder.ms_guard = 0;
        self.coder.ms_diffuse = None;
        Ok(())
    }

    /// S-126 (design 12 §3.2.5): the `ρ` thresholds of the level ① rule — squared, `None`
    /// drops that side's `ρ` condition. Call before the first [`Self::push`], else
    /// [`Feature::MsCorr`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_ms_rho(&mut self, on: Option<f64>, off: Option<f64>) -> Result<(), EncodeError> {
        if self.pushed()
            || on.is_some_and(|t| !(0.0..=1.0).contains(&t))
            || off.is_some_and(|t| !(0.0..=1.0).contains(&t))
        {
            return Err(EncodeError::Unsupported(Feature::MsCorr));
        }
        self.coder.ms_rho = crate::stereo::RhoRule { on, off };
        Ok(())
    }

    /// S-126: record per MPEG-1 stereo frame the mode before it, the coded mode and both
    /// granules' [`crate::stereo::GranuleStats`]. Call before the first [`Self::push`], else
    /// [`Feature::MsCorr`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_ms_stats_trace(&mut self) -> Result<(), EncodeError> {
        if self.pushed() {
            return Err(EncodeError::Unsupported(Feature::MsCorr));
        }
        self.coder.ms_stats_trace = Some(Vec::new());
        Ok(())
    }

    /// S-126: the recorded frames, emptying the trace. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    #[allow(clippy::type_complexity)]
    pub fn take_ms_stats_trace(&mut self) -> Vec<(bool, bool, [crate::stereo::GranuleStats; 2])> {
        self.coder
            .ms_stats_trace
            .as_mut()
            .map(core::mem::take)
            .unwrap_or_default()
    }

    /// S-71: record every stereo frame's [`crate::stereo::GranuleCorr`] (the ES trace of
    /// design 12 §3.2.4). Call before the first [`Self::push`], else [`Feature::MsCorr`].
    /// Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_ms_corr_trace(&mut self) -> Result<(), EncodeError> {
        if self.pushed() {
            return Err(EncodeError::Unsupported(Feature::MsCorr));
        }
        self.coder.ms_corr_trace = Some(Vec::new());
        Ok(())
    }

    /// S-71: the frames the correlation rule judged (M/S frames of the M/S decision) and,
    /// of those, the frames it coded L/R. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn ms_corr_frames(&self) -> (u64, u64) {
        self.coder.ms_corr_n
    }

    /// S-71: the recorded granule correlations (in coding order, two per MPEG-1 stereo
    /// frame), emptying the trace. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn take_ms_corr_trace(&mut self) -> Vec<crate::stereo::GranuleCorr> {
        self.coder
            .ms_corr_trace
            .as_mut()
            .map(core::mem::take)
            .unwrap_or_default()
    }

    /// S-73 (design 12 §3.2.4.2, C65): the attack guard of the correlation rule — frames in
    /// a class of `classes` ([`crate::stereo::ms_guard`] bits 0–4) stay M/S. Call before the
    /// first [`Self::push`] with the rule set, else [`Feature::MsCorr`]. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_ms_guard(&mut self, classes: u8) -> Result<(), EncodeError> {
        if self.pushed() || self.coder.ms_corr.is_none() || classes & !0x1F != 0 {
            return Err(EncodeError::Unsupported(Feature::MsCorr));
        }
        self.coder.ms_guard = classes;
        Ok(())
    }

    /// S-73: record every stereo frame's attack classes and mode (one byte each:
    /// [`crate::stereo::ms_guard`] bits). Call before the first [`Self::push`], else
    /// [`Feature::MsCorr`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_ms_guard_trace(&mut self) -> Result<(), EncodeError> {
        if self.pushed() {
            return Err(EncodeError::Unsupported(Feature::MsCorr));
        }
        self.coder.ms_guard_trace = Some(Vec::new());
        Ok(())
    }

    /// S-73: the class trace, emptying it. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn take_ms_guard_trace(&mut self) -> Vec<u8> {
        self.coder
            .ms_guard_trace
            .as_mut()
            .map(core::mem::take)
            .unwrap_or_default()
    }

    /// S-75 (design 12 §3.2.4.3, C65): the diffuse guard of the correlation rule — frames
    /// whose shape features hold `g` stay M/S. Call before the first [`Self::push`] with the
    /// rule set and 1–2 terms of known features, else [`Feature::MsCorr`]. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_ms_diffuse(&mut self, g: crate::stereo::diffuse::Guard) -> Result<(), EncodeError> {
        let bad = !(1..=2).contains(&g.n)
            || g.terms[..usize::from(g.n)]
                .iter()
                .any(|t| t.feat >= crate::stereo::diffuse::N_FEAT);
        if self.pushed() || self.coder.ms_corr.is_none() || bad {
            return Err(EncodeError::Unsupported(Feature::MsCorr));
        }
        self.coder.ms_diffuse = Some(g);
        Ok(())
    }

    /// S-75: record every stereo granule's shape features ([`crate::stereo::diffuse::Feat`],
    /// in coding order beside [`Self::set_ms_corr_trace`]'s correlations). Call before the
    /// first [`Self::push`], else [`Feature::MsCorr`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_ms_diffuse_trace(&mut self) -> Result<(), EncodeError> {
        if self.pushed() {
            return Err(EncodeError::Unsupported(Feature::MsCorr));
        }
        self.coder.ms_diffuse_trace = Some(Vec::new());
        Ok(())
    }

    /// S-75: the feature trace, emptying it. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn take_ms_diffuse_trace(&mut self) -> Vec<crate::stereo::diffuse::Feat> {
        self.coder
            .ms_diffuse_trace
            .as_mut()
            .map(core::mem::take)
            .unwrap_or_default()
    }

    /// S-68 (design 17 §10.12.2): the C44 loop's kbps floor guard on this VBR stream. Call
    /// before the first [`Self::push`]; VBR with the `Loop` reference only (not ABR) and a
    /// valid `ρ`, else [`Feature::VbrRef`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_vbr_kbps_floor(&mut self, f: crate::rate::KbpsFloor) -> Result<(), EncodeError> {
        if self.cfg.vbr.is_none()
            || self.cfg.abr.is_some()
            || !matches!(self.cfg.vbr_ref, crate::rate::VbrRef::Loop(_))
            || !f.is_valid()
            || self.pushed()
        {
            return Err(EncodeError::Unsupported(Feature::VbrRef));
        }
        self.coder.vbr_kf = Some(f);
        Ok(())
    }

    /// S-76 (design 17 §10.20, C67): move the item's VBR noise target by `dl` — the base `L`
    /// (the step's default, or the set calibration `vbr_l`) plus `dl` becomes `vbr_l`. Call
    /// before the first [`Self::push`] on a VBR stream, else [`Feature::VbrRef`]. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_vbr_item_dl(&mut self, dl: i32) -> Result<(), EncodeError> {
        let base = self.cfg.vbr_base_l();
        let (Some(base), true, false) = (base, self.cfg.abr.is_none(), self.pushed()) else {
            return Err(EncodeError::Unsupported(Feature::VbrRef));
        };
        if dl.unsigned_abs() > crate::elastic::DL_MAX.unsigned_abs() {
            return Err(EncodeError::Unsupported(Feature::VbrRef));
        }
        self.cfg.vbr_l = Some(base + dl);
        self.coder.set_vbr_l_item_dl(base + dl);
        Ok(())
    }

    /// S-76 (design 17 §10.20, C68): lower the long-block masks of the bands from `hf_hz` up
    /// by `2^{−h/1024}` (`h` 1–4096). Call before the first [`Self::push`] on a VBR stream,
    /// else [`Feature::VbrRef`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_vbr_hf_keep(&mut self, h: u16, hf_hz: u32) -> Result<(), EncodeError> {
        if self.cfg.vbr.is_none()
            || self.cfg.abr.is_some()
            || self.pushed()
            || !(1..=4096).contains(&h)
        {
            return Err(EncodeError::Unsupported(Feature::VbrRef));
        }
        self.coder.vbr_hf_keep = Some(hf_keep_of(&self.cfg, h, hf_hz));
        // Task E-83: the arm's C68 replaces V4's default look-ahead.
        self.look = None;
        Ok(())
    }

    /// S-79 (design 14 §2.4, C70): the sfb 21 noise target `M₂₁ ← min(M₂₁, 10^{−snr/10}·E₂₁)`
    /// (and short sfb 12 when `short`), `snr` 0…40 dB, and the start-gain pull `pull` 0…15
    /// (scalefactor units, 0 = none). Call before the first [`Self::push`] on
    /// an MPEG-1 stream with the gain search, else [`Feature::BandFloor`]. Only with
    /// `experiments`. Task E-89: replaces the CBR 256 / VBR V2 default ([`HF21_DEFAULT`]).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_hf21(&mut self, snr: u8, short: bool, pull: u8) -> Result<(), EncodeError> {
        let h = crate::bandwidth::Hf21::new(snr, short, pull);
        match h {
            Some(h) if !self.pushed() && !self.cfg.header.version.is_lsf() => {
                self.coder.hf21 = Some(h);
                Ok(())
            }
            _ => Err(EncodeError::Unsupported(Feature::BandFloor)),
        }
    }

    /// S-80 (design 14 §3.2.4, C71): the near-threshold rescue of long sfb `lo`…20 — a band
    /// its mask would code zero but within `delta` dB of it gets `M_b = 10^{−snr/10}·E_b`
    /// (with `hold`, only if coded in the previous granule of the channel slot). Call before the
    /// first [`Self::push`] on an MPEG-1 stream, else [`Feature::BandFloor`]. Only with
    /// `experiments`. Task E-90: replaces the CBR 112 / 128 default ([`RESCUE_DEFAULT`]).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_rescue(
        &mut self,
        lo: u8,
        delta: u8,
        snr: u8,
        hold: bool,
    ) -> Result<(), EncodeError> {
        match crate::bandwidth::Rescue::new(lo, delta, snr, hold) {
            Some(r) if !self.pushed() && !self.cfg.header.version.is_lsf() => {
                self.coder.rescue = Some(r);
                Ok(())
            }
            _ => Err(EncodeError::Unsupported(Feature::BandFloor)),
        }
    }

    /// S-82 (design 14 §2.4.2): the C70 guards — `hold` 0…8 long granules after a SHORT granule
    /// (and START/STOP) without the pull, `near` `δ` 0…40 dB (C70 only where sfb 21 is within
    /// `δ` of its mask), `afford` 0…40 gain steps (no pull after a binding granule), and the ABR
    /// λ₀ rules `leq_raw` / `lam0_off`. Call before the first [`Self::push`] on an MPEG-1
    /// stream, else [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_hf21_guard(&mut self, g: crate::bandwidth::Hf21Guard) -> Result<(), EncodeError> {
        if self.pushed() || self.cfg.header.version.is_lsf() {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.hf21_guard = Some(g);
        Ok(())
    }

    /// S-87 (design 14 §2.4.6, C79): SHORT and START/STOP granules take the lowpass of `hz`
    /// (design 14 §2.1 rounding, `Cutoff::from_hz`) instead of the stream's; NORM granules keep
    /// the stream's cut. Call before the first [`Self::push`] on an MPEG-1 stream, else
    /// [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_attack_cut(&mut self, hz: u32) -> Result<(), EncodeError> {
        let c = crate::bandwidth::Cutoff::from_hz(self.cfg.header.sample_rate_hz(), hz);
        if c.is_none() || self.pushed() || self.cfg.header.version.is_lsf() {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.att_cut = c;
        Ok(())
    }

    /// S-90 (design 13 §13, C80–C82): high-rate coding-efficiency knobs, all PE-free —
    /// `zero_s_to_m` an M unit takes the shares of its frame's all-zero S units (C80);
    /// `floor_delta` a unit is not coded finer than its mask target `gg0 − δ` (C81, the bits
    /// left carry on); `draw_tenths` the reservoir draw from `⌊θ/10·Q_max⌋` (C82, 1…7; 10 §4.4
    /// is 8). MPEG-1 CBR/ABR gain path only; call before the first [`Self::push`], else
    /// [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_efficiency(
        &mut self,
        zero_s_to_m: bool,
        floor_delta: Option<u8>,
        draw_tenths: Option<u8>,
    ) -> Result<(), EncodeError> {
        if self.pushed()
            || self.cfg.header.version.is_lsf()
            || floor_delta.is_some_and(|d| d > 60)
            || draw_tenths.is_some_and(|t| !(1..=7).contains(&t))
        {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.eff = (zero_s_to_m, floor_delta, draw_tenths);
        Ok(())
    }

    /// S-91 (design 13 §14, C83·C84): `share_floor` the S2 share floor `φ/8` (1…8) — a unit of
    /// a weighted M/S split gets at least `⌊φ/8⌋` of its 09 §4 equal share (C83);
    /// `granule_local` the weighted split moves bits between one granule's M and S units only
    /// (C83);
    /// `hull_eighths` the hull-cost reservoir draw gain `κ/8` (1…16) — the frame's budget
    /// follows its demand counted once against the running mean, within the reservoir (C84).
    /// MPEG-1 CBR gain path only; call before the first [`Self::push`], else
    /// [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_split_guard(
        &mut self,
        granule_local: bool,
        share_floor: Option<u8>,
        hull_eighths: Option<u8>,
    ) -> Result<(), EncodeError> {
        if self.pushed()
            || self.cfg.header.version.is_lsf()
            || share_floor.is_some_and(|p| !(1..=8).contains(&p))
            || hull_eighths.is_some_and(|k| !(1..=16).contains(&k))
        {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s91 = (share_floor, hull_eighths, granule_local);
        Ok(())
    }

    /// S-95 (design 14 §2.4.12, D-0497): the C87 level guards — `norm_only` C89 W only in
    /// all-NORM frames; `cap` C90 no unit above `ψ/8` of the frame's mean count (9…32);
    /// `warm` C91 the common-margin search warm-started from the last frame (same result,
    /// fewer counts). MPEG-1 only; call before the first [`Self::push`], else
    /// [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_w_guard(
        &mut self,
        norm_only: bool,
        cap: Option<u8>,
        warm: bool,
    ) -> Result<(), EncodeError> {
        if self.pushed()
            || self.cfg.header.version.is_lsf()
            || cap.is_some_and(|c| !(9..=32).contains(&c))
        {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s95 = (norm_only, cap, warm);
        Ok(())
    }

    /// S-96 (design 14 §2.4.13, D-0499): C92 the onset draw — under the 10 §4.8 SHORT draw
    /// rule a SHORT granule that opens a run (the granule before it not SHORT) weighs `head`
    /// eighths of a SHORT granule in the class, cap and targeted split, one that continues it
    /// `tail` (0…16 each; 8 / 8 = the rule). Block types only (no PE). No effect where the rule
    /// is not on. Call before the first [`Self::push`], else [`Feature::ShortDrawRule`]. Only
    /// with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_onset_draw(&mut self, head: u8, tail: u8) -> Result<(), EncodeError> {
        if self.pushed() || head > 16 || tail > 16 {
            return Err(EncodeError::Unsupported(Feature::ShortDrawRule));
        }
        self.coder.s96_onset = Some((head, tail));
        Ok(())
    }

    /// D-0502 (design 14 §2.4.13, C96): the attack reservoir rule at any CBR rate — the frame
    /// after a near-silent frame (it used at most `S/8` of its slots) draws under the 10 §4.8
    /// rule as if its NORMAL/START granules weighed `silence` eighths of a SHORT granule
    /// (1…16; with C92 [`Self::set_onset_draw`] it makes the rule's rate-free form: every
    /// amount is a share of `S` or of the reservoir). Needs a `Rule` draw (the 128·192
    /// segments' default, or `Overrides::short_reservoir_draw` at any CBR rate); call before
    /// the first [`Self::push`], else [`Feature::ShortDrawRule`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_silence_draw(&mut self, silence: u8) -> Result<(), EncodeError> {
        if self.pushed() || !(1..=16).contains(&silence) {
            return Err(EncodeError::Unsupported(Feature::ShortDrawRule));
        }
        self.coder.s96_silence = silence;
        Ok(())
    }

    /// D-0502 C96: the C92 head weight only for a late run head — a SHORT granule whose last
    /// window holds at least 7/8 of its energy (its own MDCT, all channels; the attack sits at
    /// the granule's end). Other heads weigh 8. Call before the first [`Self::push`], else
    /// [`Feature::ShortDrawRule`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_onset_late(&mut self) -> Result<(), EncodeError> {
        if self.pushed() {
            return Err(EncodeError::Unsupported(Feature::ShortDrawRule));
        }
        self.coder.s96_late = true;
        Ok(())
    }

    /// S-97 (design 14 §2.4.14, D-0503): C97 the decision granule draw of a CBR stream — a
    /// unit whose first quantisation leaves at least `d` (1…22) bands with noise above its mask
    /// is fitted once more with an extra from the frame's water, `rho/8` (1…8) of the reservoir
    /// above `⌊floor/10·Q_max⌋` (`floor` 0…8), at most `cap/8` (1…32) of the frame's mean unit
    /// share. The unit's own quantisation and the reservoir level only (no PE, no loop). CBR
    /// only; call before the first [`Self::push`], else [`Feature::ShortDrawRule`]. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_decision_draw(
        &mut self,
        d: u8,
        rho: u8,
        floor: u8,
        cap: u8,
    ) -> Result<(), EncodeError> {
        if self.pushed()
            || self.cfg.vbr.is_some()
            || self.cfg.abr.is_some()
            || !(1..=22).contains(&d)
            || !(1..=8).contains(&rho)
            || floor > 8
            || !(1..=32).contains(&cap)
        {
            return Err(EncodeError::Unsupported(Feature::ShortDrawRule));
        }
        self.coder.s97 = Some((d, rho, floor, cap));
        Ok(())
    }

    /// S-97 (design 14 §2.4.14): C98 S → M — in a long M/S granule the S unit's surplus over
    /// the bits it needs `delta` gain steps (0…40, 1.5 dB each) under its own mask moves to the
    /// M unit (`share/8` of it, `share` 1…8). The M unit's finer gain reaches sfb 21 (16–20 kHz,
    /// no scalefactor). Signals and masks only (no PE). Call before the first
    /// [`Self::push`], else [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_s_to_m21(&mut self, delta: u8, share: u8) -> Result<(), EncodeError> {
        if self.pushed() || delta > 40 || !(1..=8).contains(&share) {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s98 = Some((delta, share));
        Ok(())
    }

    /// S-105 (design 14 §2.4.22): C98's need count ([`Self::set_s_to_m21`]) reads the plan's
    /// analysis of the S unit and keeps its preparation for that unit's own fit — the same
    /// bytes, less work. Call before the first [`Self::push`], else [`Feature::BandFloor`].
    /// Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_c98_reuse(&mut self, on: bool) -> Result<(), EncodeError> {
        if self.pushed() {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s105_reuse = on;
        Ok(())
    }

    /// S-105 ② (design 14 §2.4.22, measurement only): keep one row per coded unit — `granule
    /// ch budget used s_est need surplus global_gain gg0_m gg0_s` (read with [`Self::c98_census`]). Call
    /// before the first [`Self::push`], else [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_c98_census(&mut self) -> Result<(), EncodeError> {
        if self.pushed() {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s105_census = Some(alloc::vec::Vec::new());
        Ok(())
    }

    /// S-105 ②: the rows of [`Self::set_c98_census`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn c98_census(&self) -> Option<&[[u32; 10]]> {
        self.coder.s105_census.as_deref()
    }

    /// S-105 (design 14 §2.4.22): C107 the L/R-noise guard of C98 ([`Self::set_s_to_m21`]) —
    /// no S → M move in a granule whose S unit's mask-level gain is not at least `k` (1…40)
    /// steps finer than the M unit's. Own granule's masks only (no PE). Call before the first
    /// [`Self::push`], else [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_c98_guard(&mut self, k: u8) -> Result<(), EncodeError> {
        if self.pushed() || !(1..=40).contains(&k) {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s105_guard = Some(k);
        Ok(())
    }

    /// S-130 (나) (design 14 §2.4.29): C107 off — the default guard of CBR 320 cleared, so
    /// C98 moves in every long M/S granule whose S leaves a surplus. Call before the first
    /// [`Self::push`], else [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn clear_c98_guard(&mut self) -> Result<(), EncodeError> {
        if self.pushed() {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s105_guard = None;
        Ok(())
    }

    /// S-132 (design 14 §2.4.28): the side-energy M/S split — in an M/S granule M gets
    /// `b(1 + φ)` and S `b(1 − φ)` of the equal share `b`, `φ = a·max(0, 1 − r/c)`, `r` the S
    /// share of the granule's MDCT energy from 470 Hz up; `a`, `c` in thousandths (`a` ≤ 1000,
    /// 1 ≤ `c` ≤ 1000). S keeps 125 bits. Turns C98 (with C107 and C110) off. Call before the
    /// first [`Self::push`], else [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_side_split(&mut self, a: u16, c: u16) -> Result<(), EncodeError> {
        if self.pushed() || a > 1000 || c == 0 || c > 1000 {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s132 = Some((a, c));
        self.coder.s98 = None;
        Ok(())
    }

    /// S-132: `[M/S granules split, Σ φ (thousandths), granules with φ > 0, Σ bits moved]`.
    /// Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    #[must_use]
    pub fn side_split_stats(&self) -> [u64; 4] {
        self.coder.s132_stats
    }

    /// R-75: C98 (the S → M move) off. Call before the first [`Self::push`], else
    /// [`Feature::BandFloor`]. Analysis only, with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn clear_s_to_m(&mut self) -> Result<(), EncodeError> {
        if self.pushed() {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s98 = None;
        Ok(())
    }

    /// S-106 (design 14 §2.4.23): C108 the exposure hold of C98 ([`Self::set_s_to_m21`]) — no
    /// S → M move in a long M/S granule whose S signal reaches the weaker of L and R within
    /// `tau` (0…30) dB of that channel's energy. Own granule's lines only (no PE, no mask). Held
    /// granules skip C98's need count. Call before the first [`Self::push`], else
    /// [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_c98_expo(&mut self, tau: u8) -> Result<(), EncodeError> {
        if self.pushed() || tau > 30 {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s106_expo = Some(tau);
        Ok(())
    }

    /// S-106 (design 14 §2.4.23): C109 the reservoir-level hold of C98
    /// ([`Self::set_s_to_m21`]) — no S → M move in a frame that starts with the reservoir below
    /// `theta` (1…100) % of its largest begin. A level rule only (no PE, no look-ahead). Call
    /// before the first [`Self::push`], else [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_c98_level(&mut self, theta: u8) -> Result<(), EncodeError> {
        if self.pushed() || !(1..=100).contains(&theta) {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s106_level = Some(theta);
        Ok(())
    }

    /// S-107 (design 14 §2.4.24): C110 the per-granule cap of C98 ([`Self::set_s_to_m21`]) — at
    /// most `c` (32…4095) bits move from S to M in one granule. A size rule on the granule's own
    /// move only. Call before the first [`Self::push`], else [`Feature::BandFloor`]. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_c98_cap(&mut self, c: u16) -> Result<(), EncodeError> {
        if self.pushed() || !(32..=4095).contains(&c) {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s107_cap = Some(c);
        Ok(())
    }

    /// S-121 C119 (design 14 §2.4.25): C98's S → M move ([`Self::set_s_to_m21`]) also in SHORT M/S
    /// granules, at most `c` (32…4095) bits per SHORT granule (C110's form; NORMAL granules keep
    /// their own cap). The granule's own move is the only size input. Call before the first
    /// [`Self::push`], else [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_c98_short(&mut self, c: u16) -> Result<(), EncodeError> {
        if self.pushed() || !(32..=4095).contains(&c) {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s121_cap = Some(c);
        Ok(())
    }

    /// S-108 (design 10 §4.9, measurement only): keep one row per CBR frame of the default
    /// outer path — `slots q budget need_gr0 need_gr1 bt strong used_bits` (read with
    /// [`Self::reservoir_census`]); the bytes do not change. Call before the first
    /// [`Self::push`], else [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_reservoir_census(&mut self) -> Result<(), EncodeError> {
        if self.pushed() {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s108_census = Some(alloc::vec::Vec::new());
        Ok(())
    }

    /// S-108 (design 10 §4.9): C111 the need draw ([`crate::encoder::S108Need`]) on the
    /// default CBR outer path. Call before the first [`Self::push`], else
    /// [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_need_draw(&mut self, n: crate::encoder::S108Need) -> Result<(), EncodeError> {
        if self.pushed() || n.keep > 511 || n.refill > 511 || n.repay == 0 {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s108 = Some(n);
        Ok(())
    }

    /// S-108 (design 10 §4.9): C113 (R-62 H1) — a unit's unused bits carry on to the frame's
    /// next units only `c/8` (0…7) of them, the rest goes to the reservoir. Call before the
    /// first [`Self::push`], else [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_unit_carry(&mut self, c: u8) -> Result<(), EncodeError> {
        if self.pushed() || c > 7 {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s108_carry = Some(c);
        Ok(())
    }

    /// S-108 C113: bits handed to the reservoir. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn unit_carry_withheld(&self) -> u64 {
        self.coder.s108_withheld
    }

    /// S-128: the C112 per-frame record (with the census on), emptying it. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn take_rise_draws(&mut self) -> alloc::vec::Vec<[u32; 5]> {
        core::mem::take(&mut self.coder.s128_draws)
    }

    /// S-108: `[frames that drew, bits drawn, frames that repaid, bits repaid]`. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn need_draw_stats(&self) -> [u64; 4] {
        self.coder.s108_stats
    }

    /// S-108: the rows of [`Self::set_reservoir_census`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn reservoir_census(&self) -> Option<&[[u32; 8]]> {
        self.coder.s108_census.as_deref()
    }

    /// S-107: granules whose move C110 cut. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn c98_capped(&self) -> u64 {
        self.coder.s107_capped
    }

    /// S-106: granules C109 held. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn c98_level_held(&self) -> u64 {
        self.coder.s106_lvl_held
    }

    /// S-106: granules C108 held. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn c98_expo_held(&self) -> u64 {
        self.coder.s106_held
    }

    /// S-105: granules C107 held. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn c98_held(&self) -> u64 {
        self.coder.s105_held
    }

    /// S-97 C98: long M/S granules seen, granules with a surplus moved, bits moved. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn s98_stats(&self) -> [u64; 3] {
        self.coder.s98_stats
    }

    /// S-98 (design 14 §2.4.15, D-0504): C99 the dense-attack gate of the attack shape
    /// ([`Self::set_attack_shape`]) — a SHORT run that starts fewer than `m` (1…32) granules
    /// after the previous run ended keeps the stream's SHORT shaping. Block types only. Call
    /// before the first [`Self::push`], else [`Feature::QuantShapeCombo`]. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_dense_gate(&mut self, m: u8) -> Result<(), EncodeError> {
        if self.pushed() || !(1..=32).contains(&m) {
            return Err(EncodeError::Unsupported(Feature::QuantShapeCombo));
        }
        self.coder.s99 = Some(m);
        Ok(())
    }

    /// S-98 (design 14 §2.4.15): C100 the guard of C98 ([`Self::set_s_to_m21`]) — no S → M
    /// move in a frame with a non-NORMAL granule, nor in a granule whose MDCT energy (both
    /// channels) is more than `rise` dB (1…40) over the granule before it or under the next
    /// granule of the frame. Call before the first [`Self::push`], else
    /// [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_move_guard(&mut self, rise: u8) -> Result<(), EncodeError> {
        if self.pushed() || !(1..=40).contains(&rise) {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s100 = Some(rise);
        Ok(())
    }

    /// S-99 (design 14 §2.4.16, D-0508): C101 the look-ahead water raise — a CBR frame waits
    /// for `k` (1…8) granules beyond its own, and an all-NORMAL frame with a SHORT or START
    /// block among the decided ones gives up `u/64` (1…32) of its slots to the reservoir,
    /// never below the overflow floor. Block types, `q`, `S`, `Q_max` only. CBR with the ISO
    /// model; call before the first [`Self::push`], else [`Feature::BandFloor`]. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_attack_look(&mut self, k: u8, u: u8) -> Result<(), EncodeError> {
        let cbr = !self.cfg.variable();
        let iso = self.cfg.psy_model == crate::PsyModel::Iso;
        if self.pushed() || !cbr || !iso || !(1..=8).contains(&k) || !(1..=32).contains(&u) {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.am_look = Some((k, u));
        Ok(())
    }

    /// S-99 C102 (14 §2.4.16): `ΔL` (1…4096) added to the VBR noise target of the SHORT
    /// granules (on top of the stream's C45 value). VBR only; call before the first
    /// [`Self::push`], else [`Feature::VbrRef`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_short_dl(&mut self, dl: u16) -> Result<(), EncodeError> {
        let vbr = self.cfg.vbr.is_some();
        if self.pushed() || !vbr || !(1..=4096).contains(&dl) {
            return Err(EncodeError::Unsupported(Feature::VbrRef));
        }
        self.coder.am_dl = dl;
        Ok(())
    }

    /// S-99 C103 (14 §2.4.16): the band-rise leg of the block decision — an attack also when
    /// at least `k` (1…10) band groups rose by more than `db` (1…40) dB over their own quiet
    /// before (a short window against the (b2) pre window), whatever the score and (b2) say.
    /// Rebuilds the decider with the stream's gates (not with [`Self::set_pre_gate`]'s). Needs
    /// block switching; call before the first [`Self::push`] on an MPEG-1 stream, else
    /// [`Feature::AttackGateRange`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_band_rise(&mut self, db: u8, k: u8) -> Result<(), EncodeError> {
        let on = self.cfg.blocks == BlockMode::Auto;
        let ok = (1..=40).contains(&db) && (1..=10).contains(&k);
        if !ok || !on || self.pushed() || self.cfg.header.version.is_lsf() {
            return Err(EncodeError::Unsupported(Feature::AttackGateRange));
        }
        let mut g = self.cfg.attack.gates();
        g.band_leg = Some(k);
        for d in &mut self.coder.detector {
            d.set_band_rise(db);
        }
        self.coder.outer = crate::outer::for_config(
            self.cfg.outer_layer(),
            self.cfg.channels,
            Some(g),
            self.cfg.short_draw,
        );
        Ok(())
    }

    /// S-123 (design 09 §6.14): gain-driven scalefactors on the long units of a CBR stream —
    /// `once = false` ⓐ (`gg` the only searched value, every band's scalefactor the closed-form
    /// function of it), `true` ⓑ (the start's scalefactors brought down once, then the usual
    /// search). `lo`/`hi` (0…40): steps under the mask step for bands under / over 4 kHz.
    /// Call before the first [`Self::push`], else [`Feature::BandFloor`]. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_gg_driven(&mut self, once: bool, lo: u8, hi: u8) -> Result<(), EncodeError> {
        self.set_gg_driven_scale(once, lo, hi, false)
    }

    /// [`Self::set_gg_driven`] with `keep_scale` (S-123 round 2: the start's
    /// `scalefac_scale` kept for every candidate gain). Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_gg_driven_scale(
        &mut self,
        once: bool,
        lo: u8,
        hi: u8,
        keep_scale: bool,
    ) -> Result<(), EncodeError> {
        if self.pushed() || lo > 40 || hi > 40 {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s123 = Some((once, crate::s123::Margins { lo, hi, keep_scale }));
        Ok(())
    }

    /// S-125 kr (09 §6.15): with S-123 ⓑ (`once`), skip its scalefactor cut on a granule whose
    /// own rise (the detector output its block decision used) is at least `db` (1…30) dB. No
    /// state between granules. Call before the first [`Self::push`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_gg_rest(&mut self, db: u8) -> Result<(), EncodeError> {
        if self.pushed() || !(1..=30).contains(&db) {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s125_rest = Some(db);
        Ok(())
    }

    /// S-125: units on which S-123 ⓑ rested (measurement). Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    #[must_use]
    pub fn s125_rested(&self) -> u64 {
        self.coder.s125_rested
    }

    /// S-122 C120 (11 §2.6.16): the sub-block rise leg of the block decision — an attack also
    /// when one short block's slot energy inside the granule rose more than `db` (3…30) dB over
    /// the sounding block before it, whatever the score and (b2) say. Only the granule's own
    /// slots are read. Keeps the decider and its other gates (only this leg is added). Needs
    /// block switching; call before the first [`Self::push`]
    /// on an MPEG-1 stream, else [`Feature::AttackGateRange`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_sub_rise(&mut self, db: u8) -> Result<(), EncodeError> {
        let on = self.cfg.blocks == BlockMode::Auto;
        if !(3..=30).contains(&db) || !on || self.pushed() || self.cfg.header.version.is_lsf() {
            return Err(EncodeError::Unsupported(Feature::AttackGateRange));
        }
        let Some(d) = self.coder.decider_mut() else {
            return Err(EncodeError::Unsupported(Feature::AttackGateRange));
        };
        d.set_sub_leg();
        for d in &mut self.coder.detector {
            d.set_sub_rise(db);
        }
        Ok(())
    }

    /// S-127 (design 11 §2.6.17): with C120 on ([`Self::set_sub_rise`] first), its leg counts
    /// only when the granule's own (b2) ratio is also above `db` dB (3…30) — the same (b2)
    /// window as now, nothing carried between granules. Call before the first
    /// [`Self::push`], else [`Feature::AttackGateRange`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_sub_gate(&mut self, db: u8) -> Result<(), EncodeError> {
        if !(3..=30).contains(&db)
            || self.pushed()
            || self.coder.detector.iter().all(|d| !d.sub_rise_on())
        {
            return Err(EncodeError::Unsupported(Feature::AttackGateRange));
        }
        let Some(d) = self.coder.decider_mut() else {
            return Err(EncodeError::Unsupported(Feature::AttackGateRange));
        };
        d.set_sub_gate(crate::attack::libm_free_db(db));
        Ok(())
    }

    /// S-130 `ra` (design 09 §2.3.2): after each unit's ISO gain search, one quantisation at
    /// the same gain and scalefactors with the midpoint boundaries, kept when it fits that
    /// unit's budget. Call before the first [`Self::push`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_round_fit(&mut self) -> Result<(), EncodeError> {
        if self.pushed() {
            return Err(EncodeError::Unsupported(Feature::AttackGateRange));
        }
        self.coder.s130_ra = true;
        Ok(())
    }

    /// S-130: the `ra` census `[long tried, long N, long over budget, long over format,
    /// short …, long/short not plain ISO]`. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    #[must_use]
    pub fn round_fit_stats(&self) -> [u64; 10] {
        self.coder.s130_stats
    }

    /// S-130 test: the `ra` record (see `FrameEncoder::s130_log`).
    #[cfg(all(test, feature = "experiments"))]
    pub(crate) fn s130_log(&self) -> &[[u32; 7]] {
        &self.coder.s130_log
    }

    /// S-129 (design 09 §2.3.1): the quantiser's decision boundaries for `k ≥ 1` — 0 ISO
    /// (`k + 0.5946`, the default), 1 the reconstruction midpoints `t_k`, 2 halfway between.
    /// **Process-wide** (every encoder in this process), like the R-74 hooks: a measurement
    /// knob for one-encode-per-process runs. Counting and writing share the one kernel
    /// (`quant::quant`). Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_round_kernel(&mut self, mode: u8) -> Result<(), EncodeError> {
        if mode > 2 || self.pushed() {
            return Err(EncodeError::Unsupported(Feature::AttackGateRange));
        }
        crate::quant::ROUND_MODE.store(mode, core::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    /// S-127 (design 11 §2.6.17): the (b2) gate threshold at `db` dB (3…30; the config allows
    /// only 15 and 20) — the same window, only the number moves. Needs block switching; call
    /// before the first [`Self::push`], else [`Feature::AttackGateRange`]. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_pre_gate_db(&mut self, db: u8) -> Result<(), EncodeError> {
        if !(3..=30).contains(&db) || self.cfg.blocks != BlockMode::Auto || self.pushed() {
            return Err(EncodeError::Unsupported(Feature::AttackGateRange));
        }
        let Some(d) = self.coder.decider_mut() else {
            return Err(EncodeError::Unsupported(Feature::AttackGateRange));
        };
        d.set_pre_gate(crate::attack::libm_free_db(db));
        Ok(())
    }

    /// S-101 C104 (14 §2.4.18): the SHORT shape headroom — before the gain search, a SHORT
    /// granule's scalefactors may lift the quantiser-range floor of `global_gain` at most `h`
    /// (0…60) steps over the flat one (no scalefactors); the bands above it are lowered once.
    /// Call before the first [`Self::push`], else [`Feature::BandFloor`]. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_shape_headroom(&mut self, h: u8) -> Result<(), EncodeError> {
        if self.pushed() || h > 60 {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s101_head.0 = Some(h);
        Ok(())
    }

    /// S-101 C105 (14 §2.4.18): the SHORT granule's second channel in M/S frames — with a
    /// weighted split (S2) each unit of a SHORT granule gets at least `⌊φ/8⌋` (1…8) of its
    /// equal share; with the equal split, M takes the granule's whole pot when the granule's
    /// S is silent. MPEG-1 CBR/ABR gain path; call before the first [`Self::push`], else
    /// [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_short_split(&mut self, phi: u8) -> Result<(), EncodeError> {
        if self.pushed() || self.cfg.header.version.is_lsf() || !(1..=8).contains(&phi) {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s101_split = Some(phi);
        Ok(())
    }

    /// S-101 C105: `(units raised to the floor, silent-S granules whose pot went to M)`.
    /// Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn s101_split_stats(&self) -> (u64, u64) {
        self.coder.s101_split_stats
    }

    /// S-102 C106 (14 §2.4.19): the long-granule shape headroom — [`Self::set_shape_headroom`]
    /// for NORMAL, START and STOP granules (MPEG-1). Call before the first [`Self::push`],
    /// else [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_long_headroom(&mut self, h: u8) -> Result<(), EncodeError> {
        if self.pushed() || self.cfg.header.version.is_lsf() || h > 60 {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s102_lhead.0 = Some(h);
        Ok(())
    }

    /// S-102 C106: long units whose scalefactors the headroom lowered. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn s102_lhead_units(&self) -> u64 {
        self.coder.s102_lhead.1
    }

    /// S-101 C104: SHORT units whose scalefactors the headroom lowered. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn s101_head_units(&self) -> u64 {
        self.coder.s101_head.1
    }

    /// S-101 (14 §2.4.18): turn on the fit census (measurement only — the bytes do not
    /// change). Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_fit_census(&mut self) {
        self.coder.s101_fit = Some([[0; 4]; 3]);
    }

    /// S-101: the fit census per block class (NORMAL, START/STOP, SHORT) — `[units, under
    /// budget by ≥ 128 bits, of those capped by the quantiser range, bits they left]`. Only
    /// with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn s101_fit_census(&self) -> Option<[[u64; 4]; 3]> {
        self.coder.s101_fit
    }

    /// S-99: `[C101 frames that gave up bits, C101 bytes given up]`. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn s99_stats(&self) -> [u64; 2] {
        [self.coder.am_look_stats.0, self.coder.am_look_stats.1]
    }

    /// S-98: `[C99 SHORT granules kept, SHORT granules seen, C100 granules held]`. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn s98_gate_stats(&self) -> [u64; 3] {
        [
            self.coder.s99_stats.0,
            self.coder.s99_stats.1,
            self.coder.s100_held,
        ]
    }

    /// S-97 C97: units probed, fitted again, extra bits granted, extra bits used, redone
    /// units NORMAL / START·STOP / SHORT. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn s97_stats(&self) -> [u64; 7] {
        self.coder.s97_stats
    }

    /// D-0502 C96: granules weighted as after silence. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn silence_draw_hits(&self) -> u64 {
        self.coder.s96_silence_hits
    }

    /// S-96 (design 14 §2.4.13): C93 the quiet sparse floor of a VBR stream — a long unit whose
    /// level `10·log₁₀ ΣE_b` (decoder scale) is below `level` dB (−90…0) and which has at most
    /// `bands` bands (1…22) within 30 dB of its loudest takes its mask `2^{−h/1024}` lower
    /// (`h` 1…4096). VBR only (not ABR); call before the first [`Self::push`], else
    /// [`Feature::VbrRef`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_quiet_floor(&mut self, level: i8, bands: u8, h: u16) -> Result<(), EncodeError> {
        if self.cfg.vbr.is_none()
            || self.cfg.abr.is_some()
            || self.pushed()
            || !(-90..=0).contains(&level)
            || !(1..=22).contains(&bands)
            || !(1..=4096).contains(&h)
        {
            return Err(EncodeError::Unsupported(Feature::VbrRef));
        }
        self.coder.s96_quiet = Some((level, bands, h));
        Ok(())
    }

    /// S-96 (design 14 §2.4.13): C94 the window-gain cap — every SHORT window's
    /// `subblock_gain` at most `k` (0…7; the 11 §7.2 rule gives a window `12·sbg` dB finer
    /// steps the quieter it is than the loudest). MPEG-1 and LSF; call before the first
    /// [`Self::push`], else [`Feature::QuantShapeCombo`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_sbg_cap(&mut self, k: u8) -> Result<(), EncodeError> {
        if self.pushed() || k > 7 {
            return Err(EncodeError::Unsupported(Feature::QuantShapeCombo));
        }
        self.coder.s96_sbg = Some(k);
        Ok(())
    }

    /// S-109 (design 11 §7.3.1): C114 — every SHORT unit keeps `scalefac_scale = 0` (the
    /// closed-form start re-expressed with `g = 2`, scalefactors clipped at `SFMAX`; no later
    /// step picks scale 1). Mixed blocks are not coded. Any rate mode; call before the first
    /// [`Self::push`], else [`Feature::QuantShapeCombo`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_short_scale0(&mut self, on: bool) -> Result<(), EncodeError> {
        if self.pushed() {
            return Err(EncodeError::Unsupported(Feature::QuantShapeCombo));
        }
        self.coder.s109_scale0 = on;
        Ok(())
    }

    /// S-110 (design 11 §7.3.1, D-0540): C114 on CBR streams only, with C94's window-gain cap
    /// `cap` (0…7, `None` = the 11 §7.2 rule) — on a VBR or ABR stream the call changes
    /// nothing (the bytes stay those of the default). Call before the first [`Self::push`],
    /// else [`Feature::QuantShapeCombo`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_short_scale0_cbr(&mut self, cap: Option<u8>) -> Result<(), EncodeError> {
        if self.pushed() || cap.is_some_and(|k| k > 7) {
            return Err(EncodeError::Unsupported(Feature::QuantShapeCombo));
        }
        if self.cfg.vbr.is_none() && self.cfg.abr.is_none() {
            self.coder.s109_scale0 = true;
            if cap.is_some() {
                self.coder.s96_sbg = cap;
            }
        }
        Ok(())
    }

    /// S-112 C116 (design 11 §2.6.13): the (b2) gate of a granule with an onset anchors its
    /// windows at `max(onset − k, j0)` (`j0` the attack's first candidate slot) — `k` 0…8,
    /// 0 = off, 8 = always the first candidate. Every rate mode (`cbr_only`: CBR streams
    /// only, VBR/ABR keep their bytes). Call before the first [`Self::push`] with automatic
    /// block switching, else [`Feature::AttackGateRange`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_gate_anchor(&mut self, k: u8, cbr_only: bool) -> Result<(), EncodeError> {
        let on = self.cfg.blocks == BlockMode::Auto;
        if k > 8 || !on || self.pushed() {
            return Err(EncodeError::Unsupported(Feature::AttackGateRange));
        }
        if cbr_only && (self.cfg.vbr.is_some() || self.cfg.abr.is_some()) {
            return Ok(());
        }
        for d in &mut self.coder.detector {
            d.set_gate_back(k);
        }
        Ok(())
    }

    /// S-117 M1·M2 (design 11 §2.6.16): extra (b2) pre windows for an onset — `mask` bit 0
    /// M1 (the head of the block's own long MDCT window), bit 1 M2 (the pre window half its
    /// length earlier); the smallest pre sum is used. `cbr_only` leaves VBR/ABR untouched.
    /// Call before the first [`Self::push`] with automatic block switching, else
    /// [`Feature::AttackGateRange`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_pre_alt(&mut self, mask: u8, cbr_only: bool) -> Result<(), EncodeError> {
        let on = self.cfg.blocks == BlockMode::Auto;
        if !(1..=3).contains(&mask) || !on || self.pushed() {
            return Err(EncodeError::Unsupported(Feature::AttackGateRange));
        }
        if cbr_only && (self.cfg.vbr.is_some() || self.cfg.abr.is_some()) {
            return Ok(());
        }
        for d in &mut self.coder.detector {
            d.set_pre_alt(mask);
        }
        Ok(())
    }

    /// S-115 C117 (design 11 §2.6.14): an onset is gated at the onset itself instead of the
    /// C116 anchor when the previous block is already SHORT (the attack's tail) or the onset
    /// slot is `≥ late` (12…18; 18 = the tail test alone). Acts only where C116 is on (see
    /// [`Self::set_gate_anchor`] — a `cbr_only` anchor leaves VBR/ABR bytes alone). Call
    /// before the first [`Self::push`] with automatic block switching, after any setter
    /// that rebuilds the block decider, else [`Feature::AttackGateRange`]. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_anchor_guard(&mut self, late: u8) -> Result<(), EncodeError> {
        let on = self.cfg.blocks == BlockMode::Auto;
        if !(12..=18).contains(&late) || !on || self.pushed() {
            return Err(EncodeError::Unsupported(Feature::AttackGateRange));
        }
        if let Some(d) = self.coder.decider_mut() {
            d.set_anchor_guard(late);
        }
        Ok(())
    }

    /// S-116 C118 (design 11 §3.4): an attack whose onset slot is `≥ late` (12…17) does not
    /// ask its own block SHORT; block `b + 1` takes it through the usual spill, block `b`
    /// becomes START. `cbr_only` leaves VBR/ABR untouched (as [`Self::set_gate_anchor`]).
    /// Call before the first [`Self::push`] with automatic block switching, after any setter
    /// that rebuilds the block decider, else [`Feature::AttackGateRange`]. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_late_next(&mut self, late: u8, cbr_only: bool) -> Result<(), EncodeError> {
        let on = self.cfg.blocks == BlockMode::Auto;
        if !(12..=17).contains(&late) || !on || self.pushed() {
            return Err(EncodeError::Unsupported(Feature::AttackGateRange));
        }
        if cbr_only && (self.cfg.vbr.is_some() || self.cfg.abr.is_some()) {
            return Ok(());
        }
        if let Some(d) = self.coder.decider_mut() {
            d.set_late_next(late);
        }
        Ok(())
    }

    /// S-119 E1 (design 09 §6.13.6): the C39 gain–scalefactor shift (`gg_shift`) only on
    /// steady long granules — NORM with NORM before it and no START/SHORT after it, from the
    /// block types already decided (no look-ahead; an undecided next granule counts as
    /// NORM). Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_gg_steady(&mut self) {
        self.coder.s119.0 = true;
    }

    /// S-112: record the block decider's per-granule traces (detector output, score `z`,
    /// path, `att`, `need` per channel) — measurement only, the bytes are unchanged. Call
    /// before the first [`Self::push`]; no effect without a greedy decider. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_block_trace(&mut self) {
        if let Some(d) = self.coder.decider_mut() {
            d.trace_on();
        }
    }

    /// S-118 X2 (design 10 §4.10): the frame's units share the frame budget by their need —
    /// `r_u = (8 − α)·mean(N) + α·N_u` with `N_u` the coder's count at the unit's own mask
    /// target (once, before its search), `alpha` in eighths 1…8; a unit takes
    /// `remaining · r_u / Σ_{left} r`. `cbr_only` leaves VBR/ABR untouched. Call before the
    /// first [`Self::push`], else [`Feature::QuantShapeCombo`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_x2(&mut self, alpha: u8, cbr_only: bool) -> Result<(), EncodeError> {
        if !(1..=8).contains(&alpha) || self.pushed() {
            return Err(EncodeError::Unsupported(Feature::QuantShapeCombo));
        }
        if cbr_only && (self.cfg.vbr.is_some() || self.cfg.abr.is_some()) {
            return Ok(());
        }
        self.coder.s118 = Some(alpha);
        Ok(())
    }

    /// S-118 X2 floor form (design 10 §4.10): a unit's budget is at least
    /// `min(κ·N_u, remaining)` (`kappa` 1…8, `N_u` as [`Self::set_x2`]); the split is
    /// otherwise unchanged. `cbr_only` leaves VBR/ABR untouched. Call before the first
    /// [`Self::push`], else [`Feature::QuantShapeCombo`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_x2_floor(&mut self, kappa: u8, cbr_only: bool) -> Result<(), EncodeError> {
        if !(1..=8).contains(&kappa) || self.pushed() {
            return Err(EncodeError::Unsupported(Feature::QuantShapeCombo));
        }
        if cbr_only && (self.cfg.vbr.is_some() || self.cfg.abr.is_some()) {
            return Ok(());
        }
        self.coder.s118_floor = Some(kappa);
        Ok(())
    }

    /// S-118: X2 keeps the frame's reservoir draw on its granule (10 §4.8) and splits only
    /// the frame's own share by need. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_x2_keep_draw(&mut self) {
        self.coder.s118_keep = true;
    }

    /// S-118: `N_u` from the unit's SMR sum (per band, dB) instead of the coder's count.
    /// Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_x2_smr(&mut self) {
        self.coder.s118_smr = true;
    }

    /// S-118: record per frame `[frame, N×4, budget×4, bits×4]` (the units' need counts, the
    /// budgets they got and the bits they wrote). Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_x2_census(&mut self) {
        self.coder.s118_census = Some(alloc::vec::Vec::new());
    }

    /// S-118: the recorded census rows (empty when off). Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn x2_census(&mut self) -> alloc::vec::Vec<[u32; 13]> {
        self.coder.s118_census.take().unwrap_or_default()
    }

    /// S-112: the recorded traces, oldest granule first (empty when off). Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn block_trace(&mut self) -> alloc::vec::Vec<[crate::blocks::Trace; 2]> {
        self.coder
            .decider_mut()
            .and_then(|d| d.trace().map(<[_]>::to_vec))
            .unwrap_or_default()
    }

    /// S-111 W1 (design 11 §7.2.2, D-0544): window gains and scalefactor raises only from a
    /// SHORT granule's attack edge window on — the first window more than `e_db` dB (1…40)
    /// above the window before it; the windows before the edge take `subblock_gain` 0 and
    /// `sf` 0 at the closed-form start. `None` = 11 §7.2. Every rate mode; call before the
    /// first [`Self::push`], else [`Feature::QuantShapeCombo`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_edge_window(&mut self, e_db: Option<u8>) -> Result<(), EncodeError> {
        if self.pushed() || e_db.is_some_and(|e| !(1..=40).contains(&e)) {
            return Err(EncodeError::Unsupported(Feature::QuantShapeCombo));
        }
        self.coder.s111_edge = e_db;
        Ok(())
    }

    /// S-113 G1 (design 11 §7.2.3, D-0548): W1's depth threshold — a window before the
    /// edge loses its gains only when it is more than `d_db` dB (1…60) below the granule's
    /// largest window; `0` = every window before the edge (S-111). Call before the first
    /// [`Self::push`], else [`Feature::QuantShapeCombo`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_edge_depth(&mut self, d_db: u8) -> Result<(), EncodeError> {
        if self.pushed() || d_db > 60 {
            return Err(EncodeError::Unsupported(Feature::QuantShapeCombo));
        }
        self.coder.s113_depth = d_db;
        Ok(())
    }

    /// S-111 W1 on CBR streams only (VBR/ABR unchanged — the bytes of the default).
    /// Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_edge_window_cbr(&mut self, e_db: Option<u8>) -> Result<(), EncodeError> {
        self.set_edge_window(e_db)?;
        if self.cfg.vbr.is_some() || self.cfg.abr.is_some() {
            self.coder.s111_edge = None;
        }
        Ok(())
    }

    /// S-109 round 2 (design 11 §7.3.1): C114 `keep:T` — with [`Self::set_short_scale0`], a
    /// SHORT closed-form start at scale 1 whose re-expression would clip `t` (1…39) or more
    /// bands at `SFMAX` keeps scale 1 (0 = C114 as is). Call before the first
    /// [`Self::push`], else [`Feature::QuantShapeCombo`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_short_scale0_keep(&mut self, t: u8) -> Result<(), EncodeError> {
        if self.pushed() || t > 39 {
            return Err(EncodeError::Unsupported(Feature::QuantShapeCombo));
        }
        self.coder.s109_keep = t;
        Ok(())
    }

    /// S-114 (design 11 §7.3.1, D-0549): the C114 guard — with C114 on, a SHORT closed-form
    /// start at scale 1 whose scale-0 re-expression would fall short by at most `g` (1…15)
    /// scale-0 steps in its worst band (`0 < max_b (2·sf_b − SFMAX_b) ≤ g`) keeps scale 1; a
    /// start that would not be clipped, or clipped by more (a range saturated at scale 1
    /// too), is re-expressed as before. `0` = off. Call before the first [`Self::push`], else
    /// [`Feature::QuantShapeCombo`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_short_scale0_guard(&mut self, g: u8) -> Result<(), EncodeError> {
        if self.pushed() || g > 15 {
            return Err(EncodeError::Unsupported(Feature::QuantShapeCombo));
        }
        self.coder.s114_guard = g;
        Ok(())
    }

    /// S-109: count the coded SHORT units (see [`Self::short_census`]). Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_short_census(&mut self, on: bool) {
        self.coder.s109_census = on.then_some([0; 4]);
    }

    /// S-109: the SHORT census — `[units, sbg ≠ 0, scale 1, part2+3 bits]` of the coded
    /// SHORT granule·channels. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn short_census(&self) -> Option<[u64; 4]> {
        self.coder.s109_census
    }

    /// S-96 (design 14 §2.4.13): C95 the low-band SNR floor — the noise target of the long
    /// bands `0..=k` (`k` 0…5) at most `10^{−s/10}` of the band's own energy (`s` 1…40 dB).
    /// MPEG-1 and LSF, any rate mode; call before the first [`Self::push`], else
    /// [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_low_snr(&mut self, snr: u8, k: u8) -> Result<(), EncodeError> {
        if self.pushed() || !(1..=40).contains(&snr) || k > 5 {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s96_low = Some((snr, k));
        Ok(())
    }

    /// S-96 round 2: C95 only on a bottom band at least `g` dB (1…60) under the unit's loudest
    /// band; 0 = every band (the first round). Call before the first [`Self::push`], else
    /// [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_low_snr_gate(&mut self, g: u8) -> Result<(), EncodeError> {
        if self.pushed() || g > 60 {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s96_low_gate = g;
        Ok(())
    }

    /// S-96: SHORT frames re-weighted by C92; long units C93 lowered; long VBR units seen.
    /// Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn s96_stats(&self) -> (u64, u64, u64) {
        self.coder.s96_stats
    }

    /// S-95: frames W skipped by C89 and coder counts made by the W search. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn w_guard_stats(&self) -> (u64, u64) {
        self.coder.s95_stats
    }

    /// S-94 (design 14 §2.4.11, D-0492): `low_margin = (x, g)` C88 — a NORM unit of an all-NORM
    /// frame whose channel's last coded `global_gain` was ≥ `g` takes its mask `x/2` dB lower
    /// up to 2 kHz and `x/4` dB lower up to 18 kHz (`x` 1…12); `share_floor` the C87 floor —
    /// no unit's count under `φ/8` of the frame's mean (1…8). MPEG-1 only; call before the
    /// first [`Self::push`], else [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_two_places(
        &mut self,
        low_margin: Option<(u8, u8)>,
        share_floor: Option<u8>,
    ) -> Result<(), EncodeError> {
        if self.pushed()
            || self.cfg.header.version.is_lsf()
            || low_margin.is_some_and(|(x, _)| !(1..=12).contains(&x))
            || share_floor.is_some_and(|p| !(1..=8).contains(&p))
        {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s94 = (low_margin, share_floor);
        Ok(())
    }

    /// S-94: C88 candidate units and all units coded. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn two_places_stats(&self) -> (u64, u64) {
        self.coder.s94_stats
    }

    /// S-93 (design 14 §2.4.10, D-0491): the CBR fidelity mode — `margin_db` C86 the even mask
    /// margin (0…20 dB: every band mask taken `m` dB lower), `worst_first` C87 the frame's
    /// units split so each sits the same number of gain steps under its own mask target
    /// (`Some(0)`), or (`Some(f)`, 1…60) each reaches at least `f` steps under it where the
    /// other units' equal shares allow.
    /// MPEG-1 only; call before the first [`Self::push`], else [`Feature::BandFloor`]. Only
    /// with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_fidelity(
        &mut self,
        margin_db: Option<u8>,
        worst_first: Option<u8>,
    ) -> Result<(), EncodeError> {
        if self.pushed()
            || self.cfg.header.version.is_lsf()
            || margin_db.is_some_and(|m| m > 20)
            || worst_first.is_some_and(|f| f > 60)
        {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.fid = (margin_db, worst_first);
        // 10^{−m/10} without `std`: m steps of 10^{−0.1}.
        self.coder.fid_scale = (0..margin_db.unwrap_or(0)).fold(1.0f32, |a, _| a * 0.794_328_2);
        Ok(())
    }

    /// S-93: C87 frames split and the mean common margin `δ` (gain steps). Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    #[allow(clippy::cast_precision_loss)]
    pub fn fidelity_stats(&self) -> (u64, f64) {
        let (n, s) = self.coder.fid_stats;
        (n, if n > 0 { s as f64 / n as f64 } else { 0.0 })
    }

    /// S-92 (design 14 §2.4.9, C85): the safe-funding gate — granules of a frame with a
    /// non-NORM block, within `k` (0…8) granules after a SHORT, or after a coded margin
    /// `gg0 − gg` below `tau` (0…60) steps keep the C79 cut, no C70 and the equal M/S split;
    /// the others blend the weighted split by `strength/4` (1…4). MPEG-1 only; call before
    /// the first [`Self::push`], else [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_safe_funding(&mut self, tau: u8, k: u8, strength: u8) -> Result<(), EncodeError> {
        if self.pushed()
            || self.cfg.header.version.is_lsf()
            || tau > 60
            || k > 8
            || !(1..=4).contains(&strength)
        {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.s92 = Some((tau, k, strength));
        Ok(())
    }

    /// S-92: granules staged unsafe and all granules staged. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn safe_funding_stats(&self) -> (u64, u64) {
        self.coder.s92_stats
    }

    /// S-91: C83 units raised to the floor, C84 frames drawn above and saved below the outer
    /// budget. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn split_guard_stats(&self) -> (u64, u64, u64) {
        self.coder.s91_stats
    }

    /// S-87 (design 14 §2.4.5, C78): the C70 attack-granule guard — on a SHORT or START/STOP
    /// granule and on the next `k` long granules (0…8) of the same channel slot after a SHORT,
    /// the C70 sfb 21 target and start-gain pull are left out (the granule's own block type and
    /// the slot's last SHORT only — no look-ahead, no PE). No effect without C70. Call before
    /// the first [`Self::push`] on an MPEG-1 stream, else [`Feature::BandFloor`]. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_hf21_attack(&mut self, k: u8) -> Result<(), EncodeError> {
        if k > 8 || self.pushed() || self.cfg.header.version.is_lsf() {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.hf21_att = Some(k);
        Ok(())
    }

    /// S-85 (design 11 §2.6.12, C77): the block decision's (b2) gate — `db` replaces its
    /// threshold (3, 6, 9, 12, 15 or 20 dB; `None` keeps the stream's), and `lone` lets an
    /// attack the gate stops pass when the channel's last attack is more than `k` granules
    /// back (1…8). Needs block switching with (b2) on. Call before the first [`Self::push`] on
    /// an MPEG-1 stream, else [`Feature::AttackGateRange`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_pre_gate(&mut self, db: Option<u8>, lone: Option<u8>) -> Result<(), EncodeError> {
        let ok_db = db.is_none_or(|d| crate::blocks::pre_gate_low_of_db(d).is_some());
        let ok_lone = lone.is_none_or(|k| (1..=8).contains(&k));
        let on = self.cfg.blocks == BlockMode::Auto && self.cfg.attack.pre_gate_db.is_some();
        if !ok_db || !ok_lone || !on || self.pushed() || self.cfg.header.version.is_lsf() {
            return Err(EncodeError::Unsupported(Feature::AttackGateRange));
        }
        let mut g = self.cfg.attack.gates();
        if let Some(d) = db {
            g.pre_gate = crate::blocks::pre_gate_low_of_db(d);
        }
        g.pre_gate_lone = lone;
        self.coder.outer = crate::outer::for_config(
            self.cfg.outer_layer(),
            self.cfg.channels,
            Some(g),
            self.cfg.short_draw,
        );
        Ok(())
    }

    /// S-84 (design 09 §6.10.4, C76): the attack granules' own quantisation shaping `α = k/8`
    /// (`k` 0…8, 8 = the mask's own steps) — `short` the SHORT granules, `trans` START/STOP —
    /// instead of the stream's (`None` keeps it). Unlike `Overrides::quant_shape_short` it is
    /// a setter, so VBR/ABR streams take it. Call before the first [`Self::push`] on an MPEG-1
    /// stream, else [`Feature::QuantShapeCombo`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_attack_shape(
        &mut self,
        short: Option<u8>,
        trans: Option<u8>,
    ) -> Result<(), EncodeError> {
        let bad = |k: Option<u8>| k.is_some_and(|k| k > 8);
        if bad(short) || bad(trans) || self.pushed() || self.cfg.header.version.is_lsf() {
            return Err(EncodeError::Unsupported(Feature::QuantShapeCombo));
        }
        self.coder.attack_shape = (short, trans);
        Ok(())
    }

    /// S-82 (design 14 §3.2.4.2): the reach of a C71-rescued band its scalefactor cannot make
    /// fine enough ([`crate::bandwidth::Reach`]; `Pull(l)` with `l` 1…15). Call before the first
    /// [`Self::push`] on an MPEG-1 stream, else [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_reach(&mut self, r: crate::bandwidth::Reach) -> Result<(), EncodeError> {
        let ok = match r {
            crate::bandwidth::Reach::Scale => true,
            crate::bandwidth::Reach::Pull(l) => (1..=15).contains(&l),
        };
        if !ok || self.pushed() || self.cfg.header.version.is_lsf() {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.reach = Some(r);
        Ok(())
    }

    /// S-80 (design 14 §3.2.4, measurement only): count long sfb 17–20 band·granule·channel
    /// slots with energy by outcome (coded / zero at the start / sf beyond SFMAX / zero after
    /// the gain search). No effect on the bytes. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_hole_census(&mut self) {
        self.coder.hole_census = Some([0; 5]);
    }

    /// S-83 (design 14 §3.2.5, measurement only): count long sfb 17–21 band·granule·channel
    /// slots with energy by outcome and the on/off flips between active long granules of a
    /// channel slot. No effect on the bytes. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_flip_census(&mut self) {
        self.coder.flip_census = Some([[0; 8]; 5]);
    }

    /// Task E-94 (tests): log every granule the gain path writes — `(values, plan)` — from
    /// now on.
    #[cfg(test)]
    pub(crate) fn log_plans(&mut self) {
        self.coder.plan_log = Some(Vec::new());
    }

    /// Task E-94 (tests): the logged granules and the stream's `sfb_row`.
    #[cfg(test)]
    pub(crate) fn take_plans(&mut self) -> (Vec<([i32; 576], crate::huffman::HuffPlan)>, usize) {
        (
            self.coder.plan_log.take().unwrap_or_default(),
            self.cfg.sfb_row,
        )
    }

    /// S-83 (design 14 §3.2.5): the high-band hold of long granules ([`crate::bandwidth::HfKeep`]).
    /// Call before the first [`Self::push`] on an MPEG-1 stream with a valid hold, else
    /// [`Feature::BandFloor`]. Only with `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_hf_keep(&mut self, k: crate::bandwidth::HfKeep) -> Result<(), EncodeError> {
        if !k.is_valid() || self.pushed() || self.cfg.header.version.is_lsf() {
            return Err(EncodeError::Unsupported(Feature::BandFloor));
        }
        self.coder.hf_keep = Some(k);
        Ok(())
    }

    /// Whether input has been pushed (or is held by the E-83 look-ahead): the setters
    /// that must come before the first [`Self::push`] refuse after it.
    #[cfg_attr(not(feature = "experiments"), allow(dead_code))]
    fn pushed(&self) -> bool {
        self.values_in != 0
            || self
                .look
                .as_ref()
                .is_some_and(|l| l.acc.seen() > 0 || !l.buf.is_empty())
    }

    /// Task E-83 (17 §10.20 C68 at [`crate::elastic::V4_EL`]): the high-band keep from the
    /// item statistics `feat`; the look-ahead ends (its held input is not touched).
    pub(crate) fn decide_hf(&mut self, feat: crate::elastic::ItemFeat) {
        let el = crate::elastic::V4_EL;
        let p = el.plan_of(feat);
        if p.h > 0 {
            self.coder.vbr_hf_keep = Some(hf_keep_of(&self.cfg, p.h, u32::from(el.hf_hz)));
        }
        self.look = None;
    }

    /// Task E-83: end the look-ahead (if one is running) — decide C68 on the statistics so
    /// far and push the held input.
    fn look_decide(&mut self) -> Result<(), EncodeError> {
        let Some(look) = self.look.take() else {
            return Ok(());
        };
        let Look { acc, buf, .. } = look;
        self.decide_hf(acc.finish());
        // Finite already (counted when held), so pushing them counts nothing twice.
        self.push_with(&buf, same)
    }

    /// Task E-91 (T-182 finding): decide VBR V4's C68 on the whole input `pcm` (interleaved, at
    /// the input rate — all of what will be pushed) as [`encode_to_vec`] does, instead of the
    /// streaming look-ahead's first [`crate::elastic::V4_LOOK_S`] s. For measurement paths that
    /// hold the whole input but run the streaming encoder (for its [`EncoderStats`]): with this
    /// their bytes are [`encode_to_vec`]'s. No effect when no look-ahead is waiting (other
    /// steps, an experiment arm with its own C68) or after the first [`Self::push`]. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn decide_on_whole(&mut self, pcm: &[f32]) {
        if self.values_in != 0 {
            return;
        }
        if let Some((ch, rate)) = self.look.as_ref().map(|l| (l.ch, l.rate)) {
            let feat = whole_feat_of(ch, rate, pcm, &mut Meter::none());
            self.decide_hf(feat);
        }
    }

    /// Task E-83: whether VBR V4's look-ahead is waiting for its decision ([`Self::decide_hf`]
    /// from a whole-input pass replaces it in [`encode_to_vec`] and the source path).
    pub(crate) fn looking(&self) -> bool {
        self.look.is_some()
    }

    /// Progress counters.
    pub fn stats(&self) -> EncoderStats {
        EncoderStats {
            frames: self.frames,
            bytes: self.bytes_out,
            samples_in: self.samples_in(),
            nonfinite_samples: self.nonfinite,
            reservoir_max: self.reservoir_max,
            pending_bytes_max: self.pending_max,
            preset_effective: self.preset_effective,
            ms_frames: self.coder.stereo.ms_frames,
            ms_switches: self.coder.stereo.switches,
            #[cfg(feature = "experiments")]
            overflow_guard: self.coder.guard_stats,
            #[cfg(feature = "experiments")]
            ms_rule: (self.coder.ms_shadow.1, self.coder.ms_shadow.0.ms_frames),
            #[cfg(feature = "experiments")]
            vbr_gk: (self.coder.vbr_gk.0, self.coder.vbr_gk.2),
            #[cfg(feature = "experiments")]
            vbr_gk_att: (self.coder.vbr_gk_att_state.2, self.coder.vbr_gk_att_state.3),
            #[cfg(feature = "experiments")]
            hf21_pulls: self.coder.hf21_pulls,
            #[cfg(feature = "experiments")]
            hole_census: self.coder.hole_census.unwrap_or([0; 5]),
            #[cfg(feature = "experiments")]
            flip_census: self.coder.flip_census.unwrap_or([[0; 8]; 5]),
            #[cfg(feature = "experiments")]
            keep_hits: self.coder.keep_hits,
            #[cfg(feature = "experiments")]
            rescue_hits: self.coder.rescue_hits,
            #[cfg(feature = "experiments")]
            hf21_skips: self.coder.hf21_skips,
            #[cfg(feature = "experiments")]
            hf21_att_skips: self.coder.hf21_att_skips,
            #[cfg(feature = "experiments")]
            eff_floor: self.coder.eff_stats,
            #[cfg(feature = "experiments")]
            vbr_kf: self.coder.vbr_kf_state,
            gain_ms: self.coder.gain_ms_stats,
            short_draw: self.coder.sdr_stats,
            vbr_capped: self.vbr_capped,
            #[cfg(feature = "experiments")]
            vbr_mdb_sum: self.mdb_sum,
            file_bps: self.bps(self.var_bytes, self.frames),
            abr_active_bps: self
                .abr
                .as_ref()
                .map_or(0, |a| self.bps(a.active_bytes, a.active_frames)),
            abr_clamped: self.abr.as_ref().map_or(0, |a| a.clamped),
        }
    }

    /// `bytes` over `frames` audio frames in bit/s (0 for no frames).
    fn bps(&self, bytes: u64, frames: u64) -> u32 {
        let spf = self.cfg.samples_per_frame() as u64;
        let fs = u64::from(self.cfg.header.sample_rate_hz());
        let d = frames * spf;
        if d == 0 {
            return 0;
        }
        u32::try_from(8 * bytes * fs / d).unwrap_or(u32::MAX)
    }

    /// ABR controller log (tests).
    #[cfg(test)]
    pub(crate) fn abr_log(&self) -> &[crate::abr::AbrRec] {
        self.abr.as_ref().map_or(&[], |a| &a.log)
    }

    /// ABR `L_0` (tests).
    #[cfg(test)]
    pub(crate) fn abr_l0(&self) -> Option<i32> {
        self.abr.as_ref().and_then(crate::abr::AbrState::l0)
    }

    /// Diagnosis hook (task E-34, `experiments` only): from now on keep the ABR
    /// controller's per-frame trace ([`Self::abr_trace`]) and the `L_eq` of every
    /// CBR-coded unit — the CBR stream's granules and ABR's λ₀ frames ([`Self::leq_trace`],
    /// design 17 §10.7 ★; the T-103 request). Call it before the first `push`. Recording
    /// only — the bytes are the same with or without it.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_trace(&mut self, on: bool) {
        if let Some(a) = self.abr.as_mut() {
            a.trace = on;
        }
        self.leq_log = on.then(Vec::new);
    }

    /// Append the `L_eq` samples of audio frame `frame` to the trace when it is on.
    #[cfg(feature = "experiments")]
    fn log_leq(&mut self, frame: u64, v: &[i32]) {
        if let Some(log) = self.leq_log.as_mut() {
            #[allow(clippy::cast_possible_truncation)] // frame counts fit u32 in practice
            log.extend(v.iter().map(|&l_eq| crate::abr::LeqRec {
                frame: frame as u32,
                l_eq,
            }));
        }
    }

    /// ABR trace (task E-34, `experiments`): `L_0` (once known) and one record per coded
    /// audio frame since [`Self::set_trace`] — `L_f`, bytes, bitrate index, active, clamped.
    /// Empty for CBR/VBR.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn abr_trace(&self) -> (Option<i32>, &[crate::abr::AbrRec]) {
        self.abr
            .as_ref()
            .map_or((None, &[][..]), |a| (a.l0(), &a.log[..]))
    }

    /// `L_eq = 384·(gg − gg_0(M))` of the CBR-coded units since [`Self::set_trace`] (task
    /// E-34, `experiments`; silent and fallback units left out).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn leq_trace(&self) -> &[crate::abr::LeqRec] {
        self.leq_log.as_deref().unwrap_or(&[])
    }

    /// Diagnosis hook (task E-63, `experiments`): from now on keep one
    /// [`crate::E63Frame`] per coded audio frame (M/S, step, budget, bits, reservoir,
    /// `global_gain`). Call it before the first `push`. Recording only — the same bytes.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_e63_trace(&mut self) {
        self.e63_log = Some(Vec::new());
    }

    /// The E-63 trace so far (empty when off), leaving it on and empty.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn take_e63_trace(&mut self) -> Vec<crate::E63Frame> {
        self.e63_log
            .as_mut()
            .map(core::mem::take)
            .unwrap_or_default()
    }

    /// Task E-63 counterfactual (`experiments`): an ABR stream codes audio frame `i` with
    /// the step of `tape[i]` (another run's [`Self::take_e63_trace`]) instead of its
    /// controller's — every frame (`marked` `None`, ⓐ) or only where `marked[i]` (ⓑ). The
    /// controller still sees every frame's bytes. Frames past the tape, and non-ABR
    /// streams, are not touched. Call it before the first `push`.
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn set_abr_tape(&mut self, tape: &[crate::E63Frame], marked: Option<Vec<bool>>) {
        self.abr_tape = Some(crate::e63::AbrTape::new(tape, marked));
    }

    /// Append one frame to the E-63 trace when it is on.
    #[cfg(feature = "experiments")]
    #[allow(clippy::too_many_arguments, clippy::cast_possible_truncation)] // < 2^16
    fn log_e63(
        &mut self,
        header: &sori_mp3_core::FrameHeader,
        si: &SideInfo,
        step: Option<crate::abr::AbrStep>,
        taped: bool,
        budget: u32,
        used_bits: usize,
        r: usize,
        len: usize,
    ) {
        let Some(log) = self.e63_log.as_mut() else {
            return;
        };
        let (ngr, nch) = (
            usize::from(header.granules()),
            usize::from(header.channels()),
        );
        let gg_sum = (0..ngr)
            .flat_map(|g| (0..nch).map(move |c| (g, c)))
            .map(|(g, c)| u16::from(si.gr[g][c].global_gain))
            .sum();
        let (cbr, l) = match step {
            Some(crate::abr::AbrStep::Cbr(i)) => (Some(i), None),
            Some(crate::abr::AbrStep::Vbr { l, l_min }) => (None, Some((l, l_min))),
            None if self.cfg.variable() => (None, None),
            None => (Some(header.bitrate_index), None),
        };
        log.push(crate::E63Frame {
            ms: header.mode_extension & 2 != 0,
            cbr,
            l,
            budget,
            used_bits: used_bits as u32,
            resv: r as u16,
            len: len as u16,
            index: header.bitrate_index,
            gg_sum,
            gg_n: (ngr * nch) as u8,
            taped,
        });
    }

    /// What C44 (`vbr_ref`) did on the VBR first pass so far — units, moves and, for
    /// `Loop`, the move and excess histograms (task E-37, `experiments`).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    pub fn vbr_ref_trace(&self) -> crate::VbrRefTrace {
        self.coder.vbr_ref_trace
    }

    /// Stream rate and samples per frame (tests).
    #[cfg(test)]
    pub(crate) fn rate_spf(&self) -> (u32, u32) {
        #[allow(clippy::cast_possible_truncation)] // 576 or 1152
        let spf = self.cfg.samples_per_frame() as u32;
        (self.cfg.header.sample_rate_hz(), spf)
    }

    /// Whether [`Encoder::next_frame`] would return a frame.
    /// The frame coder (tests: its logs and experiment switches).
    #[cfg(test)]
    pub(crate) fn coder_mut(&mut self) -> &mut FrameEncoder {
        &mut self.coder
    }

    fn ready(&self) -> bool {
        !self.out_frames.is_empty()
    }

    /// Samples per channel pushed (a trailing partial interleaved sample counts).
    fn samples_in(&self) -> u64 {
        self.values_in.div_ceil(self.cfg.channels as u64)
    }

    /// Tag frame for `n` samples per channel into `frame` (`tag_len` bytes). `None` if the
    /// byte count does not fit 32 bits.
    fn write_tag(&self, n: u64, music_crc: u16, frame: &mut [u8]) -> Option<()> {
        let spf = self.cfg.samples_per_frame() as u64;
        let f = frame_count_u64(n, self.cfg.samples_per_frame());
        // enc_padding = F·spf − 528 − n ∈ [529, 528 + spf] (design 10 §2.2).
        let padding = f
            .checked_mul(spf)?
            .checked_sub(u64::from(ENC_DELAY))?
            .checked_sub(n)?;
        let padding = u16::try_from(padding).ok()?;
        if self.cfg.variable() {
            // 17 §5.1: Xing with TOC; VBR: quality, LAME method 3, L+20 = i_min's kbps; ABR
            // (E-11c): no quality, method 2, L+20 = the target (255 at most).
            let abr = self.cfg.abr;
            let tag = crate::vbr::VbrTag {
                frames: u32::try_from(f).ok()?,
                audio_bytes: u32::try_from(self.audio_bytes).ok()?,
                toc: self.vbr_log.toc(&self.cfg.header, frame.len() as u64),
                quality: self.cfg.vbr.map(crate::vbr::xing_quality),
                encoder: sori_encoder_string(),
                vbr_method: if abr.is_some() { 2 } else { 3 },
                lowpass: self.cfg.lowpass_tag,
                min_kbps: abr.map_or_else(
                    || crate::vbr::min_kbps(&self.cfg.header),
                    |t| u8::try_from(t).unwrap_or(u8::MAX),
                ),
                enc_delay: ENC_DELAY,
                enc_padding: padding,
                music_crc,
            };
            crate::vbr::write_tag(&self.cfg.header, &tag, frame)?;
            return Some(());
        }
        let fields = InfoFields {
            vbr: false,
            frames: u32::try_from(f).ok()?,
            audio_bytes: u32::try_from(self.cfg.bytes_of_frames(f)).ok()?,
            toc: None,
            encoder: sori_encoder_string(),
            revision: 0,
            vbr_method: 1,
            lowpass: self.cfg.lowpass_tag,
            enc_delay: ENC_DELAY,
            enc_padding: padding,
            music_crc,
        };
        write_info_frame_fields(&self.cfg.header, &fields, frame).ok()?;
        Some(())
    }

    /// Feed the frame in `input` (full or zero-padded) to the coder and code every frame
    /// whose block types are final (design 11 §5: up to two granules later).
    fn encode_input_frame(&mut self) {
        self.coder.feed(&self.input);
        self.input.clear();
        while self.coder.ready() {
            self.code_ready_frame();
        }
    }

    /// Code the oldest ready frame, place it (design 10 §4.2) and confirm what can be
    /// confirmed (10 §4.3).
    fn code_ready_frame(&mut self) {
        if self.cfg.variable() {
            self.code_ready_frame_vbr();
            return;
        }
        let cfg = self.cfg;
        let (len, padding) = cfg.frame_len(self.frames);
        let mut header = cfg.header;
        header.padding = padding;
        let overhead = cfg.overhead();
        let slots = len - overhead;
        let max_begin = cfg.max_begin();

        let r = if self.use_reservoir {
            self.reservoir.min(max_begin)
        } else {
            0
        };
        // The outer layer decides B_f (design 13 §1.3; default the 10 §4.4 draw
        // `max(0, R − ⌊0.8·R_max⌋)`, no PE). `q` = 0 when the draw is off (tests).
        #[allow(clippy::cast_possible_truncation)] // < 2^16
        let frame = FrameInput {
            slots: slots as u32,
            q: if self.use_draw { r as u32 } else { 0 },
            max_begin: max_begin as u32,
            r0_bits: 0,
            has_short: false,
            last: self.total == Some(self.frames + 1),
            frames_left: self.total.map(|t| t - self.frames),
        };
        let mut si = SideInfo::new(&header);
        // Fixed capacity (not `slots + draw`) so the heap peak does not depend on the
        // content (design 10 §9 ⑪).
        let mut main = BitWriter::with_capacity(cfg.frame_len_max() + max_begin);
        // The coder sets the frame's `mode_extension` (M/S, design 12 §6).
        let budget = self.code_cbr_outer(&mut header, frame, &mut si, &mut main);
        self.frames += 1;
        let used = main.bit_len().div_ceil(8);
        // 13 §10.1 ②: 0 ≤ q ≤ Q_max, used ≤ q + S (and ≤ B_f); main_data_begin = q below.
        let ok = r <= max_begin && 8 * used <= budget as usize && used <= r + slots;
        debug_assert!(
            ok,
            "reservoir invariant: q {r} used {used} slots {slots} B {budget}"
        );
        #[cfg(test)]
        {
            self.violations += u64::from(!ok);
            #[allow(clippy::cast_possible_truncation)] // < 2^16
            self.frame_log.push(FrameRec {
                q: r as u32,
                budget,
                used: used as u32,
                slots: slots as u32,
                short: self.coder.last_has_short(),
                lambda: self.coder.last_lambda(),
            });
        }
        #[allow(clippy::cast_possible_truncation)] // < 2^16
        self.coder.commit(used as u32);
        #[allow(clippy::cast_possible_truncation)] // ≤ 511
        {
            si.main_data_begin = r as u16;
        }
        #[cfg(feature = "experiments")]
        self.log_e63(&header, &si, None, false, budget, main.bit_len(), r, len);

        // Header, CRC word, side info; slots zero until main data arrives (`place_head`).
        // E-54 ①: a count-only pass keeps the slot bookkeeping (reservoir, confirmation)
        // and skips the frame's bytes.
        if !self.count_only {
            self.place_head(&header, &si, len);
        }
        let first_slot = self.slot_total;
        self.slot_total += slots as u64;
        self.pend_frames.push_back(Pending {
            len,
            slot_end: self.slot_total,
        });
        if !self.count_only {
            self.write_main_data(first_slot - r as u64, &main.as_bytes()[..used]);
        }

        self.reservoir = if self.use_reservoir {
            r + slots - used
        } else {
            0
        };
        #[cfg(test)]
        {
            self.discarded += self.reservoir.saturating_sub(max_begin) as u64;
        }
        #[allow(clippy::cast_possible_truncation)] // ≤ 511
        {
            self.reservoir_max = self.reservoir_max.max(r as u16);
        }

        // Confirm frames no later frame can reach (10 §4.3).
        let reach = self.slot_total - self.reservoir.min(max_begin) as u64;
        while self
            .pend_frames
            .front()
            .is_some_and(|p| p.slot_end <= reach)
        {
            self.confirm_front();
        }
        self.pending_max = self.pending_max.max(self.pend.len());
    }

    /// One VBR/ABR frame's coding (design 17 §10.5, §10.7): a λ₀ CBR frame at its fixed
    /// index, an ABR VBR frame at `L_f` (with the activity test), or a VBR frame.
    fn code_variable(
        &mut self,
        step: Option<crate::abr::AbrStep>,
        r: usize,
        header: &mut sori_mp3_core::FrameHeader,
        si: &mut SideInfo,
        main: &mut BitWriter,
    ) -> VarCoded {
        let cfg = self.cfg;
        let overhead = cfg.overhead();
        let max_begin = cfg.max_begin();
        let slots_max = crate::vbr::frame_len_at(&cfg.header, crate::vbr::I_MAX) - overhead;
        let cap = cfg.frame_len_max() + max_begin;
        #[allow(clippy::cast_possible_truncation)] // < 2^16
        match step {
            Some(crate::abr::AbrStep::Cbr(i)) => {
                header.bitrate_index = i;
                let slots = crate::vbr::frame_len_at(&cfg.header, i) - overhead;
                let frame = FrameInput {
                    slots: slots as u32,
                    q: if self.use_draw { r as u32 } else { 0 },
                    max_begin: max_begin as u32,
                    r0_bits: 0,
                    has_short: false,
                    last: self.total == Some(self.frames + 1),
                    frames_left: self.total.map(|t| t - self.frames),
                };
                self.coder.set_vbr_scale(None);
                let (b, l) = self.coder.code_frame_lambda0(header, frame, si, main);
                VarCoded {
                    budget: b,
                    capped: false,
                    // Task E-86 (D-0440): a λ₀ frame that gave no `L_eq` sample (silent or
                    // fallback units only) is not part of the λ₀ window — it takes the
                    // smallest index that holds what it used, as a VBR frame does, so a
                    // silent lead-in (or an all-silent input) is not coded at `i_cbr`.
                    fixed: (l.1 > 0).then_some(i),
                    leq: l,
                    active: true,
                }
            }
            Some(crate::abr::AbrStep::Vbr { l, l_min }) => {
                let slots_min = crate::vbr::frame_len_at(&cfg.header, crate::vbr::I_MIN) - overhead;
                // Task E-45 G1: the CBR frame of the index floor in the stream's head.
                #[cfg(feature = "experiments")]
                let floor = self
                    .abr
                    .as_ref()
                    .and_then(crate::abr::AbrState::floor_index);
                #[cfg(feature = "experiments")]
                {
                    self.coder.abr_floor.0 = floor.map(|i| FrameInput {
                        slots: (crate::vbr::frame_len_at(&cfg.header, i) - overhead) as u32,
                        q: if self.use_draw { r as u32 } else { 0 },
                        max_begin: max_begin as u32,
                        r0_bits: 0,
                        has_short: false,
                        last: self.total == Some(self.frames + 1),
                        frames_left: self.total.map(|t| t - self.frames),
                    });
                }
                let (b, c, a) = self.coder.code_frame_abr(
                    header,
                    r as u32,
                    (slots_min as u32, slots_max as u32),
                    si,
                    main,
                    cap,
                    (crate::vbr::scale_of(l), crate::vbr::scale_of(l_min)),
                );
                #[cfg(feature = "experiments")]
                let fixed = floor.filter(|_| self.coder.abr_floor.1);
                #[cfg(not(feature = "experiments"))]
                let fixed = None;
                VarCoded {
                    budget: b,
                    capped: c,
                    fixed,
                    leq: ([0; 4], 0),
                    active: a,
                }
            }
            None => {
                let (b, c) =
                    self.coder
                        .code_frame_vbr(header, r as u32, slots_max as u32, si, main, cap);
                VarCoded {
                    budget: b,
                    capped: c,
                    fixed: None,
                    leq: ([0; 4], 0),
                    active: true,
                }
            }
        }
    }

    /// The CBR frame's outer layer (design 13 §1.3); with the E-34 `L_eq` trace on, the same
    /// frame with the probe on (recording only — the same bytes).
    fn code_cbr_outer(
        &mut self,
        header: &mut sori_mp3_core::FrameHeader,
        frame: FrameInput,
        si: &mut SideInfo,
        main: &mut BitWriter,
    ) -> u32 {
        #[cfg(feature = "experiments")]
        if self.leq_log.is_some() {
            let (b, (v, n)) = self.coder.code_frame_lambda0(header, frame, si, main);
            self.log_leq(self.frames, &v[..n]);
            return b;
        }
        self.coder.code_frame_outer(header, frame, si, main)
    }

    /// After an ABR frame (index `index`, `len` bytes): the controller update and, with the
    /// E-34 trace on, a λ₀ frame's `L_eq` samples.
    fn abr_after(
        &mut self,
        step: Option<crate::abr::AbrStep>,
        coded: &VarCoded,
        index: u8,
        len: usize,
    ) {
        let leq = &coded.leq.0[..coded.leq.1];
        #[cfg(feature = "experiments")]
        if matches!(step, Some(crate::abr::AbrStep::Cbr(_))) {
            self.log_leq(self.frames - 1, leq);
        }
        if let (Some(a), Some(step)) = (self.abr.as_mut(), step) {
            a.after(step, leq, coded.active, index, len);
        }
    }

    /// The VBR frame's bitrate index: the smallest that holds it (17 §10.5), or with the S-81
    /// reservoir hold (17 §10.23, C72) the smallest that also keeps the held level.
    fn vbr_index(&self, overhead: usize, r: usize, used: usize, max_begin: usize) -> u8 {
        if let Some(h) = self.vbr_hold {
            return h
                .pick(&self.cfg.header, overhead, r, used, max_begin)
                .unwrap_or(crate::vbr::I_MAX);
        }
        crate::vbr::pick_index(&self.cfg.header, overhead, r, used).unwrap_or(crate::vbr::I_MAX)
    }

    /// VBR frame (design 17 §10.5, task E-11a): code at the noise target, take the smallest
    /// bitrate index whose slots plus the reservoir hold it (no padding), place it as a CBR
    /// frame (10 §4.2–§4.3).
    fn code_ready_frame_vbr(&mut self) {
        let cfg = self.cfg;
        let overhead = cfg.overhead();
        let max_begin = cfg.max_begin();
        let r = if self.use_reservoir {
            self.reservoir.min(max_begin)
        } else {
            0
        };
        let mut header = cfg.header;
        header.padding = false;
        let mut si = SideInfo::new(&header);
        let cap = cfg.frame_len_max() + max_begin;
        let mut main = BitWriter::with_capacity(cap);
        // E-11c (17 §10.7): ABR's step — a λ₀ CBR frame at a fixed index, or a VBR frame at
        // the integral's `L_f` (with the activity test at `L_min`).
        let step = self.abr.as_ref().map(crate::abr::AbrState::step);
        // E-63 ⓐ/ⓑ: another run's step in place of the controller's.
        #[cfg(feature = "experiments")]
        let (step, taped) = match self.abr_tape.as_ref() {
            Some(t) => t.step(self.frames, step),
            None => (step, false),
        };
        let coded = self.code_variable(step, r, &mut header, &mut si, &mut main);
        let budget = coded.budget;
        self.vbr_capped += u64::from(coded.capped);
        self.frames += 1;
        let used = main.bit_len().div_ceil(8);
        let index = coded
            .fixed
            .unwrap_or_else(|| self.vbr_index(overhead, r, used, max_begin));
        header.bitrate_index = index;
        let len = crate::vbr::frame_len_at(&cfg.header, index);
        let slots = len - overhead;
        // A VBR budget is a bit count, not a byte multiple (`8·used ≤ B` failed in debug, E-11c).
        let ok = r <= max_begin && used <= (budget as usize).div_ceil(8) && used <= r + slots;
        debug_assert!(
            ok,
            "VBR reservoir invariant: q {r} used {used} slots {slots} B {budget}"
        );
        self.var_bytes += len as u64;
        self.abr_after(step, &coded, index, len);
        #[cfg(test)]
        {
            self.violations += u64::from(!ok);
            #[allow(clippy::cast_possible_truncation)] // < 2^16
            self.frame_log.push(FrameRec {
                q: r as u32,
                budget,
                used: used as u32,
                slots: slots as u32,
                short: self.coder.last_has_short(),
                lambda: self.coder.last_lambda(),
            });
        }
        if !matches!(self.info_tag, InfoTagMode::None) {
            self.vbr_log.push(index);
        }
        #[allow(clippy::cast_possible_truncation)] // < 2^16
        self.coder.commit(used as u32);
        #[allow(clippy::cast_possible_truncation)] // ≤ 511
        {
            si.main_data_begin = r as u16;
        }
        #[cfg(feature = "experiments")]
        {
            self.mdb_sum += r as u64;
        }
        #[cfg(feature = "experiments")]
        self.log_e63(&header, &si, step, taped, budget, main.bit_len(), r, len);
        // E-54 ①: a count-only pass keeps the slot bookkeeping (reservoir, confirmation)
        // and skips the frame's bytes.
        if !self.count_only {
            self.place_head(&header, &si, len);
        }
        let first_slot = self.slot_total;
        self.slot_total += slots as u64;
        self.pend_frames.push_back(Pending {
            len,
            slot_end: self.slot_total,
        });
        if !self.count_only {
            self.write_main_data(first_slot - r as u64, &main.as_bytes()[..used]);
        }
        self.reservoir = if self.use_reservoir {
            r + slots - used
        } else {
            0
        };
        #[cfg(test)]
        {
            self.discarded += self.reservoir.saturating_sub(max_begin) as u64;
        }
        #[allow(clippy::cast_possible_truncation)] // ≤ 511
        {
            self.reservoir_max = self.reservoir_max.max(r as u16);
        }
        let reach = self.slot_total - self.reservoir.min(max_begin) as u64;
        while self
            .pend_frames
            .front()
            .is_some_and(|p| p.slot_end <= reach)
        {
            self.confirm_front();
        }
        self.pending_max = self.pending_max.max(self.pend.len());
    }

    /// Append a frame of `len` bytes to the pending queue: header, CRC word and side info;
    /// its slots stay zero until main data arrives.
    fn place_head(&mut self, header: &sori_mp3_core::FrameHeader, si: &SideInfo, len: usize) {
        let start = self.pend.len();
        self.pend.resize(start + len, 0);
        self.pend[start..start + 4].copy_from_slice(&header.to_bytes());
        let mut side = BitWriter::with_capacity(header.side_info_len());
        si.write(header, &mut side);
        let so = header.side_info_offset();
        self.pend[start + so..start + so + side.as_bytes().len()].copy_from_slice(side.as_bytes());
        if header.crc_protected {
            if let Some(crc) = layer3_frame_crc(header, &self.pend[start..start + len]) {
                self.pend[start + 4..start + 6].copy_from_slice(&crc.to_be_bytes());
            }
        }
    }

    /// Copy `bytes` into the slot stream starting at global slot offset `pos`, which lies in
    /// the pending frames' slots.
    fn write_main_data(&mut self, mut pos: u64, mut bytes: &[u8]) {
        let overhead = self.cfg.overhead();
        let mut frame_start = 0usize;
        for p in &self.pend_frames {
            if bytes.is_empty() {
                break;
            }
            let slots = p.len - overhead;
            let slot_start = p.slot_end - slots as u64;
            if pos < p.slot_end {
                debug_assert!(pos >= slot_start, "main data before the pending frames");
                #[allow(clippy::cast_possible_truncation)] // < slots
                let off = pos.saturating_sub(slot_start) as usize;
                let take = (slots - off).min(bytes.len());
                let at = frame_start + overhead + off;
                self.pend[at..at + take].copy_from_slice(&bytes[..take]);
                bytes = &bytes[take..];
                pos += take as u64;
            }
            frame_start += p.len;
        }
        debug_assert!(bytes.is_empty(), "main data past the last slot");
    }

    /// Move the oldest pending frame to the output.
    fn confirm_front(&mut self) {
        let Some(p) = self.pend_frames.pop_front() else {
            return;
        };
        if self.count_only {
            // E-54 ①: only the byte count (no frame bytes were placed).
            self.audio_bytes += p.len as u64;
            self.bytes_out += p.len as u64;
            return;
        }
        let frame = &self.pend[..p.len];
        self.music_crc = crc16_lame_update(self.music_crc, frame);
        self.audio_bytes += p.len as u64;
        self.bytes_out += p.len as u64;
        self.out.extend_from_slice(frame);
        self.out_frames.push_back(p.len);
        self.pend.drain(..p.len);
    }

    /// Put a tag frame into the output.
    fn emit_tag(&mut self, frame: &[u8]) {
        self.bytes_out += frame.len() as u64;
        self.out.extend_from_slice(frame);
        self.out_frames.push_back(frame.len());
    }
}

fn frame_count_u64(n: u64, spf: usize) -> u64 {
    n.saturating_add(CODEC_DELAY as u64).div_ceil(spf as u64)
}

/// Most frames that can be pending at once: the newest plus those within `max_begin` slot
/// bytes before it.
fn pending_frames_max(c: &Config) -> usize {
    let slots_min = c.frame_len_min().saturating_sub(c.overhead()).max(1);
    1 + c.max_begin().div_ceil(slots_min)
}

fn limits_of(c: &Config) -> EncoderLimits {
    let tag_len = if c.variable() {
        crate::vbr::tag_header_q(&c.header, c.vbr.is_some()).map_or(0, |(_, n)| n)
    } else {
        info_frame_header(&c.header, false, false).map_or(0, |(_, n)| n)
    };
    let frame_bytes_max = c.frame_len_max().max(tag_len);
    let m = pending_frames_max(c);
    let max_pending_bytes = c.max_begin() + c.frame_len_max() + (m - 1) * c.overhead();
    let spf = c.samples_per_frame();
    let state_bytes = core::mem::size_of::<Encoder>()
        + 4 * spf * c.channels
        + max_pending_bytes
        + 4 * frame_bytes_max
        + (m + 1) * core::mem::size_of::<Pending>()
        + 8 * core::mem::size_of::<usize>()
        // Granule queue and block decider (design 11 §5).
        + FrameEncoder::heap_bytes(c)
        // Psychoacoustic model tables and history (built here once to measure them).
        + FrameEncoder::psy_for(c).map_or(0, |p| p.heap_bytes());
    EncoderLimits {
        frame_bytes_max,
        max_pending_bytes,
        // A frame waits for the look-ahead granules (+1152 with block switching, 11 §5).
        input_lag_samples: spf * m + 576 * c.lookahead_granules(),
        state_bytes,
        // 17 §5.2: half a byte per frame (one index nibble), rounded up.
        toc_bytes_per_frame: usize::from(c.variable()),
        enc_delay: ENC_DELAY,
        stream_sample_rate: c.header.sample_rate_hz(),
    }
}

/// Interleaved `f32` PCM source for [`PullEncoder`].
pub trait PcmSource {
    /// Error of the source.
    type Error;
    /// Fill the front of `buf`; returns the number of values (0 = end of input).
    ///
    /// # Errors
    /// The source's own error.
    fn read(&mut self, buf: &mut [f32]) -> Result<usize, Self::Error>;
}

/// Error of [`PullEncoder::next_frame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullError<E> {
    /// The source failed.
    Source(E),
    /// The encoder refused (only [`EncodeError::SampleCountMismatch`] after `new`).
    Encode(EncodeError),
}

/// Pull form of [`Encoder`]: reads its source in 4096-value pieces and pushes them; the
/// output is identical to pushing the same PCM.
pub struct PullEncoder<S: PcmSource> {
    src: S,
    enc: Encoder,
    buf: Vec<f32>,
    done: bool,
}

impl<S: PcmSource> PullEncoder<S> {
    /// Wrap `src`.
    ///
    /// # Errors
    /// The same as [`Encoder::new`].
    pub fn new(src: S, cfg: EncoderConfig) -> Result<Self, EncodeError> {
        Ok(Self {
            src,
            enc: Encoder::new(cfg)?,
            buf: vec![0.0; PULL_CHUNK],
            done: false,
        })
    }

    /// Next frame, reading the source as needed; `Ok(None)` after the last frame.
    ///
    /// # Errors
    /// [`PullError::Source`] (the call may be retried), or [`PullError::Encode`] once at the
    /// end in [`InfoTagMode::Exact`] with a length mismatch (the remaining frames follow).
    pub fn next_frame(&mut self) -> Result<Option<&[u8]>, PullError<S::Error>> {
        while !self.enc.ready() && !self.done {
            let n = self.src.read(&mut self.buf).map_err(PullError::Source)?;
            if n == 0 {
                self.done = true;
                self.enc.flush().map_err(PullError::Encode)?;
            } else {
                let n = n.min(self.buf.len());
                self.enc.push(&self.buf[..n]).map_err(PullError::Encode)?;
            }
        }
        Ok(self.enc.next_frame())
    }

    /// The inner encoder (stats, `info_frame` after the end).
    pub fn encoder(&self) -> &Encoder {
        &self.enc
    }
}

/// Task E-52: whether [`encode_to_vec`] codes VBR V1 in two passes (17 §10.18 G-k) — V1 on an
/// MPEG-1 stream (`k̄` is an MPEG-1 rate, T-154 measured 44.1 / 48 kHz) with the rate table,
/// not switched off ([`Overrides::no_vbr_v1_gk`]), and no experiment `vbr_l` (an explicit `L`
/// is the calibration knob: it codes once at that `L`, as the T-154 arms did).
fn gk_v1_engaged(cfg: &EncoderConfig, c: &Config) -> bool {
    let explicit_l = {
        #[cfg(feature = "experiments")]
        {
            cfg.overrides.vbr_l.is_some()
        }
        #[cfg(not(feature = "experiments"))]
        {
            false
        }
    };
    matches!(cfg.mode, RateMode::Vbr { quality: 1 })
        && c.vbr == Some(1)
        && !c.header.version.is_lsf()
        && cfg.overrides.rate_table == RateTable::Auto
        && !cfg.overrides.no_vbr_v1_gk
        && !explicit_l
}

/// Task E-89 (D-0469 — T-180 passed cells of S-79's C70, design 14 §2.4·§2.4.1): where the
/// sfb 21 noise target `M₂₁ ← min(M₂₁, 10^{−snr/10}·E₂₁)` and the start-gain pull are on by
/// default, the one table. A row applies to a stream that is all of
///
/// | condition | value | why |
/// |---|---|---|
/// | preset | [`Preset::Normal`] | the measured preset |
/// | rate | the caller's [`RateMode`] of the row: CBR 192 or 256, or VBR quality 2 (an integer — there is no fractional V; V1 and V3 are not rows, and V1's two-pass `HighQuality` stays as it was) | T-180 cells CBR 256 and V2 (CBR 192·320 and ABR 256 failed); task E-92: T-183 Ⓖ192 (C70 with the S-82 `near` guard) |
/// | stream | MPEG-1 44.1/48 kHz, any channels | the sets' rates (T-180 public 24: 48 kHz stereo, 44.1 kHz mono) |
///
/// with [`RateTable::Auto`] on the measured quantisation path; off switch
/// [`Overrides::no_hf21`] (it also turns the row's guard off). An experiment
/// `Encoder::set_hf21` / `set_hf21_guard` replaces the row's values.
///
/// | mode | `snr` (dB) | short sfb 12 | pull `L_max` | `near` guard δ (dB) | measured |
/// |---|---|---|---|---|---|
/// | CBR 192 | 12 | no | 2 | 10 (C70 only where sfb 21 is within 10 dB of its mask; hold 0, no afford) | S-82 ES, T-183 Ⓖ192 (ViSQOL +0.022, 2f −0.23) |
/// | CBR 256 | 12 | no | 4 | — | S-79 ES, T-180 Ⓗ (ViSQOL +0.049, 2f +0.07) |
/// | VBR V2 | 12 | no | 2 | — | S-79 ES, T-180 Ⓗ (ViSQOL +0.028, 2f −0.04, size +2.74 %) |
pub(crate) const HF21_DEFAULT: [(RateMode, u8, bool, u8, Option<u8>); 3] = [
    (RateMode::Cbr { kbps: 192 }, 12, false, 2, Some(10)),
    (RateMode::Cbr { kbps: 256 }, 12, false, 4, None),
    (RateMode::Vbr { quality: 2 }, 12, false, 2, None),
];

/// Tasks E-89·E-90: the streams the T-180 / T-181 defaults were measured on — [`Preset::Normal`],
/// [`RateTable::Auto`] on the measured quantisation path, MPEG-1 44.1/48 kHz.
fn on_c7x_path(cfg: &EncoderConfig, c: &Config) -> bool {
    let o = &cfg.overrides;
    let fs = c.header.sample_rate_hz();
    matches!(cfg.preset, Preset::Normal)
        && o.rate_table == RateTable::Auto
        && o.on_measured_path()
        && !c.header.version.is_lsf()
        && (fs == 44_100 || fs == 48_000)
}

/// Task E-89: the [`HF21_DEFAULT`] row of a stream, as the frame coder's values — the target
/// and pull, and (task E-92) the row's S-82 guard; `None` when no row applies (see the
/// table's conditions).
fn hf21_default(
    cfg: &EncoderConfig,
    c: &Config,
) -> Option<(crate::bandwidth::Hf21, Option<crate::bandwidth::Hf21Guard>)> {
    if cfg.overrides.no_hf21 || !on_c7x_path(cfg, c) {
        return None;
    }
    let (_, snr, short, pull, near) = HF21_DEFAULT.into_iter().find(|r| r.0 == cfg.mode)?;
    // A VBR row is the VBR stream it names (not an ABR whose key reads as that step).
    if matches!(cfg.mode, RateMode::Vbr { .. }) && (c.abr.is_some() || c.vbr.is_none()) {
        return None;
    }
    let guard = match near {
        Some(d) => Some(crate::bandwidth::Hf21Guard::new(
            0,
            Some(d),
            None,
            false,
            false,
            false,
        )?),
        None => None,
    };
    Some((crate::bandwidth::Hf21::new(snr, short, pull)?, guard))
}

/// Task E-90 (D-0470 — T-181 passed cells of S-80's C71, design 14 §3.2.4·§3.2.4.1): where
/// the near-threshold rescue of long sfb `lo`…20 is on by default, the one table — a band its
/// own mask would code zero (`E_b < M_b`) but within `δ` dB of it (`E_b ≥ 10^{−δ/10}·M_b`)
/// gets `M_b ← 10^{−s/10}·E_b`. A row applies to a stream that is all of
///
/// | condition | value | why |
/// |---|---|---|
/// | preset | [`Preset::Normal`] | the measured preset |
/// | rate | the caller's CBR `kbps` of the row (ABR 128 and VBR are not rows) | T-181 cells CBR 112 and 128 (ABR 128 failed: pre-echo on attack items) |
/// | stream | MPEG-1 44.1/48 kHz, any channels | the sets' rates (T-181 public 24) |
///
/// with [`RateTable::Auto`] on the measured quantisation path; off switch
/// [`Overrides::no_rescue`] (it also turns the row's reach off). An experiment
/// `Encoder::set_rescue` / `set_reach` replaces the row's values. CBR 128 does not take C70
/// ([`HF21_DEFAULT`] has no 128 row): T-181 found C70 eating into C71's gain there; nor the
/// reach (T-183 Ⓡ128 failed).
///
/// | kbps | `lo` | `δ` (dB) | `s` (dB) | hold | reach (S-82) | measured |
/// |---|---|---|---|---|---|---|
/// | 112 | 17 | 18 | 3 | no | `Pull(2)` (task E-92) | S-80 ES, T-181 Ⓡ (ViSQOL +0.152, 2f +0.53); T-183 Ⓡ112 reach (+0.036, 2f −0.02) |
/// | 128 | 17 | 18 | 3 | no | — | S-80 ES, T-181 Ⓡ (ViSQOL +0.072, 2f +0.31) |
pub(crate) const RESCUE_DEFAULT: [(u16, u8, u8, u8, bool, Option<u8>); 2] = [
    (112, 17, 18, 3, false, Some(2)),
    (128, 17, 18, 3, false, None),
];

/// Task E-93 (D-0475 — T-184 passed cells of S-83's C74, design 14 §3.2.5): where the
/// high-band hold of VBR long granules is on by default, the one table — a band of long sfb
/// `lo`…20 (21 for the floor) the previous long granule of the channel slot coded stays on for
/// at most `age` granules: (A) its start scalefactor so that its largest line quantises to 1,
/// past `SFMAX` the global-gain share of at most `pull` units; (B) after quantisation one ±1
/// at its largest line when it came out all zero and one value's energy stays at or under the
/// band's. A row applies to a stream that is all of
///
/// | condition | value | why |
/// |---|---|---|
/// | preset | [`Preset::Normal`] | the measured preset |
/// | rate | VBR of the row's integer step (V1, V3, V5…V9, ABR and CBR are not rows) | T-184 cells V2 and V4, V0 (an extra cell; its ×rt re-measured −2.8 %, D-0475) |
/// | stream | MPEG-1 44.1/48 kHz, any channels | the sets' rates (T-184 public 24) |
///
/// with [`RateTable::Auto`] on the measured quantisation path; off switch
/// [`Overrides::no_hf_keep`]. An experiment `Encoder::set_hf_keep` replaces the row's values.
/// It goes with V2's all3 (E-91) and C70 (E-89) and V4's G-k + C68 (E-83) — T-184 judged Ⓚ on
/// top of them.
///
/// | V | `lo` | age | pull | (A) start | (B) floor | measured |
/// |---|---|---|---|---|---|---|
/// | 0 | 17 | 8 | 2 | yes | yes | T-184 Ⓚ V0 (ViSQOL +0.0060, 2f +0.04) |
/// | 2 | 17 | 8 | 2 | yes | yes | S-83 ES, T-184 Ⓚ V2 (ViSQOL +0.0161, 2f +0.05) |
/// | 4 | 17 | 8 | 2 | yes | yes | S-83 ES, T-184 Ⓚ V4 (ViSQOL +0.0205, 2f +0.51) |
pub(crate) const HF_KEEP_DEFAULT: [(u8, crate::bandwidth::HfKeep); 3] = {
    const K: crate::bandwidth::HfKeep = crate::bandwidth::HfKeep {
        lo: 17,
        age: 8,
        start: true,
        pull: 2,
        floor: true,
    };
    [(0, K), (2, K), (4, K)]
};

/// Task E-93: the [`HF_KEEP_DEFAULT`] row of a stream; `None` when no row applies (see the
/// table's conditions).
fn hf_keep_default(cfg: &EncoderConfig, c: &Config) -> Option<crate::bandwidth::HfKeep> {
    let RateMode::Vbr { quality } = cfg.mode else {
        return None;
    };
    if cfg.overrides.no_hf_keep || !on_c7x_path(cfg, c) {
        return None;
    }
    // The VBR stream of that step (not an ABR whose key reads as that step).
    if c.abr.is_some() || c.vbr != Some(quality) {
        return None;
    }
    let (_, k) = HF_KEEP_DEFAULT.into_iter().find(|r| r.0 == quality)?;
    k.is_valid().then_some(k)
}

/// Task E-95 (D-0513 — T-192 Ⓒv, S-99 C102, design 14 §2.4.16): the `ΔL` added to the VBR
/// noise target of VBR V2's SHORT granules (on top of the stream's C45 `vbr_short_dl`). Only
/// the block type picks the granules (P-19 §5 ⑦): a constant on the SHORT block's target, no
/// second coding pass, no PE.
pub(crate) const V2_SHORT_DL: u16 = 1536;

/// Task E-95: whether a stream takes [`V2_SHORT_DL`] — VBR quality 2 (an integer step; V1
/// and V3 are not engaged), the VBR stream of that step (not an ABR), on the T-192 streams
/// ([`on_c7x_path`]: [`Preset::Normal`], [`RateTable::Auto`], the measured quantisation path,
/// MPEG-1 44.1/48 kHz), not switched off ([`Overrides::no_short_dl`]). An experiment
/// `Encoder::set_short_dl` replaces the value.
fn v2_short_dl_engaged(cfg: &EncoderConfig, c: &Config) -> bool {
    matches!(cfg.mode, RateMode::Vbr { quality: 2 })
        && c.vbr == Some(2)
        && c.abr.is_none()
        && !cfg.overrides.no_short_dl
        && on_c7x_path(cfg, c)
}

/// Task E-96 (D-0560 — T-194 QC, T-195): CBR 320's attack and high-band bundle, the
/// values of the conformance arm `--edge-win cbr:12:35 --short-scale0 cbr --gate-anchor cbr:4
/// --short-guard 5 --sm21 8:4:r --c98-guard 6 --c98-cap 512`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct C320Qc {
    /// S-111 W1 (C115): the attack-edge window threshold `E` dB (design 11 §7.2.2).
    pub edge_db: u8,
    /// S-113 G1: W1's depth threshold `D` dB (design 11 §7.2.3).
    pub edge_depth_db: u8,
    /// S-114: the C114 guard `G` (SHORT units keep `scalefac_scale = 0`, design 11 §7.3.1).
    pub scale0_guard: u8,
    /// S-112 C116: the (b2) gate anchor `k` slots back (design 11 §2.6.13).
    pub gate_back: u8,
    /// S-97 C98: the S unit's safety steps `δ` under its mask (design 14 §2.4.14).
    pub s_delta: u8,
    /// S-97 C98: the share (eighths) of the S surplus moved to M.
    pub s_share: u8,
    /// S-105 C107: the L/R-noise guard `k` steps (design 14 §2.4.22).
    pub lr_guard: u8,
    /// S-107 C110: the per-granule cap of the move, bits (design 14 §2.4.24).
    pub move_cap: u16,
}

/// Task E-96: [`C320Qc`]'s values (T-194 QC).
pub(crate) const C320_QC: C320Qc = C320Qc {
    edge_db: 12,
    edge_depth_db: 35,
    scale0_guard: 5,
    gate_back: 4,
    s_delta: 8,
    s_share: 4,
    lr_guard: 6,
    move_cap: 512,
};

/// Task E-96: whether a stream takes [`C320_QC`] — CBR 320 (the caller's rate; ABR and VBR
/// are not), two channels (C98 moves bits between the M/S units; mono keeps its bytes), on
/// the T-194/T-195 streams ([`on_c7x_path`]: [`Preset::Normal`], [`RateTable::Auto`], the
/// measured quantisation path, MPEG-1 44.1/48 kHz) with block switching, not switched off
/// ([`Overrides::no_c320_qc`]). The experiment setters of the parts still replace their part.
fn c320_qc_engaged(cfg: &EncoderConfig, c: &Config) -> bool {
    matches!(cfg.mode, RateMode::Cbr { kbps: 320 })
        && c.vbr.is_none()
        && c.abr.is_none()
        && cfg.channels == 2
        && c.blocks == BlockMode::Auto
        && !cfg.overrides.no_c320_qc
        && on_c7x_path(cfg, c)
}

/// Task E-97 (D-0633 — T-207 `s40`, S-132): CBR 320's bit-split and band bundle on top of
/// [`C320_QC`], the values of the conformance arm `--gg-driven once:12:4 --gg-rest 3 --ms-rho
/// -:- --b2-gate 12 --rise-draw 15:20:30:800:800:800:3200:64:400:16 --side-split 400:580
/// --lowpass hz:20375` (48 kHz) / `hz:20098` (44.1 kHz).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct C320S40 {
    /// S-123 ⓑ (09 §6.14): steps under the mask step, bands under 4 kHz.
    pub gg_lo: u8,
    /// S-123 ⓑ: steps under the mask step, bands at or above 4 kHz.
    pub gg_hi: u8,
    /// S-125 kr (09 §6.15): S-123 ⓑ rests on a granule whose own rise ≥ this (dB).
    pub gg_rest_db: u8,
    /// S-127 (11 §2.6.17): the (b2) gate threshold (dB; the config's 15 at CBR 320 → 12).
    pub b2_gate_db: u8,
    /// S-108 C112 (10 §4.9): the change steps (dB).
    pub rise_edges: [u8; 3],
    /// S-108 C112: the bits a granule draws at each step.
    pub rise_bits: [u16; 3],
    /// S-108: frame cap of the drawn bits.
    pub draw_cap: u32,
    /// S-108: reservoir floor (bytes) the draw leaves.
    pub draw_keep: u32,
    /// S-108: refill level (bytes) under which all-long frames repay.
    pub draw_refill: u32,
    /// S-108: repayment `8·slots / repay` bits.
    pub draw_repay: u8,
    /// S-132 (14 §2.4.28): the side-energy split `(a, c)` in thousandths.
    pub side_split: (u16, u16),
    /// S-131 (14 §2.4): the lowpass at 44.1 kHz (Hz).
    pub lowpass_44k1: u32,
    /// S-131: the lowpass at 48 kHz (Hz).
    pub lowpass_48k: u32,
}

/// Task E-97: [`C320S40`]'s values (T-207 `s40`; m0 = both `ρ` conditions dropped).
pub(crate) const C320_S40: C320S40 = C320S40 {
    gg_lo: 12,
    gg_hi: 4,
    gg_rest_db: 3,
    b2_gate_db: 12,
    rise_edges: [15, 20, 30],
    rise_bits: [800, 800, 800],
    draw_cap: 3200,
    draw_keep: 64,
    draw_refill: 400,
    draw_repay: 16,
    side_split: (400, 580),
    lowpass_44k1: 20_098,
    lowpass_48k: 20_375,
};

/// Task E-97: whether a stream takes [`C320_S40`] — a [`C320_QC`] stream (`s40` was measured
/// on top of it, so [`Overrides::no_c320_qc`] turns both off) not switched off with
/// [`Overrides::no_c320_s40`].
fn c320_s40_engaged(cfg: &EncoderConfig, c: &Config) -> bool {
    !cfg.overrides.no_c320_s40 && c320_qc_engaged(cfg, c)
}

/// Task E-97: the S-131 band of a CBR 320 `s40` stream at stream rate `fs`, filled into
/// [`EncoderConfig::lowpass_hz`] while it is `None` and without `no_lowpass` (the caller's own
/// cut wins; the rest of `s40` stays on). The conditions of [`c320_s40_engaged`] read from the
/// configuration before validation (the same streams: CBR 320, two channels, block switching,
/// [`Preset::Normal`], [`RateTable::Auto`], the measured path, MPEG-1 44.1/48 kHz).
fn c320_s40_lowpass(cfg: &EncoderConfig, fs: u32) -> Option<u32> {
    let o = &cfg.overrides;
    let on = matches!(cfg.mode, RateMode::Cbr { kbps: 320 })
        && cfg.channels == 2
        && !o.no_c320_qc
        && !o.no_c320_s40
        && o.block_switching
        && !o.long_blocks_only
        && o.block_sequence.is_none()
        && matches!(cfg.preset, Preset::Normal)
        && o.rate_table == RateTable::Auto
        && o.on_measured_path()
        && cfg.lowpass_hz.is_none()
        && !o.no_lowpass;
    match fs {
        44_100 if on => Some(C320_S40.lowpass_44k1),
        48_000 if on => Some(C320_S40.lowpass_48k),
        _ => None,
    }
}

/// Task E-90: the [`RESCUE_DEFAULT`] row of a stream, as the frame coder's values — the
/// rescue and (task E-92) the row's S-82 reach; `None` when no row applies (see the table's
/// conditions).
fn rescue_default(
    cfg: &EncoderConfig,
    c: &Config,
) -> Option<(crate::bandwidth::Rescue, Option<crate::bandwidth::Reach>)> {
    let RateMode::Cbr { kbps } = cfg.mode else {
        return None;
    };
    if cfg.overrides.no_rescue || !on_c7x_path(cfg, c) {
        return None;
    }
    let (_, lo, delta, snr, hold, reach) = RESCUE_DEFAULT.into_iter().find(|r| r.0 == kbps)?;
    Some((
        crate::bandwidth::Rescue::new(lo, delta, snr, hold)?,
        reach.map(crate::bandwidth::Reach::Pull),
    ))
}

/// Task E-91 (D-0471 — T-182 Ⓥ2, design 17 §10.23 'all3'): whether a stream takes VBR V2's
/// all3 bundle — one-pass symmetric G-k ([`crate::vbr::GK_V2`]) at the base `L′`
/// [`crate::vbr::GK_V2_L_PRIME`], the C72 reservoir hold ([`crate::vbr::V2_HOLD`], a PE-free
/// level rule — D-0151 ③) and the C71 near-threshold rescue (`17:18:3`, as [`RESCUE_DEFAULT`]):
/// VBR quality 2 (an integer step; V1 and V3 are not engaged) on the T-180/181/182 streams
/// ([`on_c7x_path`]: [`Preset::Normal`], [`RateTable::Auto`], the measured quantisation path,
/// MPEG-1 44.1/48 kHz), not switched off ([`Overrides::no_v2_all3`]). Experiment knobs
/// (`set_vbr_gk`, `set_vbr_hold`, `set_rescue`, `vbr_l`) still replace their part.
fn v2_all3_engaged(cfg: &EncoderConfig, c: &Config) -> bool {
    matches!(cfg.mode, RateMode::Vbr { quality: 2 })
        && c.vbr == Some(2)
        && c.abr.is_none()
        && !cfg.overrides.no_v2_all3
        && on_c7x_path(cfg, c)
}

/// `f32` input as it is — one function item, so [`Encoder::push`] and the E-83 look-ahead's
/// replay share one instance of `push_with` (wasm size).
fn same(v: f32) -> f32 {
    v
}

/// Task E-83 (D-0437, T-177 Ⓖ — design 17 §10.21): whether a stream takes VBR V4's bundle —
/// one-pass G-k ([`crate::vbr::GK_V4`]), the C68 high-band keep decided by the item
/// statistics ([`crate::elastic::V4_EL`]) and the base `L` [`crate::vbr::GK_V4_L_PRIME`]:
/// V4 with its T-155 row in force on an MPEG-1 stream (`k̄` is an MPEG-1 rate — T-177
/// measured 44.1 / 48 kHz) with the rate table, not switched off
/// ([`Overrides::no_vbr_v4_gk`]). An experiment `vbr_l` still replaces `L′` (the calibration
/// knob, as T-177's matched arms used it).
fn gk_v4_engaged(cfg: &EncoderConfig, c: &Config) -> bool {
    matches!(cfg.mode, RateMode::Vbr { quality: 4 })
        && c.vbr == Some(4)
        && c.abr.is_none()
        && c.vbr_t155
        && !c.header.version.is_lsf()
        && cfg.overrides.rate_table == RateTable::Auto
        && !cfg.overrides.no_vbr_v4_gk
}

/// S-76 / task E-83 (17 §10.20 C68): the high-band keep of `h` (`L` units) from `hf_hz` up —
/// the first long sfb whose lower edge is at or above `hf_hz`, and `2^{−h/1024}`.
fn hf_keep_of(c: &Config, h: u16, hf_hz: u32) -> (usize, f32) {
    let fs = c.header.sample_rate_hz();
    let edge = &sori_mp3_core::tables::SFB_LONG[c.sfb_row];
    let from = (0..22)
        .find(|&b| u64::from(edge[b]) * u64::from(fs) >= u64::from(hf_hz) * 1152)
        .unwrap_or(22);
    (from, crate::vbr::scale_of(-i32::from(h)))
}

/// Task E-83 (17 §10.20 '스트리밍'): the streaming encoder's C68 look-ahead — the first
/// [`crate::elastic::V4_LOOK_S`] s of input (input rate and channels, finite values) held
/// back while [`crate::elastic::FeatAcc`] gathers their statistics. At most
/// `10 × input rate × channels` `f32` (3.5 MB at 44.1 kHz stereo).
#[derive(Debug, Clone)]
struct Look {
    acc: crate::elastic::FeatAcc,
    buf: Vec<f32>,
    /// Input channels and rate (task E-91: a whole-input decision, [`Encoder::decide_on_whole`]).
    #[cfg_attr(not(feature = "experiments"), allow(dead_code))]
    ch: usize,
    #[cfg_attr(not(feature = "experiments"), allow(dead_code))]
    rate: u32,
}

impl Look {
    fn new(cfg: &EncoderConfig) -> Self {
        let ch = usize::from(cfg.channels.max(1));
        let limit = crate::elastic::V4_LOOK_S as usize * cfg.sample_rate as usize;
        Self {
            acc: crate::elastic::FeatAcc::new(ch, cfg.sample_rate, Some(limit)),
            buf: Vec::new(),
            ch,
            rate: cfg.sample_rate,
        }
    }
}

/// Task E-83: the C67 statistics of a whole input read in pieces of [`PULL_CHUNK`] values
/// (the one-shot paths' C68 decision, in place of the look-ahead), reporting to `meter`.
fn whole_feat(cfg: &EncoderConfig, pcm: &[f32], meter: &mut Meter<'_>) -> crate::elastic::ItemFeat {
    whole_feat_of(
        usize::from(cfg.channels.max(1)),
        cfg.sample_rate,
        pcm,
        meter,
    )
}

/// [`whole_feat`] of `ch` channels at input rate `rate`.
fn whole_feat_of(
    ch: usize,
    rate: u32,
    pcm: &[f32],
    meter: &mut Meter<'_>,
) -> crate::elastic::ItemFeat {
    let mut acc = crate::elastic::FeatAcc::new(ch, rate, None);
    for piece in pcm.chunks(PULL_CHUNK) {
        acc.push(piece);
        meter.add(piece.len());
    }
    acc.finish()
}

/// S-70 (design 17 §10.18.2): how a V1 G-k encode runs its first pass (experiments).
#[cfg(feature = "experiments")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum V1Pass {
    /// (가) The first pass records the model output per granule-channel, the second replays
    /// it instead of running the model — the same bytes as [`encode_to_vec`].
    Reuse,
    /// (가) small form: the tape keeps only what the coder reads (`pe`, the flatness, the
    /// final long ratios, short ratios of SHORT granules, finite hole ratios).
    ReuseMin,
    /// (나) The first pass codes only `frac_pct` % of the item, in segments of at most
    /// `seg_s` s spread evenly (each a fresh count-only encoder); `k̂` = their rate scaled to
    /// the item, the item `L` = `l_prime + round(β·ln(k̂/k̄))`.
    Light {
        /// Share of the item the first pass codes, 1 … 100 %.
        frac_pct: u8,
        /// Longest segment, 1 … 60 s.
        seg_s: u8,
        /// `L′` of the item `L` (recalibrated for `k̂`; [`crate::vbr::GK_V1_L_PRIME`] = G10's).
        l_prime: i32,
    },
    /// S-74 (design 17 §10.18.4, C66): [`V1Pass::Light`] with a guard — where `guard` says
    /// the light `k̂` cannot be trusted, the first pass is G10's whole-item count instead
    /// (the E-59 small-tape form, its bytes).
    Guarded {
        /// Share of the item the light pass codes, 1 … 100 %.
        frac_pct: u8,
        /// Longest light segment, 1 … 60 s.
        seg_s: u8,
        /// `L′` of the light item `L`.
        l_prime: i32,
        /// When to fall back.
        guard: V1Guard,
    },
}

/// S-74 (design 17 §10.18.4): when a guarded light first pass falls back to G10's.
#[cfg(feature = "experiments")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum V1Guard {
    /// Items shorter than `secs` s.
    Short {
        /// Length threshold, s.
        secs: u16,
    },
    /// The light segments' byte rates spread more than `milli`/1000 in `ln(max/min)`.
    Spread {
        /// Spread threshold in thousandths of a natural log.
        milli: u16,
    },
    /// Both conditions: shorter than `secs` s and the spread above `milli`/1000.
    ShortSpread {
        /// Length threshold, s.
        secs: u16,
        /// Spread threshold in thousandths of a natural log.
        milli: u16,
    },
    /// Widen instead of falling back: where the light segments would be shorter than `ms`
    /// ms, the light pass codes `frac_pct` % of the item (same longest segment) instead.
    MinSeg {
        /// Shortest light segment, ms.
        ms: u16,
        /// The wider share, 1 … 100 %.
        frac_pct: u8,
    },
}

/// S-70: what a [`encode_to_vec_v1`] first pass gave — `k` (kbps, the 0.1 grid; `k̂` for
/// [`V1Pass::Light`]), the item `L`, the replay tape's bytes (`Vec` capacity in bytes and the
/// packed store's, 17 §10.18.2) and the samples per channel the first pass coded.
#[cfg(feature = "experiments")]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct V1PassReport {
    /// The first pass's rate (kbps, 0.1 grid): `k`, or `k̂` of a light pass.
    pub k: f64,
    /// The second pass's item `L`.
    pub item_l: i32,
    /// The replay tape's `Vec` capacity in bytes (0 without [`V1Pass::Reuse`]).
    pub tape_bytes: usize,
    /// The bytes a packed tape would take (17 §10.18.2's formula).
    pub tape_packed: usize,
    /// Samples per channel the first pass coded.
    pub first_samples: u64,
    /// S-74: the light pass's segments (0 for a whole-item pass).
    pub segs: u32,
    /// S-74: `ln(max/min)` of the light segments' byte rates (0 with one segment).
    pub seg_spread: f64,
    /// S-74: a [`V1Pass::Guarded`] pass fell back to G10's first pass.
    pub fell_back: bool,
}

/// S-70 (design 17 §10.18.2, experiments): [`encode_to_vec`] with the V1 first pass of
/// `pass`. Outside the V1 G-k path ([`encode_to_vec`]'s condition) it is [`encode_to_vec`]
/// with an empty report.
///
/// # Errors
/// As [`encode_to_vec`]; [`Feature::VbrRef`] for a `Light` share or segment out of range.
#[cfg(feature = "experiments")]
#[allow(clippy::too_many_lines)]
pub fn encode_to_vec_v1(
    cfg: EncoderConfig,
    pcm: &[f32],
    pass: V1Pass,
) -> Result<(Vec<u8>, V1PassReport), EncodeError> {
    let mut cfg = cfg;
    if cfg.info_tag == InfoTagMode::Auto {
        cfg.info_tag = InfoTagMode::Placeholder;
    }
    let probe = Encoder::new(cfg)?;
    if !gk_v1_engaged(&cfg, &probe.cfg) {
        return Ok((encode_to_vec(cfg, pcm)?, V1PassReport::default()));
    }
    let experiment = cfg.validate_experiment_flag();
    let mut ad = cfg;
    ad.overrides.vbr_seg_v1 = 192;
    ad.overrides.vbr_dhgr = true;
    let nch = enc_channels(&cfg);
    let n = pcm.len() / nch;
    let mut rep = V1PassReport::default();
    let enc = match pass {
        V1Pass::Reuse | V1Pass::ReuseMin => {
            let mut first = Encoder::with_item_l(ad, crate::vbr::GK_V1_L1, experiment)?;
            first.coder.psy_tape = Some(crate::encoder::Tape::new(
                pass == V1Pass::ReuseMin,
                tape_granules(&first, n),
            ));
            let (bytes, mut tape) = count_bytes_tape(first, pcm)?;
            tape.replay();
            rep.k = crate::vbr::item_kbps_tenth(bytes, n as u64, cfg.sample_rate);
            rep.item_l = crate::vbr::gk_v1_item_l(rep.k);
            rep.tape_bytes = tape.heap_bytes();
            rep.tape_packed = tape.packed_bytes();
            rep.first_samples = n as u64;
            let mut e = Encoder::with_item_l(ad, rep.item_l, experiment)?;
            e.coder.psy_tape = Some(tape);
            e
        }
        V1Pass::Light {
            frac_pct,
            seg_s,
            l_prime,
        } => {
            if !(1..=100).contains(&frac_pct) || !(1..=60).contains(&seg_s) {
                return Err(EncodeError::Unsupported(Feature::VbrRef));
            }
            // S-74: `v1_light_segs` is `v1_light_k` plus the segment spread (same `k̂`).
            let (k, coded, segs, spread) =
                v1_light_segs(ad, cfg.sample_rate, pcm, frac_pct, seg_s, experiment)?;
            rep.k = k;
            rep.item_l = crate::vbr::gk_v1_item_l_at(rep.k, l_prime);
            rep.first_samples = coded;
            (rep.segs, rep.seg_spread) = (segs, spread);
            Encoder::with_item_l(ad, rep.item_l, experiment)?
        }
        V1Pass::Guarded {
            frac_pct,
            seg_s,
            l_prime,
            guard,
        } => {
            if !(1..=100).contains(&frac_pct) || !(1..=60).contains(&seg_s) {
                return Err(EncodeError::Unsupported(Feature::VbrRef));
            }
            // `MinSeg`: the segment length of the light pass decides its share (17 §10.18.4).
            let frac_pct = match guard {
                V1Guard::MinSeg { ms, frac_pct: wide } => {
                    let cover = (n * usize::from(frac_pct)).div_ceil(100).clamp(1, n.max(1));
                    let m = cover
                        .div_ceil(cfg.sample_rate as usize * usize::from(seg_s))
                        .max(1);
                    let len_ms = (cover / m) as u64 * 1000 / u64::from(cfg.sample_rate);
                    if len_ms < u64::from(ms) {
                        if !(1..=100).contains(&wide) {
                            return Err(EncodeError::Unsupported(Feature::VbrRef));
                        }
                        rep.fell_back = true;
                        wide
                    } else {
                        frac_pct
                    }
                }
                _ => frac_pct,
            };
            #[allow(clippy::cast_precision_loss)]
            let item_s = n as f64 / f64::from(cfg.sample_rate);
            // E-70: `Short` reads the length only — decided before the light pass, which a
            // falling-back item then never runs (its report keeps no segments).
            let short_only = matches!(guard, V1Guard::Short { secs: t } if item_s < f64::from(t));
            let (k, coded) = if short_only {
                (0.0, 0)
            } else {
                let (k, coded, segs, spread) =
                    v1_light_segs(ad, cfg.sample_rate, pcm, frac_pct, seg_s, experiment)?;
                (rep.segs, rep.seg_spread) = (segs, spread);
                (k, coded)
            };
            let spread_over = |m: u16| rep.seg_spread > f64::from(m) / 1000.0;
            let to_g10 = match guard {
                V1Guard::Short { .. } => short_only,
                V1Guard::Spread { milli } => spread_over(milli),
                V1Guard::ShortSpread { secs: t, milli } => {
                    item_s < f64::from(t) && spread_over(milli)
                }
                V1Guard::MinSeg { .. } => false,
            };
            rep.fell_back |= to_g10;
            if to_g10 {
                // G10's first pass (E-59 small tape): its bytes for this item.
                let mut first = Encoder::with_item_l(ad, crate::vbr::GK_V1_L1, experiment)?;
                first.coder.psy_tape =
                    Some(crate::encoder::Tape::new_min(tape_granules(&first, n)));
                let (bytes, mut tape) = count_bytes_tape(first, pcm)?;
                tape.replay();
                rep.k = crate::vbr::item_kbps_tenth(bytes, n as u64, cfg.sample_rate);
                rep.item_l = crate::vbr::gk_v1_item_l(rep.k);
                rep.first_samples = n as u64 + coded;
                let mut e = Encoder::with_item_l(ad, rep.item_l, experiment)?;
                e.coder.psy_tape = Some(tape);
                e
            } else {
                rep.k = k;
                rep.item_l = crate::vbr::gk_v1_item_l_at(rep.k, l_prime);
                rep.first_samples = coded;
                Encoder::with_item_l(ad, rep.item_l, experiment)?
            }
        }
    };
    Ok((finish(enc, pcm)?, rep))
}

/// S-70 (17 §10.18.2 (나)) · E-60: the light first pass — `frac_pct` % of the item in
/// `m = ⌈cover / (seg_s·fs)⌉` equal segments centred at `(2i+1)/2m` of it, each coded
/// count-only by a fresh first-pass encoder (`ad` at `L₁`) without its tag frame; the bytes
/// scaled to the item, plus one tag frame, give `k̂` (kbps, 0.1 grid). Returns `k̂` and the
/// samples per channel coded.
fn v1_light_k(
    ad: EncoderConfig,
    fs: u32,
    pcm: &[f32],
    frac_pct: u8,
    seg_s: u8,
    experiment: bool,
    meter: &mut Meter<'_>,
) -> Result<(f64, u64), EncodeError> {
    let nch = enc_channels(&ad);
    let n = pcm.len() / nch;
    let (m, len) = light_segments(n, fs, frac_pct, seg_s);
    let (mut bytes, mut coded) = (0u64, 0u64);
    let mut tag = 0u64;
    for i in 0..m {
        let mid = (2 * i + 1) * n / (2 * m);
        let start = mid.saturating_sub(len / 2).min(n.saturating_sub(len));
        let part = &pcm[start * nch..((start + len) * nch).min(pcm.len())];
        let mut e = Encoder::with_item_l(ad, crate::vbr::GK_V1_L1, experiment)?;
        tag = e.tag_len as u64;
        count_run_m(&mut e, part, meter)?;
        bytes += e.bytes_out.saturating_sub(tag);
        coded += (part.len() / nch) as u64;
    }
    // The first pass's tag frame, once, as the whole-item count has it.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    let scaled = (bytes as f64 * n as f64 / coded.max(1) as f64 + 0.5) as u64 + tag;
    Ok((crate::vbr::item_kbps_tenth(scaled, n as u64, fs), coded))
}

/// [`v1_light_k`]'s segment count `m` and length `len` (samples per channel) for an item of
/// `n` samples per channel (task E-71: also the light pass's share of the progress).
fn light_segments(n: usize, fs: u32, frac_pct: u8, seg_s: u8) -> (usize, usize) {
    let cover = (n * usize::from(frac_pct)).div_ceil(100).clamp(1, n.max(1));
    let seg = fs as usize * usize::from(seg_s);
    let m = cover.div_ceil(seg).max(1);
    let len = (cover / m).max(1).min(n.max(1));
    (m, len)
}

/// S-74 (design 17 §10.18.4): [`v1_light_k`] (the same segments, the same `k̂` — test
/// `s74_segs_same_k`: the light pass through it gives the default's bytes) plus the segments and `ln(max/min)` of their byte rates.
#[cfg(feature = "experiments")]
fn v1_light_segs(
    ad: EncoderConfig,
    fs: u32,
    pcm: &[f32],
    frac_pct: u8,
    seg_s: u8,
    experiment: bool,
) -> Result<(f64, u64, u32, f64), EncodeError> {
    let nch = enc_channels(&ad);
    let n = pcm.len() / nch;
    let cover = (n * usize::from(frac_pct)).div_ceil(100).clamp(1, n.max(1));
    let seg = fs as usize * usize::from(seg_s);
    let m = cover.div_ceil(seg).max(1);
    let len = (cover / m).max(1).min(n.max(1));
    let (mut bytes, mut coded, mut tag) = (0u64, 0u64, 0u64);
    let (mut lo, mut hi) = (f64::INFINITY, 0.0f64);
    for i in 0..m {
        let mid = (2 * i + 1) * n / (2 * m);
        let start = mid.saturating_sub(len / 2).min(n.saturating_sub(len));
        let part = &pcm[start * nch..((start + len) * nch).min(pcm.len())];
        let mut e = Encoder::with_item_l(ad, crate::vbr::GK_V1_L1, experiment)?;
        tag = e.tag_len as u64;
        count_run(&mut e, part)?;
        let b = e.bytes_out.saturating_sub(tag);
        bytes += b;
        let samples = (part.len() / nch) as u64;
        coded += samples;
        #[allow(clippy::cast_precision_loss)]
        let rate = b as f64 / samples.max(1) as f64;
        lo = lo.min(rate);
        hi = hi.max(rate);
    }
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    let scaled = (bytes as f64 * n as f64 / coded.max(1) as f64 + 0.5) as u64 + tag;
    let spread = if m > 1 && lo > 0.0 {
        crate::vbr::ln_f64_exp(hi / lo)
    } else {
        0.0
    };
    #[allow(clippy::cast_possible_truncation)]
    Ok((
        crate::vbr::item_kbps_tenth(scaled, n as u64, fs),
        coded,
        m as u32,
        spread,
    ))
}

/// S-70 · E-59: [`count_bytes`] that hands back the recorded model tape.
#[cfg(any(test, feature = "experiments"))]
fn count_bytes_tape(enc: Encoder, pcm: &[f32]) -> Result<(u64, crate::encoder::Tape), EncodeError> {
    count_bytes_tape_m(enc, pcm, &mut Meter::none())
}

/// [`count_bytes_tape`] reporting its pieces to `meter` (task E-71: the whole-item first pass
/// of a short V1 item).
fn count_bytes_tape_m(
    mut enc: Encoder,
    pcm: &[f32],
    meter: &mut Meter<'_>,
) -> Result<(u64, crate::encoder::Tape), EncodeError> {
    count_run_m(&mut enc, pcm, meter)?;
    let tape = enc
        .coder
        .psy_tape
        .take()
        .unwrap_or_else(|| crate::encoder::Tape::new_min(0));
    Ok((enc.bytes_out, tape))
}

/// E-59: the granule-channels a V1 first pass over `n` samples per channel feeds the
/// model — the frames [`encode_to_vec`] sizes its output for, one more for the flush, times
/// granules and channels — to size the small tape (17 §10.18.2 (가)).
fn tape_granules(enc: &Encoder, n: usize) -> usize {
    let c = &enc.cfg;
    let frames = frame_count(n + 1, c.samples_per_frame()) + 1;
    frames * usize::from(c.header.granules()) * c.channels
}

fn enc_channels(cfg: &EncoderConfig) -> usize {
    usize::from(cfg.channels.max(1))
}

/// Task E-70 (S-74 `V1Guard::Short` at [`crate::GK_V1_SHORT_S`]): whether an item of `n`
/// samples per channel at `fs` Hz is shorter than the guard — `n / fs < T` in integers (the
/// same verdict as S-74's `f64` quotient, which is exact enough at any MP3 rate).
fn v1_item_short(n: usize, fs: u32) -> bool {
    (n as u64) < u64::from(fs) * u64::from(crate::vbr::GK_V1_SHORT_S)
}

/// Task E-52: the first pass of [`encode_to_vec`] — the same pushes and flush, the output
/// counted (tag frame included, as the file) in pieces and dropped, so the pass holds no
/// more than the streaming encoder does.
///
/// E-54 ①: the pass runs count-only — the coder makes every decision as before (the same
/// part 2/3 bit counts, reservoir and frame lengths) but writes no bits and places no frame
/// bytes; the count is the encoder's `bytes_out` (tag frame and audio frames), which is
/// what the drained output summed to (`count_bytes_ref` in the tests).
#[cfg(test)]
pub(crate) fn count_bytes(mut enc: Encoder, pcm: &[f32]) -> Result<u64, EncodeError> {
    count_run(&mut enc, pcm)?;
    Ok(enc.bytes_out)
}

/// [`count_bytes`]' pass: count-only pushes in pieces, then the flush.
#[cfg(any(test, feature = "experiments"))]
fn count_run(enc: &mut Encoder, pcm: &[f32]) -> Result<(), EncodeError> {
    count_run_m(enc, pcm, &mut Meter::none())
}

/// [`count_run`] reporting each piece to `meter` (task E-71: the light first pass of
/// [`encode_with_progress`](crate::encode_with_progress)). The pieces are the same with or
/// without a sink, so the bytes are too.
fn count_run_m(enc: &mut Encoder, pcm: &[f32], meter: &mut Meter<'_>) -> Result<(), EncodeError> {
    enc.count_only = true;
    enc.coder.count_only = true;
    let step = PULL_CHUNK.max(enc.block);
    let mut i = 0;
    while i < pcm.len() {
        let j = (i + step).min(pcm.len());
        enc.push(&pcm[i..j])?;
        enc.drop_output();
        meter.add(j - i);
        i = j;
    }
    enc.flush()
}

/// Task E-71: progress of a one-shot encode, in interleaved input values over every pass
/// (the V1 light first pass, then the output pass), reported to `sink` as a fraction in
/// `0..=1`. [`Meter::none`] reports nothing and changes no step of the encode.
pub(crate) struct Meter<'a> {
    sink: Option<&'a mut dyn FnMut(f32)>,
    done: u64,
    total: u64,
}

impl<'a> Meter<'a> {
    /// No sink: the plain [`encode_to_vec`].
    pub(crate) const fn none() -> Self {
        Self {
            sink: None,
            done: 0,
            total: 0,
        }
    }

    /// A meter reporting to `sink`; the total is set by [`encode_to_vec_m`].
    pub(crate) fn new(sink: &'a mut dyn FnMut(f32)) -> Self {
        Self {
            sink: Some(sink),
            done: 0,
            total: 0,
        }
    }

    fn report(&mut self, f: f32) {
        if let Some(s) = self.sink.as_mut() {
            s(f);
        }
    }

    /// `n` more interleaved values done.
    fn add(&mut self, n: usize) {
        if self.sink.is_none() {
            return;
        }
        self.done += n as u64;
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        let f = (self.done as f64 / self.total.max(1) as f64).min(1.0) as f32;
        self.report(f);
    }
}

/// One-shot encode: push everything, flush, collect the frames and overwrite the first
/// frame with the completed tag (design 10 §3, §8 — the Gopang `Converter` form).
///
/// # Errors
/// As [`Encoder::new`] and [`Encoder::flush`].
pub fn encode_to_vec(cfg: EncoderConfig, pcm: &[f32]) -> Result<Vec<u8>, EncodeError> {
    encode_to_vec_m(cfg, pcm, &mut Meter::none())
}

/// [`encode_to_vec`] reporting progress to `meter` (task E-71, D-0390 Q5): `0` first, then
/// after each piece of each pass, `1` last. With a sink the output pass pushes in pieces —
/// the same bytes (the output does not depend on how the input is split, design 10 §3.2;
/// test `e71_progress_same_bytes`).
pub(crate) fn encode_to_vec_m(
    cfg: EncoderConfig,
    pcm: &[f32],
    meter: &mut Meter<'_>,
) -> Result<Vec<u8>, EncodeError> {
    // The length is known here: `Auto` becomes a placeholder overwritten below, so the
    // result always carries a complete tag unless the caller chose `None` (D-0079 ①).
    let mut cfg = cfg;
    if cfg.info_tag == InfoTagMode::Auto {
        cfg.info_tag = InfoTagMode::Placeholder;
    }
    let mut enc = Encoder::new(cfg)?;
    // Task E-52 (17 §10.18 G-k, C52 `G10`): VBR V1 codes the whole input twice — the first
    // pass (the AD default) only counts its bytes, its mean rate gives the item `L`, and the
    // second pass at that `L` is the output. One candidate, closed form, no acceptance test
    // (P-07 §5's three forms).
    let engaged = gk_v1_engaged(&cfg, &enc.cfg);
    meter.total = pcm.len() as u64;
    // Task E-83: VBR V4 decides C68 on the whole input (one statistics pass) instead of the
    // streaming look-ahead.
    let look = enc.looking();
    if look {
        meter.total += pcm.len() as u64;
    }
    if engaged {
        // The first pass: the light segments, or the whole item (E-59 form — short items).
        let nch = enc_channels(&cfg);
        meter.total += if v1_light_first(&cfg, pcm.len() / nch) {
            let (f, s) = (crate::vbr::GK_V1_LIGHT_F, crate::vbr::GK_V1_LIGHT_S);
            let (m, len) = light_segments(pcm.len() / nch, cfg.sample_rate, f, s);
            (m * len * nch) as u64
        } else {
            pcm.len() as u64
        };
    }
    meter.report(0.0);
    if look {
        let feat = whole_feat(&cfg, pcm, meter);
        enc.decide_hf(feat);
    }
    if engaged {
        enc = v1_second_pass_m(cfg, pcm, meter)?;
    }
    let out = finish_m(enc, pcm, meter)?;
    meter.report(1.0);
    Ok(out)
}

/// [`encode_to_vec`]'s output of `enc`: push everything, flush, collect the frames and
/// overwrite the first frame with the completed tag.
#[cfg(any(test, feature = "experiments"))]
fn finish(enc: Encoder, pcm: &[f32]) -> Result<Vec<u8>, EncodeError> {
    finish_m(enc, pcm, &mut Meter::none())
}

/// [`finish`] reporting to `meter`: without a sink one push (as before E-71), with one the
/// pieces of [`count_run`].
fn finish_m(mut enc: Encoder, pcm: &[f32], meter: &mut Meter<'_>) -> Result<Vec<u8>, EncodeError> {
    let c = enc.cfg;
    let frames = frame_count(pcm.len() / c.channels + 1, c.samples_per_frame());
    let mut out = Vec::with_capacity((frames + 1) * (c.frame_len_max() + 1));
    if meter.sink.is_none() {
        enc.push(pcm)?;
    } else {
        let step = PULL_CHUNK.max(enc.block);
        for piece in pcm.chunks(step) {
            enc.push(piece)?;
            meter.add(piece.len());
        }
    }
    enc.flush()?;
    enc.drain_into(&mut out);
    if let Some(tag) = enc.info_frame() {
        if let Some(head) = out.get_mut(..tag.len()) {
            head.copy_from_slice(tag);
        }
    }
    Ok(out)
}

/// Task E-52 (17 §10.18 G-k, C52 `G10`): the V1 first pass and the second pass's encoder.
/// Both passes are T-154 `AD` (17 §10.15: the 192 key + `dhgr`); the first at
/// `L₁` = [`crate::vbr::GK_V1_L1`] only counts its bytes, its mean rate gives the item `L`
/// of the second.
///
/// Task E-59 (17 §10.18.2 (가), S-70 `ReuseMin`): the model output depends on the PCM only,
/// so the first pass records the small tape of what the coder reads of it and the second
/// replays it instead of running the model — the same bytes ([`v1_second_pass_ref`]).
///
/// Task E-60 (17 §10.18.2 (나), C66 N50, D-0359): by default the first pass is the light one
/// ([`v1_light_k`] at [`crate::GK_V1_LIGHT_F`] %, [`crate::GK_V1_LIGHT_S`] s) and its `k̂` gives
/// the item `L` at [`crate::GK_V1_L_PRIME_F`]; the second pass runs the model itself (the light
/// pass saw only part of the item, so there is no tape). [`Overrides::no_v1_light`] keeps the
/// E-59 form above.
///
/// Task E-70 (17 §10.18.4, C66 `short@12`, D-0389): items shorter than
/// [`crate::GK_V1_SHORT_S`] s take the E-59 form too — decided from the length before any
/// first pass; [`Overrides::no_v1_short_guard`] keeps the light pass on every item.
#[cfg(test)]
fn v1_second_pass(cfg: EncoderConfig, pcm: &[f32]) -> Result<Encoder, EncodeError> {
    v1_second_pass_m(cfg, pcm, &mut Meter::none())
}

/// [`v1_second_pass`] reporting the light first pass to `meter` (task E-71).
fn v1_second_pass_m(
    cfg: EncoderConfig,
    pcm: &[f32],
    meter: &mut Meter<'_>,
) -> Result<Encoder, EncodeError> {
    let experiment = cfg.validate_experiment_flag();
    let mut ad = cfg;
    ad.overrides.vbr_seg_v1 = 192;
    ad.overrides.vbr_dhgr = true;
    let samples = pcm.len() / enc_channels(&cfg);
    if v1_light_first(&cfg, samples) {
        let (f, s) = (crate::vbr::GK_V1_LIGHT_F, crate::vbr::GK_V1_LIGHT_S);
        let (k, _) = v1_light_k(ad, cfg.sample_rate, pcm, f, s, experiment, meter)?;
        let l = crate::vbr::gk_v1_item_l_at(k, crate::vbr::GK_V1_L_PRIME_F);
        return Encoder::with_item_l(ad, l, experiment);
    }
    let mut first = Encoder::with_item_l(ad, crate::vbr::GK_V1_L1, experiment)?;
    first.coder.psy_tape = Some(crate::encoder::Tape::new_min(tape_granules(
        &first, samples,
    )));
    let (bytes, mut tape) = count_bytes_tape_m(first, pcm, meter)?;
    let k = crate::vbr::item_kbps_tenth(bytes, samples as u64, cfg.sample_rate);
    tape.replay();
    let mut enc = Encoder::with_item_l(ad, crate::vbr::gk_v1_item_l(k), experiment)?;
    enc.coder.psy_tape = Some(tape);
    Ok(enc)
}

/// Whether the V1 first pass of an item of `samples` per channel is the light one: E-60's
/// default, except E-70's short items (C66 `short@12`) — the guard reads the length only, so
/// it is decided before any first pass and a short item never runs the light pass it would
/// throw away. Also the progress total of [`encode_to_vec_m`] (task E-71).
fn v1_light_first(cfg: &EncoderConfig, samples: usize) -> bool {
    !cfg.overrides.no_v1_light
        && (cfg.overrides.no_v1_short_guard || !v1_item_short(samples, cfg.sample_rate))
}

/// Task E-77 (D-0408 ②): one read of a re-readable input — `out.len()` interleaved values
/// starting at frame (sample per channel) `at`. `false` when the caller's reader failed; the
/// caller keeps its error.
pub(crate) type Fill<'a> = dyn FnMut(u64, &mut [f32]) -> bool + 'a;

/// Why [`encode_source_m`] stopped.
pub(crate) enum SrcFail {
    /// The settings or a call (as [`encode_to_vec`]).
    Encode(EncodeError),
    /// The reader failed ([`Fill`] returned `false`).
    Read,
    /// More input values than this target's `usize` holds.
    TooLong,
}

impl From<EncodeError> for SrcFail {
    fn from(e: EncodeError) -> Self {
        Self::Encode(e)
    }
}

/// Task E-77: the reads of one pass over frames `start .. start + frames` of the source, in
/// pieces of `step` interleaved values (whole frames), each pushed into `enc` and reported to
/// `meter`. `drain` gets the encoder after each piece (output pass) or `None` (count-only).
struct SrcPass<'f, 'a> {
    fill: &'f mut Fill<'a>,
    nch: usize,
    buf: Vec<f32>,
}

impl SrcPass<'_, '_> {
    fn step(&self, enc: &Encoder) -> usize {
        (PULL_CHUNK.max(enc.block) / self.nch).max(1) * self.nch
    }

    /// Push frames `start .. start + frames` into `enc`; after each piece `each(enc)`.
    fn run(
        &mut self,
        enc: &mut Encoder,
        start: u64,
        frames: u64,
        meter: &mut Meter<'_>,
        each: &mut dyn FnMut(&mut Encoder),
    ) -> Result<(), SrcFail> {
        let step = self.step(enc);
        let total = frames * self.nch as u64;
        let mut done = 0u64;
        while done < total {
            #[allow(clippy::cast_possible_truncation)]
            let k = (total - done).min(step as u64) as usize;
            self.buf.resize(k, 0.0);
            if !(self.fill)(start + done / self.nch as u64, &mut self.buf[..k]) {
                return Err(SrcFail::Read);
            }
            enc.push(&self.buf[..k])?;
            each(enc);
            meter.add(k);
            done += k as u64;
        }
        Ok(())
    }

    /// Task E-83: the C67 statistics of frames `0 .. frames` (pieces of [`Self::step`]).
    fn feat(
        &mut self,
        cfg: &EncoderConfig,
        enc: &Encoder,
        frames: u64,
        meter: &mut Meter<'_>,
    ) -> Result<crate::elastic::ItemFeat, SrcFail> {
        let step = self.step(enc);
        let mut acc =
            crate::elastic::FeatAcc::new(usize::from(cfg.channels.max(1)), cfg.sample_rate, None);
        let total = frames * self.nch as u64;
        let mut done = 0u64;
        while done < total {
            #[allow(clippy::cast_possible_truncation)]
            let k = (total - done).min(step as u64) as usize;
            self.buf.resize(k, 0.0);
            if !(self.fill)(done / self.nch as u64, &mut self.buf[..k]) {
                return Err(SrcFail::Read);
            }
            acc.push(&self.buf[..k]);
            meter.add(k);
            done += k as u64;
        }
        Ok(acc.finish())
    }

    /// [`count_run_m`] over frames `start .. start + frames`.
    fn count(
        &mut self,
        enc: &mut Encoder,
        start: u64,
        frames: u64,
        meter: &mut Meter<'_>,
    ) -> Result<(), SrcFail> {
        enc.count_only = true;
        enc.coder.count_only = true;
        self.run(enc, start, frames, meter, &mut Encoder::drop_output)?;
        enc.flush()?;
        Ok(())
    }
}

/// Task E-77 (D-0408 ②): [`encode_to_vec_m`] of an input read through `fill` — the same
/// passes in the same order (the V1 first pass reads the input once more), the same bytes:
/// the encoder's output does not depend on how the input is split (design 10 §3.2), and
/// every read here is whole frames. The output goes to `sink` in pieces as it is made (the
/// placeholder tag frame first, when there is one); returns the bytes written and the
/// complete tag frame to overwrite the output's first bytes with (`None` with
/// [`InfoTagMode::None`] or a stream too large for the tag's byte field). Holds the encoder,
/// one piece of input and one piece of output — not the input or the output.
pub(crate) fn encode_source_m(
    cfg: EncoderConfig,
    frames: u64,
    fill: &mut Fill<'_>,
    meter: &mut Meter<'_>,
    sink: &mut dyn FnMut(&[u8]),
) -> Result<(u64, Option<Vec<u8>>), SrcFail> {
    let mut cfg = cfg;
    if cfg.info_tag == InfoTagMode::Auto {
        cfg.info_tag = InfoTagMode::Placeholder;
    }
    let mut enc = Encoder::new(cfg)?;
    let nch = enc_channels(&cfg);
    let n = usize::try_from(frames).map_err(|_| SrcFail::TooLong)?;
    let values = n.checked_mul(nch).ok_or(SrcFail::TooLong)?;
    let mut src = SrcPass {
        fill,
        nch,
        buf: Vec::new(),
    };
    let engaged = gk_v1_engaged(&cfg, &enc.cfg);
    meter.total = values as u64;
    // Task E-83: VBR V4's C68 on the whole input — one more read of it, statistics only.
    let look = enc.looking();
    if look {
        meter.total += values as u64;
    }
    if engaged {
        meter.total += if v1_light_first(&cfg, n) {
            let (f, s) = (crate::vbr::GK_V1_LIGHT_F, crate::vbr::GK_V1_LIGHT_S);
            let (m, len) = light_segments(n, cfg.sample_rate, f, s);
            (m * len * nch) as u64
        } else {
            values as u64
        };
    }
    meter.report(0.0);
    if look {
        let feat = src.feat(&cfg, &enc, frames, meter)?;
        enc.decide_hf(feat);
    }
    if engaged {
        enc = v1_second_pass_src(cfg, n, &mut src, meter)?;
    }
    let mut written = 0u64;
    let mut piece = Vec::new();
    let mut each = |e: &mut Encoder| {
        piece.clear();
        e.drain_into(&mut piece);
        if !piece.is_empty() {
            sink(&piece);
            written += piece.len() as u64;
        }
    };
    src.run(&mut enc, 0, frames, meter, &mut each)?;
    enc.flush()?;
    each(&mut enc);
    meter.report(1.0);
    Ok((written, enc.info_frame().map(<[u8]>::to_vec)))
}

/// [`v1_second_pass_m`] reading the source: the light segments (or, for a short item, the
/// whole item with the tape) count-only, then the second pass's encoder.
#[allow(clippy::many_single_char_names)] // the names of `v1_light_k` (design 17 §10.18.2)
fn v1_second_pass_src(
    cfg: EncoderConfig,
    n: usize,
    src: &mut SrcPass<'_, '_>,
    meter: &mut Meter<'_>,
) -> Result<Encoder, SrcFail> {
    let experiment = cfg.validate_experiment_flag();
    let mut ad = cfg;
    ad.overrides.vbr_seg_v1 = 192;
    ad.overrides.vbr_dhgr = true;
    let fs = cfg.sample_rate;
    if v1_light_first(&cfg, n) {
        // `v1_light_k` over the source: the same segments, the same sums.
        let (f, s) = (crate::vbr::GK_V1_LIGHT_F, crate::vbr::GK_V1_LIGHT_S);
        let (m, len) = light_segments(n, fs, f, s);
        let (mut bytes, mut coded, mut tag) = (0u64, 0u64, 0u64);
        for i in 0..m {
            let mid = (2 * i + 1) * n / (2 * m);
            let start = mid.saturating_sub(len / 2).min(n.saturating_sub(len));
            let part = (start + len).min(n) - start;
            let mut e = Encoder::with_item_l(ad, crate::vbr::GK_V1_L1, experiment)?;
            tag = e.tag_len as u64;
            src.count(&mut e, start as u64, part as u64, meter)?;
            bytes += e.bytes_out.saturating_sub(tag);
            coded += part as u64;
        }
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss
        )]
        let scaled = (bytes as f64 * n as f64 / coded.max(1) as f64 + 0.5) as u64 + tag;
        let k = crate::vbr::item_kbps_tenth(scaled, n as u64, fs);
        let l = crate::vbr::gk_v1_item_l_at(k, crate::vbr::GK_V1_L_PRIME_F);
        return Ok(Encoder::with_item_l(ad, l, experiment)?);
    }
    let mut first = Encoder::with_item_l(ad, crate::vbr::GK_V1_L1, experiment)?;
    first.coder.psy_tape = Some(crate::encoder::Tape::new_min(tape_granules(&first, n)));
    src.count(&mut first, 0, n as u64, meter)?;
    let mut tape = first
        .coder
        .psy_tape
        .take()
        .unwrap_or_else(|| crate::encoder::Tape::new_min(0));
    let k = crate::vbr::item_kbps_tenth(first.bytes_out, n as u64, fs);
    tape.replay();
    let mut enc = Encoder::with_item_l(ad, crate::vbr::gk_v1_item_l(k), experiment)?;
    enc.coder.psy_tape = Some(tape);
    Ok(enc)
}

/// Task E-59 (D-0006): [`v1_second_pass`] without the tape — both passes run the model (the
/// E-52 form), the reference the taped encoder is held to.
#[cfg(test)]
pub(crate) fn v1_second_pass_ref(cfg: EncoderConfig, pcm: &[f32]) -> Result<Encoder, EncodeError> {
    let experiment = cfg.validate_experiment_flag();
    let mut ad = cfg;
    ad.overrides.vbr_seg_v1 = 192;
    ad.overrides.vbr_dhgr = true;
    let first = Encoder::with_item_l(ad, crate::vbr::GK_V1_L1, experiment)?;
    let bytes = count_bytes(first, pcm)?;
    let n = (pcm.len() / enc_channels(&cfg)) as u64;
    let k = crate::vbr::item_kbps_tenth(bytes, n, cfg.sample_rate);
    Encoder::with_item_l(ad, crate::vbr::gk_v1_item_l(k), experiment)
}

/// Task E-60 (D-0006): [`v1_light_k`] the slow way — each segment encoded for real (bits
/// written, frames drained) and its bytes taken from the output, without the tag frame.
#[cfg(test)]
pub(crate) fn v1_light_k_ref(
    cfg: EncoderConfig,
    pcm: &[f32],
    frac_pct: u8,
    seg_s: u8,
) -> Result<(f64, u64), EncodeError> {
    let mut cfg = cfg;
    if cfg.info_tag == InfoTagMode::Auto {
        cfg.info_tag = InfoTagMode::Placeholder;
    }
    let experiment = cfg.validate_experiment_flag();
    let mut ad = cfg;
    ad.overrides.vbr_seg_v1 = 192;
    ad.overrides.vbr_dhgr = true;
    let nch = enc_channels(&cfg);
    let n = pcm.len() / nch;
    let cover = (n * usize::from(frac_pct)).div_ceil(100).clamp(1, n.max(1));
    let m = cover
        .div_ceil(cfg.sample_rate as usize * usize::from(seg_s))
        .max(1);
    let len = (cover / m).max(1).min(n.max(1));
    let (mut bytes, mut coded, mut tag) = (0u64, 0u64, 0u64);
    for i in 0..m {
        let mid = (2 * i + 1) * n / (2 * m);
        let start = mid.saturating_sub(len / 2).min(n.saturating_sub(len));
        let part = &pcm[start * nch..((start + len) * nch).min(pcm.len())];
        let mut e = Encoder::with_item_l(ad, crate::vbr::GK_V1_L1, experiment)?;
        let mut out = Vec::new();
        e.push(part)?;
        e.flush()?;
        e.drain_into(&mut out);
        tag = e.tag_len as u64;
        bytes += out.len() as u64 - tag;
        coded += (part.len() / nch) as u64;
    }
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    let scaled = (bytes as f64 * n as f64 / coded as f64 + 0.5) as u64 + tag;
    Ok((
        crate::vbr::item_kbps_tenth(scaled, n as u64, cfg.sample_rate),
        coded,
    ))
}

/// Task E-60 tests: [`encode_to_vec`]'s V1 G-k output at an item `L` given by the caller —
/// the second pass alone (no first pass, no tape); `None` off the V1 G-k path.
#[cfg(test)]
pub(crate) fn encode_v1_at(
    cfg: EncoderConfig,
    pcm: &[f32],
    l: i32,
) -> Result<Option<Vec<u8>>, EncodeError> {
    let mut cfg = cfg;
    if cfg.info_tag == InfoTagMode::Auto {
        cfg.info_tag = InfoTagMode::Placeholder;
    }
    let probe = Encoder::new(cfg)?;
    if !gk_v1_engaged(&cfg, &probe.cfg) {
        return Ok(None);
    }
    let experiment = cfg.validate_experiment_flag();
    let mut ad = cfg;
    ad.overrides.vbr_seg_v1 = 192;
    ad.overrides.vbr_dhgr = true;
    Ok(Some(finish(Encoder::with_item_l(ad, l, experiment)?, pcm)?))
}

/// Task E-59 tests: [`encode_to_vec`] with the V1 second pass of `taped` (or the reference
/// [`v1_second_pass_ref`]), and the second encoder's tape heap in bytes before it replays
/// (0 off the V1 G-k path).
#[cfg(test)]
pub(crate) fn encode_to_vec_e59(
    cfg: EncoderConfig,
    pcm: &[f32],
    taped: bool,
) -> Result<(Vec<u8>, usize), EncodeError> {
    let mut cfg = cfg;
    if cfg.info_tag == InfoTagMode::Auto {
        cfg.info_tag = InfoTagMode::Placeholder;
    }
    let mut enc = Encoder::new(cfg)?;
    if gk_v1_engaged(&cfg, &enc.cfg) {
        enc = if taped {
            v1_second_pass(cfg, pcm)?
        } else {
            v1_second_pass_ref(cfg, pcm)?
        };
    }
    let heap = enc
        .coder
        .psy_tape
        .as_ref()
        .map_or(0, crate::encoder::Tape::heap_bytes);
    Ok((finish(enc, pcm)?, heap))
}
