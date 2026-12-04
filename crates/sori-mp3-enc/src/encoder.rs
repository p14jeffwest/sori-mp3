//! Frame coder: analysis → hybrid (long blocks) → rate control → Huffman → side info and main
//! data bits of one frame for a given bit budget (design 08 §6.5–6.7). Placing the main data
//! (bit reservoir, design 10 §4) and the Info/LAME frame are [`crate::stream`]'s job. MPEG-1
//! granules use the E-02 rate control (09 §5, [`crate::rate`]); LSF granules and the fallback
//! keep the E-01 minimal quantiser (scalefactors 0, 09 §4) — LSF scalefactor coding is a later
//! task (09 §3.3). The E-02 band mask comes from the psychoacoustic reference model
//! ([`crate::psy`], E-03b): `M_b = ratio_b · E_b`; the temporary flat mask stays as an
//! experiment switch.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec::Vec;

use sori_mp3_core::tables::sfb_table_index;
use sori_mp3_core::{BitWriter, BlockType, ChannelMode, Emphasis, FrameHeader, SideInfo, Version};

use crate::analysis::Analysis;
use crate::attack::{AttackInfo, Detector};
use crate::bandwidth::{
    b_max_long, back_and_forth, h_aud, lame_lowpass_byte, lowpass, table_cutoff, zone_of,
    zone_rules, BandHysteresis, BandState, Cutoff, ZeroRule,
};
#[cfg(test)]
use crate::blocks::BlockDecider;
use crate::blocks::{fixed_block, AttackFlags};
use crate::holefill::{self, HfHoleFill, Slot};
use crate::huffman::{self, HuffPlan};
use crate::hull::{self, HullGg1, HullShift, HullWiden, QuantSearch};
use crate::hybrid::{GranuleSubbands, Hybrid};
use crate::outer::{
    self, FrameInput, GranuleInfo, Outer, OuterLayer, ShortBudgetWeight, ShortReservoirDraw,
};
use crate::psy::fast::{FastEnergy, FastPsy, PsyModel};
use crate::psy::flags::{PsyFlags, Sfb21Weight, Tonality};
use crate::psy::{Psy, PsyOut};
use crate::quant::{pow34, quantize_flat};
use crate::rate::{self, reorder_short, Analysed, GgSearch, Layout, RateHist, Scalefac, MAX_BANDS};
use crate::sfrepr::{self, Count, ReprSet};
use crate::shortmask::{self, ShortMask};
use crate::smooth::{self, SfCap, SfSmooth};
use crate::stereo::{self, GranuleStats, MsMaskMono, MsStereo, StereoState};
use crate::xform::Transform;
use crate::EncodeError;

// E-07b: the normal outer layer's planning (design 13 §5) — a child module so it reaches
// the frame coder's private state.
#[cfg(feature = "experiments")]
#[path = "encoder_normal.rs"]
mod normal_plan;

/// Granules of look-ahead of [`Outer::Normal`] (13 §9.2): the 11 decision's two granules plus
/// `1152·(2L_f − 1)` samples (`L_f = 2` frames of hulls and two more frames of detector
/// output for `q_end`) — six granules more.
pub const NORMAL_LOOKAHEAD: usize = 8;

/// Decoder output lags the encoder input by this many samples per channel
/// (analysis + synthesis 481, hybrid 576; design 08 §4).
pub const CODEC_DELAY: usize = 1057;

/// Largest `part2_3_length` the 12-bit side-info field can hold.
const MAX_PART23: u32 = 4095;

/// Which closed-form initialisation [`FrameEncoder::prepare`] runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InitRule {
    /// 09 §5.2.
    Mask,
    /// 09 §6.5.3 with `L_max` (E-05h).
    Capped(i32),
    /// 09 §6.10 with `α = k/8`, `k ∈ 0..=7` (E-14; α ½ the default, D-0172).
    Shaped(u8),
    /// 09 §6.10.1 with a `k` per band group (E-14b).
    #[cfg(feature = "experiments")]
    Grouped(rate::QuantShapeHi),
}

/// Which quantiser fits a granule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quantiser {
    /// E-01: scalefactors 0, `global_gain` by bisection (09 §4). Kept as the reference and
    /// for comparisons.
    Flat,
    /// E-02: closed-form scalefactors + gain search (09 §5). MPEG-1 only; LSF uses `Flat`.
    Iso,
}

/// Where the E-02 band mask comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaskSource {
    /// Psychoacoustic reference model (design 06, E-03b): `M_b = ratio_b · E_b`.
    Psy,
    /// Temporary flat mask `M_b = 10^(−15/10) · E_b` (09 §5.1, D-0055 ⑦) — experiments.
    Flat,
}

/// How block types are chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockMode {
    /// Every block long (`block_type` 0): the E-03b behaviour.
    Long,
    /// Attack detector + greedy state machine (design 11, E-04).
    Auto,
    /// An injected block sequence, then long ([`Overrides::block_sequence`], 11 §8 ⑤,
    /// R-15 §3 ①), fixed up into a valid window sequence by [`fixed_block`].
    ///
    /// [`Overrides::block_sequence`]: crate::Overrides::block_sequence
    Forced(&'static [BlockType]),
}

impl BlockMode {
    /// Granules of input a block waits for beyond its own: 2 for [`BlockMode::Auto`]
    /// (onset refinement into granule `b + 1` and the rewrite of block `b − 1`, 11 §5).
    pub fn lookahead_granules(self) -> usize {
        match self {
            Self::Auto => 2,
            _ => 0,
        }
    }
}

/// A validated encoder configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Header template (padding set per frame).
    pub header: FrameHeader,
    /// Channels (1 or 2).
    pub channels: usize,
    /// Row of the scalefactor band tables.
    pub sfb_row: usize,
    /// Quantiser.
    pub rate: Quantiser,
    /// Band mask of the `Iso` quantiser.
    pub mask: MaskSource,
    /// Block switching.
    pub blocks: BlockMode,
    /// Lowpass cut (design 14 §2, E-08a): the table row of `(fs, channels, kbps)` by
    /// default, [`Cutoff::NONE`] to keep the full band.
    pub cut: Cutoff,
    /// LAME tag lowpass byte (100 Hz units of the realised cut; 0 with no lowpass at all).
    pub lowpass_tag: u8,
    /// `global_gain` search of the `Iso` quantiser (E-05a; default 09 §5.3).
    pub gg_search: GgSearch,
    /// Quantisation search of the `Iso` quantiser (E-05b; default per-granule gain search,
    /// 09 §5).
    pub quant_search: QuantSearch,
    /// Window shift of the hull candidates (09 §6.1.1, E-05c; only with `Hull`).
    pub hull_shift: HullShift,
    /// The slack-frame `K` widening of the hull path (09 §6.3.1, E-05e; only with `Hull`).
    pub hull_widen: HullWiden,
    /// Start gain rule of the hull units (09 §6.1, D-0122; only with `Hull`).
    pub hull_gg1: HullGg1,
    /// L = R mask reassignment of `min_lr` (12 §2.3.1, E-05e; only on the hull path).
    pub ms_mask_mono: MsMaskMono,
    /// Boundary-zone hysteresis of the hull path (14 §3.2, E-08b; default off).
    pub band_hysteresis: BandHysteresis,
    /// 14 §3.4: the S channel's boundary zone one band lower and its `b_max` band zero
    /// (0 or 1; default 0, D-0111 ②; only with `Hull`).
    pub s_band_offset: u8,
    /// Psychoacoustic model of [`MaskSource::Psy`] (design 15, E-09a; default `Iso`).
    pub psy_model: PsyModel,
    /// Energy estimate of [`PsyModel::Fast`].
    pub fast_energy: FastEnergy,
    /// Analysis filterbank and MDCT implementation (E-09c). `Config::new` keeps the
    /// reference (internal tests); the public default is [`Transform::Fast`] (D-0096 ②).
    pub transform: Transform,
    /// M/S decision (design 12, E-06a; default L/R only). Not `LrOnly` only for two
    /// channels with header `mode = 01` (joint stereo, 12 §6).
    pub ms: MsStereo,
    /// Design 16 model flags (E-10a; default the base model, [`PsyFlags::BASE`]).
    pub psy_flags: PsyFlags,
    /// sfb 21 cost weight (design 16 §6.2, E-10b; default weight 1).
    pub sfb21_weight: Sfb21Weight,
    /// Attack-detector gate flags (design 11 §2.6, E-04b; default = E-04).
    pub attack: AttackFlags,
    /// Outer-layer budget rule (design 13, E-07a; default the 10 §4.4 draw).
    pub outer: Outer,
    /// R-15 §3 ③ (a1): SHORT granule weight of the gain search's split (default 1).
    pub short_weight: ShortBudgetWeight,
    /// R-15 §3 ③ (a2): reservoir draw of frames with a SHORT granule (default current).
    pub short_draw: ShortReservoirDraw,
    /// Scalefactor representation by bits (09 §6.5.1, E-05d): `None` = the rules
    /// ([`crate::SfRepr::Rule`], default), else the representations tried.
    pub sf_repr: Option<ReprSet>,
    /// R-15 §3 ③ (a3): short mask of SHORT granules (13 §7.1, E-07a2; default `Iso`).
    pub short_mask: ShortMask,
    /// Pass-band hole filling (14 §3.6, E-08d; default off).
    pub hole_fill: HfHoleFill,
    /// Granule-1 scalefactor smoothing for `scfsi` (09 §6.5.2, E-05h; default off).
    pub sf_smooth: SfSmooth,
    /// Scalefactor-cap shift of the closed-form start (09 §6.5.3, E-05h; default clamp).
    pub sf_cap: SfCap,
    /// File-start reservoir policy (10 §4.7, E-05k; default off).
    #[cfg(feature = "experiments")]
    pub start: crate::start::StartReservoir,
    /// Shaping strength of the closed-form scalefactors (09 §6.10, E-14), resolved by the
    /// stream (`Auto` → α ½ or `Mask`, D-0172); default `Mask`.
    pub quant_shape: rate::QuantShape,
    /// Shaping strength per band group (09 §6.10.1, E-14b; default `None`).
    #[cfg(feature = "experiments")]
    pub quant_shape_hi: Option<rate::QuantShapeHi>,
    /// 09 §6.10.3 C28 (S-47): `k` (α = k/8) of SHORT granules, `None` = as long.
    #[cfg(feature = "experiments")]
    pub quant_shape_short: Option<u8>,
    /// 11 §7.2.1 C30 ② (S-50): SHORT `subblock_gain` from the windows' noise targets.
    #[cfg(feature = "experiments")]
    pub sbg_target: bool,
    /// 11 §7.2.1 C30 ②b (S-50): extra window steps before the loudest SHORT window (the
    /// 96 segment's default −1, E-26).
    pub sbg_pre_boost: i8,
    /// 10 §4.8.7 C31 (S-51): the draw strength gate in dB ([`crate::attack::draw_gate_of_db`])
    /// a SHORT run's attack must pass (full band or C29 high band) for the 10 §4.8 rule to
    /// draw; 0 = every SHORT-class frame draws (today).
    #[cfg(feature = "experiments")]
    pub short_draw_gate: u8,
    /// 10 §4.8.8 C34 (a) (S-52): the START granule's weight in the 10 §4.8 rule, eighths of
    /// a SHORT granule (0 = the rule as adopted).
    #[cfg(feature = "experiments")]
    pub short_draw_start: u8,
    /// G1 of 12 §3.2.1 (E-06h): `ms_mask_mono` on the gain search's M/S frames too.
    #[cfg(feature = "experiments")]
    pub gain_ms_mask: crate::stereo::GainMsMask,
    /// S1 of 12 §3.2.1 (E-06h): C5 shift of the M/S granules' S share to M.
    #[cfg(feature = "experiments")]
    pub ms_bit_shift: Option<crate::stereo::MsBitShift>,
    /// S2 of 12 §3.2.1 (E-06h): the M/S frames' budget split of the gain search.
    pub gain_ms_split: crate::stereo::GainMsSplit,
    /// L1 of 19 §3 (E-16): the LSF quantiser; `Gain` only at an LSF rate (the stream sets
    /// it after the 조합 checks; `GainLowRate` is resolved there — E-20).
    pub lsf_quant: crate::LsfQuant,
    /// C24 of 09 §6.12.2 (E-17): the overflow guard before the gain search (default `None`).
    #[cfg(feature = "experiments")]
    pub overflow_guard: Option<crate::guard::OverflowGuard>,
    /// C38 of 14 §3.2.3 (S-54): the 'band off' floor of the high M bands (default `None`).
    #[cfg(feature = "experiments")]
    pub band_floor: Option<rate::BandFloor>,
    /// S-56 (16 §1.3.1): the bound on the `pred_mdct` mid-band loosening (default `None`).
    /// Both builds (task E-33: the CBR 128 default).
    pub pm_cap: Option<crate::PmCap>,
    /// 16 §1.3.2 (S-58): the `pred_mdct` gate (default `None`).
    #[cfg(feature = "experiments")]
    pub pm_gate: Option<crate::PmGate>,
    /// 12 §3.2.3 C49 (S-61): what S2 weighs a unit by (default `Lines`).
    #[cfg(feature = "experiments")]
    pub ms_split_weight: crate::stereo::MsSplitWeight,
    /// 12 §3.2.3 C50 (S-61): the M unit's mask raise (dB, 0/3/6) on long sfb 18–20 of an M/S
    /// frame (default 0).
    #[cfg(feature = "experiments")]
    pub ms_hf_margin_db: u8,
    /// 17 §10.12 C44 (S-60): the reference of the VBR gain (default `Max`). Both builds
    /// since E-47 (the V4·V6 default fills it from [`crate::vbr::C44_V`]).
    pub vbr_ref: rate::VbrRef,
    /// Task E-37: the caps of the `Loop` move (default ±2).
    pub vbr_ref_cap: rate::LoopCap,
    /// S-62 (17 §10.12.1): the loop's dense-mix guard (default `None`).
    pub vbr_ref_dense: Option<rate::DenseGuard>,
    /// 17 §10.13 C45 (S-60): `ΔL` of the SHORT granules and the STOP after them in a VBR/ABR
    /// frame (their mask `2^{−ΔL/1024}·M′`; default 0).
    pub vbr_short_dl: u16,
    /// Task E-47: the four C44 fields above hold the step's [`crate::vbr::C44_V`] row, so the
    /// VBR `L` takes that row's calibrated `l` in place of `L_V[v]`.
    pub vbr_c44: bool,
    /// Task E-51: the VBR step's [`crate::vbr::VBR_T155`] row is in force (its key, `L`,
    /// mono column; its knobs fill the four C44 fields unless the caller gave its own).
    /// `false` = the tables before E-51 ([`crate::vbr::SEG_V_E50`], `L_V_E50`, `C44_V`).
    pub vbr_t155: bool,
    /// S-68 (17 §10.12.2) / task E-55: the C44 loop's kbps floor guard — the T-155 table row's
    /// `kbps_floor` (VBR V5 `ρ` 2 %) when its knobs are filled; `None` = no guard.
    pub vbr_kf: Option<rate::KbpsFloor>,
    /// Task E-62 (C65, D-0369): the M/S correlation rule of the stream's ABR row
    /// ([`crate::stream::ABR_SEG_FILL`] — ABR 128 `x:10:10`); `None` = off.
    pub ms_corr: Option<stereo::MsCorr>,
    /// Task E-73 (C65, D-0396): the attack guard of [`Self::ms_corr`] — frames in one of these
    /// classes ([`stereo::ms_guard`] bits) stay M/S; 0 = none. The CBR 128 row
    /// ([`crate::stream::CBR_MS_CORR`]) fills `SHORT | TRANS | NEAR`.
    pub ms_guard: u8,
    /// Task E-73 (C65, D-0396): the diffuse guard of [`Self::ms_corr`]; `None` = none. The CBR
    /// 128 row fills `sfm ≥ 0.139`.
    pub ms_diffuse: Option<stereo::diffuse::Guard>,
    /// S-59 (16 §4.2.1): the `hf_cap` attack guard — `Some(n)`, `n ≤ 2`: a granule within `n`
    /// of a START/SHORT/STOP granule (or one itself) takes the ISO-floor ratios; `Some(3)`:
    /// SHORT granules only; `Some(4)`: START/STOP only (default `None`). Both builds (E-36).
    pub hf_cap_guard: Option<u8>,
    /// S-59 ES round 3: the guarded granules' cap `H` (0 = the ISO table, else `HfCap(H)`).
    #[cfg(feature = "experiments")]
    pub hf_cap_guard_h: u8,
    /// 11 §2.6.11 (S-57): the C29 tonal guard (default `None`).
    #[cfg(feature = "experiments")]
    pub hf_tonal_guard: Option<crate::blocks::HfTonalGuard>,
    /// VBR quality step (design 17 §10.5, task E-11a): `Some(v)` codes every frame at the
    /// noise target `L_v` and picks its bitrate index; the header's index is then only the
    /// largest one (buffer sizes). `None` for CBR.
    pub vbr: Option<u8>,
    /// ABR target kbps (design 17 §3, §10.7, task E-11c): `Some(t)` codes VBR frames at the
    /// noise target the stream coder's integral sets per frame (its first frames CBR);
    /// the header's index is then only the largest one, as for [`Config::vbr`]. `None`
    /// for CBR and VBR.
    pub abr: Option<u16>,
    /// Replacement noise target `L` of the VBR step (design 17 §10.9 calibration knob, task
    /// E-11b); `None` = `L_V[v]`.
    #[cfg(feature = "experiments")]
    pub vbr_l: Option<i32>,
    /// Task E-38: `ΔL_mono` added to the VBR `L` of a mono stream (0 = the column's).
    #[cfg(feature = "experiments")]
    pub vbr_l_mono: i32,
    /// Task E-44: the VBR `L` keeps `L_V_E43` (V6 −2219, no mono column) — the off path.
    pub no_v6_mono_column: bool,
    /// Task E-48: VBR V7 keeps the 64 segment key and `L_V_E47[7]` — the off path.
    pub no_v7_seg96: bool,
    /// Task E-52 (17 §10.18 G-k): the second pass's item `L` of VBR V1 in place of the
    /// base `L_V[v]` (`None` = the first pass / every other stream); an experiment `vbr_l`
    /// still wins.
    pub vbr_l_item: Option<i32>,
    /// Task E-38: a mono VBR stream keys on `SEG_V_E34` (the table before E-35).
    #[cfg(feature = "experiments")]
    pub vbr_mono_seg_old: bool,
    /// S-65 (17 §10.17, C48b): the per-frame `L` schedule of the second pass (default
    /// `None`).
    #[cfg(feature = "experiments")]
    pub vbr_l_schedule: Option<crate::vbr::LSchedule>,
    /// S-64 (17 §10.16, C43-G2): the stereo VBR item offset of `L` from the M/S rule's
    /// share (default `None`).
    #[cfg(feature = "experiments")]
    pub vbr_l_ms_slope: Option<crate::vbr::MsSlope>,
    /// S-63 (17 §10.15 (가)): V1's segment key (0 = `SEG_V`, 192; E-52: both builds).
    pub vbr_seg_v1: u16,
    /// ABR control knobs (task E-34 diagnosis; `experiments` sets them, otherwise the E-11c
    /// control).
    pub abr_knobs: crate::abr::AbrKnobs,
    /// Task E-41 ②: every ABR frame a λ₀ CBR frame (`Overrides::abr_cbr_budget`).
    #[cfg(feature = "experiments")]
    pub abr_cbr_budget: bool,
    /// Task E-41 ②′: the ABR target scale in ‰ (0 = off; `Overrides::abr_target_permille`).
    #[cfg(feature = "experiments")]
    pub abr_target_permille: u16,
    /// Task E-45 G1: the head guard's `M` (0 = off; `Overrides::abr_guard_head`).
    #[cfg(feature = "experiments")]
    pub abr_guard_head: u8,
    /// Task E-45 G2: the SHORT frame's `d` gain steps (0 = off; `Overrides::abr_guard_short`).
    /// Task E-50: both builds (the ABR 128·160 segment fills `d = 2`).
    pub abr_guard_short: u8,
    /// Task E-45 G3: the boost window's error floor in % (0 = off;
    /// `Overrides::abr_guard_emin`).
    #[cfg(feature = "experiments")]
    pub abr_guard_emin: u8,
    /// C39 of 09 §6.13.1 (S-55): the gain–scalefactor shift `Δ` (0 = off). Both builds
    /// (task E-31: the CBR 160 stereo default).
    pub gg_shift: u8,
    /// C40 of 09 §6.13.2 (S-55): energy-matched rounding of sfb 13–20, `θ` in tenths of a
    /// dB (0 = off, 5, 10). Both builds (task E-33: the CBR 128 default).
    pub energy_match: u8,
    /// Task E-40 ①: no C40 in a frame with a non-NORMAL granule.
    #[cfg(feature = "experiments")]
    pub em_off_switch: bool,
    /// Task E-40 ②: the SHORT draw reads the reservoir plus C40's bytes (0 off, 1 since
    /// the last SHORT-class frame, 2 the shadow reservoir gap).
    #[cfg(feature = "experiments")]
    pub em_draw_floor: u8,
    /// Task E-40 ③: no C40 in a frame where SHORT granules are ≥ this % of the last
    /// [`EM_DENSE_FRAMES`] frames' granules (0 off).
    #[cfg(feature = "experiments")]
    pub em_dense_gate: u8,
    /// Task E-40 ④: no C40 in a frame starting with `q < ⌊Q_max·g/8⌋` (0 off). Both builds
    /// (task E-43: the CBR 96 default fills 1).
    pub em_resv_gate: u8,
}

/// Task E-40 ③: the window of [`Config::em_dense_gate`], frames.
#[cfg(feature = "experiments")]
pub const EM_DENSE_FRAMES: u32 = 32;

impl Config {
    /// Check `channels`, `sample_rate` (MPEG-1 or MPEG-2 rates; MPEG-2.5 is outside Phase 2,
    /// D-0053 ⑪) and `bitrate_kbps` (a CBR index of that version; no free format).
    #[allow(clippy::too_many_lines)] // one field per line of the default config
    pub fn new(channels: u8, sample_rate: u32, bitrate_kbps: u16) -> Result<Self, EncodeError> {
        let mode = match channels {
            1 => ChannelMode::Mono,
            2 => ChannelMode::Stereo,
            _ => return Err(EncodeError::InvalidChannels(channels)),
        };
        let version = mpeg_version(sample_rate)?;
        let Some((_, sample_rate_index)) = FrameHeader::sample_rate_index_of(sample_rate) else {
            return Err(EncodeError::InvalidSampleRate(sample_rate));
        };
        let Some(bitrate_index) = FrameHeader::bitrate_index_of(version, bitrate_kbps) else {
            return Err(EncodeError::InvalidBitrate {
                kbps: bitrate_kbps,
                version,
            });
        };
        // Design 08 §6.2 defaults: no CRC, private 0, copyright 0, original 1, emphasis none.
        let header = FrameHeader {
            version,
            crc_protected: false,
            bitrate_index,
            sample_rate_index,
            padding: false,
            private: false,
            mode,
            mode_extension: 0,
            copyright: false,
            original: true,
            emphasis: Emphasis::None,
        };
        let cut = table_cutoff(sample_rate, channels, bitrate_kbps).unwrap_or(Cutoff::NONE);
        Ok(Self {
            header,
            channels: usize::from(channels),
            sfb_row: sfb_table_index(&header),
            rate: Quantiser::Iso,
            mask: MaskSource::Psy,
            blocks: BlockMode::Auto,
            cut,
            lowpass_tag: lame_lowpass_byte(sample_rate, cut),
            gg_search: GgSearch::Smallest,
            quant_search: QuantSearch::Gain,
            hull_shift: HullShift::Zero,
            hull_widen: HullWiden::Legacy,
            hull_gg1: HullGg1::Search,
            ms_mask_mono: MsMaskMono::Off,
            band_hysteresis: BandHysteresis::Off,
            s_band_offset: 0,
            psy_model: PsyModel::Iso,
            fast_energy: FastEnergy::Mdct2Avg2,
            transform: Transform::Reference,
            ms: MsStereo::LrOnly,
            psy_flags: PsyFlags::BASE,
            sfb21_weight: Sfb21Weight::One,
            attack: AttackFlags::DEFAULT,
            outer: Outer::Draw,
            short_weight: ShortBudgetWeight::W1_0,
            short_draw: ShortReservoirDraw::Current,
            sf_repr: None,
            short_mask: ShortMask::Iso,
            hole_fill: HfHoleFill::Off,
            sf_smooth: SfSmooth::Off,
            sf_cap: SfCap::Clamp,
            #[cfg(feature = "experiments")]
            start: crate::start::StartReservoir::Off,
            quant_shape: rate::QuantShape::Mask,
            #[cfg(feature = "experiments")]
            quant_shape_hi: None,
            #[cfg(feature = "experiments")]
            quant_shape_short: None,
            #[cfg(feature = "experiments")]
            sbg_target: false,
            sbg_pre_boost: 0,
            #[cfg(feature = "experiments")]
            short_draw_gate: 0,
            #[cfg(feature = "experiments")]
            short_draw_start: 0,
            #[cfg(feature = "experiments")]
            gain_ms_mask: crate::stereo::GainMsMask::Ignore,
            #[cfg(feature = "experiments")]
            ms_bit_shift: None,
            gain_ms_split: crate::stereo::GainMsSplit::Equal,
            lsf_quant: crate::LsfQuant::Flat,
            #[cfg(feature = "experiments")]
            overflow_guard: None,
            #[cfg(feature = "experiments")]
            band_floor: None,
            pm_cap: None,
            #[cfg(feature = "experiments")]
            pm_gate: None,
            #[cfg(feature = "experiments")]
            ms_split_weight: crate::stereo::MsSplitWeight::Lines,
            #[cfg(feature = "experiments")]
            ms_hf_margin_db: 0,
            vbr_ref: rate::VbrRef::Max,
            vbr_ref_cap: rate::LoopCap::DEFAULT,
            vbr_ref_dense: None,
            vbr_short_dl: 0,
            vbr_c44: false,
            vbr_t155: false,
            vbr_kf: None,
            ms_corr: None,
            ms_guard: 0,
            ms_diffuse: None,
            hf_cap_guard: None,
            #[cfg(feature = "experiments")]
            hf_cap_guard_h: 0,
            #[cfg(feature = "experiments")]
            hf_tonal_guard: None,
            vbr: None,
            abr: None,
            #[cfg(feature = "experiments")]
            vbr_l: None,
            #[cfg(feature = "experiments")]
            vbr_l_mono: 0,
            no_v6_mono_column: false,
            no_v7_seg96: false,
            vbr_l_item: None,
            #[cfg(feature = "experiments")]
            vbr_mono_seg_old: false,
            #[cfg(feature = "experiments")]
            vbr_l_schedule: None,
            #[cfg(feature = "experiments")]
            vbr_l_ms_slope: None,
            vbr_seg_v1: 0,
            abr_knobs: crate::abr::AbrKnobs::DEFAULT,
            #[cfg(feature = "experiments")]
            abr_cbr_budget: false,
            #[cfg(feature = "experiments")]
            abr_target_permille: 0,
            #[cfg(feature = "experiments")]
            abr_guard_head: 0,
            abr_guard_short: 0,
            #[cfg(feature = "experiments")]
            abr_guard_emin: 0,
            gg_shift: 0,
            energy_match: 0,
            #[cfg(feature = "experiments")]
            em_off_switch: false,
            #[cfg(feature = "experiments")]
            em_draw_floor: 0,
            #[cfg(feature = "experiments")]
            em_dense_gate: 0,
            em_resv_gate: 0,
        })
    }

    /// A variable-bitrate stream (VBR or ABR): per-frame bitrate index, no padding, Xing tag
    /// with TOC.
    pub fn variable(&self) -> bool {
        self.vbr.is_some() || self.abr.is_some()
    }

    /// Mask scale `2^{L/1024}` of the VBR step (design 17 §10.5), with the calibration
    /// replacement `vbr_l` when set (E-11b); `None` for CBR.
    pub fn vbr_scale(&self) -> Option<f32> {
        #[cfg(feature = "experiments")]
        return self.vbr_scale_at(self.vbr_l.or(self.vbr_l_item));
        #[cfg(not(feature = "experiments"))]
        self.vbr_scale_at(self.vbr_l_item)
    }

    /// S-62 (17 §10.12.1): the mask factor of the calibration separation — the scale of `L_V`
    /// over the scale of the calibrated `L` (1 without the separation).
    pub(crate) fn vbr_sep_factor(&self) -> f32 {
        match (
            self.vbr_ref_dense,
            self.vbr_scale_at(None),
            self.vbr_scale(),
        ) {
            (Some(g), Some(r), Some(c)) if g.sep && c > 0.0 => r / c,
            _ => 1.0,
        }
    }

    /// S-76 (17 §10.20, C67): the base `L` that `vbr_l` replaces — the step's stereo
    /// default (T-155 row or C44 / E-50 column; the mono column still adds on top), or the
    /// set `vbr_l` / item `L`; `None` for CBR / ABR.
    #[cfg(feature = "experiments")]
    pub(crate) fn vbr_base_l(&self) -> Option<i32> {
        let v = self.vbr?;
        if let Some(l) = self.vbr_l.or(self.vbr_l_item) {
            return Some(l);
        }
        let def = crate::vbr::l_v7_off(v, self.no_v7_seg96)
            .unwrap_or_else(|| crate::vbr::default_l(v, 2, self.no_v6_mono_column, self.vbr_c44));
        Some(
            match (self.vbr_t155, crate::vbr::t155_l(v, self.channels)) {
                (true, Some((rl, _))) => rl,
                _ => def,
            },
        )
    }

    /// [`Self::vbr_scale`] with `l` in place of the calibration knob `vbr_l`.
    #[allow(clippy::needless_pass_by_value, unused_variables)]
    fn vbr_scale_at(&self, l: Option<i32>) -> Option<f32> {
        let v = self.vbr?;
        let off = self.no_v6_mono_column;
        // Task E-44: the default `L` is the step's column — `L_V[v]` (stereo) or
        // `L_V[v] + L_V_MONO[v]` (mono); off = `L_V_E43[v]`. The calibration knob `vbr_l`
        // replaces the base `L_V[v]` and the mono `ΔL` still adds to it (T-135 Ⓜ's form).
        let dl = crate::vbr::mono_delta(v, self.channels, off);
        // Task E-38: an explicit `ΔL_mono` on a mono stream takes the column's place.
        #[cfg(feature = "experiments")]
        let dl = if self.channels == 1 && self.vbr_l_mono != 0 {
            self.vbr_l_mono
        } else {
            dl
        };
        // Task E-48: V7 on the off path keeps its pre-E-48 `L` and no mono column.
        let v7off = crate::vbr::v7_off(v, self.no_v7_seg96);
        #[cfg(feature = "experiments")]
        let dl = if v7off && !(self.channels == 1 && self.vbr_l_mono != 0) {
            0
        } else {
            dl
        };
        #[cfg(not(feature = "experiments"))]
        let dl = if v7off { 0 } else { dl };
        let def = crate::vbr::l_v7_off(v, self.no_v7_seg96)
            .unwrap_or_else(|| crate::vbr::default_l(v, 2, off, self.vbr_c44));
        // Task E-51: a step with its T-155 row in force takes the row's `L` and mono column
        // (an explicit `ΔL_mono` still takes the column's place, as above).
        let (def, dl) = match (self.vbr_t155, crate::vbr::t155_l(v, self.channels)) {
            (true, Some((rl, rm))) => {
                #[cfg(feature = "experiments")]
                let rm = if self.channels == 1 && self.vbr_l_mono != 0 {
                    self.vbr_l_mono
                } else {
                    rm
                };
                (rl, rm)
            }
            _ => (def, dl),
        };
        // The calibration knob `vbr_l` (`experiments`) or E-52's item `L` (the V1 second
        // pass, [`Self::vbr_scale`]) replaces the base.
        let def = l.unwrap_or(def);
        Some(crate::vbr::scale_of(def + dl))
    }

    /// Whether a psychoacoustic model gives the band mask: only the `Iso` quantiser uses one
    /// — at the LSF rates only on the 19 §3 L1 path ([`Config::lsf_gain`]); otherwise LSF
    /// granules keep the E-01 flat quantiser.
    pub fn uses_model(&self) -> bool {
        self.rate == Quantiser::Iso
            && self.mask == MaskSource::Psy
            && (!self.header.version.is_lsf() || self.lsf_gain())
    }

    /// Whether this LSF configuration runs the gain path with LSF scalefactors (19 §3.1 L1,
    /// E-16; in both builds since E-20, reached by `GainLowRate`).
    pub fn lsf_gain(&self) -> bool {
        self.header.version.is_lsf() && self.lsf_quant == crate::LsfQuant::Gain
    }

    /// Granules of input a block waits for beyond its own: the block decision's
    /// ([`BlockMode::lookahead_granules`]) or the model's (the MDST estimate needs the next
    /// granule, design 15 §2.2), whichever is longer.
    pub fn lookahead_granules(&self) -> usize {
        // 16 §1.2–§1.3 (E-10b): an MDCT tonality needs the MDST estimate (one granule) —
        // always on the reference model, `pred_mdct` only on the fast one.
        // E-33: `pred_mdct` runs in both builds (the CBR 128 default); the others need the
        // `experiments` feature (D-0138 ①).
        let tone = self.psy_flags.tonality.filter(|t| t.live());
        let model = if !self.uses_model() {
            0
        } else if crate::EXPERIMENTS && self.psy_model == PsyModel::Fast {
            let pred = usize::from(tone == Some(Tonality::PredMdct));
            self.fast_energy.lag().max(pred)
        } else {
            usize::from(matches!(
                tone,
                Some(Tonality::SfmMdct(_) | Tonality::PredMdct)
            ))
        };
        let normal = if self.outer_layer() == Outer::Normal {
            NORMAL_LOOKAHEAD
        } else {
            0
        };
        self.blocks.lookahead_granules().max(model).max(normal)
    }

    /// [`Config::outer`] when experiments are compiled in, else the default `Draw` (the
    /// validation refused the others; D-0138 ①).
    pub fn outer_layer(&self) -> Outer {
        if crate::EXPERIMENTS {
            self.outer
        } else {
            Outer::Draw
        }
    }

    /// The sfb 21 cost of [`Config::sfb21_weight`] (16 §6.2): `Table` = 0.5 when the cut lies
    /// inside sfb 21 (design 14 table, D-0069), else 1.
    pub fn sfb21_cost(&self) -> rate::Sfb21Cost {
        if !crate::EXPERIMENTS {
            return rate::Sfb21Cost::ONE;
        }
        match self.sfb21_weight {
            Sfb21Weight::One => rate::Sfb21Cost::ONE,
            Sfb21Weight::Table => {
                let w = if b_max_long(self.sfb_row, self.cut) == 21 {
                    0.5
                } else {
                    1.0
                };
                rate::Sfb21Cost::Weight(w)
            }
            Sfb21Weight::Percent(p) => rate::Sfb21Cost::Weight(f32::from(p) / 100.0),
            Sfb21Weight::Ignore => rate::Sfb21Cost::Ignore,
        }
    }

    /// `(A, B)` of the frame length rule `N_n = ⌊(n+1)A/B⌋ − ⌊nA/B⌋` (design 08 §6.6).
    fn length_ratio(&self) -> (u64, u64) {
        let coeff: u64 = if self.header.version.is_lsf() {
            72
        } else {
            144
        };
        let kbps = u64::from(self.header.bitrate_kbps().unwrap_or(0));
        (coeff * kbps * 1000, u64::from(self.header.sample_rate_hz()))
    }

    /// Length in bytes of frame `n` (0-based) and its padding bit (design 08 §6.6).
    #[allow(clippy::cast_possible_truncation)] // a frame is < 2^16 bytes
    pub fn frame_len(&self, n: u64) -> (usize, bool) {
        let (a, b) = self.length_ratio();
        let len = (n + 1) * a / b - n * a / b;
        (len as usize, len > a / b)
    }

    /// Longest frame of this configuration (with padding): `⌈A/B⌉` bytes.
    #[allow(clippy::cast_possible_truncation)] // a frame is < 2^16 bytes
    pub fn frame_len_max(&self) -> usize {
        let (a, b) = self.length_ratio();
        a.div_ceil(b) as usize
    }

    /// Shortest frame: `⌊A/B⌋` bytes.
    #[allow(clippy::cast_possible_truncation)] // a frame is < 2^16 bytes
    pub fn frame_len_min(&self) -> usize {
        if self.variable() {
            return crate::vbr::frame_len_at(&self.header, crate::vbr::I_MIN);
        }
        let (a, b) = self.length_ratio();
        (a / b) as usize
    }

    /// Bytes of the first `n` frames: `⌊n·A/B⌋` (design 08 §6.6).
    pub fn bytes_of_frames(&self, n: u64) -> u64 {
        let (a, b) = self.length_ratio();
        floor_mul_div(n, a, b)
    }

    /// Header and side info bytes in front of the main data slots (with CRC word if any).
    pub fn overhead(&self) -> usize {
        self.header.main_data_offset()
    }

    /// Largest `main_data_begin`: 511 (MPEG-1, 9 bits) or 255 (LSF, 8 bits).
    pub fn max_begin(&self) -> usize {
        if self.header.version.is_lsf() {
            255
        } else {
            511
        }
    }

    /// PCM samples per channel in one frame.
    pub fn samples_per_frame(&self) -> usize {
        usize::from(self.header.samples_per_frame())
    }
}

/// MPEG version of an encodable sample rate (MPEG-1 or MPEG-2 LSF; MPEG-2.5 is outside
/// Phase 2, D-0053 ⑪).
pub fn mpeg_version(sample_rate: u32) -> Result<Version, EncodeError> {
    match FrameHeader::sample_rate_index_of(sample_rate) {
        Some((v @ (Version::Mpeg1 | Version::Mpeg2), _)) => Ok(v),
        _ => Err(EncodeError::InvalidSampleRate(sample_rate)),
    }
}

/// Representation of the closed-form scalefactors (09 §5.4, 11 §7.3): MPEG-1 `represent`
/// (`preflag` rule) or `represent_short`; an LSF row — reached on the 19 §3 L1 path only
/// (E-16) — takes the LSF `scalefac_compress` without `preflag` (19 §3.2).
fn represent_init(init: &rate::Init, row: usize, short: bool, sbg: [u8; 3]) -> Scalefac {
    if crate::lsf::is_lsf_row(row) {
        return crate::lsf::represent_lsf(&init.sf, init.scale, short, sbg);
    }
    if short {
        rate::represent_short(&init.sf, init.scale, sbg)
    } else {
        rate::represent(&init.sf, init.scale)
    }
}

/// Quantised granule/channel: values and the side-info fields that E-01 sets.
struct Coded {
    ix: [i32; 576],
    global_gain: u8,
    plan: HuffPlan,
    /// Quantisations spent (always 8 in E-01).
    #[cfg_attr(not(test), allow(dead_code))]
    quantizations: u8,
}

/// Fit one granule/channel into `budget` part-3 bits with scalefactors 0 (09 §4): binary
/// search over `lo = −1, hi = 255` for the smallest `global_gain` whose quantisation stays
/// ≤ 8206 and needs at most `budget` bits — exactly eight quantisations. The result `gg`
/// fits and `gg − 1` does not (or is −1), even if the bit count is not monotone in `gg`.
/// `gg = 255` itself is never quantised: it stands for the all-zero granule (every real
/// signal quantises to 0 there; 09 §4's defensive path). `xr` in Huffman order of block
/// type `bt` (short blocks: `subblock_gain` 0).
/// `global_gain` of [`fit_granule`] (the `Flat` quantiser's gain; E-14 test ③).
#[cfg(test)]
pub(crate) fn flat_gain(xr: &[f32; 576], budget: u32, sfb_row: usize, bt: BlockType) -> u8 {
    fit_granule(xr, budget, sfb_row, bt).global_gain
}

fn fit_granule(xr: &[f32; 576], budget: u32, sfb_row: usize, bt: BlockType) -> Coded {
    let a: [f32; 576] = core::array::from_fn(|i| pow34(xr[i].abs()));
    let mut ix = [0i32; 576];
    let mut best_ix = [0i32; 576];
    let mut best = HuffPlan {
        block: bt,
        ..HuffPlan::ZERO
    };
    let mut quantizations = 0u8;
    let (mut lo, mut hi) = (-1i32, 255i32);
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        quantizations += 1;
        let plan = if quantize_flat(xr, &a, mid - 210, &mut ix) {
            huffman::plan_block(&ix, sfb_row, bt).filter(|p| p.bits <= budget)
        } else {
            None
        };
        if let Some(p) = plan {
            hi = mid;
            best = p;
            best_ix = ix;
        } else {
            lo = mid;
        }
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0 ≤ hi ≤ 255
    Coded {
        ix: best_ix,
        global_gain: hi as u8,
        plan: best,
        quantizations,
    }
}

/// A granule waiting for its block type (design 11 §5: two granules of look-ahead).
#[derive(Clone)]
struct Queued {
    /// Analysis output per channel (before frequency inversion).
    sub: [GranuleSubbands; 2],
    /// Model ratios per channel: long sfb and short `[window][sfb]`.
    ratio_l: [[f32; 22]; 2],
    ratio_s: [[[f32; 13]; 3]; 2],
    /// Long ratios with `temporal_post` per channel (16 §2.2; `None` when off).
    ratio_post: [Option<[f32; 22]>; 2],
    /// Long PE per channel (0 without a model) — the attack score only (D-0030).
    pe: [f32; 2],
    /// `qthr/en` per long sfb and channel (14 §3.6 hole judgement; ∞ unless
    /// `hf_hole_fill`).
    ath_l: [[f32; 22]; 2],
    /// Final block type, once decided.
    block: Option<BlockType>,
    /// Granule index in the stream (from 0).
    g: u64,
    /// The model ratios are in (the fast model's MDST estimate fills them one granule
    /// later, design 15 §2.2).
    modelled: bool,
    /// [`Outer::Normal`]: `π_b` once the detector output is in (13 §2.1).
    #[cfg(feature = "experiments")]
    pi: Option<f32>,
    /// [`Outer::Normal`]: onset slot per channel of an attack the gates keep (the pre-echo
    /// penalty's position, 13 §4.3).
    #[cfg(feature = "experiments")]
    onset: [Option<u8>; 2],
    /// 10 §4.8.7 C31 (S-51): the detector output of this granule passes the draw strength
    /// gate in some channel (`false` without an output or with the gate off).
    #[cfg(feature = "experiments")]
    strong: bool,
    /// 16 §4.2.1 (S-59): the ratios on the ISO floor per channel, long and short (`None`
    /// without the attack guard).
    iso: [Option<IsoRatios>; 2],
    /// 11 §2.6.11 (S-57): the high-band flatness `[long, short]` in dB per channel (0 =
    /// flat without the guard).
    #[cfg(feature = "experiments")]
    hf_sfm: [[f32; 2]; 2],
}

/// E-54 ①: `n` zero bits (a count-only pass's part 2 + 3 — the length is all it needs).
fn zero_bits(main: &mut BitWriter, mut n: u32) {
    // Task E-56 ⓐ: up to the next byte boundary first, so the 32-bit writes append whole
    // bytes (the same zero bits).
    #[allow(clippy::cast_possible_truncation)] // < 8
    let head = (((8 - (main.bit_len() & 7)) & 7) as u32).min(n);
    main.write(0, head);
    n -= head;
    while n >= 32 {
        main.write(0, 32);
        n -= 32;
    }
    main.write(0, n);
}

impl Queued {
    /// A silent granule without a block type.
    fn silent() -> Self {
        Self::with_sub([[[0.0; 32]; 18]; 2])
    }

    /// [`Queued::silent`] with the analysis output `sub` (task E-56 ⓑ).
    fn with_sub(sub: [GranuleSubbands; 2]) -> Self {
        Self {
            sub,
            ratio_l: [[0.0; 22]; 2],
            ratio_s: [[[0.0; 13]; 3]; 2],
            ratio_post: [None; 2],
            pe: [0.0; 2],
            ath_l: [[f32::INFINITY; 22]; 2],
            block: None,
            g: 0,
            modelled: true,
            #[cfg(feature = "experiments")]
            pi: None,
            #[cfg(feature = "experiments")]
            onset: [None; 2],
            #[cfg(feature = "experiments")]
            strong: false,
            iso: [None; 2],
            #[cfg(feature = "experiments")]
            hf_sfm: [[0.0; 2]; 2],
        }
    }
}

/// 16 §4.2.1 (S-59): long and short ratios of one channel on the ISO floor.
type IsoRatios = ([f32; 22], [[f32; 13]; 3]);

/// S-70 (17 §10.18.2 (가)): what the coder reads of one granule-channel's model output —
/// the fields [`FrameEncoder::feed_granule`] sets from a `PsyOut`. A V1 first pass records
/// them, the second pass replays them instead of running the model (the model does not
/// depend on `L`).
#[cfg(feature = "experiments")]
#[derive(Clone, Copy)]
pub(crate) struct PsyRec {
    ratio_l: [f32; 22],
    ratio_s: [[f32; 13]; 3],
    ratio_post: Option<[f32; 22]>,
    pe: f32,
    ath_l: [f32; 22],
    iso: Option<IsoRatios>,
    hf_sfm: [f32; 2],
}

/// S-70 (17 §10.18.2 (가)) · E-59: the V1 first pass's model tape for the second pass.
///
/// The small form (`ReuseMin`, the default V1 path since E-59), packed: `pe` per
/// granule-channel at model time (and, with `experiments`, the non-zero flatness pairs); per
/// staged granule-channel a flag byte and only what the coder reads — the final long ratios
/// of a long-window granule (22) or the short ratios of a SHORT one (39: the band mask of a
/// SHORT granule reads no long ratio, `FrameEncoder::band_mask` — E-59 drops S-70's 22
/// there), and the hole ratios when any is finite (22).
/// With `experiments` the full form (`Reuse`, S-70's prototype) keeps every [`PsyRec`].
pub(crate) struct Tape {
    /// `true` while the first pass records, `false` when the second pass replays.
    pub(crate) record: bool,
    #[cfg(feature = "experiments")]
    pub(crate) min: bool,
    #[cfg(feature = "experiments")]
    full: Vec<PsyRec>,
    pe: Vec<f32>,
    #[cfg(feature = "experiments")]
    hf: Vec<(u32, [f32; 2])>,
    /// Per staged granule-channel: 1 if its hole ratios follow (only `experiments` makes
    /// them — `Setup::ath_sfb`, 14 §3.6).
    #[cfg(feature = "experiments")]
    flags: Vec<u8>,
    vals: Vec<f32>,
    at: (usize, usize, usize),
}

impl Tape {
    /// A recording small-form tape; `granules` (per channel × channels) sizes the packed
    /// vectors so they grow in eighths, not by doubling.
    pub(crate) fn new_min(granules: usize) -> Self {
        Self {
            record: true,
            #[cfg(feature = "experiments")]
            min: true,
            #[cfg(feature = "experiments")]
            full: Vec::new(),
            pe: Vec::with_capacity(granules),
            #[cfg(feature = "experiments")]
            hf: Vec::new(),
            #[cfg(feature = "experiments")]
            flags: Vec::with_capacity(granules),
            vals: Vec::with_capacity(22 * granules),
            at: (0, 0, 0),
        }
    }

    /// A recording tape of either form (S-70 prototype).
    #[cfg(feature = "experiments")]
    pub(crate) fn new(min: bool, granules: usize) -> Self {
        let mut t = Self::new_min(if min { granules } else { 0 });
        t.min = min;
        t
    }

    /// The first pass is over: from now on the tape replays.
    pub(crate) fn replay(&mut self) {
        self.record = false;
    }

    /// The small form?
    #[allow(clippy::unused_self)] // without `experiments` there is only the small form
    const fn is_min(&self) -> bool {
        #[cfg(feature = "experiments")]
        {
            self.min
        }
        #[cfg(not(feature = "experiments"))]
        {
            true
        }
    }

    /// Bytes of the `Vec` capacities.
    #[cfg(any(test, feature = "experiments"))]
    pub(crate) fn heap_bytes(&self) -> usize {
        let n = 4 * self.pe.capacity() + 4 * self.vals.capacity();
        #[cfg(feature = "experiments")]
        let n = n
            + self.flags.capacity()
            + self.full.capacity() * core::mem::size_of::<PsyRec>()
            + self.hf.capacity() * core::mem::size_of::<(u32, [f32; 2])>();
        n
    }

    /// Bytes a packed store needs (17 §10.18.2's formula).
    #[cfg(feature = "experiments")]
    pub(crate) fn packed_bytes(&self) -> usize {
        self.full.iter().map(PsyRec::packed_bytes).sum::<usize>()
            + 4 * self.pe.len()
            + 12 * self.hf.len()
            + self.flags.len()
            + 4 * self.vals.len()
    }

    /// Room for `n` more values: grow by a 32nd, not by doubling (E-59; S-70 grew by an
    /// eighth). `pe` and `flags` are sized exactly up front (`new_min`); `vals` holds 22 per
    /// granule-channel up front and grows with the SHORT and hole shares.
    fn room(&mut self, n: usize) {
        let v = &mut self.vals;
        if v.len() + n > v.capacity() {
            v.reserve_exact(v.capacity() / 32 + n);
        }
    }

    /// Model-time record of granule-channel `i` (`channels·g + ch`, increasing).
    fn put_model(&mut self, i: usize, pe: f32, #[cfg(feature = "experiments")] hf: [f32; 2]) {
        if self.pe.len() <= i {
            self.pe.resize(i + 1, 0.0);
        }
        self.pe[i] = pe;
        #[cfg(feature = "experiments")]
        if hf.iter().any(|v| v.abs() > 0.0) {
            #[allow(clippy::cast_possible_truncation)] // a stream's granules fit u32
            self.hf.push((i as u32, hf));
        }
    }

    /// Model-time replay of granule-channel `i`: `pe`.
    fn get_pe(&self, i: usize) -> f32 {
        self.pe.get(i).copied().unwrap_or(0.0)
    }

    /// Model-time replay of granule-channel `i`: the flatness pair.
    #[cfg(feature = "experiments")]
    fn get_hf(&mut self, i: usize) -> [f32; 2] {
        let mut hf = [0.0; 2];
        while let Some(&(j, h)) = self.hf.get(self.at.0) {
            #[allow(clippy::cast_possible_truncation)]
            let j = j as usize;
            if j > i {
                break;
            }
            self.at.0 += 1;
            if j == i {
                hf = h;
            }
        }
        hf
    }

    /// The hole-ratio part of [`Tape::stage`] (`experiments` only — 14 §3.6): the flag of
    /// one granule-channel recorded or replayed, and the ratio slices to record or replay —
    /// `v`, then the hole ratios when flagged (a replayed unflagged one: none, infinite).
    #[cfg(feature = "experiments")]
    fn holes<'a>(&mut self, v: &'a mut [f32], a: &'a mut [f32; 22]) -> [&'a mut [f32]; 2] {
        let holes = if self.record {
            let h = a.iter().any(|x| x.is_finite());
            self.flags.push(u8::from(h));
            h
        } else {
            self.at.1 += 1;
            self.flags.get(self.at.1 - 1) == Some(&1)
        };
        if !holes {
            if !self.record {
                a.fill(f32::INFINITY);
            }
            return [v, &mut []];
        }
        [v, a]
    }

    /// Stage time of one granule (17 §10.18.2 (가) small form): record, or replay over, the
    /// staged ratios of each channel — the long ratios of a long-window granule or the short
    /// ratios of a SHORT one (a SHORT granule's band mask reads no long ratio,
    /// `FrameEncoder::band_mask`; a replayed one keeps what the unrun model left), and the
    /// hole ratios when any is finite (else none: infinite). Not inlined: `stage` is.
    #[inline(never)]
    fn stage(
        &mut self,
        short: bool,
        long: &mut [[f32; 22]],
        shorts: &mut [[[f32; 13]; 3]],
        hole: &mut [[f32; 22]],
    ) {
        for ((l, s), a) in long.iter_mut().zip(shorts.iter_mut()).zip(hole.iter_mut()) {
            let v: &mut [f32] = if short { s.as_flattened_mut() } else { l };
            #[cfg(feature = "experiments")]
            let v = self.holes(v, a);
            #[cfg(not(feature = "experiments"))]
            let v = {
                let _ = a;
                [v]
            };
            if self.record {
                self.room(22 + 39);
            }
            for x in v.into_iter().flatten() {
                if self.record {
                    self.vals.push(*x);
                } else {
                    *x = self.vals.get(self.at.2).copied().unwrap_or(0.0);
                    self.at.2 += 1;
                }
            }
        }
    }
}

#[cfg(feature = "experiments")]
impl PsyRec {
    const ZERO: Self = Self {
        ratio_l: [0.0; 22],
        ratio_s: [[0.0; 13]; 3],
        ratio_post: None,
        pe: 0.0,
        ath_l: [f32::INFINITY; 22],
        iso: None,
        hf_sfm: [0.0; 2],
    };

    fn of(q: &Queued, ch: usize) -> Self {
        Self {
            ratio_l: q.ratio_l[ch],
            ratio_s: q.ratio_s[ch],
            ratio_post: q.ratio_post[ch],
            pe: q.pe[ch],
            ath_l: q.ath_l[ch],
            iso: q.iso[ch],
            hf_sfm: q.hf_sfm[ch],
        }
    }

    fn put(&self, q: &mut Queued, ch: usize) {
        q.ratio_l[ch] = self.ratio_l;
        q.ratio_s[ch] = self.ratio_s;
        q.ratio_post[ch] = self.ratio_post;
        q.pe[ch] = self.pe;
        q.ath_l[ch] = self.ath_l;
        q.iso[ch] = self.iso;
        q.hf_sfm[ch] = self.hf_sfm;
    }

    /// The bytes a packed store needs for this record: the fixed fields (ratios 61 + `pe` +
    /// flatness 2 = 64 floats) and each present optional block — the memory formula of
    /// 17 §10.18.2.
    pub(crate) fn packed_bytes(&self) -> usize {
        let mut n = 4 * (22 + 39 + 1 + 2) + 1;
        if self.ratio_post.is_some() {
            n += 4 * 22;
        }
        if self.ath_l.iter().any(|a| a.is_finite()) {
            n += 4 * 22;
        }
        if self.iso.is_some() {
            n += 4 * (22 + 39);
        }
        n
    }
}

/// The psychoacoustic model of an encoder.
#[allow(clippy::large_enum_variant)] // one per encoder
pub enum Model {
    /// Reference model (design 06).
    Iso(Psy),
    /// MDCT-domain model (design 15).
    Fast(FastPsy),
}

impl Model {
    /// Heap bytes the model holds.
    pub fn heap_bytes(&self) -> usize {
        match self {
            Self::Iso(p) => p.heap_bytes(),
            Self::Fast(p) => p.heap_bytes(),
        }
    }
}

/// Whole-stream frame coder state: analysis, model, attack detector and block decider run
/// as granules arrive; the hybrid filterbank and the rate control run when a frame's block
/// types are final.
pub struct FrameEncoder {
    cfg: Config,
    analysis: [Analysis; 2],
    hybrid: [Hybrid; 2],
    /// Frames coded by [`FrameEncoder::encode_frame`] (tests).
    #[cfg(test)]
    frame: u64,
    /// Rate-model slope of each channel's previous granule (09 §5.3 `b_prev`), kept apart
    /// for long-window `[0]` and short `[1]` blocks (their rate curves differ).
    b_prev: [[Option<f32>; 2]; 2],
    /// Rate points of each channel's previous granule for [`GgSearch::Fast`] (R-14 §5
    /// `hist`), long `[0]` / short `[1]` like `b_prev`.
    gg_hist: [[Option<RateHist>; 2]; 2],
    /// C24 `Δ_prev` per channel and block class (09 §6.12.2, E-17).
    #[cfg(feature = "experiments")]
    guard: crate::guard::GuardState,
    /// C24 diagnostic counters (09 §6.12.5 ⑨, E-17).
    #[cfg(feature = "experiments")]
    pub(crate) guard_stats: crate::guard::GuardStats,
    /// 14 §3.2.3 C38 (S-54): this frame is M/S, the reservoir is at least half full
    /// (`2q ≥ max_begin`, the bit guard); bands kept, candidates and granules switched to
    /// `scalefac_scale = 1` so far.
    #[cfg(feature = "experiments")]
    pub(crate) band_floor: (bool, bool, u64, u64, u64),
    /// 09 §6.13.2 C40 (S-55): lines proposed, lines kept by the bit guard.
    pub(crate) energy_match: (u64, u64),
    /// 17 §10.12 C44 (S-60): VBR first-pass granules seen, moved, and the sum of their gain
    /// moves (negative = finer).
    #[cfg(feature = "experiments")]
    pub(crate) vbr_ref_stats: (u64, u64, i64),
    /// Task E-37: the same units by block kind, with the loop's move and excess histograms.
    #[cfg(feature = "experiments")]
    pub(crate) vbr_ref_trace: rate::VbrRefTrace,
    /// S-62: the dense guard's slow mean per channel (1/256 e units; `None` before the first
    /// long unit) and the mask factor `2^{(L_V − L)/1024}` of the calibration separation.
    vbr_slow: ([Option<i32>; 2], f32),
    /// S-65 (17 §10.17): VBR frames coded so far (the schedule's frame index).
    #[cfg(feature = "experiments")]
    vbr_frame: u64,
    /// S-64 (17 §10.16): the shadow M/S rule state (12 §3.1, run beside the coded mode) and
    /// the stereo frames it judged.
    #[cfg(feature = "experiments")]
    pub(crate) ms_shadow: (StereoState, u64),
    /// S-70 (17 §10.18.2 (가)) · E-59: the model output per granule-channel (`channels·g + ch`) —
    /// recorded (`record`) or replayed; `None` = the model runs (every path but V1's 2 passes).
    pub(crate) psy_tape: Option<Tape>,
    /// S-71 (12 §3.2.4, C65): the M/S correlation rule (`None` off — `Encoder::set_ms_corr`,
    /// kept out of `Config`), its frames judged / coded L/R, and the per-granule trace
    /// (`None` off — `Encoder::set_ms_corr_trace`).
    /// Task E-62 (D-0369): both builds — [`Config::ms_corr`] (the ABR 128 row) sets it.
    pub(crate) ms_corr: Option<stereo::MsCorr>,
    pub(crate) ms_corr_n: (u64, u64),
    /// S-71 2바퀴: consecutive judged frames whose rule level chose L/R (the entry run).
    ms_corr_run: u32,
    #[cfg(feature = "experiments")]
    pub(crate) ms_corr_trace: Option<Vec<stereo::GranuleCorr>>,
    /// S-73 (12 §3.2.4.2, C65): the attack guard of the correlation rule — frames in one of
    /// these classes ([`stereo::ms_guard`] bits) stay M/S (0 off — `Encoder::set_ms_guard`),
    /// the per-frame class trace (`None` off), and the previous granule's `(E_lr, block not
    /// Normal)` the classes read. Task E-73 (D-0396): both builds — [`Config::ms_guard`].
    pub(crate) ms_guard: u8,
    #[cfg(feature = "experiments")]
    pub(crate) ms_guard_trace: Option<Vec<u8>>,
    ms_guard_prev: (f32, bool),
    /// S-75 (12 §3.2.4.3, C65): the diffuse guard of the correlation rule — frames whose
    /// shape features hold it stay M/S (`None` off — `Encoder::set_ms_diffuse`), and the
    /// per-granule feature trace (`None` off). Task E-73: both builds — [`Config::ms_diffuse`].
    pub(crate) ms_diffuse: Option<stereo::diffuse::Guard>,
    #[cfg(feature = "experiments")]
    pub(crate) ms_diffuse_trace: Option<Vec<stereo::diffuse::Feat>>,
    /// S-67 (17 §10.19, C61): the VBR item tilt of `L` by the item's own rate (`None` off —
    /// set by `Encoder::set_vbr_gk`, kept out of `Config` so the configuration stays small).
    /// Task E-83: both builds — VBR V4's default sets [`crate::vbr::GK_V4`].
    pub(crate) vbr_gk_tilt: Option<crate::vbr::GkTilt>,
    /// S-67 (17 §10.19): G-k frames coded, their bits taken back to the untilted `L`, and the
    /// sum of the `ΔL_f` applied.
    pub(crate) vbr_gk: (u64, f64, i64),
    /// S-78 (17 §10.22, C69): the G-k attack guard (`None` off — `Encoder::set_vbr_gk_attack`).
    #[cfg(feature = "experiments")]
    pub(crate) vbr_gk_att: Option<crate::vbr::GkAttack>,
    /// S-78: SHORT granules and granules seen by the guard, attack frames, frames it raised.
    #[cfg(feature = "experiments")]
    pub(crate) vbr_gk_att_state: (u64, u64, u64, u64),
    /// S-68 (17 §10.12.2): the C44 loop's kbps floor guard (`None` off). Task E-55: both
    /// builds — [`Config::vbr_kf`] (V5's row) sets it, `Encoder::set_vbr_kbps_floor`
    /// (`experiments`) replaces it; one code path.
    pub(crate) vbr_kf: Option<rate::KbpsFloor>,
    /// S-68: bits the loop took off (1/16 bit), frames' coded bits, frames, long units capped
    /// (four scalars — no heap).
    pub(crate) vbr_kf_state: (i64, u64, u64, u64),
    /// S-76 (design 17 §10.20, C68): the high-band keep of a sparse item — long-block masks
    /// from sfb `.0` up times `.1` (`2^{−h/1024}`); `None` off (`Encoder::set_vbr_hf_keep`).
    /// Task E-83: both builds — VBR V4's default sets it from the item's statistics.
    pub(crate) vbr_hf_keep: Option<(usize, f32)>,
    /// 16 §4.2.1 (S-59): the last two coded block types (newest first) and the granules
    /// guarded / coded so far.
    pub(crate) hf_guard: ([BlockType; 2], u64, u64),
    /// S2 diagnostic counters (12 §3.2.1 v2 draft ⑥, E-19).
    pub(crate) gain_ms_stats: crate::stereo::GainMsStats,
    /// Per M/S-frame unit of a weighted split: how its budget was chosen (tests, E-19 ③;
    /// `None` = not recorded).
    #[cfg(all(test, feature = "experiments"))]
    pub split_log: Option<Vec<SplitRec>>,
    /// `λ*` of the previous frame ([`QuantSearch::Hull`], 09 §6.3 `λ_prev`).
    lambda_prev: Option<f64>,
    /// [`HullShift::ErrorAdaptive`] history: per channel and block kind (`[0]` long-window,
    /// `[1]` short) the last 8 chosen-point drifts (09 §6.1.1 (C2)).
    drift_hist: [[DriftRing; 2]; 2],
    /// [`MsMaskMono::Reassign`] bands of this frame coded zero, `[gr][M = 0, S = 1][b]`
    /// (12 §2.3.1; set by the M/S decision, all `false` otherwise).
    ms_zero: [[[bool; MAX_BANDS]; 2]; 2],
    /// Boundary-zone state per channel slot (design 14 §3.1, E-08b; hull path). Kept with
    /// [`BandHysteresis::Off`] too (the measurements read it); only the other modes read it
    /// back.
    band: [BandState; 2],
    /// Slot 1 held S in the last frame (14 §3.1: switching R ↔ S restarts its state).
    band_s: bool,
    /// E-08b measurement (tests): per slot, zone-band state changes, long granules, and
    /// the changes of bands under the mask (`E_b/M_b ≤ 1`, inaudible either way).
    #[cfg(test)]
    pub band_changes: [(u64, u64, u64); 2],
    /// E-08c measurement (tests, 14 §7.3 ③ S-25): per slot, audible flips
    /// (`max(D_0,g−1, D_0,g) > 1`, not counting the first long granule after a reset),
    /// audible flips inside `H_aud` (the 09 §6.6 fallback broke the hold), and frame
    /// back-and-forth clean-ups.
    #[cfg(test)]
    pub band_audible: [(u64, u64, u64); 2],
    /// The next long granule of the slot follows a reset (stream start, R ↔ S) — not
    /// counted as a flip by [`Self::band_audible`] (tests).
    #[cfg(test)]
    band_fresh: [bool; 2],
    /// E-08b measurement (tests): per long granule/channel and zone band with energy, the
    /// final `N_b/M_b`.
    #[cfg(test)]
    pub band_nmr: Vec<f64>,
    /// M/S state across frames (design 12 §3.1).
    pub stereo: StereoState,
    /// E-06a measurement: per frame `(Σ 10·log10 NMR, bands)` of the decoded-domain L/R
    /// band NMR (L/R masks; M/S frames inverted first), when `Some` (tests).
    #[cfg(test)]
    pub lr_nmr: Option<Vec<(f64, u32)>>,
    /// Per-frame records of [`QuantSearch::Hull`] (tests only).
    #[cfg(test)]
    pub hull_log: Vec<hull::HullStats>,
    /// Psychoacoustic model (MPEG-1 `Iso` quantiser with [`MaskSource::Psy`]).
    psy: Option<Model>,
    /// Attack detector per channel ([`BlockMode::Auto`]).
    detector: [Detector; 2],
    /// Outer layer (design 13 §1.3, E-07a): the block decider of [`BlockMode::Auto`] and the
    /// frame budget of [`FrameEncoder::code_frame_outer`].
    outer: Box<dyn OuterLayer + Send>,
    /// `λ*` of the last coded frame (0 for the gain search) — [`OuterLayer::commit`].
    last_lambda: f32,
    /// Condition of the `HullGg1::Log` floor search ("the reservoir is full", D-0141 ②),
    /// per frame. D-0143 ① withdrew it: always `true` (the E-05f rule) except under the
    /// E-05g test prototypes.
    resv_full: bool,
    /// Next index into a forced sequence ([`BlockMode::Forced`]).
    forced_at: usize,
    /// The last [`FrameEncoder::fit`]'s analysis and mask for the hole filling of the gain
    /// search (14 §3.6, E-08d): `Some` only with `hf_hole_fill` on a long granule that the
    /// search coded (then `fit` left `sf_repr` to the caller, after the filling).
    hole_prep: Option<Box<HolePrep>>,
    /// E-54 ①: count-only coding (the [`crate::stream::encode_to_vec`] first pass) — every
    /// decision as before, part 2 + 3 written as the same number of zero bits.
    pub(crate) count_only: bool,
    /// Granule 0's final representation of the channel [`FrameEncoder::fit`] codes, when it
    /// codes granule 1 with `sf_smooth` on (09 §6.5.2: `sf_repr` counts part 2 with `scfsi`).
    repr_gr0: Option<Scalefac>,
    /// Granules fed but not coded, oldest first.
    queue: VecDeque<Queued>,
    /// [`Outer::Normal`]'s planning state (13 §5).
    #[cfg(feature = "experiments")]
    normal: Option<Box<normal_plan::NormalCoder>>,
    /// `QuantSearch::IsoLoop` (09 §6.9): the granule [`FrameEncoder::fit`] codes and, per
    /// channel, granule 0's lines, mask and representation for the `scfsi` decision.
    #[cfg(feature = "experiments")]
    iso: (usize, [Option<Box<crate::iso_loop::Memo>>; 2]),
    /// File-start reservoir policy state (10 §4.7, E-05k).
    #[cfg(feature = "experiments")]
    start: crate::start::StartState,
    /// 10 §4.8 SHORT draw rule (S-45): debt and the current frame's per-granule extra bits.
    sdr: (crate::shortdraw::DrawState, [u32; 2]),
    /// 10 §4.8.7 C31 (S-51): the previous frame had a non-NORMAL granule, and the current
    /// run of such frames holds a granule that passed the draw strength gate.
    #[cfg(feature = "experiments")]
    sdr_run: (bool, bool),
    /// Task E-40: ① C40 off for the frame being coded; ② C40's bits of the frame being
    /// coded and `e` (bytes since the last SHORT-class frame).
    #[cfg(feature = "experiments")]
    em_cf: (bool, u32, u32),
    /// Task E-40 ③: SHORT granules per frame over the last [`EM_DENSE_FRAMES`] frames (ring,
    /// next slot, sum).
    #[cfg(feature = "experiments")]
    em_dense: ([u8; EM_DENSE_FRAMES as usize], usize, u32),
    /// Task E-40 ④: the frame's reservoir is below the gate (set by the outer path). Both
    /// builds (task E-43).
    em_low: bool,
    /// 10 §4.8.3 side metrics (E-22): SHORT/STOP granules, bytes drawn/saved, largest debt.
    pub(crate) sdr_stats: crate::shortdraw::DrawStats,
    /// Every frame's 10 §4.8 step while the rule is on (tests, S-45).
    #[cfg(test)]
    pub sdr_log: Vec<crate::shortdraw::DrawStep>,
    /// Every frame's start-policy step while the policy is on (tests, E-05k).
    #[cfg(all(test, feature = "experiments"))]
    pub start_log: Vec<crate::start::StartStep>,
    /// Granules fed.
    fed: u64,
    /// VBR mask scale `2^{L_v/1024}` (design 17 §10.5, E-11a); `None` for CBR.
    vbr_scale: Option<f32>,
    /// VBR first pass: every unit codes at its `gg0` of the scaled mask (no search, no
    /// budget split) — 17 §10.5 `vbr_frame`.
    vbr_direct: bool,
    /// ABR λ₀ probe (design 17 §10.7 ★, task E-11c): while `Some`, every coded unit of the
    /// frame records `L_eq = 384·(gg − gg_0(M))` (silent and fallback units left out) —
    /// the samples and their count.
    leq: Option<([i32; 4], usize)>,
    /// Task E-45 G1: the CBR frame of the bitrate floor for the next ABR VBR frame (set by
    /// the stream before [`Self::code_frame_abr`], taken there) and whether that frame was
    /// coded on it.
    #[cfg(feature = "experiments")]
    pub(crate) abr_floor: (Option<FrameInput>, bool),
    /// Block type of the last coded granule (`temporal_post`, 16 §2.2; NORM at the start).
    prev_block: BlockType,
    /// Per-granule rate-control records (tests only).
    #[cfg(test)]
    pub log: Vec<GranuleLog>,
    /// Block types coded, in order (tests only).
    #[cfg(test)]
    pub blocks: Vec<BlockType>,
    /// 11 §2.6.11 (S-57, tests): every detector output with its granule and high-band
    /// flatness, before the guard.
    #[cfg(all(test, feature = "experiments"))]
    pub hf_probe: Vec<(u64, AttackInfo, [f32; 2])>,
    /// S-57 (tests): channel-granules whose C29 leg the guard dropped.
    #[cfg(all(test, feature = "experiments"))]
    pub hf_guarded: u32,
    /// Per coded granule: whether any channel used the `temporal_post` ratios (tests only).
    #[cfg(test)]
    pub post_used: Vec<bool>,
    /// (a3) `LongFloor` (13 §7.1): short (window, sfb) ratios of SHORT granules lowered by
    /// the fold, and all of them (tests only).
    #[cfg(test)]
    pub fold_tight: [u64; 2],
    /// Replaces the temporary flat mask of long blocks (tests only: experiments in
    /// `## 결과`).
    #[cfg(test)]
    pub mask_override: Option<fn(&Analysed, usize) -> [f32; rate::BANDS]>,
    /// E-05a experiment ①: the 09 §5.3 search without `b_prev` (always `R(gg0 + 4)`).
    #[cfg(test)]
    pub no_b_prev: bool,
    /// E-05b experiment: centre the hull window on the 09 §5.3 search result instead of
    /// the two-point start `gg1`.
    #[cfg(test)]
    pub hull_centre_search: bool,
    /// E-05b experiment: no window shift (`gg_c = gg1`).
    #[cfg(test)]
    pub hull_no_shift: bool,
    /// E-05b report (D-0092 ①): `gg1 − gg*` of budget-bound units (`gg*` = the 09 §5.3
    /// search at the unit budget, without `b_prev`), when `Some`.
    #[cfg(test)]
    pub hull_gg1_err: Option<Vec<i32>>,
    /// E-05a experiment ②: every `Iso` search's inputs, when `Some` (tests).
    #[cfg(test)]
    pub capture: Option<Vec<Capture>>,
}

/// Inputs of one gain search (tests: E-05a experiment ②, start models compared offline).
#[cfg(test)]
#[derive(Debug, Clone)]
pub struct Capture {
    /// The analysed granule/channel.
    pub an: Analysed,
    /// Its scalefactors.
    pub sfc: Scalefac,
    /// Start gain of `init`.
    pub gg0: u8,
    /// Budget.
    pub budget: u32,
    /// The band mask `init` judged with (sfb 21 weight applied).
    pub mask: [f32; MAX_BANDS],
    /// The closed-form initialisation.
    pub init: rate::Init,
}

/// What the E-02 search did on one granule/channel (tests only; `## 결과` statistics).
#[cfg(test)]
#[derive(Debug, Clone, Copy)]
pub struct GranuleLog {
    /// Budget `B` (part 2 + part 3).
    pub budget: u32,
    /// Bits at the model start point `gg1`, if measurable.
    pub r_at_gg1: Option<u32>,
    /// Quantisations of the search.
    pub quantizations: u32,
    /// The E-01 fallback ran.
    pub fallback: bool,
    /// Bits used (part 2 + part 3).
    pub used: u32,
    /// Bands with energy, Σ of their `10·log10(N_b/M_b)` under the flat mask, and how many
    /// have `N_b > M_b`.
    pub nmr: (u32, f64, u32),
    /// `scalefac_scale` was set.
    pub scale: bool,
    /// Part-2 bits.
    pub part2: u32,
    /// `preflag` was set (E-05d).
    pub preflag: bool,
    /// Block type.
    #[allow(dead_code)]
    pub block: BlockType,
    /// Bands with energy and a mask, and Σ of their `10·log10(N_b/M_b)` under the mask the
    /// search used (E-05a: band NMR of the model mask).
    pub nmr_mask: (u32, f64),
    /// The same over the long-block bands starting at or above 4 kHz (E-05c).
    pub nmr_mask_hi: (u32, f64),
    /// The same over the long-block bands starting in 1–2 kHz (E-05e, T-29 finding C).
    pub nmr_mask_mid: (u32, f64),
    /// Long blocks (E-10d): per long sfb the quantisation noise, the mask the search used
    /// and the part 3 bits (all 0 for short blocks and the flat paths).
    pub bands: BandLog,
    /// What bounds the granule (E-05a): 0 = the budget, 1 = the 8206 floor (the result is
    /// at it and has bits to spare), 2 = no energy.
    pub bound: u8,
}

/// Per long sfb noise, mask and part 3 bits of one coded granule/channel (tests, E-10d).
#[cfg(test)]
#[derive(Debug, Clone, Copy, Default)]
pub struct BandLog {
    /// Quantisation noise (MDCT domain, the units of the mask).
    pub noise: [f32; 22],
    /// Mask the search used.
    pub mask: [f32; 22],
    /// Part 3 bits.
    pub bits: [u32; 22],
}

/// [`BandLog`] of a long-block granule (zero for short blocks).
#[cfg(test)]
#[allow(clippy::needless_range_loop)] // b indexes bands of several arrays
fn band_log(x: &[f32; 576], g: &Granule, lay: Layout, mask: &[f32; rate::MAX_BANDS]) -> BandLog {
    let mut out = BandLog::default();
    if lay.is_short() || lay.bands() < 22 {
        return out;
    }
    let edges: [usize; 22] = core::array::from_fn(|b| lay.band(b).start);
    for b in 0..22 {
        let e = g.sfc.exponent(i32::from(g.gg), b);
        out.noise[b] = rate::band_noise_in(x, &g.ix, e, &lay, b);
        out.mask[b] = mask[b];
    }
    out.bits = crate::huffman::band_bits(&g.ix, &g.plan, lay.row, &edges);
    out
}

/// NMR statistics of a coded granule under the temporary flat mask (tests only).
#[cfg(test)]
#[allow(clippy::needless_range_loop)] // b indexes bands of several arrays
fn flat_nmr(x: &[f32; 576], g: &Granule, lay: Layout) -> (u32, f64, u32) {
    let an = Analysed::with_layout(x, lay);
    let mask = an.flat_mask();
    let (mut n, mut sum, mut over) = (0, 0.0, 0);
    for b in 0..lay.bands() {
        if an.energy[b] > 0.0 && mask[b] > 0.0 {
            let e = g.sfc.exponent(i32::from(g.gg), b);
            let noise = rate::band_noise_in(x, &g.ix, e, &lay, b);
            n += 1;
            sum += 10.0 * (f64::from(noise) / f64::from(mask[b])).max(1e-30).log10();
            over += u32::from(noise > mask[b]);
        }
    }
    (n, sum, over)
}

/// Band NMR under the mask `mask` of a coded granule/channel (tests, E-05a).
#[cfg(test)]
#[allow(clippy::needless_range_loop)] // b indexes bands of several arrays
#[allow(clippy::many_single_char_names)]
fn mask_nmr(
    x: &[f32; 576],
    g: &Granule,
    lay: Layout,
    an: &Analysed,
    mask: &[f32; rate::MAX_BANDS],
    fs: u32,
) -> ((u32, f64), (u32, f64), (u32, f64)) {
    let hi_line = line_at(4000, fs);
    let mid = line_at(1000, fs)..line_at(2000, fs);
    let (mut n, mut sum) = (0, 0.0);
    let (mut nh, mut sumh) = (0, 0.0);
    let (mut n_mid, mut sum_mid) = (0, 0.0);
    for b in 0..lay.bands() {
        if an.energy[b] > 0.0 && mask[b] > 0.0 {
            let e = g.sfc.exponent(i32::from(g.gg), b);
            let noise = rate::band_noise_in(x, &g.ix, e, &lay, b);
            let v = 10.0 * (f64::from(noise) / f64::from(mask[b])).max(1e-30).log10();
            n += 1;
            sum += v;
            if !lay.is_short() && lay.band(b).start >= hi_line {
                nh += 1;
                sumh += v;
            }
            if !lay.is_short() && mid.contains(&lay.band(b).start) {
                n_mid += 1;
                sum_mid += v;
            }
        }
    }
    ((n, sum), (nh, sumh), (n_mid, sum_mid))
}

/// G1 (12 §3.2.1, E-06h): the lines of the bands `z` marks set to 0 (`xh` in the coding
/// line order of `bt`), so every gain tried quantises them to 0.
pub(crate) fn zero_bands(xh: &mut [f32; 576], row: usize, bt: BlockType, z: &[bool; MAX_BANDS]) {
    let lay = Layout::new(row, bt, [0; 3]);
    for b in (0..lay.bands()).filter(|&b| z[b]) {
        xh[lay.band(b)].fill(0.0);
    }
}

/// First long line at or above `hz` (E-05c: band NMR above 4 kHz; E-05e: 1–2 kHz; tests
/// only).
#[cfg(test)]
fn line_at(hz: usize, fs: u32) -> usize {
    (hz * 1152).div_ceil(fs as usize)
}

/// Per granule/channel inputs of the rate control ([`FrameEncoder::prepare`]).
struct Prepared {
    lay: Layout,
    an: Analysed,
    mask: [f32; rate::MAX_BANDS],
    init: rate::Init,
    sfc: Scalefac,
}

/// The gain search's plan for one M/S frame (12 §3.2.1, E-06h): S2 weights (`Some` only
/// with a weighted `gain_ms_split`, [`GainMsSplit::weighted`]) and which units have
/// energy, the granules the v2 cap returns to the 09 §4 split (E-19), S1's shift and `r`
/// per granule, and whether G1 zeroes the 12 §2.3.1 bands. Units in coding order
/// `gr·2 + ch`.
///
/// The plan also keeps each unit's analysis (`an`, coding order, empty when no plan ran):
/// the gain search's [`FrameEncoder::fit`] takes it instead of analysing the same lines
/// again (E-23 — the same `Analysed`, so the same bytes).
///
/// [`GainMsSplit::weighted`]: crate::stereo::GainMsSplit::weighted
#[derive(Default)]
struct GainMsPlan {
    w: Option<[u64; 4]>,
    live: [bool; 4],
    #[cfg(feature = "experiments")]
    shift: Option<crate::stereo::MsBitShift>,
    #[cfg(feature = "experiments")]
    r: [Option<f64>; 2],
    zero: bool,
    an: Vec<Option<Analysed>>,
    /// v2 (`GainMsSplit::AudibleCapped`, [`crate::stereo::gain_ms_capped`]): granules
    /// that keep the 09 §4 split for both units.
    cap: [bool; 2],
    /// E-06i diagnosis (tests): per unit the audible lines (unweighted, also for S1) and
    /// their line-weighted mean `10·log10(E_b/M_b)` — reported only, never budgeted.
    #[cfg(test)]
    diag: [(u64, f64); 4],
}

impl GainMsPlan {
    /// S2's budget of unit `(gr, ch)` (12 §3.2.1: [`crate::stereo::audible_budget`] over
    /// the frame's `ngr·nch` units), or `None` where the 09 §4 split stands — no weighted
    /// split, or a granule the v2 cap returned to it.
    fn weighted_budget(&self, remaining: u32, gr: usize, ch: usize, n: [usize; 2]) -> Option<u32> {
        let w = self.w.as_ref().filter(|_| !self.cap[gr])?;
        let units = n[0] * n[1];
        Some(crate::stereo::audible_budget(
            remaining,
            &w[..units],
            &self.live[..units],
            gr * n[1] + ch,
        ))
    }

    /// The counters of this frame's plan into `st` (M/S frames only).
    fn count(&self, ngr: usize, st: &mut crate::stereo::GainMsStats) {
        if self.w.is_some() {
            st.granules += ngr as u64;
            st.capped += self.cap[..ngr].iter().filter(|&&c| c).count() as u64;
        }
    }

    /// Unit `u`'s analysis for [`FrameEncoder::fit`] (once), `None` when not kept.
    fn take_an(&mut self, u: usize) -> Option<Analysed> {
        self.an.get_mut(u).and_then(Option::take)
    }

    /// Whether S1 shifts this frame (always `false` without `experiments`).
    #[allow(clippy::unused_self)]
    const fn has_shift(&self) -> bool {
        #[cfg(feature = "experiments")]
        return self.shift.is_some();
        #[cfg(not(feature = "experiments"))]
        false
    }
}

/// One unit of a weighted M/S split as coded (tests, E-19 ③): the 09 §4 share `equal`, the
/// budget given, whether its granule was capped, and the inputs of `audible_budget`.
#[cfg(all(test, feature = "experiments"))]
#[derive(Debug, Clone, Copy)]
pub(crate) struct SplitRec {
    pub unit: usize,
    pub remaining: u32,
    pub equal: u32,
    pub budget: u32,
    pub capped: bool,
    pub w: [u64; 4],
    pub live: [bool; 4],
    pub n: usize,
}

/// A frame after the hybrid filterbank and lowpass, before rate control
/// ([`FrameEncoder::stage`]).
struct Staged {
    xr: [[[f32; 576]; 2]; 2],
    bt: [BlockType; 2],
    ratio_l: [[[f32; 22]; 2]; 2],
    ratio_s: [[[[f32; 13]; 3]; 2]; 2],
    /// `qthr/en` per granule, channel (L/R) and long sfb (14 §3.6; ∞ when off).
    ath_l: [[[f32; 22]; 2]; 2],
    /// [`Queued::strong`] per granule (10 §4.8.7 C31).
    #[cfg(feature = "experiments")]
    strong: [bool; 2],
}

/// Analysis and band mask of a gain-search granule/channel for the hole filling (14 §3.6).
type HolePrep = (Analysed, [f32; MAX_BANDS]);

/// A coded granule/channel ready for the side info and main data.
struct Granule {
    ix: [i32; 576],
    gg: u8,
    sfc: Scalefac,
    plan: HuffPlan,
}

impl Granule {
    fn bits(&self) -> u32 {
        self.sfc.part2 + self.plan.bits
    }
}

/// [`FrameEncoder::vbr_snapshot`].
#[derive(Clone, Copy)]
struct VbrSnapshot {
    stereo: StereoState,
    b_prev: [[Option<f32>; 2]; 2],
    gg_hist: [[Option<RateHist>; 2]; 2],
    gain_ms_stats: crate::stereo::GainMsStats,
    band: [BandState; 2],
    band_s: bool,
    ms_zero: [[[bool; MAX_BANDS]; 2]; 2],
    drift_hist: [[DriftRing; 2]; 2],
    lambda_prev: Option<f64>,
    last_lambda: f32,
    #[cfg(feature = "experiments")]
    guard: (crate::guard::GuardState, crate::guard::GuardStats),
    #[cfg(feature = "experiments")]
    ms_shadow: (StereoState, u64),
    /// S-71: the rule's counters and entry run (E-62: both builds) and the trace length.
    ms_corr: ((u64, u64), u32),
    #[cfg(feature = "experiments")]
    ms_corr_trace: usize,
    /// S-73: the guard's previous granule (E-73: both builds) and the class trace length.
    ms_guard: ((f32, bool), usize),
    #[cfg(feature = "experiments")]
    ms_diffuse_trace: usize,
}

impl FrameEncoder {
    /// Fresh state for `cfg`.
    #[allow(clippy::too_many_lines)] // one line per state field
    pub fn new(cfg: Config) -> Self {
        let ngr = usize::from(cfg.header.granules());
        Self {
            cfg,
            analysis: [Analysis::with(cfg.transform), Analysis::with(cfg.transform)],
            hybrid: [Hybrid::with(cfg.transform), Hybrid::with(cfg.transform)],
            #[cfg(test)]
            frame: 0,
            b_prev: [[None; 2]; 2],
            gg_hist: [[None; 2]; 2],
            #[cfg(feature = "experiments")]
            guard: crate::guard::GuardState::default(),
            #[cfg(feature = "experiments")]
            guard_stats: crate::guard::GuardStats::default(),
            #[cfg(feature = "experiments")]
            band_floor: (false, false, 0, 0, 0),
            energy_match: (0, 0),
            #[cfg(feature = "experiments")]
            vbr_ref_stats: (0, 0, 0),
            #[cfg(feature = "experiments")]
            vbr_ref_trace: rate::VbrRefTrace::default(),
            vbr_slow: ([None; 2], cfg.vbr_sep_factor()),
            #[cfg(feature = "experiments")]
            vbr_frame: 0,
            #[cfg(feature = "experiments")]
            ms_shadow: (StereoState::default(), 0),
            psy_tape: None,
            ms_corr: cfg.ms_corr,
            ms_corr_n: (0, 0),
            ms_corr_run: 0,
            #[cfg(feature = "experiments")]
            ms_corr_trace: None,
            ms_guard: cfg.ms_guard,
            #[cfg(feature = "experiments")]
            ms_guard_trace: None,
            ms_guard_prev: (0.0, false),
            ms_diffuse: cfg.ms_diffuse,
            #[cfg(feature = "experiments")]
            ms_diffuse_trace: None,
            vbr_gk_tilt: None,
            vbr_gk: (0, 0.0, 0),
            #[cfg(feature = "experiments")]
            vbr_gk_att: None,
            #[cfg(feature = "experiments")]
            vbr_gk_att_state: (0, 0, 0, 0),
            vbr_kf: cfg.vbr_kf,
            vbr_kf_state: (0, 0, 0, 0),
            vbr_hf_keep: None,
            hf_guard: ([BlockType::Normal; 2], 0, 0),
            gain_ms_stats: crate::stereo::GainMsStats::default(),
            #[cfg(all(test, feature = "experiments"))]
            split_log: None,
            lambda_prev: None,
            drift_hist: [[DriftRing::EMPTY; 2]; 2],
            ms_zero: [[[false; MAX_BANDS]; 2]; 2],
            band: [BandState::START; 2],
            band_s: false,
            #[cfg(test)]
            band_changes: [(0, 0, 0); 2],
            #[cfg(test)]
            band_audible: [(0, 0, 0); 2],
            #[cfg(test)]
            band_fresh: [true; 2],
            #[cfg(test)]
            band_nmr: Vec::new(),
            stereo: StereoState::default(),
            #[cfg(test)]
            lr_nmr: None,
            #[cfg(test)]
            hull_log: Vec::new(),
            psy: Self::psy_for(&cfg),
            detector: {
                let d = cfg.attack.detector(cfg.header.sample_rate_hz());
                [Detector::with(d), Detector::with(d)]
            },
            outer: outer::for_config(
                cfg.outer_layer(),
                cfg.channels,
                (cfg.blocks == BlockMode::Auto).then(|| cfg.attack.gates()),
                cfg.short_draw,
            ),
            last_lambda: 0.0,
            resv_full: true,
            forced_at: 0,
            hole_prep: None,
            count_only: false,
            repr_gr0: None,
            queue: VecDeque::with_capacity(Self::queue_cap(&cfg, ngr)),
            #[cfg(feature = "experiments")]
            normal: normal_plan::NormalCoder::for_config(&cfg),
            #[cfg(feature = "experiments")]
            iso: (0, [None, None]),
            #[cfg(feature = "experiments")]
            start: crate::start::StartState::new(
                cfg.start,
                cfg.header.sample_rate_hz(),
                u32::from(cfg.header.samples_per_frame()),
            ),
            #[cfg(all(test, feature = "experiments"))]
            start_log: Vec::new(),
            sdr: (crate::shortdraw::DrawState::default(), [0; 2]),
            #[cfg(feature = "experiments")]
            sdr_run: (false, false),
            #[cfg(feature = "experiments")]
            em_cf: (false, 0, 0),
            #[cfg(feature = "experiments")]
            em_dense: ([0; EM_DENSE_FRAMES as usize], 0, 0),
            em_low: false,
            sdr_stats: crate::shortdraw::DrawStats::default(),
            #[cfg(test)]
            sdr_log: Vec::new(),
            fed: 0,
            vbr_scale: cfg.vbr_scale(),
            vbr_direct: false,
            leq: None,
            #[cfg(feature = "experiments")]
            abr_floor: (None, false),
            prev_block: BlockType::Normal,
            #[cfg(test)]
            log: Vec::new(),
            #[cfg(test)]
            blocks: Vec::new(),
            #[cfg(all(test, feature = "experiments"))]
            hf_probe: Vec::new(),
            #[cfg(all(test, feature = "experiments"))]
            hf_guarded: 0,
            #[cfg(test)]
            post_used: Vec::new(),
            #[cfg(test)]
            fold_tight: [0; 2],
            #[cfg(test)]
            mask_override: None,
            #[cfg(test)]
            no_b_prev: false,
            #[cfg(test)]
            hull_centre_search: false,
            #[cfg(test)]
            hull_no_shift: false,
            #[cfg(test)]
            #[cfg(test)]
            hull_gg1_err: None,
            #[cfg(test)]
            capture: None,
        }
    }

    /// The block decider of [`BlockMode::Auto`] (tests: traces, 11 §8 ⑪ ⑬).
    #[cfg(test)]
    pub fn decider_mut(&mut self) -> Option<&mut (dyn BlockDecider + Send + 'static)> {
        self.outer.decider_mut()
    }

    /// Row of the scalefactor band tables (tests).
    #[cfg(test)]
    pub fn cfg_row(&self) -> usize {
        self.cfg.sfb_row
    }

    /// Most granules queued at once: a frame plus the look-ahead (design 11 §5).
    fn queue_cap(cfg: &Config, ngr: usize) -> usize {
        ngr + cfg.lookahead_granules() + 1
    }

    /// Heap bytes this coder reserves for `cfg` (queue and outer layer with its decider;
    /// the model separately).
    pub fn heap_bytes(cfg: &Config) -> usize {
        let ngr = usize::from(cfg.header.granules());
        Self::queue_cap(cfg, ngr) * core::mem::size_of::<Queued>()
            + outer::heap_bytes(cfg.outer_layer())
            + Self::normal_heap_bytes(cfg)
    }

    /// Heap bytes of [`Outer::Normal`]'s planning state (0 otherwise).
    fn normal_heap_bytes(cfg: &Config) -> usize {
        #[cfg(feature = "experiments")]
        if cfg.outer_layer() == Outer::Normal {
            return normal_plan::heap_bytes(cfg);
        }
        let _ = cfg;
        0
    }

    /// The psychoacoustic model `cfg` needs, if any: only the MPEG-1 `Iso` quantiser uses a
    /// band mask (LSF granules keep the E-01 quantiser until LSF scalefactors exist).
    pub fn psy_for(cfg: &Config) -> Option<Model> {
        if !cfg.uses_model() {
            return None;
        }
        let rate = cfg.header.sample_rate_hz();
        // `validate` refused flags at LSF rates (no rows in design 16), and LSF has no model.
        let model = if crate::EXPERIMENTS {
            cfg.psy_model
        } else {
            PsyModel::Iso
        };
        match model {
            PsyModel::Iso => Psy::new(rate, cfg.channels).map(|mut p| {
                p.set_flags(cfg.psy_flags);
                if crate::EXPERIMENTS && cfg.hole_fill != HfHoleFill::Off {
                    p.setup.enable_ath_ratio();
                }
                if let Some(c) = cfg.pm_cap {
                    // `validate` admitted the cap only with `pred_mdct` on this model.
                    let _ = p.set_pm_cap(c);
                }
                #[cfg(feature = "experiments")]
                if let Some(g) = cfg.pm_gate {
                    let _ = p.set_pm_gate(g);
                }
                // 16 §4.2.1 (S-59): the ISO-floor ratios only matter under a cap.
                #[cfg(feature = "experiments")]
                let guard_h = cfg.hf_cap_guard_h;
                #[cfg(not(feature = "experiments"))]
                let guard_h = 0u8;
                if cfg.hf_cap_guard.is_some() && cfg.psy_flags.ath_shape != crate::AthShape::Table {
                    p.set_iso_floor(match guard_h {
                        0 => crate::AthShape::Table,
                        h => crate::AthShape::HfCap(h),
                    });
                }
                // 11 §2.6.11 (S-57): the high-band flatness only matters to the guard.
                #[cfg(feature = "experiments")]
                if cfg.hf_tonal_guard.is_some_and(|g| g.needs_sfm()) {
                    let _ = p.set_hf_sfm();
                }
                if let Some(t) = &mut p.tone {
                    t.transform = cfg.transform;
                }
                Model::Iso(p)
            }),
            PsyModel::Fast => {
                // Every granule between the newest pushed and the oldest queued, plus one.
                let ring = Self::queue_cap(cfg, usize::from(cfg.header.granules())) + 1;
                FastPsy::new(rate, cfg.channels, cfg.fast_energy, ring).map(|mut f| {
                    f.transform = cfg.transform;
                    f.set_flags(cfg.psy_flags);
                    if crate::EXPERIMENTS && cfg.hole_fill != HfHoleFill::Off {
                        f.setup.enable_ath_ratio();
                    }
                    Model::Fast(f)
                })
            }
        }
    }

    /// Feed one frame of interleaved input (`pcm`; missing samples and non-finite ones
    /// count as 0).
    pub fn feed(&mut self, pcm: &[f32]) {
        let nch = self.cfg.channels;
        for gr in 0..usize::from(self.cfg.header.granules()) {
            let mut g = [[0.0f32; 576]; 2];
            for (ch, x) in g.iter_mut().enumerate().take(nch) {
                *x = core::array::from_fn(|i| {
                    let v = pcm.get((gr * 576 + i) * nch + ch).copied().unwrap_or(0.0);
                    if v.is_finite() {
                        v
                    } else {
                        0.0
                    }
                });
            }
            self.feed_granule(&g);
        }
    }

    /// Feed one granule of silence (end of stream: the look-ahead past the last frame).
    pub fn feed_zero_granule(&mut self) {
        // A local array: a `&[[0.0; 576]; 2]` literal is promoted to a 4.5 KiB `.rodata`
        // constant (E-57, T-160 candidate 1).
        let z = [[0.0f32; 576]; 2];
        self.feed_granule(&z);
    }

    /// Frames fed so far (whole frames).
    pub fn fed_frames(&self) -> u64 {
        self.fed / u64::from(self.cfg.header.granules())
    }

    /// Whether the oldest queued frame has all its block types.
    pub fn ready(&self) -> bool {
        let ngr = usize::from(self.cfg.header.granules());
        #[cfg(feature = "experiments")]
        if self.normal.is_some() {
            return self.normal_ready();
        }
        self.queue.len() >= ngr
            && self
                .queue
                .iter()
                .take(ngr)
                .all(|q| q.block.is_some() && q.modelled)
    }

    /// The psychoacoustic model (tests).
    #[cfg(test)]
    pub(crate) fn psy_model(&self) -> Option<&Model> {
        self.psy.as_ref()
    }

    /// The analysis output of one granule per channel (zero for a missing channel).
    ///
    /// Task E-56 ⓑ: built in place (no zero fill first); each channel's analysis runs on its
    /// own state, so doing all channels before the models changes nothing.
    fn analyse(&mut self, g: &[[f32; 576]; 2]) -> [GranuleSubbands; 2] {
        let nch = self.cfg.channels;
        let an = &mut self.analysis;
        core::array::from_fn(|ch| {
            if ch < nch {
                core::array::from_fn(|t| {
                    let slot: [f32; 32] = core::array::from_fn(|j| g[ch][32 * t + j]);
                    an[ch].slot(&slot)
                })
            } else {
                [[0.0; 32]; 18]
            }
        })
    }

    /// Analysis, model, detector and decider of one granule (design 11 §2–§5).
    #[allow(clippy::needless_range_loop)] // ch indexes the input, the queue entry and info
    fn feed_granule(&mut self, g: &[[f32; 576]; 2]) {
        let nch = self.cfg.channels;
        let sub = self.analyse(g);
        let mut q = Queued::with_sub(sub);
        q.g = self.fed;
        // S-70 (17 §10.18.2 (가)): 0 when a replaying tape filled the model fields.
        let run = self.model_channels(&mut q);
        for ch in 0..run {
            let set = |q: &mut Queued, out: &PsyOut| {
                q.ratio_l[ch] = out.ratio_l;
                q.ratio_s[ch] = out.ratio_s;
                q.ratio_post[ch] = out.ratio_post;
                q.pe[ch] = out.pe;
                if let Some(a) = out.ath_ratio_l {
                    q.ath_l[ch] = a;
                }
                if let (Some(l), Some(s)) = (out.ratio_l_iso, out.ratio_s_iso) {
                    q.iso[ch] = Some((l, s));
                }
                #[cfg(feature = "experiments")]
                (q.hf_sfm[ch] = out.hf_sfm.unwrap_or([0.0; 2]));
            };
            match &mut self.psy {
                // Same granule: the model's windows are centred on this MDCT block (06 §3 a).
                Some(Model::Iso(psy)) if psy.lag() == 0 => set(&mut q, &psy.granule(ch, &g[ch])),
                // 16 §1.2–§1.3 (E-10b): the MDCT tonality of the previous granule needs this
                // one's analysis MDCT (MDST estimate) — as the fast model's estimate below.
                // The model holds a tonality estimate only where it is live (`Tonality::live`).
                Some(Model::Iso(psy)) => {
                    psy.push(ch, self.fed, &q.sub[ch], &g[ch]);
                    q.modelled = false;
                    if let Some(prev) = self.queue.back_mut() {
                        debug_assert_eq!(prev.g + 1, self.fed);
                        set(prev, &psy.granule_lagged(ch, prev.g));
                        if ch + 1 == nch {
                            prev.modelled = true;
                        }
                    }
                }
                Some(Model::Fast(fast)) if crate::EXPERIMENTS => {
                    fast.push(ch, self.fed, &q.sub[ch]);
                    if fast.lag() == 0 {
                        set(&mut q, &fast.long(ch, self.fed));
                    } else {
                        // The MDST estimate of the previous granule needs this one (15 §2.2):
                        // its entry is still queued (not `modelled`, so not coded yet).
                        q.modelled = false;
                        if let Some(prev) = self.queue.back_mut() {
                            debug_assert_eq!(prev.g + 1, self.fed);
                            set(prev, &fast.long(ch, prev.g));
                            if ch + 1 == nch {
                                prev.modelled = true;
                            }
                        }
                    }
                }
                // Without `experiments` neither branch above exists (no lag, no fast model).
                Some(_) | None => {}
            }
        }
        self.tape_record(&q); // S-70 · E-59: a recording pass keeps the model output
        self.fed += 1;
        match self.cfg.blocks {
            BlockMode::Long => q.block = Some(BlockType::Normal),
            BlockMode::Forced(seq) => {
                q.block = Some(fixed_block(seq, self.forced_at));
                self.forced_at += 1;
            }
            BlockMode::Auto => {}
        }
        let mut info = [AttackInfo::NONE; 2];
        let mut have = false;
        if self.cfg.blocks == BlockMode::Auto {
            for ch in 0..nch {
                if let Some(a) = self.detector[ch].granule(&q.sub[ch]) {
                    info[ch] = a;
                    have = true;
                }
            }
        }
        self.queue.push_back(q);
        #[cfg(feature = "experiments")]
        self.hf_tonal_guard(have, &mut info);
        // 10 §4.8.7 C31 (S-51): the info is of the previous granule (as below).
        #[cfg(feature = "experiments")]
        if let (true, Some(t)) = (
            have,
            crate::attack::draw_gate_of_db(self.cfg.short_draw_gate),
        ) {
            let n = self.queue.len();
            self.queue[n - 2].strong = info[..nch]
                .iter()
                .any(|a| a.gate_post > 0.0 && (a.pre_gate_passes(t) || a.pre_gate_hf_passes(t)));
        }
        #[cfg(feature = "experiments")]
        if self.normal.is_some() {
            self.normal_push(have.then_some(info));
            return;
        }
        if have {
            // The info is of the previous granule, the second newest in the queue.
            let pe = self.queue[self.queue.len() - 2].pe;
            self.outer.push_granule(&GranuleInfo { attack: info, pe });
            while let Some(bt) = self.outer.pop_block() {
                if let Some(q) = self.queue.iter_mut().find(|q| q.block.is_none()) {
                    q.block = Some(bt);
                }
            }
        }
    }

    /// S-70 (17 §10.18.2 (가)): the channels the model runs on for `q` — 0 when a replaying
    /// tape has filled `q`'s model fields, else all.
    fn model_channels(&mut self, q: &mut Queued) -> usize {
        if self.tape_replay(q) {
            return 0;
        }
        self.cfg.channels
    }

    /// S-70 (17 §10.18.2 (가)): on a replaying tape, fill `q`'s model fields from it
    /// (`true`: the model is not run for this granule).
    fn tape_replay(&mut self, q: &mut Queued) -> bool {
        let nch = self.cfg.channels;
        let Some(t) = self.psy_tape.as_mut().filter(|t| !t.record) else {
            return false;
        };
        for ch in 0..nch {
            #[allow(clippy::cast_possible_truncation)] // a stream's granules fit usize
            let i = nch * q.g as usize + ch;
            #[cfg(feature = "experiments")]
            if !t.min {
                t.full.get(i).unwrap_or(&PsyRec::ZERO).put(q, ch);
                continue;
            }
            q.pe[ch] = t.get_pe(i);
            #[cfg(feature = "experiments")]
            (q.hf_sfm[ch] = t.get_hf(i));
        }
        true
    }

    /// S-70: on a recording tape, keep the model output of the granule just modelled — `q`,
    /// or the previous granule on a lagged model.
    fn tape_record(&mut self, q: &Queued) {
        let nch = self.cfg.channels;
        let lagged = matches!(&self.psy, Some(Model::Iso(p)) if p.lag() != 0);
        let e = if lagged { self.queue.back() } else { Some(q) };
        let Some(t) = self.psy_tape.as_mut().filter(|t| t.record) else {
            return;
        };
        let Some(e) = e.filter(|e| e.modelled) else {
            return;
        };
        #[allow(clippy::cast_possible_truncation)] // a stream's granules fit usize
        let base = nch * e.g as usize;
        #[cfg(feature = "experiments")]
        if !t.min {
            if t.full.len() < base + nch {
                t.full.resize(base + nch, PsyRec::ZERO);
            }
            for ch in 0..nch {
                t.full[base + ch] = PsyRec::of(e, ch);
            }
            return;
        }
        for ch in 0..nch {
            t.put_model(
                base + ch,
                e.pe[ch],
                #[cfg(feature = "experiments")]
                e.hf_sfm[ch],
            );
        }
    }

    /// 11 §2.6.11 (S-57): the C29 tonal guard on the detector output `info` — it is of the
    /// previous granule (the second newest in the queue, as in [`Self::feed_granule`]), and
    /// so is the flatness it reads; nothing else of any granule is read.
    #[cfg(feature = "experiments")]
    fn hf_tonal_guard(&mut self, have: bool, info: &mut [AttackInfo; 2]) {
        if !have {
            return;
        }
        let n = self.queue.len();
        let sfm = self.queue[n - 2].hf_sfm;
        let nch = self.cfg.channels;
        #[cfg(test)]
        for ch in 0..nch {
            self.hf_probe.push((self.queue[n - 2].g, info[ch], sfm[ch]));
        }
        let Some(gd) = self.cfg.hf_tonal_guard else {
            return;
        };
        for ch in 0..nch {
            if gd.drops(&info[ch], sfm[ch]) {
                info[ch].gate_post_hf = 0.0;
                #[cfg(test)]
                {
                    self.hf_guarded += 1;
                }
            }
        }
    }

    /// Band layout, analysis, mask, closed-form scalefactors and their representation of one
    /// granule/channel (`xh` in Huffman order, `x` in subband order) — 09 §5.1–§5.2, §5.4.
    fn prepare(
        &self,
        xh: &[f32; 576],
        x: &[f32; 576],
        bt: BlockType,
        ratio: Option<(&[f32; 22], &[[f32; 13]; 3])>,
    ) -> Prepared {
        let (an, mask) = self.band_mask(xh, x, bt, ratio);
        Self::prepare_masked(an, mask, self.init_cost(), self.cap_bt(bt))
    }

    /// [`FrameEncoder::cap`] with 09 §6.10.3 C28 (S-47): a SHORT granule takes
    /// `quant_shape_short` when set (gain search path only — the hull paths keep `cap`).
    fn cap_bt(&self, bt: BlockType) -> InitRule {
        #[cfg(feature = "experiments")]
        if let (BlockType::Short, Some(k)) = (bt, self.cfg.quant_shape_short) {
            return if k >= 8 {
                InitRule::Mask
            } else {
                InitRule::Shaped(k)
            };
        }
        #[cfg(not(feature = "experiments"))]
        let _ = bt;
        self.cap()
    }

    /// How the closed-form initialisation runs: 09 §5.2, the 09 §6.5.3 scalefactor-cap
    /// shift (`sf_cap = Lower`, E-05h) or the 09 §6.10 shaping (`quant_shape`, E-14; the
    /// two are never set together — `validate`).
    fn cap(&self) -> InitRule {
        // 09 §6.10.1 (E-14b): never together with a `quant_shape` other than `Mask`.
        #[cfg(feature = "experiments")]
        if let Some(h) = self.cfg.quant_shape_hi {
            return InitRule::Grouped(h);
        }
        if let Some(k) = self.cfg.quant_shape.eighths().filter(|&k| k < 8) {
            return InitRule::Shaped(k);
        }
        match self.cfg.sf_cap.l_max() {
            Some(l) if crate::EXPERIMENTS => InitRule::Capped(l),
            _ => InitRule::Mask,
        }
    }

    /// The sfb 21 cost the closed-form initialisation judges with (16 §6.2): the gain search
    /// path's weight; the hull path weights the hull points instead (weight 1 here).
    fn init_cost(&self) -> rate::Sfb21Cost {
        if !crate::EXPERIMENTS || self.cfg.quant_search == QuantSearch::Gain {
            self.cfg.sfb21_cost()
        } else {
            rate::Sfb21Cost::ONE
        }
    }

    /// Layout, analysis and band mask of one granule/channel (the first half of
    /// [`FrameEncoder::prepare`]; the M/S decision reads the L/R masks, 12 §2.3).
    fn band_mask(
        &self,
        xh: &[f32; 576],
        x: &[f32; 576],
        bt: BlockType,
        ratio: Option<(&[f32; 22], &[[f32; 13]; 3])>,
    ) -> (Analysed, [f32; MAX_BANDS]) {
        let row = self.cfg.sfb_row;
        let short = bt == BlockType::Short;
        let sbg = if short {
            rate::subblock_gains(x)
        } else {
            [0; 3]
        };
        let lay = Layout::new(row, bt, sbg);
        let an = Analysed::with_layout(xh, lay);
        // 09 §5.1 / 11 §7.1: M_b = ratio_b · E_b (long band 21 uses band 20's ratio; short
        // band 3s + w uses window w's sfb s ratio, sfb 12 that of sfb 11).
        let model = |an: &Analysed| -> [f32; rate::MAX_BANDS] {
            ratio.map_or_else(
                || an.flat_mask(),
                |(rl, rs)| {
                    core::array::from_fn(|b| {
                        let r = if short {
                            rs[b % 3][(b / 3).min(12)]
                        } else if b < rate::BANDS {
                            rl[b]
                        } else {
                            0.0
                        };
                        r * an.energy[b]
                    })
                },
            )
        };
        #[cfg(not(test))]
        let mask = model(&an);
        #[cfg(test)]
        let mask = match self.mask_override {
            Some(m) if !short => {
                let m = m(&an, row);
                core::array::from_fn(|b| if b < rate::BANDS { m[b] } else { 0.0 })
            }
            _ => model(&an),
        };
        // 11 §7.2.1 (S-50, C30 ②): window gains from the noise targets — the mask and
        // the band energies do not depend on `sbg`, only the layout is rebuilt.
        // C30 ②b (the 96 segment's default since E-26) is read in every build.
        #[cfg(feature = "experiments")]
        let target = self.cfg.sbg_target;
        #[cfg(not(feature = "experiments"))]
        let target = false;
        if short && (target || self.cfg.sbg_pre_boost != 0) {
            #[cfg(feature = "experiments")]
            let mut sbg = if target {
                rate::subblock_gains_target(&an, &mask)
            } else {
                an.lay.sbg
            };
            #[cfg(not(feature = "experiments"))]
            let mut sbg = an.lay.sbg;
            rate::boost_pre_windows(&mut sbg, x, self.cfg.sbg_pre_boost);
            let an = Analysed::with_layout(xh, Layout::new(row, bt, sbg));
            return (an, mask);
        }
        (an, mask)
    }

    /// [`FrameEncoder::band_mask`]'s layout and band energies `E_b` only (no `a`, `Σh` or
    /// mask): the S2 plan's input where `fit` takes the flat branch (E-24). The sums are
    /// [`Analysed::with_layout`]'s, in the same order.
    fn band_energy(
        &self,
        xh: &[f32; 576],
        x: &[f32; 576],
        bt: BlockType,
    ) -> (Layout, [f32; MAX_BANDS]) {
        let sbg = if bt == BlockType::Short {
            rate::subblock_gains(x)
        } else {
            [0; 3]
        };
        let lay = Layout::new(self.cfg.sfb_row, bt, sbg);
        (lay, rate::band_energies(xh, &lay))
    }

    /// The second half of [`FrameEncoder::prepare`] with a given mask (M/S frames: the
    /// M·S mask of 12 §2.3).
    fn prepare_masked(
        an: Analysed,
        mask: [f32; MAX_BANDS],
        w21: rate::Sfb21Cost,
        cap: InitRule,
    ) -> Prepared {
        let row = an.lay.row;
        let short = an.lay.is_short();
        let sbg = an.lay.sbg;
        let lay = an.lay;
        let m21 = w21.init_mask(&lay, &mask);
        let init = match cap {
            InitRule::Capped(l) if crate::EXPERIMENTS => rate::init_capped(&an, &m21, row, Some(l)),
            // 09 §6.10 (E-14): once, before the gain search.
            InitRule::Shaped(k) => rate::init_shaped(&an, &m21, row, k),
            #[cfg(feature = "experiments")]
            InitRule::Grouped(h) => rate::init_grouped(&an, &m21, row, h),
            _ => rate::init(&an, &m21, row),
        };
        let sfc = represent_init(&init, row, short, sbg);
        Prepared {
            lay,
            an,
            mask,
            init,
            sfc,
        }
    }

    /// Rate and LSF flag of the reference model's tables, if a reference model runs (E-16
    /// test ④).
    #[cfg(test)]
    pub(crate) fn psy_tables(&self) -> Option<(u32, bool)> {
        match &self.psy {
            Some(Model::Iso(p)) => Some((p.setup.t.rate, p.setup.t.lsf)),
            _ => None,
        }
    }

    /// Write part 2 of a granule/channel: LSF codes on the 19 §3 L1 path (E-16), else the
    /// MPEG-1 layout (the flat quantiser's all-zero representation writes nothing in both).
    fn write_part2<S: huffman::Sink>(&self, s: &mut S, sfc: &Scalefac) {
        if self.cfg.lsf_gain() {
            crate::lsf::write_part2(s, sfc);
            return;
        }
        rate::write_part2(s, sfc);
    }

    /// Fit one granule/channel (`x` in subband order, block type `bt`) into `budget` bits
    /// (part 2 + part 3). The model ratios give the band mask when the model runs; `mask`
    /// replaces it (M/S frames, 12 §2.3).
    #[allow(clippy::too_many_lines, clippy::too_many_arguments)] // one path, test logging
    fn fit(
        &mut self,
        x: &[f32; 576],
        ch: usize,
        budget: u32,
        bt: BlockType,
        ratio: Option<(&[f32; 22], &[[f32; 13]; 3])>,
        mask: Option<&[f32; MAX_BANDS]>,
        zero: Option<&[bool; MAX_BANDS]>,
        an: Option<Analysed>,
    ) -> Granule {
        let row = self.cfg.sfb_row;
        let short = bt == BlockType::Short;
        self.hole_prep = None;
        #[allow(unused_mut)]
        let mut xh = if short { reorder_short(x, row) } else { *x };
        // G1 (12 §3.2.1 (ii), E-06h): the bands 12 §2.3.1 zeroed are coded zero at every gain
        // tried — their lines are 0 before the analysis, so they are also `zero_b` of `init`
        // (no energy: sf 0, out of `ē`, 12 §3.2.1 (i)). `subblock_gain` still reads `x`.
        if let Some(z) = zero {
            zero_bands(&mut xh, row, bt, z);
        }
        let flat = |xh: &[f32; 576]| {
            let c = fit_granule(xh, budget, row, bt);
            Granule {
                ix: c.ix,
                gg: c.global_gain,
                sfc: Scalefac::ZERO,
                plan: c.plan,
            }
        };
        if self.cfg.rate == Quantiser::Flat
            || (self.cfg.header.version.is_lsf() && !self.cfg.lsf_gain())
        {
            let g = flat(&xh);
            #[cfg(test)]
            self.log.push(GranuleLog {
                budget,
                r_at_gg1: None,
                quantizations: 8,
                fallback: false,
                used: g.bits(),
                nmr: flat_nmr(&xh, &g, Layout::new(row, bt, [0; 3])),
                scale: false,
                part2: 0,
                preflag: false,
                block: bt,
                nmr_mask: (0, 0.0),
                nmr_mask_hi: (0, 0.0),
                nmr_mask_mid: (0, 0.0),
                bands: BandLog::default(),
                bound: 0,
            });
            return g;
        }
        let Prepared {
            lay,
            an,
            mask,
            init,
            sfc,
        } = match mask {
            None if self.vbr_scale.is_none() => self.prepare(&xh, x, bt, ratio),
            // 17 §10.5: VBR scales the whole mask `M' = 2^{L/1024}·M` after it is made.
            None => {
                let (an, m) = self.band_mask(&xh, x, bt, ratio);
                Self::prepare_masked(
                    an,
                    self.vbr_masked(m, bt, ch),
                    self.init_cost(),
                    self.cap_bt(bt),
                )
            }
            Some(m) => Self::prepare_masked(
                an.unwrap_or_else(|| self.band_mask(&xh, x, bt, ratio).0),
                self.vbr_masked(*m, bt, ch),
                self.init_cost(),
                self.cap_bt(bt),
            ),
        };
        // VBR first pass (17 §10.5, E-11a implementation choice): a band under the scaled
        // mask (`zero_b` of `init`) is coded zero, as G1 does (its lines are 0 before the
        // analysis). Without this, the bands `M'` gives up are still quantised at `gg0` — a
        // step finer than their target once a coarser band has left `ē` — and the frame bits
        // rise with `L` on side channels (journal 2026-11-11: near-mono V2 → V3 +2 %).
        let (an, init, sfc) = if self.vbr_direct && init.zero[..lay.bands()].iter().any(|&z| z) {
            zero_bands(&mut xh, row, bt, &init.zero);
            let p = Self::prepare_masked(
                Analysed::with_layout(&xh, lay),
                mask,
                self.init_cost(),
                self.cap_bt(bt),
            );
            (p.an, p.init, p.sfc)
        } else {
            (an, init, sfc)
        };
        // 09 §6.9 (E-05j, measurement only): the Annex C loops on the same analysis, mask
        // and budget as the gain search (ⓐ ⓔ).
        #[cfg(feature = "experiments")]
        if let QuantSearch::IsoLoop(parts) = self.cfg.quant_search {
            return self.fit_iso(&xh, ch, budget, &an, &mask, parts, &flat);
        }
        #[cfg(not(test))]
        let _ = (lay, mask);
        let k = usize::from(short);
        // 14 §3.2.3 C38 (S-54): the 'band off' floor of the high bands — the M unit of an
        // M/S frame or either unit of an L/R frame, long granules, under the bit guard.
        #[cfg(feature = "experiments")]
        let (init, sfc) = match self.cfg.band_floor {
            Some(f) if !short && self.band_floor.1 && (ch == 0 || !self.band_floor.0) => {
                let mut init = init;
                let k = match self.cap_bt(bt) {
                    InitRule::Shaped(k) => k,
                    _ => 8,
                };
                let c = rate::band_floor(&an, &mask, &mut init, f, k);
                self.band_floor.2 += u64::from(c.kept);
                self.band_floor.3 += u64::from(c.candidates);
                self.band_floor.4 += u64::from(c.scaled);
                let sfc = if c.kept > 0 || c.scaled {
                    represent_init(&init, row, short, an.lay.sbg)
                } else {
                    sfc
                };
                (init, sfc)
            }
            _ => (init, sfc),
        };
        // 09 §6.13.1 C39 (S-55): the gain–scalefactor shift before the gain search (both
        // builds since E-31).
        let (init, sfc) = if self.cfg.gg_shift > 0 && !short {
            let mut init = init;
            rate::gg_sf_shift(&an, &mut init, self.cfg.gg_shift);
            let sfc = represent_init(&init, row, short, an.lay.sbg);
            (init, sfc)
        } else {
            (init, sfc)
        };
        // 17 §10.12 C44 (S-60): the reference of the VBR gain, first (direct) pass only (both
        // builds since E-47 — the V4·V6 default).
        let (init, sfc) = if self.vbr_direct && self.cfg.vbr_ref != rate::VbrRef::Max {
            let mut init = init;
            let k = match self.cap_bt(bt) {
                InitRule::Shaped(k) => k,
                _ => 8,
            };
            let ex = match self.cfg.vbr_ref {
                rate::VbrRef::Loop(t) => rate::loop_excess(&an, &init).map(|e| (e, t)),
                _ => None,
            };
            let cap = self.dense_cap(ch, short, ex);
            let lines = self.vbr_kf.map(|_| rate::coded_lines(&an, &init));
            let d = rate::vbr_reference_capped(&an, &mut init, self.cfg.vbr_ref, k, cap);
            if let Some(n) = lines {
                // 17 §10.12.2 (S-68): `3d/16` bit per coded line taken off (d > 0 coarser).
                self.vbr_kf_state.0 += 3 * i64::from(d) * i64::from(n);
            }
            #[cfg(feature = "experiments")]
            {
                self.vbr_ref_stats.0 += 1;
                self.vbr_ref_stats.1 += u64::from(d != 0);
                self.vbr_ref_stats.2 += i64::from(d);
                self.vbr_ref_trace.record(an.lay.is_short(), d, ex);
            }
            let sfc = if d == 0 {
                sfc
            } else {
                represent_init(&init, row, short, an.lay.sbg)
            };
            (init, sfc)
        } else {
            (init, sfc)
        };
        // 09 §6.12.2 C24 (E-17): the scalefactors raised once from the band summaries and
        // the previous granule's `Δ_prev`, before the gain search (which only reads them).
        #[cfg(feature = "experiments")]
        let (init, sfc, ghat) = match self.cfg.overflow_guard {
            Some(og) => {
                let bands = crate::guard::BandSummary::of(&an);
                let out = crate::guard::overflow_guard(
                    &init,
                    &bands,
                    self.guard.delta[ch][k],
                    og.tau_e,
                    budget,
                );
                self.guard_stats.run(&out);
                let init = rate::Init { sf: out.sf, ..init };
                let sfc = represent_init(&init, row, short, an.lay.sbg);
                (init, sfc, Some(out.ghat))
            }
            None => (init, sfc, None),
        };
        #[cfg(test)]
        let m21 = self.init_cost().init_mask(&lay, &mask);
        #[cfg(test)]
        if let Some(c) = &mut self.capture {
            c.push(Capture {
                an: an.clone(),
                sfc,
                gg0: init.gg0,
                budget,
                mask: m21,
                init,
            });
        }
        let search = if crate::EXPERIMENTS {
            self.cfg.gg_search
        } else {
            GgSearch::Smallest
        };
        let f = match search {
            // 17 §10.5: VBR reads `gg = gg0(M')` (searched upward only past 4095 bits).
            _ if self.vbr_direct => rate::search_gg_vbr(&an, &sfc, init.gg0, budget, row),
            GgSearch::Smallest => {
                #[cfg(test)]
                if self.no_b_prev {
                    self.b_prev[ch][k] = None;
                }
                rate::search_gg(&an, &sfc, init.gg0, budget, self.b_prev[ch][k], row)
            }
            GgSearch::Fast(fast) => {
                let (f, next) = rate::search_gg_fast(
                    &an,
                    &sfc,
                    init.gg0,
                    budget,
                    self.gg_hist[ch][k],
                    fast,
                    row,
                );
                self.gg_hist[ch][k] = if f.fallback { None } else { next };
                f
            }
        };
        #[cfg(feature = "experiments")]
        if let Some(ghat) = ghat {
            // 09 §6.12.5 ④: the search left the scalefactors as the guard set them.
            #[cfg(any(test, debug_assertions))]
            assert!(f.fallback || f.sfc == sfc || f.sfc == Scalefac::ZERO);
            let silent = init.zero[..an.lay.bands()].iter().all(|&z| z);
            let done = (!f.fallback && !silent).then_some(f.gg);
            self.guard.update(ch, k, init.gg0, done);
            if let Some(gg) = done {
                self.guard_stats.prediction(ghat, gg);
            }
        }
        // 17 §10.7 ★ (E-11c): the ABR λ₀ sample of a CBR unit — the noise target whose `gg0`
        // is the gain the search settled on (a silent unit has no target).
        if let Some((v, n)) = self.leq.as_mut() {
            if !f.fallback && *n < v.len() && !init.zero[..an.lay.bands()].iter().all(|&z| z) {
                v[*n] = crate::abr::L_PER_GG * (i32::from(f.gg) - i32::from(init.gg0));
                *n += 1;
            }
        }
        let g = if f.fallback {
            self.b_prev[ch][k] = None;
            flat(&xh)
        } else {
            self.b_prev[ch][k] = f.slope.or(self.b_prev[ch][k]);
            let mut g = Granule {
                ix: f.ix,
                gg: f.gg,
                sfc: f.sfc,
                plan: f.plan,
            };
            // 14 §3.6 (E-08d): the hole filling comes between the search and `sf_repr`; the
            // caller runs both ([`FrameEncoder::fill_gain`]). 09 §6.5.2 (E-05h): the caller
            // smooths granule 1 last, with the same analysis and mask.
            let hole = crate::EXPERIMENTS && self.cfg.hole_fill != HfHoleFill::Off && !short;
            // E-21: `sf_smooth`/`sf_repr` run without the feature too (the RateTable 128 segment).
            let keep = hole || self.cfg.sf_smooth != SfSmooth::Off;
            if keep && !short {
                self.hole_prep = Some(Box::new((an.clone(), mask)));
            }
            // 09 §6.5.1: once, at the gain the search settled on (the saving goes to the
            // next unit / the reservoir; the gain is not searched again).
            if let Some(set) = self.cfg.sf_repr.filter(|_| !hole) {
                let gg = i32::from(g.gg);
                let gr0 = self.repr_gr0.as_ref();
                if let Some(c) =
                    sfrepr::choose(&an, gg, &g.sfc, &g.ix, &g.plan, set, Count::Simple, gr0)
                {
                    g.ix = c.ix;
                    g.sfc = c.sfc;
                    g.plan = c.plan;
                }
            }
            // 09 §6.13.2 C40 (S-55): energy-matched rounding of the high bands, inside the
            // granule's budget (the bit guard keeps the longest prefix that fits).
            if self.cfg.energy_match > 0 && !short && !hole && !self.em_frame_off() {
                self.energy_match_granule(&an, &mut g, budget, row);
            }
            g
        };
        #[cfg(test)]
        let nmr = if f.fallback {
            ((0, 0.0), (0, 0.0), (0, 0.0))
        } else {
            mask_nmr(&xh, &g, lay, &an, &mask, self.cfg.header.sample_rate_hz())
        };
        #[cfg(test)]
        self.log.push(GranuleLog {
            budget,
            r_at_gg1: f.r_at_gg1,
            quantizations: f.quantizations,
            fallback: f.fallback,
            used: g.bits(),
            nmr: flat_nmr(
                &xh,
                &g,
                if f.fallback {
                    Layout::new(row, bt, [0; 3])
                } else {
                    lay
                },
            ),
            scale: g.sfc.scale,
            part2: g.sfc.part2,
            preflag: g.sfc.preflag,
            block: bt,
            nmr_mask: nmr.0,
            nmr_mask_hi: nmr.1,
            nmr_mask_mid: nmr.2,
            bands: if f.fallback {
                BandLog::default()
            } else {
                band_log(&xh, &g, lay, &mask)
            },
            bound: if an.a.iter().all(|&v| v == 0.0) {
                2
            } else {
                u8::from(!f.fallback && i32::from(f.gg) <= rate::over_floor(&an, &sfc))
            },
        });
        g
    }

    /// 09 §6.13.2 C40 (S-55): add the ±1 lines of [`rate::energy_match_lines`] — the longest
    /// prefix (in that order) whose Huffman plan keeps `part2 + part3 ≤ budget`.
    fn energy_match_granule(&mut self, an: &Analysed, g: &mut Granule, budget: u32, row: usize) {
        let lines =
            rate::energy_match_lines(an, &g.ix, i32::from(g.gg), &g.sfc, self.cfg.energy_match);
        let lines = lines.as_slice();
        if lines.is_empty() {
            return;
        }
        self.energy_match.0 += lines.len() as u64;
        let with = |m: usize| {
            let mut ix = g.ix;
            for &i in &lines[..m] {
                let i = usize::from(i);
                ix[i] = if an.x[i] < 0.0 { -1 } else { 1 };
            }
            let plan = huffman::plan_block(&ix, row, an.lay.block)?;
            (g.sfc.part2 + plan.bits <= budget).then_some((ix, plan))
        };
        // largest m with a fitting plan (bits grow with m; bisection over the prefix length)
        let (mut lo, mut hi) = (0usize, lines.len());
        let mut best = None;
        while lo < hi {
            let mid = lo + (hi - lo).div_ceil(2);
            match with(mid) {
                Some(v) => {
                    best = Some((mid, v));
                    lo = mid;
                }
                None => hi = mid - 1,
            }
        }
        if let Some((m, (ix, plan))) = best {
            // Task E-40 ②: the bits C40 adds to the granule (saved without C40).
            #[cfg(feature = "experiments")]
            {
                self.em_cf.1 += plan.bits.saturating_sub(g.plan.bits);
            }
            g.ix = ix;
            g.plan = plan;
            self.energy_match.1 += m as u64;
        }
    }

    /// Task E-40 ①③④: C40 is off for the frame being coded. Without `experiments` only ④
    /// exists (task E-43): `em_low` is set by `short_rule_budget` just before `code_staged`,
    /// the same value the feature build copies into `em_cf.0` there.
    #[inline]
    fn em_frame_off(&self) -> bool {
        #[cfg(feature = "experiments")]
        {
            self.em_cf.0
        }
        #[cfg(not(feature = "experiments"))]
        {
            self.em_low
        }
    }

    /// One granule/channel by the Annex C loops (09 §6.9, E-05j): granule 1 of `Full` takes
    /// the `scfsi` decision against granule 0's memo (both long); no fit at all / a zero
    /// granule → the 09 §5.3 fallback `flat` (no sharing then).
    #[cfg(feature = "experiments")]
    #[allow(clippy::too_many_arguments)]
    fn fit_iso(
        &mut self,
        xh: &[f32; 576],
        ch: usize,
        budget: u32,
        an: &Analysed,
        mask: &[f32; MAX_BANDS],
        parts: crate::iso_loop::IsoParts,
        flat: &dyn Fn(&[f32; 576]) -> Granule,
    ) -> Granule {
        use crate::iso_loop::{self, Gr0, IsoParts, Memo};
        let gr = self.iso.0;
        let long = !an.lay.is_short();
        let full = parts == IsoParts::Full;
        let mut decided = [false; 4];
        let mut handoff = None;
        if gr == 1 && full && long {
            if let Some(m) = self.iso.1[ch].as_deref().filter(|m| m.long) {
                decided = iso_loop::scfsi_decision(&an.lay, &m.x, &an.x, &m.mask, mask);
                handoff = Some(m.gr0);
            }
        }
        let out = iso_loop::unit(
            an,
            mask,
            budget,
            handoff.as_ref().map(|g| (g, decided)),
            parts,
        );
        let g = match out.coded {
            Some(c) => Granule {
                ix: c.ix,
                gg: c.gg,
                sfc: c.sfc,
                plan: c.plan,
            },
            None => flat(xh),
        };
        self.iso.1[ch] = (gr == 0 && full).then(|| {
            Box::new(Memo {
                x: an.x,
                mask: *mask,
                long,
                gr0: Gr0 {
                    sf: g.sfc.sf,
                    scale: g.sfc.scale,
                    preflag: g.sfc.preflag,
                },
            })
        });
        #[cfg(test)]
        {
            let lay = if out.coded.is_some() {
                an.lay
            } else {
                Layout::new(self.cfg.sfb_row, an.lay.block, [0; 3])
            };
            let nmr = mask_nmr(xh, &g, lay, an, mask, self.cfg.header.sample_rate_hz());
            iso_loop::log(&iso_loop::Logged {
                out,
                gr,
                short: !long,
                gg: g.gg,
                sfc: g.sfc,
                ix: g.ix,
                steps: core::array::from_fn(|b| g.sfc.exponent(i32::from(g.gg), b)),
                decided,
                gr0: handoff,
                budget,
                bits: g.bits(),
            });
            self.log.push(GranuleLog {
                budget,
                r_at_gg1: None,
                quantizations: out.quantizations,
                fallback: out.coded.is_none(),
                used: g.bits(),
                nmr: flat_nmr(xh, &g, lay),
                scale: g.sfc.scale,
                part2: g.sfc.part2,
                preflag: g.sfc.preflag,
                block: an.lay.block,
                nmr_mask: nmr.0,
                nmr_mask_hi: nmr.1,
                nmr_mask_mid: nmr.2,
                bands: if out.coded.is_some() {
                    band_log(xh, &g, lay, mask)
                } else {
                    BandLog::default()
                },
                bound: 0,
            });
        }
        g
    }

    /// 09 §6.5.1 `sf_repr` of the gain search after the hole filling (14 §3.6, E-08d):
    /// what [`FrameEncoder::fit`] does when the filling is off.
    fn sf_repr_after(&self, g: &mut Granule, an: &Analysed, gr0: Option<&Scalefac>) {
        if let Some(set) = self.cfg.sf_repr {
            let gg = i32::from(g.gg);
            if let Some(c) = sfrepr::choose(an, gg, &g.sfc, &g.ix, &g.plan, set, Count::Simple, gr0)
            {
                g.ix = c.ix;
                g.sfc = c.sfc;
                g.plan = c.plan;
            }
        }
    }

    /// `smooth` of 09 §6.5.2 on granule 1 `g` of the gain search (analysis and mask in
    /// `prep`) against granule 0's final representation `gr0` (`Simple` count, E-05h).
    fn smooth_gain(&self, g: &mut Granule, prep: &HolePrep, gr0: &Scalefac) {
        let c1 = smooth::Coded {
            ix: g.ix,
            gg: i32::from(g.gg),
            sfc: g.sfc,
            plan: g.plan,
        };
        let (r, o) = smooth::smooth(
            &prep.0,
            &prep.1,
            &c1,
            gr0,
            self.cfg.sf_smooth,
            Count::Simple,
        );
        #[cfg(test)]
        smooth::log(&o);
        #[cfg(not(test))]
        let _ = o;
        if let Some(c) = r {
            g.ix = c.ix;
            g.sfc = c.sfc;
            g.plan = c.plan;
        }
    }

    /// The candidate range `[b_hf, hi)` of 14 §3.6 per channel slot: from 4 kHz up to below
    /// the boundary zone (`s_low`: the S channel's zone one band lower, 14 §3.4).
    fn hole_range(&self, s_low: [bool; 2]) -> (usize, [usize; 2]) {
        let row = self.cfg.sfb_row;
        let lo = holefill::b_hf(row, self.cfg.header.sample_rate_hz());
        let b_max = b_max_long(row, self.cfg.cut);
        (lo, s_low.map(|l| zone_of(b_max, l)[0]))
    }

    /// `fill_and_fit` of 14 §3.6 for the gain search: one granule/channel (L/R, `ms` false)
    /// or the M and S of one granule (`ms` true; `ath` the L and R judgements), with their
    /// analyses and masks, into `budget` bits (`Simple` count). `Granule`s change only when
    /// a hole was filled and the call did not revert.
    fn fill_gain(
        &self,
        units: &mut [(&mut Granule, &HolePrep)],
        budget: u32,
        ath: &[[f32; 22]; 2],
        ms: bool,
    ) {
        let Some(f) = self.cfg.hole_fill.factor() else {
            return;
        };
        if units.iter().any(|u| u.1 .0.lay.is_short()) {
            return; // 14 §3.6: SHORT granules stay as they are
        }
        let row = self.cfg.sfb_row;
        let (lo, hi) = self.hole_range([false; 2]);
        let preps: Vec<&HolePrep> = units.iter().map(|u| u.1).collect();
        let mut slots: Vec<Slot> = units
            .iter()
            .zip(&preps)
            .map(|((g, _), p)| Slot {
                an: &p.0,
                mask: &p.1,
                gg: i32::from(g.gg),
                sfc: g.sfc,
                ix: g.ix,
                holes: 0,
                donor: true,
            })
            .collect();
        holefill::judge(&mut slots, ath, ms, lo, hi, f);
        if slots.iter().all(|s| s.holes == 0) {
            return;
        }
        let mut count = |sl: &[Slot]| -> u32 {
            let mut t = 0u32;
            for s in sl {
                let Some(p) = huffman::plan_block(&s.ix, row, s.an.lay.block) else {
                    return u32::MAX;
                };
                let b = s.sfc.part2 + p.bits;
                if b > MAX_PART23 {
                    return u32::MAX;
                }
                t += b;
            }
            t
        };
        let o = holefill::fill_and_fit(&mut slots, budget, &mut count);
        #[cfg(test)]
        holefill::log(&o);
        if o.filled == 0 || o.reverted {
            return;
        }
        for ((g, _), s) in units.iter_mut().zip(&slots) {
            g.ix = s.ix;
            g.sfc = s.sfc;
            g.plan = huffman::plan_block(&s.ix, row, s.an.lay.block).unwrap_or(HuffPlan::ZERO);
        }
    }

    /// `fill_and_fit` of 14 §3.6 for the hull search: every unit of the frame (`gr·nch +
    /// ch`) after the 09 §6.6 gap correction / fallback and the 14 §3.2.1 clean-up, into the
    /// frame budget (`Exact` count, part 2 with granule 1's `scfsi`) — D-0145 ②: `sf_repr`
    /// is not run again; its scale and `preflag` stay.
    #[allow(clippy::needless_range_loop)] // c indexes units, coded and slots
    fn fill_hull(
        &self,
        units: &[hull::Unit],
        coded: &mut [hull::Coded],
        nch: usize,
        ms: bool,
        ath: &[[[f32; 22]; 2]; 2],
        budget: u32,
    ) {
        let Some(f) = self.cfg.hole_fill.factor() else {
            return;
        };
        let row = self.cfg.sfb_row;
        let s_low = ms && self.cfg.s_band_offset == 1;
        let (lo, hi) = self.hole_range([false, s_low]);
        let two = units.len() == 2 * nch;
        let mut slots: Vec<Slot> = units
            .iter()
            .zip(coded.iter())
            .map(|(u, x)| {
                let short = u.an.lay.is_short();
                let sfc = if short {
                    x.sfc
                } else {
                    let mut r = rate::represent_plain(&x.sfc.sf, x.sfc.scale);
                    r.preflag = x.sfc.preflag;
                    r
                };
                Slot {
                    an: &u.an,
                    mask: &u.mask,
                    gg: i32::from(x.gg),
                    sfc,
                    ix: x.ix,
                    holes: 0,
                    donor: !short,
                }
            })
            .collect();
        for gr in 0..units.len() / nch {
            let g = &mut slots[gr * nch..(gr + 1) * nch];
            if g.iter().any(|s| s.an.lay.is_short()) {
                continue;
            }
            holefill::judge(g, &ath[gr], ms, lo, hi, f);
        }
        if slots.iter().all(|s| s.holes == 0) {
            return;
        }
        let plan = |s: &Slot| {
            if s.an.lay.block == BlockType::Normal {
                huffman::plan_exact(&s.ix, row)
            } else {
                huffman::plan_block(&s.ix, row, s.an.lay.block)
            }
        };
        let part2 = |sl: &[Slot], c: usize| {
            if two && c >= nch {
                rate::with_scfsi(&sl[c].sfc, &sl[c - nch].sfc)
            } else {
                sl[c].sfc
            }
        };
        let mut count = |sl: &[Slot]| -> u32 {
            let mut t = 0u32;
            for c in 0..sl.len() {
                let Some(p) = plan(&sl[c]) else {
                    return u32::MAX;
                };
                let b = part2(sl, c).part2 + p.bits;
                if b > MAX_PART23 {
                    return u32::MAX;
                }
                t += b;
            }
            t
        };
        let o = holefill::fill_and_fit(&mut slots, budget, &mut count);
        #[cfg(test)]
        holefill::log(&o);
        if o.filled == 0 || o.reverted {
            return;
        }
        for c in 0..slots.len() {
            coded[c].ix = slots[c].ix;
            coded[c].sfc = part2(&slots, c);
            coded[c].plan = plan(&slots[c]).unwrap_or(HuffPlan::ZERO);
        }
    }

    /// `smooth` of 09 §6.5.2 for the hull search: per channel, granule 1 (`coded[nch +
    /// ch]`, with the strict `scfsi` of 09 §6.5 already) against granule 0 (`Exact` count),
    /// when both are long.
    fn smooth_hull(&self, units: &[hull::Unit], coded: &mut [hull::Coded], nch: usize) {
        for ch in 0..nch {
            let (u0, u1) = (&units[ch], &units[nch + ch]);
            if u0.an.lay.is_short() || u1.an.lay.is_short() {
                continue;
            }
            let x = &coded[nch + ch];
            let c1 = smooth::Coded {
                ix: x.ix,
                gg: i32::from(x.gg),
                sfc: x.sfc,
                plan: x.plan,
            };
            let gr0 = coded[ch].sfc;
            let (r, o) = smooth::smooth(
                &u1.an,
                &u1.mask,
                &c1,
                &gr0,
                self.cfg.sf_smooth,
                Count::Exact,
            );
            #[cfg(test)]
            smooth::log(&o);
            #[cfg(not(test))]
            let _ = o;
            if let Some(c) = r {
                let x = &mut coded[nch + ch];
                x.ix = c.ix;
                x.sfc = c.sfc;
                x.plan = c.plan;
            }
        }
    }

    /// Long ratios of queued granule `q` coded as `bt`: with `temporal_post` (16 §2.2) the
    /// post-masked set unless the previous coded granule was SHORT (an attack — its decay
    /// may not hide noise); a SHORT granule itself uses the short ratios.
    fn long_ratios(&mut self, q: &Queued, bt: BlockType) -> [[f32; 22]; 2] {
        let mut r = q.ratio_l;
        let mut used = false;
        if self.prev_block != BlockType::Short {
            for (r, p) in r.iter_mut().zip(&q.ratio_post) {
                if let Some(p) = p {
                    *r = *p;
                    used = true;
                }
            }
        }
        #[cfg(test)]
        self.post_used.push(used);
        let _ = used;
        self.prev_block = bt;
        r
    }

    /// Code the oldest queued frame (its block types must be final, [`FrameEncoder::ready`])
    /// with `header` (padding already set) into at most `budget_bits` main data bits
    /// (design 10 §4.2 `B_f`). Fills `si` (everything but `main_data_begin`) and appends the
    /// main data bits, unaligned, to the empty writer `main`.
    #[cfg(test)]
    pub fn code_frame(
        &mut self,
        header: &mut FrameHeader,
        budget_bits: u32,
        si: &mut SideInfo,
        main: &mut BitWriter,
    ) {
        let st = self.stage();
        self.code_staged(header, &st, budget_bits, si, main);
    }

    /// Code the oldest queued frame with the budget the outer layer decides (design 13 §1.3:
    /// `B_f = decision.budget_bits`). `slots`, `q` (0 = no draw), `max_begin` and `last` as
    /// in [`FrameInput`]. Returns `B_f`; call [`FrameEncoder::commit`] with the bytes used.
    pub fn code_frame_outer(
        &mut self,
        header: &mut FrameHeader,
        frame: FrameInput,
        si: &mut SideInfo,
        main: &mut BitWriter,
    ) -> u32 {
        #[cfg(feature = "experiments")]
        if self.normal.is_some() {
            let budget = self.normal_decide(&frame);
            let st = self.stage();
            let budget = self.start_budget(&st, &frame, budget);
            debug_assert!(budget <= 8 * (frame.q + frame.slots));
            self.code_staged(header, &st, budget, si, main);
            return budget;
        }
        let st = self.stage();
        self.code_outer_staged(header, &st, frame, si, main)
    }

    /// [`Self::code_frame_outer`]'s default branch on a staged frame (task E-45 G1 codes a
    /// staged ABR frame again this way).
    fn code_outer_staged(
        &mut self,
        header: &mut FrameHeader,
        st: &Staged,
        frame: FrameInput,
        si: &mut SideInfo,
        main: &mut BitWriter,
    ) -> u32 {
        let ngr = usize::from(self.cfg.header.granules());
        let f = FrameInput {
            r0_bits: if self.outer.needs_r0() {
                self.r0_bits(st)
            } else {
                0
            },
            has_short: st.bt[..ngr].contains(&BlockType::Short),
            ..frame
        };
        let budget = self.outer.decide(&f).budget_bits;
        #[cfg(feature = "experiments")]
        let budget = self.start_budget(st, &f, budget);
        let budget = self.short_rule_budget(st, &f, budget);
        // 14 §3.2.3 C38 (S-54): the bit guard — the reservoir at least half full.
        #[cfg(feature = "experiments")]
        {
            self.band_floor.1 = 2 * f.q >= f.max_begin;
        }
        // D-0141 ② (the floor search of `HullGg1::Log` only at a full reservoir) was
        // withdrawn by D-0143 ①: as written (`q = Q_max`) it fails the E-05f acceptance, so
        // the release build keeps the E-05f rule (`resv_full` true); the conditions stay as
        // test prototypes so the E-05g tables can be reproduced.
        #[cfg(test)]
        {
            self.resv_full = crate::e05g_tests::resv_full(f.q, f.slots, f.max_begin);
        }
        debug_assert!(budget <= 8 * (f.q + f.slots));
        self.code_staged(header, st, budget, si, main);
        budget
    }

    /// VBR frame of the default (`Gain`) path (design 17 §10.5 `vbr_frame`, task E-11a):
    /// every granule/channel codes at `gg0` of its mask scaled by `2^{L_v/1024}` (no search,
    /// no budget split). If the frame does not fit `8·(q + slots_max)` bits — the capped
    /// branch, the largest index plus the reservoir — the coder state is put back and the
    /// frame is coded again by the CBR gain search within that budget. Returns the frame's
    /// budget (its bits when not capped) and whether it was capped; `main` is replaced by a
    /// fresh writer of `main_cap` bytes for the second pass.
    pub fn code_frame_vbr(
        &mut self,
        header: &mut FrameHeader,
        q: u32,
        slots_max: u32,
        si: &mut SideInfo,
        main: &mut BitWriter,
        main_cap: usize,
    ) -> (u32, bool) {
        let st = self.stage();
        let ngr = usize::from(self.cfg.header.granules());
        self.sdr_stats.count_granules(&st.bt[..ngr]);
        let snap = self.vbr_snapshot();
        let scale = self.vbr_scale.unwrap_or(1.0);
        // 17 §10.16 (S-64): a stereo item's `L` moves by the M/S rule's share so far.
        #[cfg(feature = "experiments")]
        let scale = match (self.cfg.vbr_l_ms_slope, self.cfg.vbr) {
            (Some(slope), Some(step)) if self.cfg.channels == 2 => {
                let (shadow, judged) = self.ms_shadow;
                // E-47: the stereo default base — the C44 row's `l` when it is in force.
                let base = self.cfg.vbr_l.or(self.cfg.vbr_l_item).unwrap_or(
                    match (self.cfg.vbr_t155, crate::vbr::t155_l(step, 2)) {
                        (true, Some((rl, _))) => rl,
                        _ => crate::vbr::default_l(step, 2, false, self.cfg.vbr_c44),
                    },
                );
                crate::vbr::scale_of(base + slope.offset(judged, shadow.ms_frames))
            }
            _ => scale,
        };
        // 17 §10.17 (S-65, C48b): the second pass's frame codes at `L − δ_f` — the frame's
        // own scale (the configuration's, or S-64's slope) times `2^{−δ_f/1024}`.
        #[cfg(feature = "experiments")]
        let scale = match self.cfg.vbr_l_schedule {
            Some(sched) => {
                let delta = sched.delta(self.vbr_frame);
                self.vbr_frame += 1;
                let base = if self.cfg.vbr_l_ms_slope.is_some() && self.cfg.channels == 2 {
                    scale
                } else {
                    self.cfg.vbr_scale().unwrap_or(scale)
                };
                if delta == 0 {
                    base
                } else {
                    base * crate::vbr::scale_of(-i32::from(delta))
                }
            }
            _ => scale,
        };
        // 17 §10.19 (S-67, C61): G-k in one pass — the frame's scale times `2^{ΔL_f/1024}`,
        // `ΔL_f` from the item's running rate (or its fixed rate, the two-pass form).
        // Task E-83: both builds (VBR V4's default).
        let (scale, gk) = match self.vbr_gk_tilt {
            Some(g) => {
                // The frame's own scale: `vbr_scale` holds the previous frame's composed scale
                // (with its `ΔL`), so start from the configuration's unless S-64 / S-65 just
                // rebuilt it from that.
                #[cfg(feature = "experiments")]
                let fresh = self.cfg.vbr_l_schedule.is_some()
                    || (self.cfg.vbr_l_ms_slope.is_some()
                        && self.cfg.vbr.is_some()
                        && self.cfg.channels == 2);
                #[cfg(not(feature = "experiments"))]
                let fresh = false;
                let scale = if fresh {
                    scale
                } else {
                    self.cfg.vbr_scale().unwrap_or(scale)
                };
                let spf = 576 * u32::from(header.granules());
                let kbar_bits = g.kbar_bits(spf, header.sample_rate_hz());
                let dl = g.offset(self.vbr_gk.0, self.vbr_gk.1, kbar_bits);
                // 17 §10.22 (S-78, C69): the attack guard on the running SHORT share
                // (experiment only — its fields exist in that build alone).
                #[cfg(feature = "experiments")]
                let dl = match self.vbr_gk_att {
                    Some(a) => {
                        let ngr = usize::from(header.granules());
                        let st_a = &mut self.vbr_gk_att_state;
                        st_a.0 += st.bt[..ngr]
                            .iter()
                            .filter(|&&b| b == BlockType::Short)
                            .count() as u64;
                        st_a.1 += ngr as u64;
                        let attack = a.attack(st_a.0, st_a.1, ngr as u64);
                        let d = a.guard(dl, attack);
                        st_a.2 += u64::from(attack);
                        st_a.3 += u64::from(d != dl);
                        d
                    }
                    None => dl,
                };
                let s = if dl == 0 {
                    scale
                } else {
                    scale * crate::vbr::scale_of(dl)
                };
                #[allow(clippy::cast_possible_truncation)] // ≤ 32 bytes
                let fixed = 32 + 8 * header.side_info_len() as u32;
                (s, Some((g, dl, fixed)))
            }
            None => (scale, None),
        };
        let r = self.code_staged_vbr(header, &st, q, slots_max, si, main, main_cap, &snap, scale);
        if let Some((g, dl, fixed)) = gk {
            // The frame's bits (header, side info, main data) back at the untilted `L`.
            let back = f64::from(r.0 + fixed) * f64::from(g.back_factor(dl));
            self.vbr_gk.0 += 1;
            self.vbr_gk.1 += back;
            self.vbr_gk.2 += i64::from(dl);
        }
        // 17 §10.12.2 (S-68): the frame's coded bits (header, side info, main data).
        if self.vbr_kf.is_some() {
            #[allow(clippy::cast_possible_truncation)] // ≤ 32 bytes
            let fixed = 32 + 8 * header.side_info_len() as u32;
            self.vbr_kf_state.1 += u64::from(r.0 + fixed);
            self.vbr_kf_state.2 += 1;
        }
        r
    }

    /// ABR (design 17 §10.7, task E-11c): the noise target of the next frame —
    /// `Some(2^{L_f/1024})` for a VBR frame, `None` for a λ₀ CBR frame.
    /// S-76 (17 §10.20, C67): replace the configuration's `vbr_l` and the frame scale with it
    /// (before the first frame).
    #[cfg(feature = "experiments")]
    pub(crate) fn set_vbr_l_item_dl(&mut self, l: i32) {
        self.cfg.vbr_l = Some(l);
        self.vbr_scale = self.cfg.vbr_scale();
    }

    pub fn set_vbr_scale(&mut self, scale: Option<f32>) {
        self.vbr_scale = scale;
    }

    /// ABR λ₀ CBR frame (design 17 §10.7 ★, task E-11c): [`Self::code_frame_outer`] with
    /// the `L_eq` probe on; returns the budget and the frame's samples (silent units left
    /// out).
    pub fn code_frame_lambda0(
        &mut self,
        header: &mut FrameHeader,
        frame: FrameInput,
        si: &mut SideInfo,
        main: &mut BitWriter,
    ) -> (u32, ([i32; 4], usize)) {
        self.leq = Some(([0; 4], 0));
        let budget = self.code_frame_outer(header, frame, si, main);
        (budget, self.leq.take().unwrap_or_default())
    }

    /// ABR VBR frame (design 17 §10.7 `abr_frame`, task E-11c): [`Self::code_frame_vbr`]
    /// at `scale` = `2^{L_f/1024}`, plus the activity test of §3.3 — the frame is inactive
    /// when even `scale_min` = `2^{L_min/1024}` fits its bits in `slots_min` (the `i_min`
    /// slots). The second pass at `L_min` only runs when the frame at `L_f` fits them (its
    /// bits do not fall as `L` falls); it leaves no trace (state put back, the frame coded
    /// again at `L_f`). Returns the budget, whether capped, and whether active.
    #[allow(clippy::too_many_arguments)] // the VBR frame's arguments plus the two targets
    pub fn code_frame_abr(
        &mut self,
        header: &mut FrameHeader,
        q: u32,
        (slots_min, slots_max): (u32, u32),
        si: &mut SideInfo,
        main: &mut BitWriter,
        main_cap: usize,
        (scale, scale_min): (f32, f32),
    ) -> (u32, bool, bool) {
        let st = self.stage();
        let ngr = usize::from(self.cfg.header.granules());
        #[cfg(feature = "experiments")]
        let stats0 = self.sdr_stats;
        self.sdr_stats.count_granules(&st.bt[..ngr]);
        // Task E-45 G2: a frame with a SHORT granule codes `d` gain steps finer (block type
        // only, D-0030). Task E-50: both builds (ABR 128·160 default `d = 2`).
        let scale = if self.cfg.abr_guard_short > 0 && st.bt[..ngr].contains(&BlockType::Short) {
            let d = i32::from(self.cfg.abr_guard_short) * crate::abr::L_PER_GG;
            scale * crate::vbr::scale_of(-d)
        } else {
            scale
        };
        let snap = self.vbr_snapshot();
        let (h0, si0) = (*header, *si);
        let (budget, capped) =
            self.code_staged_vbr(header, &st, q, slots_max, si, main, main_cap, &snap, scale);
        #[allow(clippy::cast_possible_truncation)] // < 2^16
        let bits = main.bit_len() as u32;
        let active = bits > 8 * slots_min || {
            let after = self.vbr_snapshot();
            self.vbr_restore(&snap);
            let (mut h, mut s) = (h0, si0);
            let mut m = BitWriter::with_capacity(main_cap);
            let _ = self.code_staged_vbr(
                &mut h, &st, q, slots_max, &mut s, &mut m, main_cap, &snap, scale_min,
            );
            // The `L_f` pass's scale again (the next frame sets its own).
            self.vbr_scale = Some(scale);
            // Back to the state after the `L_f` pass (its output is still in `main`).
            self.vbr_restore(&after);
            #[allow(clippy::cast_possible_truncation)] // < 2^16
            {
                m.bit_len() as u32 > 8 * slots_min
            }
        };
        // Task E-45 G1: an active frame below the floor's slots is coded again as the CBR
        // frame of the floor index (the stream then takes that index).
        #[cfg(feature = "experiments")]
        {
            self.abr_floor.1 = false;
            if let Some(f) = self.abr_floor.0.take() {
                if active && main.bit_len().div_ceil(8) < f.slots as usize {
                    self.vbr_restore(&snap);
                    self.sdr_stats = stats0;
                    *header = h0;
                    *si = si0;
                    *main = BitWriter::with_capacity(main_cap);
                    self.vbr_scale = None;
                    let b = self.code_outer_staged(header, &st, f, si, main);
                    self.abr_floor.1 = true;
                    return (b, false, true);
                }
            }
        }
        (budget, capped, active)
    }

    /// The two passes of [`Self::code_frame_vbr`] on a staged frame at `scale` (state
    /// `snap` taken before the first).
    #[allow(clippy::too_many_arguments)]
    fn code_staged_vbr(
        &mut self,
        header: &mut FrameHeader,
        st: &Staged,
        q: u32,
        slots_max: u32,
        si: &mut SideInfo,
        main: &mut BitWriter,
        main_cap: usize,
        snap: &VbrSnapshot,
        scale: f32,
    ) -> (u32, bool) {
        self.vbr_scale = Some(scale);
        let ngr = usize::from(self.cfg.header.granules());
        #[allow(clippy::cast_possible_truncation)] // ≤ 4 units
        let big = (ngr * self.cfg.channels) as u32 * MAX_PART23;
        self.vbr_direct = true;
        self.code_staged(header, st, big, si, main);
        self.vbr_direct = false;
        let cap = 8 * (q + slots_max);
        #[allow(clippy::cast_possible_truncation)] // < 2^16
        let bits = main.bit_len() as u32;
        if bits <= cap {
            return (bits, false);
        }
        self.vbr_restore(snap);
        *main = BitWriter::with_capacity(main_cap);
        self.code_staged(header, st, cap, si, main);
        (cap, true)
    }

    /// S-62 (17 §10.12.1): the loop's caps for this unit — the dense guard caps a dense long
    /// unit's coarser move at 0, then steps the channel's slow mean with the unit's `x̄`
    /// (`ex`, the loop excess before the move; first pass only — the caller's branch).
    fn dense_cap(&mut self, ch: usize, short: bool, ex: Option<((i32, i32), u8)>) -> rate::LoopCap {
        let mut cap = self.cfg.vbr_ref_cap;
        // 17 §10.12.2 (S-68): the kbps floor guard caps a long unit's coarser move at 0 while
        // the loop has taken off more than `ρ` of the stream's bits so far (task E-55: both
        // builds).
        if let (Some(f), false, Some(_)) = (self.vbr_kf, short, ex) {
            let (saved, bits, frames, _) = self.vbr_kf_state;
            let (c, capped) = f.cap_long(cap, saved, bits, frames);
            cap = c;
            self.vbr_kf_state.3 += u64::from(capped);
        }
        let (Some(g), false, Some(((sum, n), t))) = (self.cfg.vbr_ref_dense, short, ex) else {
            return cap;
        };
        let slow = self.vbr_slow.0[ch].unwrap_or(256 * i32::from(t));
        if g.dense(slow) {
            cap.coarse = 0;
            #[cfg(feature = "experiments")]
            {
                self.vbr_ref_trace.dense += 1;
            }
        }
        self.vbr_slow.0[ch] = Some(rate::slow_step(slow, (256 * sum).div_euclid(n)));
        cap
    }

    /// Mask `m` times the VBR scale (unchanged for CBR); with C45 (17 §10.13, S-60) a SHORT
    /// or STOP granule (`bt`) takes `2^{−ΔL/1024}` more; with the S-62 separation a dense long
    /// unit of channel `ch` keeps the scale of `L_V`.
    fn vbr_masked(&self, m: [f32; MAX_BANDS], bt: BlockType, ch: usize) -> [f32; MAX_BANDS] {
        let dl = if matches!(bt, BlockType::Short | BlockType::Stop) {
            self.cfg.vbr_short_dl
        } else {
            0
        };
        let m = match self.cfg.vbr_ref_dense {
            Some(g) if g.sep && bt != BlockType::Short => {
                let t = match self.cfg.vbr_ref {
                    rate::VbrRef::Loop(t) => t,
                    _ => 5,
                };
                if g.dense(self.vbr_slow.0[ch].unwrap_or(256 * i32::from(t))) {
                    m.map(|v| v * self.vbr_slow.1)
                } else {
                    m
                }
            }
            _ => m,
        };
        // S-76 (17 §10.20, C68): the high bands of a long granule keep a finer mask.
        // Task E-83: both builds (VBR V4's default).
        let m = match self.vbr_hf_keep {
            Some((from, f)) if bt != BlockType::Short => {
                let mut m = m;
                for v in m.iter_mut().take(22).skip(from) {
                    *v *= f;
                }
                m
            }
            _ => m,
        };
        match self.vbr_scale {
            Some(k) if dl > 0 => {
                let k = k * crate::vbr::scale_of(-i32::from(dl));
                m.map(|v| v * k)
            }
            Some(k) => m.map(|v| v * k),
            None => m,
        }
    }

    /// The state [`FrameEncoder::code_staged`] changes (the VBR capped branch codes a frame
    /// twice; the first pass leaves no trace).
    fn vbr_snapshot(&self) -> VbrSnapshot {
        VbrSnapshot {
            stereo: self.stereo,
            b_prev: self.b_prev,
            gg_hist: self.gg_hist,
            gain_ms_stats: self.gain_ms_stats,
            band: self.band,
            band_s: self.band_s,
            ms_zero: self.ms_zero,
            drift_hist: self.drift_hist,
            lambda_prev: self.lambda_prev,
            last_lambda: self.last_lambda,
            #[cfg(feature = "experiments")]
            guard: (self.guard, self.guard_stats),
            #[cfg(feature = "experiments")]
            ms_shadow: self.ms_shadow,
            ms_corr: (self.ms_corr_n, self.ms_corr_run),
            #[cfg(feature = "experiments")]
            ms_corr_trace: self.ms_corr_trace.as_ref().map_or(0, Vec::len),
            ms_guard: (self.ms_guard_prev, {
                #[cfg(feature = "experiments")]
                let n = self.ms_guard_trace.as_ref().map_or(0, Vec::len);
                #[cfg(not(feature = "experiments"))]
                let n = 0;
                n
            }),
            #[cfg(feature = "experiments")]
            ms_diffuse_trace: self.ms_diffuse_trace.as_ref().map_or(0, Vec::len),
        }
    }

    fn vbr_restore(&mut self, s: &VbrSnapshot) {
        self.stereo = s.stereo;
        self.b_prev = s.b_prev;
        self.gg_hist = s.gg_hist;
        self.gain_ms_stats = s.gain_ms_stats;
        self.band = s.band;
        self.band_s = s.band_s;
        self.ms_zero = s.ms_zero;
        self.drift_hist = s.drift_hist;
        self.lambda_prev = s.lambda_prev;
        self.last_lambda = s.last_lambda;
        (self.ms_corr_n, self.ms_corr_run) = s.ms_corr;
        self.ms_guard_prev = s.ms_guard.0;
        #[cfg(feature = "experiments")]
        {
            (self.guard, self.guard_stats) = s.guard;
            self.ms_shadow = s.ms_shadow;
            if let Some(t) = self.ms_corr_trace.as_mut() {
                t.truncate(s.ms_corr_trace);
            }
            if let Some(t) = self.ms_guard_trace.as_mut() {
                t.truncate(s.ms_guard.1);
            }
            if let Some(t) = self.ms_diffuse_trace.as_mut() {
                t.truncate(s.ms_diffuse_trace);
            }
        }
        self.hole_prep = None;
        self.repr_gr0 = None;
    }

    /// 10 §4.8 SHORT draw rule (S-45): the frame's `B_f` after the rule, and the granules'
    /// extra bits for the targeted split — unchanged with the rule off. Counts the SHORT and
    /// STOP granules either way (10 §4.8.3 side metrics, E-22).
    fn short_rule_budget(&mut self, st: &Staged, f: &FrameInput, outer_bits: u32) -> u32 {
        self.sdr.1 = [0; 2];
        // Task E-40 ④: C40 sits out a frame that starts below the reservoir gate (E-43: both
        // builds — the CBR 96 default).
        {
            let g = u32::from(self.cfg.em_resv_gate);
            self.em_low = g > 0 && f.q < f.max_begin * g / 8;
        }
        let ngr = usize::from(self.cfg.header.granules());
        self.sdr_stats.count_granules(&st.bt[..ngr]);
        let crate::outer::ShortReservoirDraw::Rule(rule) = self.cfg.short_draw else {
            return outer_bits;
        };
        // 10 §4.8.7 C31 (S-51): a run of non-NORMAL frames draws only when one of its
        // granules passed the strength gate (so far); otherwise ρ = 0 for the frame.
        #[cfg(feature = "experiments")]
        let rule = if self.cfg.short_draw_gate != 0 {
            let run = st.bt[..ngr].iter().any(|&b| b != BlockType::Normal);
            let strong = st.strong[..ngr].iter().any(|&s| s);
            let keep = run && ((self.sdr_run.0 && self.sdr_run.1) || strong);
            self.sdr_run = (run, keep);
            if keep {
                rule
            } else {
                crate::ShortDrawRule { rho: 0, ..rule }
            }
        } else {
            rule
        };
        #[cfg(feature = "experiments")]
        let start = self.cfg.short_draw_start;
        #[cfg(not(feature = "experiments"))]
        let start = 0;
        // Task E-40 ②: the draw reads `q + e`, `e` = C40's bytes since the last SHORT-class
        // frame (the bytes coded so far are folded in here, before this frame is coded).
        #[cfg(feature = "experiments")]
        let q_draw = {
            let (_, bits, e) = &mut self.em_cf;
            *e = (*e + *bits / 8).min(f.max_begin.saturating_sub(f.q));
            *bits = 0;
            if self.cfg.em_draw_floor > 0 {
                f.q + *e
            } else {
                f.q
            }
        };
        #[cfg(not(feature = "experiments"))]
        let q_draw = f.q;
        let s = crate::shortdraw::step_draw_q(
            rule,
            start,
            &mut self.sdr.0,
            &st.bt[..ngr],
            f.q,
            q_draw,
            f.slots,
            f.max_begin,
            outer_bits,
            f.last,
        );
        #[cfg(feature = "experiments")]
        if s.class > 0 && !f.last {
            if self.cfg.em_draw_floor == 2 {
                // the shadow keeps its gap, less what the clamp `8·(q + S)` left undrawn
                let keep = f.max_begin * u32::from(rule.keep) / 8;
                let want = (q_draw.saturating_sub(keep) * u32::from(rule.rho) / 8)
                    .min(f.slots * u32::from(rule.cap) * s.class / 64);
                let got = s.budget.saturating_sub(outer_bits) / 8;
                self.em_cf.2 = self.em_cf.2.saturating_sub(want.saturating_sub(got));
            } else {
                self.em_cf.2 = 0;
            }
        }
        self.sdr.1 = s.extra;
        self.sdr_stats.add_step(&s);
        #[cfg(test)]
        self.sdr_log.push(s);
        s.budget
    }

    /// 10 §4.7 `start_reservoir` (E-05k): the frame's `B_f` from the outer layer's
    /// `outer_bits` — unchanged with the policy off. A deferred lead frame gets 0 bits, so
    /// every unit codes `part2_3_length = 0` and the slots reach the reservoir.
    #[cfg(feature = "experiments")]
    fn start_budget(&mut self, st: &Staged, f: &FrameInput, outer_bits: u32) -> u32 {
        if !self.start.is_on() {
            return outer_bits;
        }
        let content = self.start.needs_judgement() && self.lead_content(st);
        let step = self
            .start
            .step(content, f.q, f.slots, f.max_begin, outer_bits);
        #[cfg(test)]
        self.start_log.push(step);
        step.budget
    }

    /// 10 §4.7 (A) head-frame judgement: whether some L/R granule/channel of the staged
    /// frame has content — its 09 §5.2 `init` (the same `prepare` both quantisation
    /// searches start from, before the M/S decision) codes some band. Floor units (every
    /// band zero under its mask, `gg0 = 255`) and digital zero have none.
    #[cfg(feature = "experiments")]
    fn lead_content(&self, st: &Staged) -> bool {
        let row = self.cfg.sfb_row;
        let use_ratio = self.psy.is_some();
        (0..usize::from(self.cfg.header.granules())).any(|gr| {
            (0..self.cfg.channels).any(|ch| {
                let x = &st.xr[gr][ch];
                let xh = if st.bt[gr] == BlockType::Short {
                    reorder_short(x, row)
                } else {
                    *x
                };
                let ratio = use_ratio.then_some((&st.ratio_l[gr][ch], &st.ratio_s[gr][ch]));
                let p = self.prepare(&xh, x, st.bt[gr], ratio);
                p.init.zero[..p.lay.bands()].iter().any(|&z| !z)
            })
        })
    }

    /// The inner layer's result of the frame just coded (13 §1.3 `commit`).
    pub fn commit(&mut self, used_bytes: u32) {
        #[cfg(feature = "experiments")]
        if let Some(n) = &mut self.normal {
            n.commit();
        }
        self.outer.commit(used_bytes, self.last_lambda);
    }

    /// End of input (13 §1.3 `finish`).
    pub fn finish(&mut self) {
        self.outer.finish();
    }

    /// `λ*` of the last coded frame (tests).
    #[cfg(test)]
    pub fn last_lambda(&self) -> f32 {
        self.last_lambda
    }

    /// Whether the last coded frame had a SHORT granule (tests).
    #[cfg(test)]
    pub fn last_has_short(&self) -> bool {
        let ngr = usize::from(self.cfg.header.granules());
        self.blocks
            .iter()
            .rev()
            .take(ngr)
            .any(|&b| b == BlockType::Short)
    }

    /// `r0_f = Σ_{gr,ch} R0` (13 §7): bits (part 2 + part 3, `Simple` count) of each
    /// granule/channel quantised once at the 09 §5.2 initial step `gg0` with its closed-form
    /// scalefactors — the L/R signals and model masks, before the M/S decision (which may
    /// need the budget, 12 §3.3). A start step over 8206 counts at the 8206 floor. 0 where no
    /// `Iso` quantiser runs (LSF: `validate` refuses [`Outer::FastV1`]).
    #[allow(clippy::needless_range_loop)] // gr, ch index several arrays
    fn r0_bits(&self, st: &Staged) -> u32 {
        if self.cfg.rate != Quantiser::Iso || self.cfg.header.version.is_lsf() {
            return 0;
        }
        let row = self.cfg.sfb_row;
        let use_ratio = self.psy.is_some();
        let mut sum = 0u32;
        for gr in 0..usize::from(self.cfg.header.granules()) {
            for ch in 0..self.cfg.channels {
                let x = &st.xr[gr][ch];
                let xh = if st.bt[gr] == BlockType::Short {
                    reorder_short(x, row)
                } else {
                    *x
                };
                let ratio = use_ratio.then_some((&st.ratio_l[gr][ch], &st.ratio_s[gr][ch]));
                let p = self.prepare(&xh, x, st.bt[gr], ratio);
                let gg = i32::from(p.init.gg0).max(rate::over_floor(&p.an, &p.sfc));
                sum += rate::rate_at(&p.an, &p.sfc, gg.min(255), row).unwrap_or(0);
            }
        }
        sum
    }

    /// Pop the oldest queued frame and run the hybrid filterbank and lowpass (the first
    /// half of [`FrameEncoder::code_frame`]).
    #[allow(clippy::needless_range_loop)] // gr, ch index several per-granule arrays
    fn stage(&mut self) -> Staged {
        let nch = self.cfg.channels;
        let ngr = usize::from(self.cfg.header.granules());
        let mut xr = [[[0.0f32; 576]; 2]; 2];
        let mut bt = [BlockType::Normal; 2];
        let mut ratio_l = [[[0.0f32; 22]; 2]; 2];
        let mut ratio_s = [[[[0.0f32; 13]; 3]; 2]; 2];
        let mut ath_l = [[[f32::INFINITY; 22]; 2]; 2];
        #[cfg(feature = "experiments")]
        let mut strong = [false; 2];
        let guard_seq = self.guard_seq();
        for gr in 0..ngr {
            // `ready()` guarantees the entries; a missing one codes as silence.
            let q = self.queue.pop_front().unwrap_or_else(Queued::silent);
            bt[gr] = q.block.unwrap_or(BlockType::Normal);
            #[cfg(feature = "experiments")]
            {
                strong[gr] = q.strong;
            }
            ratio_l[gr] = self.long_ratios(&q, bt[gr]);
            ratio_s[gr] = q.ratio_s;
            let mut long_floor = q.ratio_l;
            if let Some(seq) = guard_seq {
                if self.hf_guarded(seq, gr, bt[gr]) {
                    for ch in 0..nch {
                        if let Some((l, s)) = q.iso[ch] {
                            ratio_l[gr][ch] = l;
                            ratio_s[gr][ch] = s;
                            long_floor[ch] = l;
                        }
                    }
                }
            }
            ath_l[gr] = q.ath_l;
            for ch in 0..nch {
                xr[gr][ch] = match &mut self.psy {
                    // A NORM block reuses the fast model's analysis MDCT (15 §2.1, D-0070 ①).
                    Some(Model::Fast(fast))
                        if crate::EXPERIMENTS && bt[gr] == BlockType::Normal =>
                    {
                        self.hybrid[ch].granule_norm_from(&q.sub[ch], fast.x(ch, q.g))
                    }
                    Some(Model::Fast(fast)) if crate::EXPERIMENTS && bt[gr] == BlockType::Short => {
                        let x = self.hybrid[ch].granule(&q.sub[ch], bt[gr]);
                        // Short ratios from the coding short MDCT, before the lowpass like
                        // the reference model's FFTs (15 §2.3).
                        ratio_s[gr][ch] = fast.short(&x).ratio_s;
                        x
                    }
                    _ => self.hybrid[ch].granule(&q.sub[ch], bt[gr]),
                };
                // Design 14 §2.3: after the butterflies, before stereo coding and
                // quantisation. Zeroed bands then have no energy: the rate control gives
                // them scalefactor 0, no bits and no distortion, and sfb 21's energy and
                // mask come from its lines below `k_c` only.
                lowpass(&mut xr[gr][ch], bt[gr], self.cfg.cut);
                // 13 §7.1 (a3): the long ratios of this granule (06 §3 l, without
                // `temporal_post`) floor the short ones of a SHORT granule.
                if crate::EXPERIMENTS
                    && self.cfg.short_mask == ShortMask::LongFloor
                    && bt[gr] == BlockType::Short
                    && self.psy.is_some()
                {
                    #[cfg(test)]
                    let before = ratio_s[gr][ch];
                    shortmask::apply(&mut ratio_s[gr][ch], &long_floor[ch], self.cfg.sfb_row);
                    #[cfg(test)]
                    for (a, b) in before
                        .iter()
                        .flatten()
                        .zip(ratio_s[gr][ch].iter().flatten())
                    {
                        self.fold_tight[0] += u64::from(b < a);
                        self.fold_tight[1] += 1;
                    }
                }
            }
            // S-70 (17 §10.18.2 (가) small form) · E-59: the staged ratios — recorded, or
            // replayed over what the (unrun) model left.
            if let Some(t) = self.psy_tape.as_mut().filter(|t| t.is_min()) {
                t.stage(
                    bt[gr] == BlockType::Short,
                    &mut ratio_l[gr][..nch],
                    &mut ratio_s[gr][..nch],
                    &mut ath_l[gr][..nch],
                );
            }
            #[cfg(test)]
            self.blocks.push(bt[gr]);
        }
        Staged {
            xr,
            bt,
            ratio_l,
            ratio_s,
            ath_l,
            #[cfg(feature = "experiments")]
            strong,
        }
    }

    /// 16 §4.2.1 (S-59): block types around the frame being staged — the two coded before
    /// it, its own and the decided ones after it (an undecided one counts as long); `None`
    /// without the guard.
    fn guard_seq(&self) -> Option<[Option<BlockType>; 6]> {
        self.cfg.hf_cap_guard.map(|_| {
            let h = self.hf_guard.0;
            core::array::from_fn(|i| match i {
                0 => Some(h[1]),
                1 => Some(h[0]),
                _ => self.queue.get(i - 2).and_then(|q| q.block),
            })
        })
    }

    /// 16 §4.2.1 (S-59): whether granule `gr` (block type `bt`) of the frame is guarded —
    /// `n ∈ 0..=2` the window of `n` around a non-long granule; ES round 2: 3 SHORT only, 4
    /// START/STOP only. Counts and remembers `bt`.
    fn hf_guarded(&mut self, seq: [Option<BlockType>; 6], gr: usize, bt: BlockType) -> bool {
        let at = 2 + gr;
        let guarded = match self.cfg.hf_cap_guard {
            None => false,
            Some(3) => bt == BlockType::Short,
            Some(4) => matches!(bt, BlockType::Start | BlockType::Stop),
            Some(n) => {
                let n = usize::from(n);
                (at - n..=at + n).any(|i| seq[i].is_some_and(|b| b != BlockType::Normal))
            }
        };
        self.hf_guard.1 += u64::from(guarded);
        self.hf_guard.2 += 1;
        self.hf_guard.0 = [bt, self.hf_guard.0[0]];
        guarded
    }

    /// Code a staged frame into at most `budget_bits` (the second half of
    /// [`FrameEncoder::code_frame`]).
    #[allow(
        clippy::needless_range_loop, // gr, ch index several per-granule arrays
        clippy::too_many_lines // the gain search loop with the hole filling (14 §3.6)
    )]
    fn code_staged(
        &mut self,
        header: &mut FrameHeader,
        st: &Staged,
        budget_bits: u32,
        si: &mut SideInfo,
        main: &mut BitWriter,
    ) {
        let nch = self.cfg.channels;
        let ngr = usize::from(self.cfg.header.granules());
        let sfb_row = self.cfg.sfb_row;
        let mut xr = st.xr;
        let bt = st.bt;
        // Task E-40 ①: C40 sits out the frame when one of its granules is not NORMAL.
        #[cfg(feature = "experiments")]
        {
            // ③: SHORT density over the window (this frame included).
            let (ring, at, sum) = &mut self.em_dense;
            let n = bt[..ngr]
                .iter()
                .fold(0u8, |a, &b| a + u8::from(b == BlockType::Short));
            *sum = *sum - u32::from(ring[*at]) + u32::from(n);
            ring[*at] = n;
            *at = (*at + 1) % ring.len();
            let gate = u32::from(self.cfg.em_dense_gate);
            let grs = u32::from(self.cfg.header.granules());
            let dense = gate > 0 && 100 * *sum >= gate * EM_DENSE_FRAMES * grs;
            self.em_cf.0 = dense
                || self.em_low
                || (self.cfg.em_off_switch && bt[..ngr].iter().any(|&b| b != BlockType::Normal));
        }
        let (ratio_l, ratio_s) = (&st.ratio_l, &st.ratio_s);
        let use_ratio = self.psy.is_some();
        let ratio =
            |gr: usize, ch: usize| use_ratio.then_some((&ratio_l[gr][ch], &ratio_s[gr][ch]));
        let hull_path = crate::EXPERIMENTS
            && self.cfg.quant_search == QuantSearch::Hull
            && self.cfg.rate == Quantiser::Iso
            && !self.cfg.header.version.is_lsf();
        #[cfg(test)]
        let measure = self
            .lr_nmr
            .is_some()
            .then(|| self.lr_reference(&xr, bt, &ratio));

        // Design 12 §3: the frame's M/S decision, then its signals and masks (§5.1).
        let mut masks = None;
        let mut pre = None;
        header.mode_extension = 0;
        // `MsRule` is the default (D-0172); the other M/S branches need `experiments`.
        if self.cfg.ms != MsStereo::LrOnly && nch == 2 {
            let (ms, m, p) = self.stereo_frame(&mut xr, bt, &ratio, hull_path, budget_bits);
            masks = m;
            pre = p;
            // 12 §6: mode_extension bit 1 = M/S, bit 0 = intensity (E-06b).
            header.mode_extension = u8::from(ms) << 1;
        }

        *si = SideInfo::new(header);
        if hull_path {
            #[cfg(test)]
            let rec = self.code_frame_hull(
                &xr,
                bt,
                &ratio,
                masks.as_ref(),
                pre,
                budget_bits,
                &st.ath_l,
                si,
                main,
            );
            #[cfg(not(test))]
            self.code_frame_hull(
                &xr,
                bt,
                &ratio,
                masks.as_ref(),
                pre,
                budget_bits,
                &st.ath_l,
                si,
                main,
            );
            #[cfg(test)]
            if let (Some(r), Some(v)) = (measure, &mut self.lr_nmr) {
                v.push(lr_nmr_of(&r, &rec, nch, header.mode_extension & 2 != 0));
            }
            return;
        }
        self.last_lambda = 0.0;
        #[cfg(test)]
        let mut rec = Vec::new();
        let mut remaining = budget_bits;
        #[allow(clippy::cast_possible_truncation)] // ≤ 4
        let mut left = (ngr * nch) as u32;
        // R-15 §3 ③ (a1): unit weights in halves (long 2, SHORT 2·w); the remaining units'
        // total. All 2 (w = 1) is the equal split exactly.
        let sw = if crate::EXPERIMENTS {
            self.cfg.short_weight.halves()
        } else {
            2
        };
        let mut wts = [0, 1].map(|gr| if bt[gr] == BlockType::Short { sw } else { 2 });
        let mut weighted = sw != 2;
        // 10 §4.8 (S-45) `target`: unit weight ∝ its share of the frame without the drawn
        // bits plus its granule's extra bits — `B_0/(ngr·nch) + e_gr/nch`, times `ngr·nch`
        // (+1 so no weight is 0); replaces (a1).
        if self.sdr.1 != [0; 2] {
            let e = core::mem::take(&mut self.sdr.1);
            let base = u64::from(budget_bits - e[0] - e[1]);
            wts = [0, 1].map(|gr| base + u64::from(e[gr]) * ngr as u64 + 1);
            weighted = true;
        }
        let weight = |gr: usize| wts[gr];
        let mut w_left: u64 = (0..ngr).map(|gr| weight(gr) * nch as u64).sum();
        // 14 §3.6 (E-08d): the hole filling of the gain search — per granule/channel after
        // its search (L/R), or over the granule's M and S once both are searched (the M/S
        // judgement needs both); `sf_repr` after it.
        let hole = crate::EXPERIMENTS && self.cfg.hole_fill != HfHoleFill::Off;
        let ms_frame = header.mode_extension & 2 != 0;
        #[cfg(feature = "experiments")]
        {
            self.band_floor.0 = ms_frame;
        }
        // 09 §6.12.2 (E-17): an L/R ↔ M/S change resets C24's `Δ_prev`.
        #[cfg(feature = "experiments")]
        if self.cfg.overflow_guard.is_some() {
            self.guard.frame(ms_frame);
        }
        // 12 §3.2.1 (E-06h): the gain search's M/S-frame plan (S2 weights, S1 ratios, G1).
        let mut gms = if ms_frame {
            self.gain_ms_plan(&xr, bt, masks.as_ref(), &weight)
        } else {
            GainMsPlan::default()
        };
        gms.count(ngr, &mut self.gain_ms_stats);
        #[cfg(feature = "experiments")]
        let mut s_target = 0u32;
        // E-06i diagnosis (tests only, off by default): this frame's index and the granules
        // whose units keep the equal split of 09 §4 instead of S2/S1 (counterfactual).
        #[cfg(all(test, feature = "experiments"))]
        let e06i_k =
            crate::e06i_tests::next_frame(ms_frame, budget_bits, bt, gms.w, gms.r, gms.diag);
        #[cfg(all(test, not(feature = "experiments")))]
        let e06i_k = crate::e06i_tests::next_frame(
            ms_frame,
            budget_bits,
            bt,
            None,
            [None; 2],
            [(0, 0.0); 4],
        );
        // 09 §6.5.2 (E-05h): granule 1 smoothed toward granule 0's final representation,
        // last; both granules long (11172-3: no scfsi with a SHORT granule).
        let smoothing = self.cfg.sf_smooth != SfSmooth::Off;
        let keep = hole || smoothing;
        let smooth_frame = smoothing && ngr == 2 && bt.iter().all(|&b| b != BlockType::Short);
        let mut g0: [Option<Scalefac>; 2] = [None, None];
        #[allow(clippy::needless_range_loop)] // gr, ch index both `xr` and the side info
        for gr in 0..ngr {
            let rem_gr = remaining;
            let mut gran: [Option<Granule>; 2] = [None, None];
            let mut prep: [Option<Box<HolePrep>>; 2] = [None, None];
            let mut budgets = [0u32; 2];
            for ch in 0..nch {
                // Design 09 §4: B_k = ⌊remaining / remaining count⌋, unused bits carried on;
                // with (a1) B_k = ⌊remaining·w_k / Σ_{left} w⌋.
                let budget = if weighted {
                    #[allow(clippy::cast_possible_truncation)] // ≤ remaining
                    let b = (u64::from(remaining) * weight(gr) / w_left) as u32;
                    b
                } else {
                    remaining / left
                };
                // 12 §3.2.1 (E-06h): S2 replaces the split in M/S frames; S1 moves part of
                // the granule's S share (the M unit's base `b`) to M.
                #[cfg(test)]
                let e06i_equal = budget;
                let budget = if gms.w.is_some() {
                    let b = gms
                        .weighted_budget(remaining, gr, ch, [ngr, nch])
                        .unwrap_or(budget);
                    #[cfg(all(test, feature = "experiments"))]
                    if let (Some(v), Some(w)) = (&mut self.split_log, gms.w) {
                        v.push(SplitRec {
                            unit: gr * nch + ch,
                            remaining,
                            equal: budget,
                            budget: b,
                            capped: gms.cap[gr],
                            w,
                            live: gms.live,
                            n: ngr * nch,
                        });
                    }
                    b
                } else if gms.has_shift() {
                    #[cfg(feature = "experiments")]
                    let b = if ch == 0 {
                        let d = gms.shift.map_or(0, |m| m.shift(budget, gms.r[gr]));
                        s_target = budget - d;
                        budget + d
                    } else {
                        s_target
                    };
                    #[cfg(not(feature = "experiments"))]
                    let b = budget;
                    b
                } else {
                    budget
                };
                // E-06i diagnosis (tests only, off by default): the granule keeps the equal
                // split of 09 §4 instead of S2/S1 (counterfactual).
                #[cfg(test)]
                let budget = if crate::e06i_tests::reverted(e06i_k, gr) {
                    e06i_equal
                } else {
                    budget
                };
                // 17 §10.5: the VBR first pass has no budget to split — every unit may use
                // the part 2 + 3 limit.
                let budget = if self.vbr_direct { MAX_PART23 } else { budget };
                let budget = budget.min(MAX_PART23);
                // E-06g diagnosis (tests only, off by default): an M unit of an M/S frame
                // takes the shares of the frame's remaining all-zero S units as well.
                #[cfg(test)]
                let budget = if ms_frame && ch == 0 && crate::e06g_tests::s_share_to_m() {
                    #[allow(clippy::cast_possible_truncation)] // ≤ 2
                    let zero_s = (gr..ngr)
                        .filter(|&g| xr[g][1].iter().all(|&v| v == 0.0))
                        .count() as u32;
                    (remaining / (left - zero_s).max(1)).min(MAX_PART23)
                } else {
                    budget
                };
                w_left -= weight(gr);
                let m = masks
                    .as_ref()
                    .map(|m: &[[[f32; MAX_BANDS]; 2]; 2]| &m[gr][ch]);
                let gr0 = if smooth_frame && gr == 1 {
                    g0[ch]
                } else {
                    None
                };
                if smooth_frame {
                    self.repr_gr0 = gr0;
                }
                #[cfg(feature = "experiments")]
                {
                    self.iso.0 = gr;
                }
                let zero = gms.zero.then(|| self.ms_zero[gr][ch]);
                // E-23: the plan's analysis of this unit (G1's zeroing changes the lines).
                let an = if zero.is_none() {
                    gms.take_an(gr * nch + ch)
                } else {
                    None
                };
                let mut coded = self.fit(
                    &xr[gr][ch],
                    ch,
                    budget,
                    bt[gr],
                    ratio(gr, ch),
                    m,
                    zero.as_ref(),
                    an,
                );
                if smooth_frame {
                    self.repr_gr0 = None;
                }
                if keep {
                    prep[ch] = self.hole_prep.take();
                }
                if hole && !ms_frame {
                    if let Some(p) = &prep[ch] {
                        let mut one = [(&mut coded, &**p)];
                        self.fill_gain(&mut one, budget, &[st.ath_l[gr][ch]; 2], false);
                        self.sf_repr_after(&mut coded, &p.0, gr0.as_ref());
                    }
                }
                if !(hole && ms_frame) {
                    if let (Some(p), Some(r0)) = (&prep[ch], &gr0) {
                        self.smooth_gain(&mut coded, p, r0);
                    }
                }
                budgets[ch] = budget;
                #[cfg(test)]
                crate::e06i_tests::log_unit(e06i_k, gr, ch, remaining, budget, coded.bits());
                remaining -= coded.bits();
                left -= 1;
                gran[ch] = Some(coded);
            }
            if hole && ms_frame {
                if let ([Some(g0), Some(g1)], [Some(p0), Some(p1)]) = (&mut gran, &prep) {
                    let b = g0.bits() + budgets[1];
                    let mut two = [(g0, &**p0), (g1, &**p1)];
                    self.fill_gain(&mut two, b, &st.ath_l[gr], true);
                }
                for ch in 0..nch {
                    let gr0 = if smooth_frame && gr == 1 {
                        g0[ch]
                    } else {
                        None
                    };
                    if let (Some(g), Some(p)) = (&mut gran[ch], &prep[ch]) {
                        self.sf_repr_after(g, &p.0, gr0.as_ref());
                        if let Some(r0) = &gr0 {
                            self.smooth_gain(g, p, r0);
                        }
                    }
                }
                remaining = rem_gr - gran.iter().flatten().map(Granule::bits).sum::<u32>();
            }
            // 14 §3.6: the filling stays inside the frame budget (no wrap-around).
            #[cfg(test)]
            assert!(remaining <= budget_bits);
            for ch in 0..nch {
                let Some(coded) = gran[ch].take() else {
                    continue;
                };
                #[cfg(test)]
                rec.push((coded.ix, coded.gg, coded.sfc));
                let gc = &mut si.gr[gr][ch];
                coded.plan.apply(gc);
                #[allow(clippy::cast_possible_truncation)] // ≤ 4095
                let bits = coded.bits() as u16;
                gc.part2_3_length = bits;
                gc.global_gain = coded.gg;
                gc.scalefac_compress = coded.sfc.compress;
                gc.scalefac_scale = coded.sfc.scale;
                gc.preflag = coded.sfc.preflag;
                gc.subblock_gain = coded.sfc.sbg;
                // 09 §6.9 (E-05j): granule 1's shared groups of the Annex C loops.
                #[cfg(feature = "experiments")]
                if gr == 1 && matches!(self.cfg.quant_search, QuantSearch::IsoLoop(_)) {
                    si.scfsi[ch] = coded.sfc.scfsi;
                }
                if smooth_frame {
                    // 09 §6.5.2: granule 0's final representation; granule 1's shared groups.
                    if gr == 0 {
                        g0[ch] = Some(coded.sfc);
                    } else {
                        si.scfsi[ch] = coded.sfc.scfsi;
                    }
                }
                #[cfg(test)]
                let start = main.bit_len();
                if self.count_only {
                    zero_bits(main, coded.bits());
                } else {
                    // E-56 ⓐ: the same bits through a 64-bit gathering sink.
                    let mut pk = huffman::Packer::new(main);
                    self.write_part2(&mut pk, &coded.sfc);
                    huffman::write(&mut pk, &coded.ix, &coded.plan, sfb_row);
                    pk.finish();
                }
                // 09 §9 ② (and ⑥c for `sf_repr`): part 2 + part 3 = the bits written.
                #[cfg(test)]
                assert_eq!(main.bit_len() - start, coded.bits() as usize);
            }
        }
        #[cfg(test)]
        if let (Some(r), Some(v)) = (measure, &mut self.lr_nmr) {
            v.push(lr_nmr_of(&r, &rec, nch, header.mode_extension & 2 != 0));
        }
    }

    /// S-71 (12 §3.2.4, C65): the correlation rule over the frame's M/S decision `ms` —
    /// records the trace, and where the decision chose M/S on the gain search (`hull` =
    /// the hull floors chose: left alone) it may take M/S away: the rule's candidate (from
    /// M/S only after its entry run) through the shared hysteresis (12 §3.1), a silent frame
    /// keeping the mode and the run.
    fn ms_corr_frame(
        &mut self,
        ms: bool,
        corr: &[stereo::GranuleCorr],
        stats: &[GranuleStats],
        hull: bool,
        bt: &[BlockType],
        df: &[stereo::diffuse::Feat],
    ) -> bool {
        #[cfg(feature = "experiments")]
        if let Some(t) = self.ms_corr_trace.as_mut() {
            t.extend_from_slice(corr);
        }
        #[cfg(feature = "experiments")]
        if let Some(t) = self.ms_diffuse_trace.as_mut() {
            t.extend_from_slice(df);
        }
        let Some(rule) = self.ms_corr else {
            return ms;
        };
        // S-73 (12 §3.2.4.2): the frame's attack classes (only with the guard or its trace).
        #[cfg(feature = "experiments")]
        let traced = self.ms_guard_trace.is_some();
        #[cfg(not(feature = "experiments"))]
        let traced = false;
        let class = if self.ms_guard != 0 || traced {
            let (c, prev) = stereo::ms_guard::classes(corr, bt, self.ms_guard_prev);
            self.ms_guard_prev = prev;
            c
        } else {
            0
        };
        if !ms || hull {
            self.ms_corr_run = 0;
            #[cfg(feature = "experiments")]
            self.ms_guard_log(class, false, ms);
            return ms;
        }
        // S-73: a guarded frame stays M/S — before the rule and its hysteresis (forced, the
        // entry run restarts).
        if class & self.ms_guard != 0 && !stereo::silent(stats) {
            self.ms_corr_run = 0;
            self.ms_corr_n.0 += 1;
            #[cfg(feature = "experiments")]
            self.ms_guard_log(class | stereo::ms_guard::GUARDED, true, true);
            return true;
        }
        // S-75 (12 §3.2.4.3): a frame of diffuse shape stays M/S the same way.
        if let Some(g) = self.ms_diffuse {
            if g.holds(corr, df) && !stereo::silent(stats) {
                self.ms_corr_run = 0;
                self.ms_corr_n.0 += 1;
                #[cfg(feature = "experiments")]
                self.ms_guard_log(class | stereo::ms_guard::GUARDED, true, true);
                return true;
            }
        }
        let st = self.stereo;
        let out = if stereo::silent(stats) {
            st.hysteresis(st.ms, None)
        } else {
            let mut cand = rule.ms_candidate(corr, st.ms);
            // 2바퀴: the entry run — from M/S, L/R only after `k` such frames in a row.
            self.ms_corr_run = if cand { 0 } else { self.ms_corr_run + 1 };
            if st.ms && self.ms_corr_run < u32::from(rule.k) {
                cand = true;
            }
            st.hysteresis(cand, Some(cand))
        };
        self.ms_corr_n.0 += 1;
        self.ms_corr_n.1 += u64::from(!out);
        #[cfg(feature = "experiments")]
        self.ms_guard_log(class, true, out);
        out
    }

    /// S-73: one frame of the class trace — the classes, `JUDGED` when the rule judged it,
    /// `LR` when it codes L/R.
    #[cfg(feature = "experiments")]
    fn ms_guard_log(&mut self, class: u8, judged: bool, ms: bool) {
        if let Some(t) = self.ms_guard_trace.as_mut() {
            let j = if judged { stereo::ms_guard::JUDGED } else { 0 };
            let l = if ms { 0 } else { stereo::ms_guard::LR };
            t.push(class | j | l);
        }
    }

    /// The M/S decision of one two-channel frame (design 12 §2–§3, §7): L/R masks and rule
    /// statistics per granule, the level of [`Config::ms`], the state update. An M/S frame
    /// gets `xr ← (M, S)` and returns the M·S masks (`min_lr`, 12 §2.3); [`MsStereo::MsHull`]
    /// also returns the chosen mode's hull units and `K_NORMAL` hulls (12 §3.3 reuse).
    #[allow(
        clippy::type_complexity,
        clippy::needless_range_loop, // gr, ch index several arrays
        clippy::too_many_lines
    )]
    fn stereo_frame<'r>(
        &mut self,
        xr: &mut [[[f32; 576]; 2]; 2],
        bt: [BlockType; 2],
        ratio: &dyn Fn(usize, usize) -> Option<(&'r [f32; 22], &'r [[f32; 13]; 3])>,
        hull_path: bool,
        budget_bits: u32,
    ) -> (
        bool,
        Option<[[[f32; MAX_BANDS]; 2]; 2]>,
        Option<(Vec<hull::Unit>, hull::Prebuilt)>,
    ) {
        let ngr = usize::from(self.cfg.header.granules());
        let row = self.cfg.sfb_row;
        let huff = |x: &[f32; 576], bt: BlockType| {
            if bt == BlockType::Short {
                reorder_short(x, row)
            } else {
                *x
            }
        };
        let mut stats = [GranuleStats::default(); 2];
        let mut sig = [[[0.0f32; 576]; 2]; 2];
        let mut ms_mask = [[[0.0f32; MAX_BANDS]; 2]; 2];
        let mut lr = Vec::with_capacity(2 * ngr);
        // 12 §2.3.1: the reassignment fixes the hull path's candidate sets, so there; the
        // gain search takes it with G1 `gain_ms_mask = Apply` (12 §3.2.1, E-06h).
        // `ReassignGated` (12 §2.3.1.1) adds a per-granule gate: `Some(τ⁻¹)`.
        let reassign =
            (hull_path || self.gain_ms_mask_applies()) && self.cfg.ms_mask_mono != MsMaskMono::Off;
        #[cfg(feature = "experiments")]
        let gate = self.cfg.ms_mask_mono.gate_inv_tau();
        self.ms_zero = [[[false; MAX_BANDS]; 2]; 2];
        // S-71 (12 §3.2.4): the granules' L/R correlations, only for the rule or the trace.
        #[cfg(feature = "experiments")]
        let want_corr = self.ms_corr.is_some() || self.ms_corr_trace.is_some();
        // S-75 (12 §3.2.4.3): the granules' shape features, only for the guard or the trace.
        #[cfg(feature = "experiments")]
        let want_feat = self.ms_diffuse.is_some() || self.ms_diffuse_trace.is_some();
        #[cfg(not(feature = "experiments"))]
        let want_corr = self.ms_corr.is_some();
        // E-73: the diffuse guard in both builds (only with the rule — `ms_corr_frame` reads
        // it after the rule's `None` return).
        #[cfg(not(feature = "experiments"))]
        let want_feat = self.ms_diffuse.is_some() && want_corr;
        let mut feat = [stereo::diffuse::Feat::default(); 2];
        let mut corr = [stereo::GranuleCorr::default(); 2];
        // E-06d: zeroed and total S energy per granule (`Reassign` diagnostics).
        #[cfg(test)]
        let mut s_energy = [[0f64; 2]; 2];
        for gr in 0..ngr {
            let (xl, xrr) = (huff(&xr[gr][0], bt[gr]), huff(&xr[gr][1], bt[gr]));
            let (al, ml) = self.band_mask(&xl, &xr[gr][0], bt[gr], ratio(gr, 0));
            let (ar, mr) = self.band_mask(&xrr, &xr[gr][1], bt[gr], ratio(gr, 1));
            let (m, s) = stereo::ms_forward(&xr[gr][0], &xr[gr][1]);
            let (mh, sh) = (huff(&m, bt[gr]), huff(&s, bt[gr]));
            let mm = stereo::min_lr(&ml, &mr);
            stats[gr] = GranuleStats::new(&xl, &xrr, &mh, &sh, &ml, &mr, &al.lay);
            if want_corr {
                corr[gr] = stereo::GranuleCorr::new(&xl, &xrr, &ml, &mr, &al.lay, &stats[gr]);
            }
            if want_feat {
                feat[gr] = stereo::diffuse::Feat::new(&xl, &xrr, &ml, &mr, &al.lay);
            }
            sig[gr] = [m, s];
            ms_mask[gr] = [mm, mm];
            if reassign {
                let em = self.band_mask(&mh, &m, bt[gr], None).0.energy;
                let es = self.band_mask(&sh, &s, bt[gr], None).0.energy;
                // 12 §2.3.1.1: a failing granule keeps `min_lr` and no ties — `Off`'s masks.
                #[cfg(feature = "experiments")]
                if let Some(inv_tau) = gate {
                    let pass = stereo::gate_passes(&em, &es, inv_tau);
                    #[cfg(test)]
                    crate::e06d_tests::GATE.with(|c| {
                        let (p, n) = c.get();
                        c.set((p + u32::from(pass), n + 1));
                    });
                    if !pass {
                        lr.push((al, ml));
                        lr.push((ar, mr));
                        continue;
                    }
                }
                for b in 0..MAX_BANDS {
                    #[allow(unused_mut)]
                    let (mut mask_m, mut mask_s, mut zm, mut zs) =
                        stereo::reassign_band(em[b], es[b], mm[b]);
                    // E-06d diagnosis variants (tests only; 0 = the rule).
                    #[cfg(test)]
                    {
                        let v = crate::e06d_tests::VARIANT.with(core::cell::Cell::get);
                        if v & 1 != 0 && zm {
                            (mask_m, mask_s, zm) = (mm[b], mm[b], false);
                        }
                        if v & 2 != 0 {
                            (mask_m, mask_s) = (mm[b], mm[b]);
                        }
                        // Bit 3: only granules with Σ E_S ≤ 10⁻³ Σ E_M (near L = R).
                        if v & 4 != 0 && es.iter().sum::<f32>() > 1e-3 * em.iter().sum::<f32>() {
                            (mask_m, mask_s, zm, zs) = (mm[b], mm[b], false, false);
                        }
                    }
                    ms_mask[gr][0][b] = mask_m;
                    ms_mask[gr][1][b] = mask_s;
                    self.ms_zero[gr][0][b] = zm;
                    self.ms_zero[gr][1][b] = zs;
                    #[cfg(test)]
                    {
                        s_energy[gr][1] += f64::from(es[b]);
                        if zs {
                            s_energy[gr][0] += f64::from(es[b]);
                        }
                    }
                }
            }
            lr.push((al, ml));
            lr.push((ar, mr));
        }
        let st = self.stereo;
        let stats = &stats[..ngr];
        let mut pre = None;
        let ms = match self.cfg.ms {
            MsStereo::LrOnly => false,
            MsStereo::MsAlways => true,
            MsStereo::MsRule => st.fast(stats),
            // Without `experiments` only `MsRule` gets here (the rest are refused).
            _ if !crate::EXPERIMENTS => st.fast(stats),
            MsStereo::MsHull | MsStereo::MsHullUncapped => match self.lambda_prev {
                // 12 §3.3: no λ yet (first frame) or no hulls (gain search) → the rule.
                Some(lambda) if hull_path && !stereo::silent(stats) => {
                    #[allow(clippy::cast_possible_truncation)] // ≤ 4
                    let per = budget_bits / (2 * ngr) as u32;
                    let lr: Vec<hull::Unit> = lr
                        .into_iter()
                        .map(|(an, m)| {
                            self.hull_unit(
                                Self::prepare_masked(an, m, rate::Sfb21Cost::ONE, self.cap()),
                                per,
                            )
                        })
                        .collect();
                    let mut msu = Vec::with_capacity(2 * ngr);
                    for gr in 0..ngr {
                        for ch in 0..2 {
                            let x = &sig[gr][ch];
                            let an = self.band_mask(&huff(x, bt[gr]), x, bt[gr], None).0;
                            let p = Self::prepare_masked(
                                an,
                                ms_mask[gr][ch],
                                rate::Sfb21Cost::ONE,
                                self.cap(),
                            );
                            msu.push(self.hull_unit(p, per));
                        }
                    }
                    let capped = self.cfg.ms == MsStereo::MsHull;
                    let mut lr = lr;
                    self.set_eps_hat(&mut lr, 2);
                    self.set_eps_hat(&mut msu, 2);
                    self.set_zones(&mut lr, 2, false);
                    self.set_zones(&mut msu, 2, true);
                    self.set_ms_zero(&mut msu);
                    let mode = self.cfg.hull_shift;
                    let (j_lr, p_lr) = hull::floor_cost(&lr, lambda, capped, mode);
                    let (j_ms, p_ms) = hull::floor_cost(&msu, lambda, capped, mode);
                    let ms = st.normal(j_lr, j_ms);
                    #[cfg(test)]
                    crate::e05c_tests::J_LOG.with(|v| v.borrow_mut().push((j_lr, j_ms, lambda)));
                    #[cfg(test)]
                    for g in 0..ngr {
                        let u = 2 * g..2 * g + 2;
                        let jl = hull::floor_cost(&lr[u.clone()], lambda, capped, mode).0;
                        let jm = hull::floor_cost(&msu[u], lambda, capped, mode).0;
                        crate::e05e_tests::J_GR_LOG.with(|v| v.borrow_mut().push((jl, jm)));
                    }
                    pre = Some(if ms { (msu, p_ms) } else { (lr, p_lr) });
                    ms
                }
                _ => st.fast(stats),
            },
        };
        let ms = self.ms_corr_frame(
            ms,
            &corr[..ngr],
            stats,
            pre.is_some(),
            &bt[..ngr],
            &feat[..ngr],
        );
        self.stereo.commit(ms);
        // 17 §10.16 (S-64): the rule's own choice (12 §3.2 level ①, its hysteresis on its own
        // state), whatever mode the frame codes — the share `r` the next frames' `L` reads.
        #[cfg(feature = "experiments")]
        if self.cfg.vbr_l_ms_slope.is_some() {
            let (sh, n) = &mut self.ms_shadow;
            let r = sh.fast(stats);
            sh.commit(r);
            *n += 1;
        }
        #[cfg(test)]
        crate::e06d_tests::log_ms(ms, pre.is_some(), &ms_mask, &self.ms_zero, &s_energy, ngr);
        if !ms {
            return (false, None, pre);
        }
        // 12 §3.2.3 C50 (S-61): the M unit of a long granule keeps noise up to Δ dB over its
        // mask on sfb 18–20 (≈ 9.6–16 kHz); S2 then weighs M by the raised mask.
        #[cfg(feature = "experiments")]
        if let Some(k) = match self.cfg.ms_hf_margin_db {
            3 => Some(1.995_262_3f32),
            6 => Some(3.981_071_7f32),
            _ => None,
        } {
            for gr in 0..ngr {
                if bt[gr] != BlockType::Short {
                    for m in &mut ms_mask[gr][0][18..=20] {
                        *m *= k;
                    }
                }
            }
        }
        xr[..ngr].copy_from_slice(&sig[..ngr]);
        (true, Some(ms_mask), pre)
    }

    /// G1 (12 §3.2.1, E-06h): the gain search applies `ms_mask_mono` in M/S frames.
    #[allow(clippy::unused_self)]
    fn gain_ms_mask_applies(&self) -> bool {
        #[cfg(feature = "experiments")]
        return self.cfg.gain_ms_mask == crate::stereo::GainMsMask::Apply;
        #[cfg(not(feature = "experiments"))]
        false
    }

    /// 12 §3.2.1 (E-06h) inputs of an M/S frame of the gain search (`xr` = M, S; `masks` its
    /// coding masks): per unit the S2 weight `w_u` (audible lines × the SHORT weight of
    /// R-15 (a1), `weight`) and whether energy is left after G1's zeroing (`live`), per
    /// granule S1's `r`. Band energies are the flat analysis of the coded signal, kept in
    /// the plan for the gain search (E-23).
    #[allow(clippy::many_single_char_names)] // p, w, e, z, u, x as in 12 §3.2.1
    fn gain_ms_plan(
        &self,
        xr: &[[[f32; 576]; 2]; 2],
        bt: [BlockType; 2],
        masks: Option<&[[[f32; MAX_BANDS]; 2]; 2]>,
        weight: &dyn Fn(usize) -> u64,
    ) -> GainMsPlan {
        let ngr = usize::from(self.cfg.header.granules());
        let row = self.cfg.sfb_row;
        let split = self.cfg.gain_ms_split.weighted();
        let capped = self.cfg.gain_ms_split.capped();
        let mut p = GainMsPlan {
            #[cfg(feature = "experiments")]
            shift: self.cfg.ms_bit_shift,
            zero: self.gain_ms_mask_applies() && self.cfg.ms_mask_mono != MsMaskMono::Off,
            ..GainMsPlan::default()
        };
        let Some(masks) = masks.filter(|_| split || p.has_shift()) else {
            return p;
        };
        let mut w = [0u64; 4];
        p.an.reserve_exact(2 * ngr);
        // `fit`'s flat branch (E-24: the LSF default path).
        let flat_fit = self.cfg.rate == Quantiser::Flat
            || (self.cfg.header.version.is_lsf() && !self.cfg.lsf_gain());
        for gr in 0..ngr {
            #[cfg(feature = "experiments")]
            let mut e = [[0f32; MAX_BANDS]; 2];
            #[cfg_attr(not(feature = "experiments"), allow(unused_assignments))]
            let mut nb = 0;
            for ch in 0..2 {
                let x = &xr[gr][ch];
                let xh = if bt[gr] == BlockType::Short {
                    reorder_short(x, row)
                } else {
                    *x
                };
                // E-24: the flat quantiser (the LSF default) never reads the analysis, so
                // only the band energies are formed there (the same sums, bit for bit).
                let (lay, energy, an) = if flat_fit {
                    let (lay, energy) = self.band_energy(&xh, x, bt[gr]);
                    (lay, energy, None)
                } else {
                    let an = self.band_mask(&xh, x, bt[gr], None).0;
                    (an.lay, an.energy, Some(an))
                };
                nb = lay.bands();
                #[cfg(feature = "experiments")]
                {
                    e[ch] = energy;
                }
                let u = 2 * gr + ch;
                w[u] =
                    self.unit_weight(&lay, &energy[..nb], &masks[gr][ch], an.as_ref(), bt[gr], ch)
                        * weight(gr);
                #[cfg(test)]
                {
                    let (mut n, mut sum) = (0u32, 0f64);
                    for (b, (&e, &m)) in energy[..nb].iter().zip(&masks[gr][ch][..nb]).enumerate() {
                        if e > m {
                            #[allow(clippy::cast_possible_truncation)] // ≤ 576
                            let k = lay.band(b).len() as u32;
                            n += k;
                            sum += f64::from(k)
                                * 10.0
                                * (f64::from(e) / f64::from(m).max(1e-30)).log10();
                        }
                    }
                    let mean = if n > 0 { sum / f64::from(n) } else { 0.0 };
                    p.diag[u] = (u64::from(n), mean);
                }
                let z = &self.ms_zero[gr][ch];
                p.live[u] = (0..nb).any(|b| !(p.zero && z[b]) && energy[b] > 0.0);
                p.an.push(an);
            }
            #[cfg(feature = "experiments")]
            {
                p.r[gr] = crate::stereo::s_ratio(&e[0][..nb], &e[1][..nb]);
            }
            // v2 (12 §3.2.1, S-43; E-19): S has more audible lines than M → the granule
            // keeps the equal split.
            p.cap[gr] = capped && crate::stereo::gain_ms_capped(w[2 * gr], w[2 * gr + 1]);
        }
        if split {
            p.w = Some(w);
        }
        p
    }

    /// S2's unit weight before the SHORT factor (12 §3.2.1): the audible lines, or with
    /// C49 (12 §3.2.3, S-61) the depth-weighted lines or the unit's bit demand at its mask.
    #[allow(clippy::unused_self)] // `self` only with `experiments`
    fn unit_weight(
        &self,
        lay: &Layout,
        energy: &[f32],
        mask: &[f32; MAX_BANDS],
        an: Option<&Analysed>,
        bt: BlockType,
        ch: usize,
    ) -> u64 {
        let nb = energy.len();
        #[cfg(feature = "experiments")]
        match (self.cfg.ms_split_weight, an) {
            (crate::stereo::MsSplitWeight::Depth(d), _) => {
                return crate::stereo::depth_weight(lay, energy, &mask[..nb], d);
            }
            (
                w @ (crate::stereo::MsSplitWeight::Demand
                | crate::stereo::MsSplitWeight::DemandS(_)),
                Some(an),
            ) => {
                let k = match w {
                    crate::stereo::MsSplitWeight::DemandS(3) if ch == 1 => 0.501_187_2f32,
                    crate::stereo::MsSplitWeight::DemandS(6) if ch == 1 => 0.251_188_6f32,
                    _ => 1.0,
                };
                let p = Self::prepare_masked(
                    an.clone(),
                    mask.map(|m| m * k),
                    self.init_cost(),
                    self.cap_bt(bt),
                );
                let gg = i32::from(p.init.gg0).max(rate::over_floor(&p.an, &p.sfc));
                return u64::from(rate::rate_at(&p.an, &p.sfc, gg.min(255), lay.row).unwrap_or(0));
            }
            _ => {}
        }
        let _ = (an, bt, ch);
        crate::stereo::audible_lines(lay, energy, &mask[..nb])
    }

    /// Band-zero rules of the boundary zone (design 14 §3, E-08b; §3.2.1, E-08c) for units
    /// in order `gr·nch + ch`; `ms` = the units code (M, S). Short granules keep pure cost
    /// (14 §3.3); slot 1 switching between R and S starts from [`BandState::START`] (14
    /// §3.1). Every granule of the frame is ruled from the state before the frame (D-0064
    /// ⑨); `Audible`'s `D_0,g−1` is `d0_prev` for granule 0 and granule 0's `D_0` for
    /// granule 1 (`d0_prev` again when granule 0 is short). `Smoothed` marks the zone bands
    /// for [`hull::FrameOut::zone_x`].
    fn set_zones(&self, units: &mut [hull::Unit], nch: usize, ms: bool) {
        let mode = self.cfg.band_hysteresis;
        let s_low = ms && self.cfg.s_band_offset == 1;
        if mode == BandHysteresis::Off && !s_low {
            return;
        }
        let b_max = b_max_long(self.cfg.sfb_row, self.cfg.cut);
        let h_aud = h_aud(self.cfg.header.sample_rate_hz());
        let mut prev: [Option<[f32; 3]>; 2] = [None; 2];
        for (c, u) in units.iter_mut().enumerate() {
            if u.an.lay.is_short() {
                continue;
            }
            let slot = c % nch;
            let st = if slot == 1 && ms != self.band_s {
                BandState::START
            } else {
                self.band[slot]
            };
            let zone = zone_of(b_max, slot == 1 && s_low);
            let d0: [f32; 3] = core::array::from_fn(|i| zone_d0(u, zone[i]));
            let p = prev[slot].unwrap_or(st.d0_prev);
            let peak = core::array::from_fn(|i| p[i].max(d0[i]));
            prev[slot] = Some(d0);
            u.zero = zone_rules(b_max, st, mode, slot == 1 && s_low, peak, d0, h_aud).0;
            if mode == BandHysteresis::Smoothed {
                #[allow(clippy::cast_possible_truncation)] // < 39
                {
                    u.track = zone.map(|b| b as u8);
                }
            }
        }
    }

    /// [`MsMaskMono::Reassign`]'s zero-coded bands (12 §2.3.1) on M/S units in order
    /// `gr·2 + ch`: candidates = band zero only. A band 14 §3.4 already zeroes stays as it is.
    fn set_ms_zero(&self, units: &mut [hull::Unit]) {
        for (c, u) in units.iter_mut().enumerate() {
            let z = &self.ms_zero[c / 2][c % 2];
            for (rule, &zero) in u.zero.iter_mut().zip(z) {
                if zero && *rule != ZeroRule::Forced {
                    *rule = ZeroRule::Only;
                }
            }
        }
    }

    /// The boundary-zone state per slot (tests).
    #[cfg(test)]
    pub(crate) fn band_state(&self) -> [BandState; 2] {
        self.band
    }

    /// [`BandHysteresis::Audible`]'s frame clean-up (14 §3.2.1 `after_finalize`): a zone
    /// band whose two long granules go (s → ¬s → s) from the state `s` before the frame
    /// ends (off, off) — granule 1 zeroed if `s` is on, granule 0 if off — and that
    /// granule's Huffman bits are counted again (part 2 unchanged, the bits only fall).
    /// Runs after finalising and the gap correction, before the state update. Returns the
    /// clean-ups made.
    fn after_finalize(
        &self,
        units: &[hull::Unit],
        coded: &mut [hull::Coded],
        nch: usize,
        ms: bool,
    ) -> u32 {
        if !self.cfg.band_hysteresis.is_audible() || units.len() != 2 * nch {
            return 0;
        }
        let s_low = ms && self.cfg.s_band_offset == 1;
        let b_max = b_max_long(self.cfg.sfb_row, self.cfg.cut);
        let mut n = 0;
        for slot in 0..nch {
            let (c0, c1) = (slot, nch + slot);
            if units[c0].an.lay.is_short() || units[c1].an.lay.is_short() {
                continue;
            }
            let st = if slot == 1 && ms != self.band_s {
                BandState::START
            } else {
                self.band[slot]
            };
            let zone = zone_of(b_max, slot == 1 && s_low);
            for (i, &b) in zone.iter().enumerate() {
                let lay = &units[c0].an.lay;
                let o0 = coded[c0].ix[lay.band(b)].iter().any(|&v| v != 0);
                let o1 = coded[c1].ix[lay.band(b)].iter().any(|&v| v != 0);
                if let Some(g) = back_and_forth(st.on[i], o0, o1) {
                    let c = if g == 1 { c1 } else { c0 };
                    #[cfg(test)]
                    let before = coded[c].bits();
                    let ok = hull::zero_band(&units[c], &mut coded[c], b);
                    n += u32::from(ok);
                    #[cfg(test)]
                    crate::e08c_tests::CLEANUPS.with(|v| {
                        let lay = &units[c].an.lay;
                        let after: [bool; 2] = core::array::from_fn(|k| {
                            coded[[c0, c1][k]].ix[lay.band(b)].iter().any(|&v| v != 0)
                        });
                        v.borrow_mut().push(crate::e08c_tests::Cleanup {
                            s: st.on[i],
                            before: [o0, o1],
                            after,
                            ok,
                            bits: (before, coded[c].bits()),
                            recount: crate::e08c_tests::recount(&units[c], &coded[c]),
                            part2: coded[c].sfc.part2,
                        });
                    });
                }
            }
        }
        n
    }

    /// Update the boundary-zone state from a final frame (14 §3.1, §5: granule 0 → 1, slot
    /// 0 → 1; long granules only, 14 §3.3). `zone_x` = [`hull::FrameOut::zone_x`].
    fn update_zones(
        &mut self,
        units: &[hull::Unit],
        coded: &[hull::Coded],
        zone_x: &[[f32; 3]],
        nch: usize,
        ms: bool,
    ) {
        if nch == 2 && ms != self.band_s {
            self.band[1] = BandState::START;
            self.band_s = ms;
            #[cfg(test)]
            {
                self.band_fresh[1] = true;
            }
        }
        let mode = self.cfg.band_hysteresis;
        let s_low = ms && self.cfg.s_band_offset == 1;
        let b_max = b_max_long(self.cfg.sfb_row, self.cfg.cut);
        #[cfg(test)]
        let h_aud = h_aud(self.cfg.header.sample_rate_hz());
        for (c, (u, k)) in units.iter().zip(coded).enumerate() {
            let lay = &u.an.lay;
            if lay.is_short() {
                continue;
            }
            let slot = c % nch;
            let zone = zone_of(b_max, slot == 1 && s_low);
            for (i, &b) in zone.iter().enumerate() {
                let on = k.ix[lay.band(b)].iter().any(|&v| v != 0);
                #[cfg(test)]
                let age = self.band[slot].age[i];
                let x = zone_x.get(c).map_or(0.0, |x| x[i]);
                #[allow(unused_variables)]
                let (changed, audible) = self.band[slot].update_with(i, on, mode, zone_d0(u, b), x);
                #[cfg(test)]
                {
                    self.band_changes[slot].0 += u64::from(changed);
                    let quiet = u.an.energy[b] <= u.mask[b];
                    self.band_changes[slot].2 += u64::from(changed && quiet);
                    let flip = changed && audible && !self.band_fresh[slot];
                    self.band_audible[slot].0 += u64::from(flip);
                    // 14 §3.2.2: a release is an allowed flip inside `H_aud`, not a break.
                    #[cfg(feature = "experiments")]
                    let released = u.zero[b] == ZeroRule::Release;
                    #[cfg(not(feature = "experiments"))]
                    let released = false;
                    let broken = mode.is_audible() && age < h_aud && !released;
                    self.band_audible[slot].1 += u64::from(flip && broken);
                    #[cfg(feature = "experiments")]
                    if released {
                        crate::e08e_tests::RELEASES.with(|v| {
                            v.borrow_mut().push(crate::e08e_tests::Released {
                                on,
                                changed,
                                audible,
                                age: self.band[slot].age[i],
                            });
                        });
                    }
                    let e = k.sfc.exponent(i32::from(k.gg), b);
                    if u.an.energy[b] > 0.0 && u.mask[b] > 0.0 {
                        let n = rate::band_noise_in(&u.an.x, &k.ix, e, lay, b);
                        self.band_nmr.push(f64::from(n) / f64::from(u.mask[b]));
                    }
                }
            }
            #[cfg(test)]
            {
                self.band_changes[slot].1 += 1;
                self.band_fresh[slot] = false;
                // E-08e: sfb 18 `N/M` of every long granule/channel (T-42 §3.28 column).
                #[cfg(feature = "experiments")]
                if lay.bands() > 18 && u.an.energy[18] > 0.0 && u.mask[18] > 0.0 {
                    let e = k.sfc.exponent(i32::from(k.gg), 18);
                    let n = rate::band_noise_in(&u.an.x, &k.ix, e, lay, 18);
                    crate::e08e_tests::NMR18.with(|v| {
                        v.borrow_mut().push(f64::from(n) / f64::from(u.mask[18]));
                    });
                }
            }
        }
    }

    /// `ε̂` of [`HullShift::ErrorAdaptive`] for units in order `gr·nch + ch` (the
    /// history before this frame; 0 with the other shifts).
    fn set_eps_hat(&self, units: &mut [hull::Unit], nch: usize) {
        if self.cfg.hull_shift != HullShift::ErrorAdaptive {
            return;
        }
        for (c, u) in units.iter_mut().enumerate() {
            let kind = usize::from(u.an.lay.block == BlockType::Short);
            u.eps_hat = i32::from(self.drift_hist[c % nch][kind].median());
        }
    }

    /// One hull unit (09 §6.1) of prepared inputs at unit budget `per`, with the E-05b test
    /// hooks.
    #[allow(clippy::unused_self)] // the test hooks read it
    fn hull_unit(&mut self, p: Prepared, per: u32) -> hull::Unit {
        #[allow(unused_mut)]
        let mut u = hull::Unit::new(
            p.an,
            &p.mask,
            p.init,
            p.sfc,
            per,
            self.cfg.hull_gg1,
            self.resv_full,
        );
        u.w21 = self.cfg.sfb21_cost();
        u.sf_repr = self.cfg.sf_repr;
        #[cfg(test)]
        {
            let row = self.cfg.sfb_row;
            u.no_shift = self.hull_no_shift;
            if let Some(v) = &mut self.hull_gg1_err {
                let f = rate::search_gg(&u.an, &u.sfc, u.init.gg0, per, None, row);
                let silent = u.an.a.iter().all(|&a| a == 0.0);
                if !f.fallback && !silent && i32::from(f.gg) > rate::over_floor(&u.an, &u.sfc) {
                    v.push(u.gg1 - i32::from(f.gg));
                }
            }
            if self.hull_centre_search {
                let f = rate::search_gg(&u.an, &u.sfc, u.init.gg0, per, None, row);
                if !f.fallback {
                    u.gg1 = i32::from(f.gg);
                }
            }
        }
        #[cfg(not(test))]
        let _ = per;
        u
    }

    /// [`QuantSearch::Hull`]: the whole frame at once (design 09 §6) — side info with
    /// granule 1's `scfsi`, then the main data. `masks` replaces the model masks (M/S
    /// frames); `pre` is the M/S decision's units and hulls of the chosen mode.
    #[allow(
        clippy::needless_range_loop, // gr, ch index several arrays
        clippy::type_complexity,
        clippy::too_many_arguments,
        clippy::too_many_lines, // test-only logging
        clippy::semicolon_if_nothing_returned // `Rec` is `()` outside tests
    )]
    fn code_frame_hull<'r>(
        &mut self,
        xr: &[[[f32; 576]; 2]; 2],
        bt: [BlockType; 2],
        ratio: &dyn Fn(usize, usize) -> Option<(&'r [f32; 22], &'r [[f32; 13]; 3])>,
        masks: Option<&[[[f32; MAX_BANDS]; 2]; 2]>,
        pre: Option<(Vec<hull::Unit>, hull::Prebuilt)>,
        budget_bits: u32,
        ath: &[[[f32; 22]; 2]; 2],
        si: &mut SideInfo,
        main: &mut BitWriter,
    ) -> Rec {
        let nch = self.cfg.channels;
        let ngr = usize::from(self.cfg.header.granules());
        let row = self.cfg.sfb_row;
        #[allow(clippy::cast_possible_truncation)] // ≤ 4
        let per = budget_bits / (ngr * nch) as u32;
        let (mut units, prebuilt) = if let Some((u, p)) = pre {
            (u, Some(p))
        } else {
            {
                let mut units = Vec::with_capacity(ngr * nch);
                for gr in 0..ngr {
                    for ch in 0..nch {
                        let x = &xr[gr][ch];
                        let xh = if bt[gr] == BlockType::Short {
                            reorder_short(x, row)
                        } else {
                            *x
                        };
                        let p = match masks {
                            None => self.prepare(&xh, x, bt[gr], ratio(gr, ch)),
                            Some(m) => Self::prepare_masked(
                                self.band_mask(&xh, x, bt[gr], ratio(gr, ch)).0,
                                m[gr][ch],
                                rate::Sfb21Cost::ONE,
                                self.cap(),
                            ),
                        };
                        units.push(self.hull_unit(p, per));
                    }
                }
                (units, None)
            }
        };
        self.set_eps_hat(&mut units, nch);
        let ms = masks.is_some();
        self.set_zones(&mut units, nch, ms);
        if ms {
            self.set_ms_zero(&mut units);
        }
        let out = hull::code_frame(
            &units,
            nch,
            budget_bits,
            self.lambda_prev,
            prebuilt,
            self.cfg.hull_shift,
            self.cfg.hull_widen,
        );
        if out.lambda > 0.0 {
            self.lambda_prev = Some(out.lambda);
        }
        #[allow(clippy::cast_possible_truncation)] // a slope, f32 is enough for the outer layer
        {
            self.last_lambda = out.lambda as f32;
        }
        let mut out = out;
        #[allow(unused_variables)]
        let cleaned = self.after_finalize(&units, &mut out.coded, nch, ms);
        // 14 §3.6 (E-08d, D-0145 ②): after §6.6 and the clean-up, before the zone update.
        if crate::EXPERIMENTS && self.cfg.hole_fill != HfHoleFill::Off {
            self.fill_hull(&units, &mut out.coded, nch, ms, ath, budget_bits);
        }
        // 09 §6.5.2 (E-05h): granule 1 of each channel smoothed toward granule 0, last (the
        // frame bits do not rise).
        if crate::EXPERIMENTS && self.cfg.sf_smooth != SfSmooth::Off && units.len() == 2 * nch {
            self.smooth_hull(&units, &mut out.coded, nch);
        }
        #[cfg(test)]
        {
            self.band_audible[0].2 += u64::from(cleaned);
            out.stats.used = out.coded.iter().map(hull::Coded::bits).sum();
        }
        self.update_zones(&units, &out.coded, &out.zone_x, nch, ms);
        if self.cfg.hull_shift == HullShift::ErrorAdaptive {
            for (c, (u, d)) in units.iter().zip(&out.drift).enumerate() {
                if let Some(d) = *d {
                    let kind = usize::from(u.an.lay.block == BlockType::Short);
                    self.drift_hist[c % nch][kind].push(d);
                }
            }
        }
        #[cfg(test)]
        {
            self.hull_log.push(out.stats);
            for (u, c) in units.iter().zip(&out.coded) {
                let g = Granule {
                    ix: c.ix,
                    gg: c.gg,
                    sfc: c.sfc,
                    plan: c.plan,
                };
                let lay = u.an.lay;
                let fs = self.cfg.header.sample_rate_hz();
                let nmr = mask_nmr(&u.an.x, &g, lay, &u.an, &u.mask, fs);
                self.log.push(GranuleLog {
                    budget: per,
                    r_at_gg1: None,
                    quantizations: u.quantizations,
                    fallback: out.stats.fallback,
                    used: g.bits(),
                    nmr: flat_nmr(&u.an.x, &g, lay),
                    scale: g.sfc.scale,
                    part2: g.sfc.part2,
                    preflag: g.sfc.preflag,
                    block: lay.block,
                    nmr_mask: nmr.0,
                    nmr_mask_hi: nmr.1,
                    nmr_mask_mid: nmr.2,
                    bands: band_log(&u.an.x, &g, lay, &u.mask),
                    bound: u8::from(u.an.a.iter().all(|&v| v == 0.0)) * 2,
                });
            }
        }
        for gr in 0..ngr {
            for ch in 0..nch {
                let c = &out.coded[gr * nch + ch];
                let gc = &mut si.gr[gr][ch];
                c.plan.apply(gc);
                #[allow(clippy::cast_possible_truncation)] // ≤ 4095
                let bits = c.bits() as u16;
                gc.part2_3_length = bits;
                gc.global_gain = c.gg;
                gc.scalefac_compress = c.sfc.compress;
                gc.scalefac_scale = c.sfc.scale;
                gc.preflag = c.sfc.preflag;
                gc.subblock_gain = c.sfc.sbg;
                if gr == 1 {
                    si.scfsi[ch] = c.sfc.scfsi;
                }
            }
        }
        for gr in 0..ngr {
            for ch in 0..nch {
                let c = &out.coded[gr * nch + ch];
                #[cfg(test)]
                let start = main.bit_len();
                if self.count_only {
                    zero_bits(main, c.bits());
                } else {
                    // E-56 ⓐ: the same bits through a 64-bit gathering sink.
                    let mut pk = huffman::Packer::new(main);
                    rate::write_part2(&mut pk, &c.sfc);
                    huffman::write(&mut pk, &c.ix, &c.plan, row);
                    pk.finish();
                }
                // 09 §9 ②: count_bits(Exact) and part 2 with scfsi = the bits written.
                #[cfg(test)]
                assert_eq!(main.bit_len() - start, c.bits() as usize);
            }
        }
        rec_of(&out.coded)
    }

    /// E-06a measurement: the L/R signals (Huffman order) and L/R band masks of a frame
    /// before the M/S decision.
    #[cfg(test)]
    #[allow(clippy::type_complexity, clippy::needless_range_loop)]
    fn lr_reference<'r>(
        &self,
        xr: &[[[f32; 576]; 2]; 2],
        bt: [BlockType; 2],
        ratio: &dyn Fn(usize, usize) -> Option<(&'r [f32; 22], &'r [[f32; 13]; 3])>,
    ) -> Vec<(Analysed, [f32; MAX_BANDS])> {
        let ngr = usize::from(self.cfg.header.granules());
        let mut v = Vec::new();
        for gr in 0..ngr {
            for ch in 0..self.cfg.channels {
                let x = &xr[gr][ch];
                let xh = if bt[gr] == BlockType::Short {
                    reorder_short(x, self.cfg.sfb_row)
                } else {
                    *x
                };
                v.push(self.band_mask(&xh, x, bt[gr], ratio(gr, ch)));
            }
        }
        v
    }

    /// E-02 frame without reservoir (design 08 §6.5): feed `pcm` and code every frame whose
    /// block types are final, each into its own slots, `main_data_begin = 0`, appended to
    /// `out` (tests: E-01/E-02 comparisons; with [`BlockMode::Auto`] the output lags).
    #[cfg(test)]
    pub fn encode_frame(&mut self, pcm: &[f32], out: &mut Vec<u8>) {
        self.feed(pcm);
        while self.ready() {
            self.code_own_frame(out);
        }
    }

    /// MDCTs the coding hybrid filterbanks computed (tests: NORM blocks reuse the fast
    /// model's analysis MDCT, design 15 §2.1).
    #[cfg(test)]
    pub fn hybrid_mdcts(&self) -> u64 {
        self.hybrid.iter().map(|h| h.mdcts).sum()
    }

    /// Code the oldest ready frame into its own slots (tests).
    #[cfg(test)]
    pub fn code_own_frame(&mut self, out: &mut Vec<u8>) {
        let (len, padding) = self.cfg.frame_len(self.frame);
        self.frame += 1;
        let mut header = self.cfg.header;
        header.padding = padding;
        let slots = len - header.main_data_offset();
        let mut si = SideInfo::new(&header);
        let mut main = BitWriter::with_capacity(slots);
        #[allow(clippy::cast_possible_truncation)] // < 2^16 · 8
        self.code_frame(&mut header, (8 * slots) as u32, &mut si, &mut main);
        let start = out.len();
        out.extend_from_slice(&header.to_bytes());
        let mut side = BitWriter::with_capacity(header.side_info_len());
        si.write(&header, &mut side);
        out.extend_from_slice(side.as_bytes());
        main.align_byte(false);
        out.extend_from_slice(main.as_bytes());
        debug_assert!(out.len() - start <= len);
        out.resize(start + len, 0);
    }
}

/// Coded values of a frame's units (tests: the E-06a L/R-domain NMR).
#[cfg(test)]
type Rec = Vec<([i32; 576], u8, Scalefac)>;
#[cfg(not(test))]
type Rec = ();

#[cfg(test)]
fn rec_of(coded: &[hull::Coded]) -> Rec {
    coded.iter().map(|c| (c.ix, c.gg, c.sfc)).collect()
}

#[cfg(not(test))]
fn rec_of(_: &[hull::Coded]) -> Rec {}

/// E-06a measurement (tests): `(Σ_b 10·log10 NMR_b, bands)` of one frame in the decoded
/// L/R domain — dequantise every unit (`ix · |ix|^{1/3} · 2^{e_b/4}`, Huffman order), invert
/// M/S when `ms` (03 §5), band noise against the original L/R lines over the L/R masks,
/// bands with energy and mask only.
#[cfg(test)]
#[allow(clippy::needless_range_loop)] // b indexes the mask, the energy and the layout
fn lr_nmr_of(
    reference: &[(Analysed, [f32; MAX_BANDS])],
    rec: &Rec,
    nch: usize,
    ms: bool,
) -> (f64, u32) {
    use crate::quant::{gain, pow43};
    let deq = |(ix, gg, sfc): &([i32; 576], u8, Scalefac), lay: &Layout| -> [f32; 576] {
        let mut y = [0.0f32; 576];
        for b in 0..lay.bands() {
            let g = gain(sfc.exponent(i32::from(*gg), b));
            for i in lay.band(b) {
                #[allow(clippy::cast_possible_truncation)] // |ix| ≤ 8206
                let v = pow43(ix[i].unsigned_abs() as u16) * g;
                y[i] = if ix[i] < 0 { -v } else { v };
            }
        }
        y
    };
    let (mut sum, mut n) = (0.0f64, 0u32);
    // E-06d: per granule (bands over the L/R mask by > 1 dB, worst band NMR dB).
    let mut over = alloc::vec::Vec::new();
    for (u, refs) in rec.chunks(nch).zip(reference.chunks(nch)) {
        let (mut n_over, mut worst) = (0u32, f64::NEG_INFINITY);
        let mut y: Vec<[f32; 576]> = u
            .iter()
            .zip(refs)
            .map(|(r, (an, _))| deq(r, &an.lay))
            .collect();
        if ms {
            let (l, r) = stereo::ms_inverse(&y[0], &y[1]);
            y = alloc::vec![l, r];
        }
        for ((an, mask), y) in refs.iter().zip(&y) {
            for b in 0..an.lay.bands() {
                if an.energy[b] <= 0.0 || mask[b] <= 0.0 {
                    continue;
                }
                let mut noise = 0.0f64;
                for i in an.lay.band(b) {
                    let d = f64::from(an.x[i]) - f64::from(y[i]);
                    noise += d * d;
                }
                let nmr = 10.0 * (noise / f64::from(mask[b])).max(1e-10).log10();
                sum += nmr;
                n += 1;
                n_over += u32::from(nmr > 1.0);
                worst = worst.max(nmr);
            }
        }
        over.push((n_over, worst));
    }
    if crate::e06d_tests::ON.with(core::cell::Cell::get) {
        crate::e06d_tests::NMR_LOG.with(|v| v.borrow_mut().push(over));
    }
    (sum, n)
}

/// Frames needed so that the decoded output covers all `n` input samples per channel
/// after the codec delay: `⌈(n + 1057) / spf⌉` (D-0056 ②).
pub fn frame_count(n: usize, spf: usize) -> usize {
    (n + CODEC_DELAY).div_ceil(spf)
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
    use super::*;

    fn fits(xr: &[f32; 576], gg: i32, budget: u32, row: usize) -> bool {
        let a: [f32; 576] = core::array::from_fn(|i| pow34(xr[i].abs()));
        let mut ix = [0; 576];
        quantize_flat(xr, &a, gg - 210, &mut ix)
            && huffman::plan(&ix, row).is_some_and(|p| p.bits <= budget)
    }

    /// 09 §4: eight quantisations; the result fits and `gg − 1` does not.
    #[test]
    fn fit_is_the_smallest_fitting_gain() {
        let mut st = 0x7777_1234_5678_9abcu64;
        let mut next = || {
            st ^= st << 13;
            st ^= st >> 7;
            st ^= st << 17;
            st
        };
        for n in 0..300 {
            let scale = [1e-4f32, 0.01, 0.3, 3.0, 300.0, 1e5][n % 6];
            let decay = (n % 5) as f32 * 0.01;
            let xr: [f32; 576] = core::array::from_fn(|i| {
                let u = ((next() >> 40) as f32 / (1u64 << 24) as f32) - 0.5;
                scale * u * (-decay * i as f32).exp()
            });
            let budget = (next() % 4096) as u32;
            let row = n % 3;
            let c = fit_granule(&xr, budget, row, BlockType::Normal);
            assert_eq!(c.quantizations, 8);
            assert!(c.plan.bits <= budget);
            let gg = i32::from(c.global_gain);
            if gg < 255 {
                assert!(fits(&xr, gg, budget, row), "case {n}");
                let mut w = BitWriter::new();
                huffman::write(&mut w, &c.ix, &c.plan, row);
                assert_eq!(w.bit_len() as u32, c.plan.bits);
            } else {
                assert!(c.ix.iter().all(|&v| v == 0) && c.plan.bits == 0);
            }
            if gg > 0 {
                assert!(!fits(&xr, gg - 1, budget, row), "case {n}: gg {gg}");
            }
        }
        // Silence: gg 0, no bits.
        let c = fit_granule(&[0.0; 576], 100, 0, BlockType::Normal);
        assert_eq!((c.global_gain, c.plan.bits), (0, 0));
    }

    #[test]
    fn padding_rule() {
        let cfg = Config::new(2, 44_100, 128).unwrap();
        // A/B = 417.959…: first frame 417, then mostly 418.
        assert_eq!(cfg.frame_len(0), (417, false));
        assert_eq!(cfg.frame_len(1), (418, true));
        let total: usize = (0..1000).map(|n| cfg.frame_len(n).0).sum();
        assert_eq!(total as u64, 1000 * 144 * 128_000 / 44_100);
        let cfg = Config::new(1, 48_000, 320).unwrap();
        assert!((0..50).all(|n| cfg.frame_len(n) == (960, false)));
        let cfg = Config::new(1, 22_050, 8).unwrap();
        assert_eq!(cfg.frame_len(0), (26, false));
        assert_eq!(cfg.samples_per_frame(), 576);
        assert_eq!(frame_count(0, 1152), 1);
        assert_eq!(frame_count(1152 * 3 - 1057, 1152), 3);
        assert_eq!(frame_count(1152 * 3 - 1056, 1152), 4);
    }
}

/// The last 8 chosen-point drifts of one channel and block kind (09 §6.1.1 (C2)).
#[derive(Debug, Clone, Copy)]
struct DriftRing {
    v: [i8; 8],
    len: u8,
    next: u8,
}

impl DriftRing {
    const EMPTY: Self = Self {
        v: [0; 8],
        len: 0,
        next: 0,
    };

    fn push(&mut self, d: i8) {
        self.v[usize::from(self.next)] = d;
        self.next = (self.next + 1) % 8;
        self.len = (self.len + 1).min(8);
    }

    /// Lower median of the stored drifts (0 when empty).
    fn median(&self) -> i8 {
        let n = usize::from(self.len);
        if n == 0 {
            return 0;
        }
        let mut s = self.v;
        crate::sort::insertion_by(&mut s[..n], |a, b| a < b);
        s[(n - 1) / 2]
    }
}

/// `D_0 = E_b/M_b` of band `b` of a unit (14 §3.1 — the band-zero point before any rule;
/// [`hull::Unit::mask`] already replaces a zero mask by `E_b·10⁻⁹`, so such a band counts
/// as audible); 0 for a band without energy.
fn zone_d0(u: &hull::Unit, b: usize) -> f32 {
    let e = u.an.energy[b];
    if e > 0.0 {
        e / u.mask[b]
    } else {
        0.0
    }
}

/// `⌊n·a/b⌋`, saturated to `u64::MAX` (frame bytes, design 08 §6.6). E-57 (T-160 candidate
/// 8): `⌊n/b⌋·a + ⌊(n mod b)·a/b⌋` is exact; with `a, b < 2^32` (frame rule: `A < 2^26`,
/// `B ≤ 48 000`) the second product fits, and saturating the first gives `u64::MAX` exactly
/// when the true value does not fit — the old u128 form's result without u128 arithmetic.
pub(crate) fn floor_mul_div(n: u64, a: u64, b: u64) -> u64 {
    debug_assert!(a < 1 << 32 && 0 < b && b < 1 << 32);
    (n / b).saturating_mul(a).saturating_add((n % b) * a / b)
}
