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
    /// Tasks E-94·E-94b: long granules' Huffman plans search the region split (`false` here,
    /// `true` from every [`crate::EncoderConfig`] without `no_region_search`).
    pub region_search: bool,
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
            region_search: false,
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
    /// S-108 (10 §4.9): the detector's change in this granule — the largest over channels of
    /// `10·log10(post/pre)` of the (b2) gate sums (60 when the pre window is silent, 0 without
    /// an output).
    rise_db: f32,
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
            rise_db: 0.0,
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
    /// S-126 (12 §3.2.5): the `ρ` thresholds of level ① (default 12 §3.2).
    pub(crate) ms_rho: stereo::RhoRule,
    /// S-126: per stereo frame the mode before it, the coded mode and both granules'
    /// [`GranuleStats`] (`None` off).
    #[cfg(feature = "experiments")]
    pub(crate) ms_stats_trace: Option<Vec<(bool, bool, [GranuleStats; 2])>>,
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
    /// S-79 (design 14 §2.4, C70): the sfb 21 noise target (`None` off). Task E-89: both
    /// builds — the CBR 256 / VBR V2 default (`crate::stream::HF21_DEFAULT`) or the experiment
    /// `Encoder::set_hf21`.
    pub(crate) hf21: Option<crate::bandwidth::Hf21>,
    /// S-79: long granules the sfb 21 pull moved.
    #[cfg(feature = "experiments")]
    pub(crate) hf21_pulls: u64,
    /// S-80 (design 14 §3.2.4, measurement only): the sfb 17–20 hole census — `None` off.
    /// `[active, coded, zero_init, zero_capped, zero_gain]` over long band·granule·channel.
    #[cfg(feature = "experiments")]
    pub(crate) hole_census: Option<[u64; 5]>,
    /// S-80: the start of the granule `fit` is coding (zero at init, sf beyond SFMAX, active).
    #[cfg(feature = "experiments")]
    pub(crate) hole_stash: Option<[(bool, bool, bool); 4]>,
    /// S-83 (design 14 §3.2.5, measurement only): the long sfb 17–21 on/off census — `None`
    /// off. Per band `[active, coded, zero_init, zero_capped, zero_gain, on→off, off→on,
    /// zero_init within 10 dB of the mask]`; a flip counts between two active long granules
    /// of the same channel slot.
    #[cfg(feature = "experiments")]
    pub(crate) flip_census: Option<[[u64; 8]; 5]>,
    /// S-83: the start of the granule `fit` is coding, sfb 17–21 (zero, capped, active, near).
    #[cfg(feature = "experiments")]
    pub(crate) flip_stash: Option<[(bool, bool, bool, bool); 5]>,
    /// S-83: per channel slot, sfb 17–21 of the last active long granule (0 none, 1 off, 2 on).
    #[cfg(feature = "experiments")]
    pub(crate) flip_prev: [[u8; 5]; 2],
    /// S-83: the channel slot of `flip_stash`.
    #[cfg(feature = "experiments")]
    pub(crate) flip_slot: usize,
    /// Task E-94 (tests): every granule written by the gain path — values, plan, `sfb_row`
    /// (`None` off).
    #[cfg(test)]
    pub(crate) plan_log: Option<Vec<([i32; 576], HuffPlan)>>,
    /// S-83 (design 14 §3.2.5): the high-band hold (`None` off — `Encoder::set_hf_keep`; task
    /// E-93: both builds, V0·V2·V4's default).
    pub(crate) hf_keep: Option<crate::bandwidth::HfKeep>,
    /// S-83: per channel slot and long sfb, granules since the band's last unheld 'on' (0),
    /// 255 off.
    pub(crate) keep_age: [[u8; 22]; 2],
    /// S-83: the bands the hold kept on in the granule `fit` coded last.
    pub(crate) keep_now: u32,
    /// S-83: bands kept by (A) the start, granules (A) pulled, lines (B) the floor set.
    #[cfg(feature = "experiments")]
    pub(crate) keep_hits: [u64; 3],
    /// S-80 (14 §3.2.4, C71): the near-threshold rescue (`None` off). Task E-90: both builds
    /// — the CBR 112 / 128 default (`crate::stream::RESCUE_DEFAULT`) or the experiment
    /// `Encoder::set_rescue`.
    pub(crate) rescue: Option<crate::bandwidth::Rescue>,
    /// S-80: per channel slot, the long bands coded in the previous granule (bit `b`; read by
    /// the `hold` form only), and (`experiments`) the band·granule slots the rescue lowered.
    pub(crate) rescue_prev: [u32; 2],
    #[cfg(feature = "experiments")]
    pub(crate) rescue_hits: u64,
    /// S-82 (design 14 §2.4.2): the C70 guards (`None` off). Task E-92: both builds — CBR
    /// 192's `near` default (`crate::stream::HF21_DEFAULT`) or `Encoder::set_hf21_guard`.
    pub(crate) hf21_guard: Option<crate::bandwidth::Hf21Guard>,
    /// S-82: per channel slot, the long granules left in the post-SHORT hold, and the last long
    /// granule's settled gain minus its unpulled start (`i32::MIN` none).
    pub(crate) hf21_slot: ([u8; 2], [i32; 2]),
    /// S-82: this granule — the sfb 21 C70 target was left out (`near`), the C71 bands rescued.
    pub(crate) hf21_now: (bool, u32),
    /// S-87 (design 14 §2.4.5, C78): the C70 attack-granule guard — on SHORT, START/STOP and
    /// the next `k` long granules of a channel slot after a SHORT, neither the sfb 21 target nor
    /// the pull (`None` off; `Encoder::set_hf21_attack`, experiments only).
    pub(crate) hf21_att: Option<u8>,
    /// S-87 (design 14 §2.4.6, C79): the lowpass of SHORT and START/STOP granules (`None` = the
    /// stream's cut; `Encoder::set_attack_cut`, experiments only).
    pub(crate) att_cut: Option<crate::bandwidth::Cutoff>,
    /// S-87: per channel slot, the long granules left in the C78 window, and whether the slot's
    /// current granule is inside (the masks of both channels come before their gain searches).
    pub(crate) hf21_att_slot: ([u8; 2], [bool; 2]),
    /// S-90 (design 13 §13, C80–C82; experiments only, all off by default) — high-rate coding
    /// efficiency without PE: `.0` C80 an M unit of an M/S frame takes the shares of the
    /// frame's remaining all-zero S units (the E-06g hook as a knob); `.1` C81 a CBR unit is
    /// not coded finer than `gg0 − δ` (its mask target; the bits left carry on to the next
    /// unit and the reservoir); `.2` C82 the reservoir draw level `θ` in tenths of
    /// `max_begin` (10 §4.4 `⌊0.8·Q_max⌋` → `⌊θ/10·Q_max⌋`, `θ < 8` draws earlier).
    pub(crate) eff: (bool, Option<u8>, Option<u8>),
    /// S-90: units whose gain C81 raised to `gg0 − δ`, and the bits that freed.
    #[cfg(feature = "experiments")]
    pub(crate) eff_stats: (u64, u64),
    /// S-91 (design 13 §14; experiments only, all off by default): `.0` C83 the S2 share
    /// floor `φ` in eighths — a unit of a weighted M/S split gets at least `⌊φ/8⌋` of its 09 §4
    /// equal share; `.2` C83 granule-local — the weighted split moves bits between the M and S
    /// units of one granule only (the granule's pot is its 09 §4 equal share of the frame,
    /// `⌊remaining/(ngr − gr)⌋` at its start); `.1` C84 the hull-cost reservoir draw gain `κ` in eighths — the frame's
    /// budget moves by `κ/8 · (D_f / D̄ − 1) · 8·slots` (clamped to the reservoir), `D_f` the
    /// frame's demand counted once (Σ units' Huffman bits at their own `gg0`), `D̄` its running
    /// mean.
    #[cfg(feature = "experiments")]
    pub(crate) s91: (Option<u8>, Option<u8>, bool),
    /// S-91 C84: the running mean `D̄` of the frame demand (0 before the first frame).
    #[cfg(feature = "experiments")]
    pub(crate) s91_dbar: f64,
    /// S-91: C83 units raised to the floor; C84 frames drawn above / saved below the outer
    /// budget.
    #[cfg(feature = "experiments")]
    pub(crate) s91_stats: (u64, u64, u64),
    /// S-92 (design 14 §2.4.9, C85; experiments only, off by default): the safe-funding gate
    /// `(τ, k, s)` — a granule is *unsafe* when its frame has a non-NORM block, when it lies
    /// within `k` granules after a SHORT, or when the last coded margin `gg0 − gg` of either
    /// channel is below `τ` steps. Unsafe granules keep the C79 attack cut, no C70 target or
    /// pull and the 09 §4 equal M/S split; safe ones take the weighted split blended by `s/4`.
    #[cfg(feature = "experiments")]
    pub(crate) s92: Option<(u8, u8, u8)>,
    /// S-92: the staged frame's unsafe granules, the granule being coded, the last coded
    /// margin per channel, and granules left in the after-SHORT window.
    #[cfg(feature = "experiments")]
    pub(crate) s92_state: ([bool; 2], bool, [i32; 2], u8),
    /// S-92: granules staged unsafe / all staged.
    #[cfg(feature = "experiments")]
    pub(crate) s92_stats: (u64, u64),
    /// S-93 (design 14 §2.4.10, D-0491; experiments only, off by default): the CBR fidelity
    /// mode — `.0` C86 the even mask margin `m` dB (every band mask `M_b` of the model is
    /// taken as `M_b · 10^{−m/10}`, so the zeroing, the closed form and the gain search all
    /// aim `m` dB under it); `.1` C87 the worst-granule-first split — the frame's units share
    /// the budget so that each sits the same number of gain steps `δ` under its own mask
    /// target `gg0` (`Some(0)`: the largest `δ` with `Σ_u R_u(gg0_u − δ) ≤ B_f`, each `R_u`
    /// the coder's count) — or, `Some(f)`, the floor form: a unit whose count at margin `f`
    /// exceeds its equal share takes the excess from the units below theirs; a unit's share
    /// is `remaining · R_u / Σ_{left} R`.
    #[cfg(feature = "experiments")]
    pub(crate) fid: (Option<u8>, Option<u8>),
    /// S-118 X2 (design 10 §4.10): the frame's units share its budget by their need —
    /// `r_u = (8 − α)·mean(N) + α·N_u`, `N_u` the coder's count at the unit's own mask target
    /// `gg0_u` (once, before its search; no PE, no search) — `α` in eighths (1…8), `None` off.
    #[cfg(feature = "experiments")]
    pub(crate) s118: Option<u8>,
    /// S-118 X2 floor form (design 10 §4.10): a unit's budget is at least
    /// `min(κ·N_u, remaining)` (κ whole, 1…8), the rest of the split unchanged; `None` off.
    #[cfg(feature = "experiments")]
    pub(crate) s118_floor: Option<u8>,
    /// S-118: `N_u` is the unit's SMR sum `Σ_b max(0, 10·log10(E_b / M_b))` (tenths of a dB,
    /// per band — not per line) instead of the coder's count.
    #[cfg(feature = "experiments")]
    pub(crate) s118_smr: bool,
    /// S-118: X2 leaves the frame's draw on its granule (10 §4.8 `target`) and splits only
    /// the frame's own share by need.
    #[cfg(feature = "experiments")]
    pub(crate) s118_keep: bool,
    /// S-118 census: per frame `[frame, N×4, budget×4, bits×4]` (`None` off).
    #[cfg(feature = "experiments")]
    pub(crate) s118_census: Option<Vec<[u32; 13]>>,
    /// S-93 C86: `10^{−m/10}` (1 when off).
    #[cfg(feature = "experiments")]
    pub(crate) fid_scale: f32,
    /// S-93 C87: frames split, Σ of their common margin `δ` (gain steps; the floor form: Σ
    /// of the bits moved).
    #[cfg(feature = "experiments")]
    pub(crate) fid_stats: (u64, i64),
    /// S-94 (design 14 §2.4.11, D-0492; experiments only, off by default): `.0` C88 the low-band
    /// margin `(x, G)` — a NORM unit of an all-NORM frame whose channel's last coded
    /// `global_gain` was ≥ `G` (the shallow-distortion granules of M-20) takes its mask
    /// `x/2` dB lower in the bands that end at or below 2 kHz and `x/4` dB lower up to
    /// 18 kHz; `.1` the C87 share floor `φ` in eighths of the mean count (S-91 φ form).
    #[cfg(feature = "experiments")]
    pub(crate) s94: (Option<(u8, u8)>, Option<u8>),
    /// S-94 C88: the unit being coded is a candidate; the last coded `global_gain` per
    /// channel.
    #[cfg(feature = "experiments")]
    pub(crate) s94_state: (bool, [u8; 2]),
    /// S-94 C88: candidate units / all units coded.
    #[cfg(feature = "experiments")]
    pub(crate) s94_stats: (u64, u64),
    /// S-95 (design 14 §2.4.12, D-0497; experiments only, off by default): the C87 level `W`
    /// guards — `.0` C89 W only in all-NORM frames (an attack frame keeps the 09 §4 split);
    /// `.1` C90 the W cap `ψ` in eighths of the frame's mean count (no unit above it);
    /// `.2` C91 the warm start — the common margin is searched from the last frame's `δ*`
    /// (bracket ±4, widened by doubling) instead of the full −40…160.
    #[cfg(feature = "experiments")]
    pub(crate) s95: (bool, Option<u8>, bool),
    /// S-95 C91: the last frame's common margin `δ*` (none before the first).
    #[cfg(feature = "experiments")]
    pub(crate) s95_last: Option<i32>,
    /// S-95: frames W skipped by C89; coder counts made by the W search.
    #[cfg(feature = "experiments")]
    pub(crate) s95_stats: (u64, u64),
    /// S-96 (design 14 §2.4.13, D-0499; experiments only, off by default): C92 the onset draw —
    /// `(head, tail)` the 10 §4.8 class weight (eighths) of a SHORT granule that opens a run
    /// (the granule before it not SHORT) and of one that continues it (default 8 / 8).
    #[cfg(feature = "experiments")]
    pub(crate) s96_onset: Option<(u8, u8)>,
    /// S-96 C92: whether the last staged granule was SHORT.
    #[cfg(feature = "experiments")]
    pub(crate) s96_prev_short: bool,
    /// S-96 C93 the quiet sparse floor (VBR): `(level, bands, h)` — a long unit whose level
    /// `10·log₁₀(ΣE_b)` is below `level` dB and whose bands within 30 dB of its loudest band
    /// number at most `bands` takes its mask `2^{−h/1024}` lower.
    #[cfg(feature = "experiments")]
    pub(crate) s96_quiet: Option<(i8, u8, u16)>,
    /// S-96 C94: the cap `k` (0…7) of every SHORT window's `subblock_gain` (none = 11 §7.2).
    #[cfg(feature = "experiments")]
    pub(crate) s96_sbg: Option<u8>,
    /// S-109 C114: SHORT units keep `scalefac_scale = 0` (design 11 §7.3.1).
    pub(crate) s109_scale0: bool,
    /// S-109 round 2: C114's `keep:T` (0 = C114 as is).
    pub(crate) s109_keep: u8,
    /// S-114: the C114 guard `G` (scale-0 steps; 0 = off).
    pub(crate) s114_guard: u8,
    /// S-111 W1: the attack-edge threshold `E` dB (design 11 §7.2.2); `None` = 11 §7.2.
    pub(crate) s111_edge: Option<u8>,
    /// S-113 G1: W1's depth threshold `D` dB (0 = every window before the edge).
    pub(crate) s113_depth: u8,
    /// S-109 census of the coded SHORT units: `[units, sbg ≠ 0, scale 1, part2+3 bits]`.
    #[cfg(feature = "experiments")]
    pub(crate) s109_census: Option<[u64; 4]>,
    /// S-96 C95: `(s, k)` the bottom long bands `0..=k` at least `s` dB SNR.
    #[cfg(feature = "experiments")]
    pub(crate) s96_low: Option<(u8, u8)>,
    /// D-0502 C96: the class weight (eighths) of the NORMAL/START granules of a frame after a
    /// near-silent frame (0 = off).
    #[cfg(feature = "experiments")]
    pub(crate) s96_silence: u8,
    /// D-0502 C96: the C92 head weight only for a late head (last window ≥ 7/8 of the energy).
    #[cfg(feature = "experiments")]
    pub(crate) s96_late: bool,
    /// D-0502 C96: granules weighted as after silence.
    #[cfg(feature = "experiments")]
    pub(crate) s96_silence_hits: u64,
    /// D-0502 C96: the last frame's `(main-data bits written, 8·S)`.
    #[cfg(feature = "experiments")]
    pub(crate) s96_prev_used: Option<(u32, u32)>,
    /// S-96 C95 gate `g` dB (0 = none): only bands `g` dB under the unit's loudest.
    #[cfg(feature = "experiments")]
    pub(crate) s96_low_gate: u8,
    /// S-96 C95: bands whose target C95 lowered.
    #[cfg(feature = "experiments")]
    pub(crate) s96_low_hits: u64,
    /// S-97 C97 (design 14 §2.4.14, D-0503; experiments only, off by default): the decision
    /// granule draw — `(d, rho, floor, cap)`: a unit whose first quantisation leaves at least
    /// `d` bands with noise above the mask is fitted once more with an extra from the reservoir
    /// water `rho/8·(q − ⌊floor/10·Q_max⌋)`, at most `cap/8` of the frame's mean unit share.
    #[cfg(feature = "experiments")]
    pub(crate) s97: Option<(u8, u8, u8, u8)>,
    /// S-97 C97: the frame's water left (bits) and the mean unit share (bits).
    #[cfg(feature = "experiments")]
    pub(crate) s97_water: (u32, u32),
    /// S-97 C97: the last fitted unit's bands with noise above the mask.
    #[cfg(feature = "experiments")]
    pub(crate) s97_last: u32,
    /// S-97 C98 (design 14 §2.4.14): `(delta, share)` — in a long M/S granule the S unit's
    /// surplus over the bits it needs `delta` gain steps under its own mask moves to the M
    /// unit (`share/8` of it). sfb 21 has no scalefactor, so the M unit's finer gain is what
    /// reaches 16–20 kHz.
    pub(crate) s98: Option<(u8, u8)>,
    /// S-97 C98: M/S long granules seen, granules with a surplus moved, bits moved.
    #[cfg(feature = "experiments")]
    pub(crate) s98_stats: [u64; 3],
    /// S-105 (design 14 §2.4.22): the S unit's preparation made by C98's need count, kept
    /// for that unit's own fit (granule `gr`) so it is not made twice — the same values.
    s98_prep: Option<(usize, Prepared)>,
    /// Task E-96: the granule the gain path codes (C98's kept preparations are matched to it).
    cur_gr: usize,
    /// S-105 ②: the M unit's preparation made for the guard, kept for its own fit.
    s98_prep_m: Option<(usize, Prepared)>,
    /// S-105 ② (design 14 §2.4.22): C107 the L/R-noise guard of C98 — no S → M move in a
    /// granule whose S unit's mask-level gain is not at least `k` steps finer than the M
    /// unit's (`gg0_S + k > gg0_M`: S's noise would not stay under M's in L and R).
    pub(crate) s105_guard: Option<u8>,
    /// S-105 ②: granules the guard held.
    #[cfg(feature = "experiments")]
    pub(crate) s105_held: u64,
    /// S-105 ①: reuse the plan's S analysis and keep the preparation (`set_c98_reuse`).
    pub(crate) s105_reuse: bool,
    /// S-105 ② (measurement only): one row per coded unit — `granule ch budget used s_est need
    /// surplus global_gain m21_db10 need_m` (the C98 columns 0 outside a C98 M unit;
    /// `m21_db10` = M's sfb 21 energy over its mask, dB × 10 + 1000).
    #[cfg(feature = "experiments")]
    pub(crate) s105_census: Option<alloc::vec::Vec<[u32; 10]>>,
    #[cfg(feature = "experiments")]
    s105_row: [u32; 5],
    #[cfg(feature = "experiments")]
    s105_gran: u32,
    /// S-106 (design 14 §2.4.23): C108 the exposure hold of C98 — `tau` dB: no S → M move in
    /// a long M/S granule where the S signal, as it reaches the weaker of L and R (`E_S/2`), is
    /// within `tau` dB of that channel's energy (`E_W = (E_M + E_S − 2|Σ m·s|)/2`). Own
    /// granule's lines only (energies and their cross term — no PE, no mask, no look-ahead).
    #[cfg(feature = "experiments")]
    pub(crate) s106_expo: Option<u8>,
    /// S-106: granules C108 held.
    #[cfg(feature = "experiments")]
    pub(crate) s106_held: u64,
    /// S-106 (design 14 §2.4.23): C109 the reservoir-level hold of C98 — `theta` %: no S → M
    /// move in a frame that starts with the reservoir below `theta`% of its largest begin (the
    /// reservoir still refilling after a draw). A level rule on `q` only (D-0151 ③; no PE, no
    /// look-ahead).
    #[cfg(feature = "experiments")]
    pub(crate) s106_level: Option<u8>,
    /// S-106 C109: this frame's reservoir is at the level (set by the outer path; true elsewhere).
    #[cfg(feature = "experiments")]
    s106_level_ok: bool,
    /// S-106: granules C109 held.
    #[cfg(feature = "experiments")]
    pub(crate) s106_lvl_held: u64,
    /// S-107 (design 14 §2.4.24): C110 the per-granule cap of C98 — at most `c` bits move from
    /// S to M in one granule (the move is `min(share × surplus, c)`). A size rule on the
    /// granule's own move only (no PE, no λ, no look-ahead).
    pub(crate) s107_cap: Option<u16>,
    /// S-121 (design 14 §2.4.25, C119; experiments only): C98's S → M move also in SHORT M/S
    /// granules, capped at this many bits per granule (C110's form). `None` = NORMAL only.
    #[cfg(feature = "experiments")]
    pub(crate) s121_cap: Option<u16>,
    /// S-123 (design 09 §6.14; experiments only): gain-driven scalefactors on long units —
    /// `(once, margins)`: `once = false` ⓐ `enum`, `true` ⓑ `once`. `None` off.
    pub(crate) s123: Option<(bool, crate::s123::Margins)>, // margins carry `keep_scale`
    /// S-123 ⓑ: per channel the last long unit's `gg − gg0`.
    pub(crate) s123_prev: [Option<i32>; 2],
    /// S-125 kr (09 §6.15): S-123 ⓑ rests on a granule whose own rise ≥ this (dB).
    pub(crate) s125_rest: Option<u8>,
    /// S-125: the rise of the granule being coded ([`Staged::rise`], its own detector output).
    s125_rise: f32,
    /// S-125: units that rested.
    #[cfg(feature = "experiments")]
    pub(crate) s125_rested: u64,
    /// S-132 (14 §2.4.28): the side-energy M/S split `(a, c)` in thousandths, and the S share
    /// kept for the granule's second unit.
    pub(crate) s132: Option<(u16, u16)>,
    s132_kept: Option<u32>,
    /// S-132: `[M/S granules split, Σ φ (thousandths), granules with φ > 0, Σ bits moved]`.
    #[cfg(feature = "experiments")]
    pub(crate) s132_stats: [u64; 4],
    /// S-130 `ra` (09 §2.3.2): the midpoint rounding at the fixed gain/scalefactors when it
    /// fits the unit's budget.
    #[cfg(feature = "experiments")]
    pub(crate) s130_ra: bool,
    /// S-130: `[long tried, long N, long over budget, long over format, short tried, short N,
    /// short over budget, short over format, long not plain ISO, short not plain ISO]`.
    #[cfg(feature = "experiments")]
    pub(crate) s130_stats: [u64; 10],
    /// S-130: the unit's analysis, kept from `fit` for the `ra` try.
    #[cfg(feature = "experiments")]
    s130_an: Option<Box<Analysed>>,
    /// S-130 test record per tried unit: `[gg before, sf key before, gg after, sf key after,
    /// bits, budget, midpoints kept]`.
    #[cfg(all(test, feature = "experiments"))]
    pub(crate) s130_log: Vec<[u32; 7]>,
    /// S-107: granules whose move C110 cut.
    #[cfg(feature = "experiments")]
    pub(crate) s107_capped: u64,
    /// S-108 (design 10 §4.9, measurement only): one row per CBR frame of the default outer
    /// path — `slots q budget need_gr0 need_gr1 bt(gr0 | gr1 << 4) strong(gr0 | gr1 << 1)
    /// used_bits`, `need` = Σ channels of the rate at the mask-level gain (counted once).
    #[cfg(feature = "experiments")]
    pub(crate) s108_census: Option<alloc::vec::Vec<[u32; 8]>>,
    /// S-128 (10 §4.9): with the census on, per frame `[want, drawn, repaid, q, floor]` of
    /// C112 — the table bits asked, the bits drawn, the bits repaid, the reservoir before
    /// (bytes) and 1 if the keep floor was what limited the draw.
    #[cfg(feature = "experiments")]
    pub(crate) s128_draws: alloc::vec::Vec<[u32; 5]>,
    /// S-108 (design 10 §4.9): C111 the need draw — see [`S108Need`]. `None` off.
    pub(crate) s108: Option<S108Need>,
    /// S-108: bits the current frame may still draw for its units' need (set per frame).
    s108_allow: u32,
    /// S-108: the last fitted unit's drawn extra (added back to the frame's `remaining`).
    #[cfg(feature = "experiments")]
    s108_extra: u32,
    /// S-108: the current frame's drawn extras.
    #[cfg(feature = "experiments")]
    s108_frame_extra: u32,
    /// S-108: `[frames that drew, bits drawn, frames that repaid, bits repaid]`.
    #[cfg(feature = "experiments")]
    pub(crate) s108_stats: [u64; 4],
    /// S-108 (10 §4.9) C113, R-62 H1: a unit's unused bits carry on to the frame's next units
    /// only `c/8` of them; the rest goes to the reservoir (the frame's last unit stops taking
    /// every leftover). No signal feature. `None` = all carried on (the default).
    #[cfg(feature = "experiments")]
    pub(crate) s108_carry: Option<u8>,
    /// S-108 C113: bits handed to the reservoir.
    #[cfg(feature = "experiments")]
    pub(crate) s108_withheld: u64,
    /// S-98 C99 (design 14 §2.4.15, D-0504): the dense-attack gate of the attack shape — a
    /// SHORT run that starts fewer than `m` granules after the last one ended keeps the
    /// stream's SHORT shaping instead of `attack_shape` (block types only).
    #[cfg(feature = "experiments")]
    pub(crate) s99: Option<u8>,
    /// S-98 C99: `(granules since the last SHORT run ended, gap before the current run,
    /// dense flag per granule of the staged frame)`.
    #[cfg(feature = "experiments")]
    pub(crate) s99_state: (u32, u32, [bool; 2]),
    /// S-98 C99: SHORT granules kept to the stream shaping / SHORT granules seen.
    #[cfg(feature = "experiments")]
    pub(crate) s99_stats: (u64, u64),
    /// S-98 C100 (14 §2.4.15): the C98 guard — `rise` dB: no S → M move in a frame with a
    /// non-NORMAL granule, nor in a granule whose energy (both channels) is more than `rise`
    /// dB over the granule before it or under the next granule of the frame.
    #[cfg(feature = "experiments")]
    pub(crate) s100: Option<u8>,
    /// S-98 C100: the last staged granule's energy (both channels).
    #[cfg(feature = "experiments")]
    pub(crate) s100_prev_e: f32,
    /// S-98 C100: the staged frame's granules the guard holds back.
    #[cfg(feature = "experiments")]
    pub(crate) s100_hold: [bool; 2],
    /// S-98 C100: granules the guard held back.
    #[cfg(feature = "experiments")]
    pub(crate) s100_held: u64,
    /// S-99 C101 (14 §2.4.16): the look-ahead water raise — `(k, u)`: a frame waits for `k`
    /// granules beyond its own, and an all-NORMAL frame with a SHORT or START block among
    /// the decided ones gives up `u/64` of its slots to the reservoir (CBR outer layer).
    #[cfg(feature = "experiments")]
    pub(crate) am_look: Option<(u8, u8)>,
    /// C101: `(frames that gave up bits, bytes given up)`.
    #[cfg(feature = "experiments")]
    pub(crate) am_look_stats: (u64, u64),
    /// S-99 C102 (14 §2.4.16): `ΔL` added to the VBR noise target of the SHORT granules (task
    /// E-95: both builds, VBR V2's default).
    pub(crate) am_dl: u16,
    /// S-101 (14 §2.4.18, measurement only): the fit census — per block class (0 NORMAL,
    /// 1 START/STOP, 2 SHORT) `[units, under budget by ≥ 128 bits, of those capped by the
    /// quantiser range at gg − 1, bits left under budget by the capped ones]`.
    #[cfg(feature = "experiments")]
    pub(crate) s101_fit: Option<[[u64; 4]; 3]>,
    /// S-101 C104 (14 §2.4.18): the SHORT shape headroom `h` (gain steps over the flat
    /// overflow floor), and the units whose scalefactors it lowered.
    #[cfg(feature = "experiments")]
    pub(crate) s101_head: (Option<u8>, u64),
    /// S-102 C106: long-granule shape headroom `h` and the units it lowered.
    #[cfg(feature = "experiments")]
    pub(crate) s102_lhead: (Option<u8>, u64),
    /// S-101 C105 (14 §2.4.18): the SHORT second-channel floor `φ` (eighths of the equal
    /// share), and `(units raised to the floor, silent-S granules whose pot went to M)`.
    #[cfg(feature = "experiments")]
    pub(crate) s101_split: Option<u8>,
    #[cfg(feature = "experiments")]
    pub(crate) s101_split_stats: (u64, u64),
    /// S-97: units probed, units fitted again, extra bits granted, extra bits used, and the
    /// redone units by block type (NORMAL, START/STOP, SHORT).
    #[cfg(feature = "experiments")]
    pub(crate) s97_stats: [u64; 7],
    /// S-96: SHORT-class frames re-weighted by C92; units C93 lowered / units seen.
    #[cfg(feature = "experiments")]
    pub(crate) s96_stats: (u64, u64, u64),
    /// S-82: pulls skipped by `hold`, `near`, `afford`, `lam0_off`; reach applications.
    #[cfg(feature = "experiments")]
    pub(crate) hf21_skips: [u64; 5],
    /// S-87: pulls (and targets) skipped by the C78 attack window.
    #[cfg(feature = "experiments")]
    pub(crate) hf21_att_skips: u64,
    /// S-82 (design 14 §3.2.4.2): the reach of SFMAX-blocked rescued bands (`None` off). Task
    /// E-92: both builds — CBR 112's default (`crate::stream::RESCUE_DEFAULT`) or
    /// `Encoder::set_reach`.
    pub(crate) reach: Option<crate::bandwidth::Reach>,
    /// S-84 (design 09 §6.10.4, C76): the shaping `α = k/8` (8 = the mask's own steps) of the
    /// attack granules — `.0` SHORT, `.1` the transitions START/STOP — `None`: as before
    /// (`quant_shape_short` / the stream's `quant_shape`). Set through `Encoder::set_attack_shape`,
    /// so VBR/ABR take it too.
    #[cfg(feature = "experiments")]
    pub(crate) attack_shape: (Option<u8>, Option<u8>),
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
    pub(crate) detector: [Detector; 2],
    /// Outer layer (design 13 §1.3, E-07a): the block decider of [`BlockMode::Auto`] and the
    /// frame budget of [`FrameEncoder::code_frame_outer`].
    pub(crate) outer: Box<dyn OuterLayer + Send>,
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
    /// S-119 E1 (09 §6.13.6): C39 only on steady long granules — `on`, and per frame the
    /// type before it and the next type if already decided (`stage`), and the current unit's
    /// verdict (`true` = C39 off for it).
    #[cfg(feature = "experiments")]
    pub(crate) s119: (bool, BlockType, Option<BlockType>, bool),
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

    /// Unit `u`'s analysis without taking it (S-105: C98's need count of the S unit).
    fn peek_an(&self, u: usize) -> Option<&Analysed> {
        self.an.get(u).and_then(Option::as_ref)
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
/// (`FrameEncoder::stage`).
/// S-108 (design 10 §4.9) C111 the need draw — P-23 form 5: a unit's need is the rate at
/// its mask-level gain `gg0`, counted once before its gain search (the coder's own count, not
/// PE); the unit draws `clamp(need − usual·budget, 0, allowance)` from the reservoir, where
/// `usual` is a per-rate constant (‰ of the unit's budget). The frame's allowance is
/// `min(cap, 8·(q − keep))` (a constant floor `keep` instead of the 80 % vault, a constant cap
/// per frame); an all-long frame that starts below `refill` bytes and drew nothing gives back
/// `min(8·slots/repay, 8·(refill − q))` bits (repayment). Level rules and constants only — no
/// λ, no iteration, no look-ahead, no carry-over of the need.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct S108Need {
    /// `usual` in ‰ of the unit's budget.
    pub usual: u16,
    /// Frame cap of the drawn bits.
    pub cap: u32,
    /// Reservoir floor (bytes) the draw leaves.
    pub keep: u32,
    /// Refill level (bytes) under which long frames repay.
    pub refill: u32,
    /// Repayment per frame = `8·slots / repay` bits.
    pub repay: u8,
    /// C112 (P-23 form 2): instead of the need count, each granule of the frame draws a fixed
    /// number of bits by its detector change — `bits[k]` for the highest `edges[k]` dB the
    /// granule's change reaches (a constant table per rate; nothing below `edges[0]`).
    pub rise: Option<RiseTable>,
}

/// S-108 C112: the change-step table of [`S108Need::rise`] (per-rate constants).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RiseTable {
    /// Change steps in dB, increasing.
    pub edges: [u8; 3],
    /// Bits drawn by a granule at each step.
    pub bits: [u16; 3],
}

impl RiseTable {
    /// The bits one granule draws for its change `db`.
    fn of(&self, db: f32) -> u32 {
        let mut b = 0;
        for (&e, &x) in self.edges.iter().zip(&self.bits) {
            if db >= f32::from(e) {
                b = u32::from(x);
            }
        }
        b
    }
}

/// S-108: a granule's detector change — the largest over channels of `10·log10(post/pre)` of
/// the (b2) gate sums, 60 when the pre window is silent, 0 without an onset energy.
fn rise_of(info: &[AttackInfo]) -> f32 {
    info.iter()
        .map(|a| {
            if a.gate_post <= 0.0 {
                0.0
            } else if a.gate_pre <= 0.0 {
                60.0
            } else {
                (10.0 * crate::blocks::log2(a.gate_post / a.gate_pre) * core::f32::consts::LOG10_2)
                    .clamp(0.0, 60.0)
            }
        })
        .fold(0.0, f32::max)
}

/// S-108 census: a granule's change in whole dB (0…60).
#[cfg(feature = "experiments")]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0..=60
fn rise_byte(db: f32) -> u32 {
    db.clamp(0.0, 60.0) as u32
}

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
    /// [`Queued::rise_db`] per granule (S-108).
    rise: [f32; 2],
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
            ms_rho: stereo::RhoRule::DEFAULT,
            #[cfg(feature = "experiments")]
            ms_stats_trace: None,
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
            hf21: None,
            #[cfg(feature = "experiments")]
            hf21_pulls: 0,
            #[cfg(feature = "experiments")]
            hole_census: None,
            #[cfg(feature = "experiments")]
            hole_stash: None,
            #[cfg(feature = "experiments")]
            flip_census: None,
            #[cfg(feature = "experiments")]
            flip_stash: None,
            #[cfg(feature = "experiments")]
            flip_prev: [[0; 5]; 2],
            #[cfg(feature = "experiments")]
            flip_slot: 0,
            #[cfg(test)]
            plan_log: None,
            hf_keep: None,
            keep_age: [[255; 22]; 2],
            keep_now: 0,
            #[cfg(feature = "experiments")]
            keep_hits: [0; 3],
            rescue: None,
            rescue_prev: [0; 2],
            #[cfg(feature = "experiments")]
            rescue_hits: 0,
            hf21_guard: None,
            hf21_slot: ([0; 2], [i32::MIN; 2]),
            hf21_now: (false, 0),
            hf21_att: None,
            att_cut: None,
            hf21_att_slot: ([0; 2], [false; 2]),
            eff: (false, None, None),
            #[cfg(feature = "experiments")]
            eff_stats: (0, 0),
            #[cfg(feature = "experiments")]
            s91: (None, None, false),
            #[cfg(feature = "experiments")]
            s91_dbar: 0.0,
            #[cfg(feature = "experiments")]
            s91_stats: (0, 0, 0),
            #[cfg(feature = "experiments")]
            s92: None,
            #[cfg(feature = "experiments")]
            s92_state: ([false; 2], false, [i32::MAX; 2], 0),
            #[cfg(feature = "experiments")]
            s92_stats: (0, 0),
            #[cfg(feature = "experiments")]
            fid: (None, None),
            #[cfg(feature = "experiments")]
            s118: None,
            #[cfg(feature = "experiments")]
            s118_floor: None,
            #[cfg(feature = "experiments")]
            s118_smr: false,
            #[cfg(feature = "experiments")]
            s118_keep: false,
            #[cfg(feature = "experiments")]
            s118_census: None,
            #[cfg(feature = "experiments")]
            fid_scale: 1.0,
            #[cfg(feature = "experiments")]
            fid_stats: (0, 0),
            #[cfg(feature = "experiments")]
            s94: (None, None),
            #[cfg(feature = "experiments")]
            s94_state: (false, [0; 2]),
            #[cfg(feature = "experiments")]
            s94_stats: (0, 0),
            #[cfg(feature = "experiments")]
            s95: (false, None, false),
            #[cfg(feature = "experiments")]
            s95_last: None,
            #[cfg(feature = "experiments")]
            s95_stats: (0, 0),
            #[cfg(feature = "experiments")]
            s96_onset: None,
            #[cfg(feature = "experiments")]
            s96_prev_short: false,
            #[cfg(feature = "experiments")]
            s96_quiet: None,
            #[cfg(feature = "experiments")]
            s96_sbg: None,
            s109_scale0: false,
            s109_keep: 0,
            s114_guard: 0,
            s111_edge: None,
            s113_depth: 0,
            #[cfg(feature = "experiments")]
            s109_census: None,
            #[cfg(feature = "experiments")]
            s96_low: None,
            #[cfg(feature = "experiments")]
            s96_silence: 0,
            #[cfg(feature = "experiments")]
            s96_prev_used: None,
            #[cfg(feature = "experiments")]
            s96_silence_hits: 0,
            #[cfg(feature = "experiments")]
            s96_late: false,
            #[cfg(feature = "experiments")]
            s96_low_gate: 0,
            #[cfg(feature = "experiments")]
            s96_low_hits: 0,
            #[cfg(feature = "experiments")]
            s97: None,
            #[cfg(feature = "experiments")]
            s97_water: (0, 0),
            #[cfg(feature = "experiments")]
            s97_last: 0,
            #[cfg(feature = "experiments")]
            s97_stats: [0; 7],
            s98: None,
            #[cfg(feature = "experiments")]
            s99: None,
            #[cfg(feature = "experiments")]
            s99_state: (u32::MAX, u32::MAX, [false; 2]),
            #[cfg(feature = "experiments")]
            s99_stats: (0, 0),
            #[cfg(feature = "experiments")]
            s100: None,
            #[cfg(feature = "experiments")]
            s100_prev_e: 0.0,
            #[cfg(feature = "experiments")]
            s100_hold: [false; 2],
            #[cfg(feature = "experiments")]
            s100_held: 0,
            #[cfg(feature = "experiments")]
            am_look: None,
            #[cfg(feature = "experiments")]
            am_look_stats: (0, 0),
            am_dl: 0,
            #[cfg(feature = "experiments")]
            s101_fit: None,
            #[cfg(feature = "experiments")]
            s101_head: (None, 0),
            #[cfg(feature = "experiments")]
            s102_lhead: (None, 0),
            #[cfg(feature = "experiments")]
            s101_split: None,
            #[cfg(feature = "experiments")]
            s101_split_stats: (0, 0),

            #[cfg(feature = "experiments")]
            s98_stats: [0; 3],
            s98_prep: None,
            cur_gr: 0,
            s98_prep_m: None,
            s105_guard: None,
            #[cfg(feature = "experiments")]
            s105_held: 0,
            s105_reuse: false,
            #[cfg(feature = "experiments")]
            s105_census: None,
            #[cfg(feature = "experiments")]
            s105_row: [0; 5],
            #[cfg(feature = "experiments")]
            s105_gran: 0,
            #[cfg(feature = "experiments")]
            s106_expo: None,
            #[cfg(feature = "experiments")]
            s106_held: 0,
            #[cfg(feature = "experiments")]
            s106_level: None,
            #[cfg(feature = "experiments")]
            s106_level_ok: true,
            #[cfg(feature = "experiments")]
            s106_lvl_held: 0,
            s107_cap: None,
            #[cfg(feature = "experiments")]
            s121_cap: None,
            s123: None,
            s123_prev: [None; 2],
            s125_rest: None,
            s125_rise: 0.0,
            #[cfg(feature = "experiments")]
            s125_rested: 0,
            s132: None,
            s132_kept: None,
            #[cfg(feature = "experiments")]
            s132_stats: [0; 4],
            #[cfg(feature = "experiments")]
            s130_ra: false,
            #[cfg(feature = "experiments")]
            s130_stats: [0; 10],
            #[cfg(feature = "experiments")]
            s130_an: None,
            #[cfg(all(test, feature = "experiments"))]
            s130_log: Vec::new(),
            #[cfg(feature = "experiments")]
            s107_capped: 0,
            #[cfg(feature = "experiments")]
            s108_census: None,
            #[cfg(feature = "experiments")]
            s128_draws: alloc::vec::Vec::new(),
            s108: None,
            s108_allow: 0,
            #[cfg(feature = "experiments")]
            s108_extra: 0,
            #[cfg(feature = "experiments")]
            s108_frame_extra: 0,
            #[cfg(feature = "experiments")]
            s108_stats: [0; 4],
            #[cfg(feature = "experiments")]
            s108_carry: None,
            #[cfg(feature = "experiments")]
            s108_withheld: 0,
            #[cfg(feature = "experiments")]
            s96_stats: (0, 0, 0),
            #[cfg(feature = "experiments")]
            hf21_skips: [0; 5],
            #[cfg(feature = "experiments")]
            hf21_att_skips: 0,
            reach: None,
            #[cfg(feature = "experiments")]
            attack_shape: (None, None),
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
            #[cfg(feature = "experiments")]
            s119: (false, BlockType::Normal, None, false),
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

    /// The block decider of [`BlockMode::Auto`] (tests: traces, 11 §8 ⑪ ⑬; task E-97: CBR 320's
    /// (b2) gate).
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
        // S-99 C101: the frame waits for `k` more granules (look-ahead only — the coding of
        // every frame is the same as without the wait).
        #[cfg(feature = "experiments")]
        let ngr_wait = ngr + self.am_look.map_or(0, |(k, _)| usize::from(k));
        #[cfg(not(feature = "experiments"))]
        let ngr_wait = ngr;
        self.queue.len() >= ngr_wait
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

    /// 10 §4.8.7 C31 (S-51): whether the previous granule's detector output passes the draw
    /// strength gate; S-108: its change in dB ([`rise_of`]). Task E-97: the change in both
    /// builds (CBR 320's C112 and S-125 read it), the draw strength still an experiment.
    fn mark_prev(&mut self, info: &[AttackInfo]) {
        let n = self.queue.len();
        self.queue[n - 2].rise_db = rise_of(info);
        #[cfg(feature = "experiments")]
        if let Some(t) = crate::attack::draw_gate_of_db(self.cfg.short_draw_gate) {
            self.queue[n - 2].strong = info
                .iter()
                .any(|a| a.gate_post > 0.0 && (a.pre_gate_passes(t) || a.pre_gate_hf_passes(t)));
        }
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
        // 10 §4.8.7 C31 (S-51) and S-108: the previous granule's draw strength and change.
        if have {
            self.mark_prev(&info[..nch]);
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
                    // R-62: the analysis plan's long flip (no plan: the input).
                    #[cfg(feature = "experiments")]
                    let bt = crate::r62::block(q.g, bt);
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
        // 09 §6.10.4 (S-84, C76): the attack granules' own shaping.
        #[cfg(feature = "experiments")]
        {
            let k = match bt {
                // S-98 C99: a dense SHORT run keeps the stream's SHORT shaping.
                BlockType::Short if self.s99.is_some() && self.s99_state.2[self.iso.0 & 1] => None,
                BlockType::Short => self.attack_shape.0,
                BlockType::Start | BlockType::Stop => self.attack_shape.1,
                BlockType::Normal => None,
            };
            if let Some(k) = k {
                return if k >= 8 {
                    InitRule::Mask
                } else {
                    InitRule::Shaped(k)
                };
            }
        }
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
        let (sbg, edge) = self.short_gains(x, bt);
        let lay = self.edge_layout(row, bt, sbg, edge);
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
        // S-93 C86 (14 §2.4.10): the even margin — the mask `m` dB lower in every band.
        #[cfg(feature = "experiments")]
        let mask = if self.fid.0.is_some() {
            mask.map(|v| v * self.fid_scale)
        } else {
            mask
        };
        // 11 §7.2.1 (S-50, C30 ②): window gains from the noise targets — the mask and
        // the band energies do not depend on `sbg`, only the layout is rebuilt.
        // C30 ②b (the 96 segment's default since E-26) is read in every build.
        #[cfg(feature = "experiments")]
        let target = self.cfg.sbg_target;
        #[cfg(not(feature = "experiments"))]
        let target = false;
        #[cfg(feature = "experiments")]
        let sbg_cap = self.s96_sbg;
        #[cfg(not(feature = "experiments"))]
        let sbg_cap: Option<u8> = None;
        if short && (target || self.cfg.sbg_pre_boost != 0 || sbg_cap.is_some()) {
            #[cfg(feature = "experiments")]
            let mut sbg = if target {
                rate::subblock_gains_target(&an, &mask)
            } else {
                an.lay.sbg
            };
            #[cfg(not(feature = "experiments"))]
            let mut sbg = an.lay.sbg;
            rate::boost_pre_windows(&mut sbg, x, self.cfg.sbg_pre_boost);
            // S-96 C94 (14 §2.4.13): no window more than `k` steps (12k dB) finer than the
            // loudest — the window energies decide, as in 11 §7.2 (no PE).
            if let Some(k) = sbg_cap {
                for g in &mut sbg {
                    *g = (*g).min(k);
                }
            }
            // S-111 W1: the zeroed windows before the edge keep no window gain on any path.
            for (w, g) in sbg.iter_mut().enumerate() {
                if edge & (1 << w) != 0 {
                    *g = 0;
                }
            }
            let an = Analysed::with_layout(xh, self.edge_layout(row, bt, sbg, edge));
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
        let (sbg, edge) = self.short_gains(x, bt);
        let lay = self.edge_layout(self.cfg.sfb_row, bt, sbg, edge);
        (lay, rate::band_energies(xh, &lay))
    }

    /// The window gains of a granule (11 §7.2; LONG/START/STOP: none) and, with S-111 W1,
    /// its attack edge window (0 = none).
    fn short_gains(&self, x: &[f32; 576], bt: BlockType) -> ([u8; 3], u8) {
        if bt != BlockType::Short {
            return ([0; 3], 0);
        }
        // S-111 W1 + S-113 G1 (task E-96: both builds, CBR 320's default).
        #[allow(unused_mut)]
        let (mut sbg, edge) = match self.s111_edge {
            Some(e) => rate::edge_gains(x, e, self.s113_depth),
            None => (rate::subblock_gains(x), 0),
        };
        // R-64: the analysis arms' window gains (none set: unchanged).
        #[cfg(feature = "experiments")]
        crate::r64::sbg_adj(&mut sbg, x);
        (sbg, edge)
    }

    /// [`FrameEncoder::layout`] with S-111 W1's edge.
    fn edge_layout(&self, row: usize, bt: BlockType, sbg: [u8; 3], edge: u8) -> Layout {
        let mut lay = self.layout(row, bt, sbg);
        lay.pre_edge = edge;
        lay
    }

    /// The granule layout of the frame coder: [`Layout::new`] with (tasks E-94·E-94b) the
    /// region search of the configuration.
    fn layout(&self, row: usize, bt: BlockType, sbg: [u8; 3]) -> Layout {
        let mut lay = Layout::new(row, bt, sbg);
        lay.region_search = self.cfg.region_search;
        // S-109 C114 + S-114 guard (task E-96: both builds, CBR 320's default).
        lay.short_scale0 = self.s109_scale0;
        lay.short_scale0_keep = self.s109_keep;
        lay.short_scale0_guard = self.s114_guard;
        lay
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
        // R-62: the analysis plan's band-group mask offsets (no plan: the input).
        #[cfg(feature = "experiments")]
        let mask = crate::r62::mask_adj(&lay, mask);
        let m21 = w21.init_mask(&lay, &mask);
        let init = match cap {
            InitRule::Capped(l) if crate::EXPERIMENTS => rate::init_capped(&an, &m21, row, Some(l)),
            // 09 §6.10 (E-14): once, before the gain search.
            InitRule::Shaped(k) => rate::init_shaped(&an, &m21, row, k),
            #[cfg(feature = "experiments")]
            InitRule::Grouped(h) => rate::init_grouped(&an, &m21, row, h),
            _ => rate::init(&an, &m21, row),
        };
        // R-64: arm (b) and the mask capture (nothing set: unchanged).
        // S-109 C114 (11 §7.3.1): a SHORT start at scale 1 re-expressed at scale 0.
        #[cfg(feature = "experiments")]
        let init = {
            let mut init = init;
            crate::r64::init_adj(&lay, &mut init);
            crate::r64::capture(&lay, init.scale, &an.energy, &mask);
            init
        };
        // S-109 C114 and S-111 W1 (task E-96: both builds, CBR 320's default).
        let init = {
            let mut init = init;
            rate::short_scale0(&lay, &mut init);
            rate::edge_sf(&lay, &mut init);
            init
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
        #[cfg(feature = "experiments")]
        {
            self.s130_an = None;
        }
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
            None if self.vbr_scale.is_none() && !self.hf21_on() && !self.s94_now() => {
                self.prepare(&xh, x, bt, ratio)
            }
            // 17 §10.5: VBR scales the whole mask `M' = 2^{L/1024}·M` after it is made.
            None => {
                let (an, m) = self.band_mask(&xh, x, bt, ratio);
                let m = self.vbr_hf21_masked(&an, m, bt, ch);
                Self::prepare_masked(an, m, self.init_cost(), self.cap_bt(bt))
            }
            Some(m) => {
                // S-105 ①: C98's need count already prepared this S unit (task E-96: both
                // builds).
                let kept = match (ch, self.s98_prep.take()) {
                    (1, Some((g, p))) if g == self.cur_gr && !short => Some(p),
                    (1, _) => None,
                    (_, kept) => {
                        // Not the S unit: the kept preparation waits for it; the M unit may
                        // have its own from C107.
                        self.s98_prep = kept;
                        match self.s98_prep_m.take() {
                            Some((g, p)) if g == self.cur_gr && !short => Some(p),
                            _ => None,
                        }
                    }
                };
                if let Some(p) = kept {
                    p
                } else {
                    let an = an.unwrap_or_else(|| self.band_mask(&xh, x, bt, ratio).0);
                    let m = self.vbr_hf21_masked(&an, *m, bt, ch);
                    Self::prepare_masked(an, m, self.init_cost(), self.cap_bt(bt))
                }
            }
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
        // 14 §3.2.4 (S-80, measurement only): sfb 17–20 at the closed-form start.
        #[cfg(feature = "experiments")]
        if self.hole_census.is_some() && !short && lay.bands() > 21 {
            let tot: f32 = an.energy[..lay.bands()].iter().sum();
            let g = if init.scale { 4 } else { 2 };
            let mut st = [(false, false, false); 4];
            for (k, b) in (17..=20).enumerate() {
                let need = i32::from(init.gg0) - 210 - init.e_star[b];
                st[k] = (
                    init.zero[b],
                    need > g * i32::from(lay.sfmax(b)),
                    an.energy[b] > 1e-6 * tot && an.energy[b] > 0.0,
                );
            }
            self.hole_stash = Some(st);
        }
        // 14 §3.2.5 (S-83, measurement only): sfb 17–21 at the closed-form start.
        #[cfg(feature = "experiments")]
        if self.flip_census.is_some() && !short && lay.bands() > 21 {
            let tot: f32 = an.energy[..lay.bands()].iter().sum();
            let g = if init.scale { 4 } else { 2 };
            let mut st = [(false, false, false, false); 5];
            for (k, b) in (17..=21).enumerate() {
                let need = i32::from(init.gg0) - 210 - init.e_star[b];
                st[k] = (
                    init.zero[b],
                    b < 21 && need > g * i32::from(lay.sfmax(b)),
                    an.energy[b] > 1e-6 * tot && an.energy[b] > 0.0,
                    an.energy[b] >= 0.1 * mask[b],
                );
            }
            self.flip_stash = Some(st);
            self.flip_slot = ch & 1;
        }
        // 14 §2.4 (S-79, C70): sfb 21's start-gain pull on the closed-form start (task E-89:
        // both builds).
        // Task E-92: the S-82 guards in both builds.
        let pull_ok = self.hf21_pull_ok(ch, bt);
        let gg0_before = init.gg0;
        let (init, sfc) = match self.hf21 {
            Some(h) if !short && pull_ok => {
                let mut init = init;
                if h.pull_init(&an, &mask, &mut init) {
                    #[cfg(feature = "experiments")]
                    {
                        self.hf21_pulls += 1;
                    }
                    let sfc = represent_init(&init, row, short, lay.sbg);
                    (init, sfc)
                } else {
                    (init, sfc)
                }
            }
            _ => (init, sfc),
        };
        let pulled = i32::from(gg0_before) - i32::from(init.gg0);
        // 14 §3.2.4.2 (S-82): the reach of SFMAX-blocked rescued bands (task E-92: both builds).
        let (init, sfc) = match self.reach {
            Some(r) if !short && self.hf21_now.1 != 0 => {
                let mut init = init;
                if r.apply(&mut init, &an.lay, self.hf21_now.1) {
                    #[cfg(feature = "experiments")]
                    {
                        self.hf21_skips[4] += 1;
                    }
                    let sfc = represent_init(&init, row, short, an.lay.sbg);
                    (init, sfc)
                } else {
                    (init, sfc)
                }
            }
            _ => (init, sfc),
        };
        // 14 §3.2.5 (S-83): (A) the high-band hold at the start (task E-93: both builds).
        let (init, sfc) = {
            self.keep_now = 0;
            match self.hf_keep {
                Some(k) if !short => {
                    let mut init = init;
                    let gg0 = init.gg0;
                    match k.apply_start(&an, &mut init, self.keep_held(ch)) {
                        Some(kept) => {
                            self.keep_now = kept;
                            #[cfg(feature = "experiments")]
                            {
                                self.keep_hits[0] += u64::from(kept.count_ones());
                                self.keep_hits[1] += u64::from(init.gg0 != gg0);
                            }
                            #[cfg(not(feature = "experiments"))]
                            let _ = gg0;
                            let sfc = represent_init(&init, row, short, an.lay.sbg);
                            (init, sfc)
                        }
                        None => (init, sfc),
                    }
                }
                _ => (init, sfc),
            }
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
        #[cfg(feature = "experiments")]
        let e1_off = self.s119.3;
        #[cfg(not(feature = "experiments"))]
        let e1_off = false;
        let (init, sfc) = if self.cfg.gg_shift > 0 && !short && !e1_off {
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
        // S-101 C104 (14 §2.4.18): once, before the gain search — a SHORT granule's shape may
        // not lift the quantiser-range floor more than `h` steps over the flat one.
        #[cfg(feature = "experiments")]
        let sfc = match self.s101_head.0 {
            Some(h) if short => match rate::short_headroom(&an, &sfc, i32::from(h)) {
                Some(s2) => {
                    self.s101_head.1 += 1;
                    s2
                }
                None => sfc,
            },
            _ => sfc,
        };
        // S-102 C106 (14 §2.4.19): the same headroom for a long granule.
        #[cfg(feature = "experiments")]
        let sfc = match self.s102_lhead.0 {
            Some(h) if !short => match rate::long_headroom(&an, &sfc, i32::from(h)) {
                Some(s2) => {
                    self.s102_lhead.1 += 1;
                    s2
                }
                None => sfc,
            },
            _ => sfc,
        };
        // S-108 C111: the unit's need, counted once at its mask-level gain, draws from the
        // frame's allowance before the gain search (the search runs once, as always).
        #[cfg(feature = "experiments")]
        let budget = match self.s108 {
            Some(n) if self.s108_allow > 0 && !self.vbr_direct => {
                let gg = i32::from(init.gg0).max(rate::over_floor(&an, &sfc));
                let need = rate::rate_at(&an, &sfc, gg.min(255), row).unwrap_or(0);
                let usual = u32::try_from(u64::from(budget) * u64::from(n.usual) / 1000)
                    .unwrap_or(u32::MAX);
                // Within the unit's `part2_3_length` (12 bits).
                let extra = need
                    .saturating_sub(usual)
                    .min(self.s108_allow)
                    .min(MAX_PART23.saturating_sub(budget));
                self.s108_allow -= extra;
                self.s108_extra = extra;
                budget + extra
            }
            _ => budget,
        };
        // R-72: the mid-band cap, once, before the gain search (nothing set: unchanged).
        #[cfg(feature = "experiments")]
        let (init, sfc) = {
            let mut init = init;
            if crate::r72::cap(&an.lay, &mut init) {
                let sfc = represent_init(&init, row, short, an.lay.sbg);
                (init, sfc)
            } else {
                (init, sfc)
            }
        };
        // S-123 ⓑ (09 §6.14): once, before the gain search, the scalefactors down to `sf(ĝ)`
        // at the gain predicted from the channel's previous long unit (task E-97: both builds,
        // CBR 320's default `once:12:4` with the S-125 rest).
        let (init, sfc) = match (self.s123, self.s123_prev[ch & 1]) {
            (Some((true, m)), Some(off)) if !short && !self.vbr_direct && !self.s125_rests() => {
                let mut init = init;
                let fs = self.cfg.header.sample_rate_hz();
                let ghat = (i32::from(init.gg0) + off).clamp(0, 255);
                if crate::s123::once_sf(&an.lay, &mut init, ghat, m, fs) {
                    let sfc = represent_init(&init, row, short, an.lay.sbg);
                    (init, sfc)
                } else {
                    (init, sfc)
                }
            }
            _ => (init, sfc),
        };
        let search = if crate::EXPERIMENTS {
            self.cfg.gg_search
        } else {
            GgSearch::Smallest
        };
        // R-72: the unit's given steps or gain (nothing set: `None`, the search below).
        #[cfg(feature = "experiments")]
        let given = crate::r72::fit(&an, &sfc, init.gg0, init.scale, budget);
        // R-73: the closed form over a band table (nothing set: `given`).
        #[cfg(feature = "experiments")]
        let given = given.or_else(|| crate::r72::table_fit(&an, &init, budget));
        // S-123 ⓐ (09 §6.14): `gg` the only searched value, the scalefactors a function of it.
        #[cfg(feature = "experiments")]
        let given = match self.s123 {
            Some((false, m)) if given.is_none() && !short && !self.vbr_direct => {
                let fs = self.cfg.header.sample_rate_hz();
                Some(crate::s123::enum_fit(&an, &init, budget, m, fs))
            }
            _ => given,
        };
        #[cfg(not(feature = "experiments"))]
        let given = None;
        let f = match (given, search) {
            (Some(f), _) => f,
            // 17 §10.5: VBR reads `gg = gg0(M')` (searched upward only past 4095 bits).
            (None, _) if self.vbr_direct => rate::search_gg_vbr(&an, &sfc, init.gg0, budget, row),
            (None, GgSearch::Smallest) => {
                #[cfg(test)]
                if self.no_b_prev {
                    self.b_prev[ch][k] = None;
                }
                rate::search_gg(&an, &sfc, init.gg0, budget, self.b_prev[ch][k], row)
            }
            (None, GgSearch::Fast(fast)) => {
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
        // S-101 (14 §2.4.18, measurement only): did the unit stop under its budget because the
        // next finer gain overflows the quantiser range (8206)?
        #[cfg(feature = "experiments")]
        if let Some(c) = self.s101_fit.as_mut() {
            if self.vbr_direct && !f.fallback {
                // VBR: `gg = gg0` unless the quantiser range pushed it up.
                let k = match bt {
                    BlockType::Normal => 0,
                    BlockType::Short => 2,
                    _ => 1,
                };
                c[k][0] += 1;
                if f.gg > init.gg0 {
                    c[k][1] += 1;
                    let mut ix = [0i32; 576];
                    if !rate::quantize(&an, i32::from(init.gg0), &f.sfc, row, &mut ix) {
                        c[k][2] += 1;
                        c[k][3] += u64::from(f.gg - init.gg0);
                    }
                }
            } else if !f.fallback {
                let k = match bt {
                    BlockType::Normal => 0,
                    BlockType::Short => 2,
                    _ => 1,
                };
                let used = f.sfc.part2 + f.plan.bits;
                c[k][0] += 1;
                if used + 128 <= budget {
                    c[k][1] += 1;
                    let mut ix = [0i32; 576];
                    if f.gg > 0 && !rate::quantize(&an, i32::from(f.gg) - 1, &f.sfc, row, &mut ix) {
                        c[k][2] += 1;
                        c[k][3] += u64::from(budget - used);
                    }
                }
            }
        }
        // S-123 ⓑ: the channel's last long `gg − gg0`.
        if self.s123.is_some() && !short && !f.fallback {
            self.s123_prev[ch & 1] = Some(i32::from(f.gg) - i32::from(init.gg0));
        }
        // S-94 C88 (14 §2.4.11): the channel's last coded gain.
        #[cfg(feature = "experiments")]
        if self.s94.0.is_some() && !f.fallback {
            self.s94_state.1[ch & 1] = f.gg;
        }
        // S-92 C85 (14 §2.4.9): the coded margin to the unpulled mask target.
        #[cfg(feature = "experiments")]
        if self.s92.is_some() && !f.fallback {
            self.s92_state.2[ch & 1] = i32::from(gg0_before) - i32::from(f.gg);
        }
        // S-90 C81 (13 §13.2): not finer than the mask target by more than `δ` steps.
        #[cfg(feature = "experiments")]
        let f = match self.eff.1 {
            Some(dl)
                if !self.vbr_direct
                    && !f.fallback
                    && i32::from(f.gg) < i32::from(init.gg0) - i32::from(dl) =>
            {
                let used = f.plan.bits;
                let g = rate::search_gg_vbr(&an, &sfc, init.gg0.saturating_sub(dl), budget, row);
                if g.fallback {
                    f
                } else {
                    self.eff_stats.0 += 1;
                    self.eff_stats.1 += u64::from(used.saturating_sub(g.plan.bits));
                    g
                }
            }
            _ => f,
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
                let mut gg0 = i32::from(init.gg0);
                // S-82 `leq_raw`: against the start before the C70 pull.
                if self.hf21_guard.is_some_and(|g| g.leq_raw) {
                    gg0 += pulled;
                }
                v[*n] = crate::abr::L_PER_GG * (i32::from(f.gg) - gg0);
                *n += 1;
            }
        }
        // S-82 `afford`: the long granule's settled gain against its unpulled start.
        if self.hf21_guard.is_some() && !short && !f.fallback {
            self.hf21_slot.1[ch & 1] = i32::from(f.gg) - i32::from(init.gg0) - pulled;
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
            // R-72: a unit with given steps keeps them.
            #[cfg(feature = "experiments")]
            let hole = hole || crate::r72::given();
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
            // S-130 `ra` (09 §2.3.2): the analysis waits for the unit's last gain/scalefactor
            // step (the caller's smoothing of granule 1), where the midpoint try runs.
            #[cfg(feature = "experiments")]
            if self.s130_ra {
                self.s130_an = Some(Box::new(an.clone()));
            }
            // 09 §6.13.2 C40 (S-55): energy-matched rounding of the high bands, inside the
            // granule's budget (the bit guard keeps the longest prefix that fits).
            if self.cfg.energy_match > 0 && !short && !hole && !self.em_frame_off() {
                self.energy_match_granule(&an, &mut g, budget, row);
            }
            // 14 §3.2.5 (S-83): (B) the band floor, once after quantisation (E-93: both builds).
            if !short {
                self.keep_floor(&an, &mut g, ch, budget, row);
            }
            #[cfg(feature = "experiments")]
            crate::r72::record(&an.lay, &init, &g.sfc, g.gg, &g.ix);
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
        // S-97 C97 (14 §2.4.14): the unit's own first quantisation — its bands with noise
        // above the mask (the operating point, not the mask's `gg0` — D-0487, D-0495).
        #[cfg(feature = "experiments")]
        if self.s97.is_some() {
            self.s97_last = if f.fallback {
                0
            } else {
                distorted_bands(&xh, &g, lay, &an, &mask)
            };
        }
        g
    }

    /// S-83 (14 §3.2.5): the bands of channel slot `ch` the hold may keep on.
    fn keep_held(&self, ch: usize) -> u32 {
        let Some(k) = self.hf_keep else {
            return 0;
        };
        let ages = &self.keep_age[ch & 1];
        (0..22)
            .filter(|&b| ages[b] < k.age)
            .fold(0, |m, b| m | (1 << b))
    }

    /// S-83 (14 §3.2.5): (B) the band floor on a coded long granule — all its lines or none,
    /// inside the granule's budget.
    fn keep_floor(&mut self, an: &Analysed, g: &mut Granule, ch: usize, budget: u32, row: usize) {
        let Some(k) = self.hf_keep else {
            return;
        };
        let lines = k.floor_lines(an, &g.ix, &g.sfc, i32::from(g.gg), self.keep_held(ch));
        if lines.is_empty() {
            return;
        }
        let mut ix = g.ix;
        for &(i, _) in &lines {
            ix[i] = if an.x[i] < 0.0 { -1 } else { 1 };
        }
        if let Some(plan) = huffman::plan_block(&ix, row, an.lay.block) {
            if g.sfc.part2 + plan.bits <= budget {
                g.ix = ix;
                g.plan = plan;
                #[cfg(feature = "experiments")]
                {
                    self.keep_hits[2] += lines.len() as u64;
                }
                for &(_, b) in &lines {
                    self.keep_now |= 1 << b;
                }
            }
        }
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

    /// Task E-94 (R-57 ②): a long granule's final Huffman plan with the region search
    /// ([`huffman::refine_regions`]) when the configuration has it — the same values in fewer
    /// (never more) bits, before the frame counts them. The gain search used it only where the
    /// fixed rule missed the budget; the steps after it (representation, smoothing, filling)
    /// price with the fixed rule.
    /// S-130 `ra` (09 §2.3.2): one quantisation of `g` at its own gain and scalefactors with
    /// the midpoint boundaries; kept when `part2 + part3 ≤ budget` (no new gain, no new
    /// scalefactors, no second try). The census counts why it was not kept.
    #[cfg(feature = "experiments")]
    fn s130_try(&mut self, an: &Analysed, g: &mut Granule, budget: u32, row: usize, short: bool) {
        let k = if short { 4 } else { 0 };
        if g.ix.iter().all(|&v| v == 0) {
            return;
        }
        self.s130_stats[k] += 1;
        let mut ix = [0i32; 576];
        // Census: whether the unit's values are still the plain ISO quantisation (another
        // device — C40, the band floor — may have changed them).
        if rate::quantize_with(an, i32::from(g.gg), &g.sfc, &mut ix, 0) && ix != g.ix {
            self.s130_stats[8 + usize::from(short)] += 1;
        }
        let plan = if rate::quantize_with(an, i32::from(g.gg), &g.sfc, &mut ix, 1) {
            huffman::plan_block(&ix, row, an.lay.block).map(|p| {
                if self.cfg.region_search && an.lay.block == BlockType::Normal {
                    huffman::refine_regions(&ix, row, p)
                } else {
                    p
                }
            })
        } else {
            None
        };
        let Some(plan) = plan else {
            self.s130_stats[k + 3] += 1;
            return;
        };
        let bits = g.sfc.part2 + plan.bits;
        if bits > MAX_PART23 {
            self.s130_stats[k + 3] += 1;
        } else if bits > budget {
            self.s130_stats[k + 2] += 1;
        } else {
            self.s130_stats[k + 1] += 1;
            g.ix = ix;
            g.plan = plan;
        }
    }

    fn region_final(&self, g: &mut Granule) {
        if self.cfg.region_search && g.plan.block == BlockType::Normal {
            g.plan = huffman::refine_regions(&g.ix, self.cfg.sfb_row, g.plan);
        }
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
        // R-72: a unit with given steps keeps them.
        #[cfg(feature = "experiments")]
        if crate::r72::given() {
            return;
        }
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
        // S-90 C82 (13 §13.3): the reservoir draw from `⌊θ/10·Q_max⌋` instead of 0.8 — PE-free
        // level rule (D-0151 ③); the extra on top of the 10 §4.4 draw.
        #[cfg(feature = "experiments")]
        let budget = match self.eff.2 {
            Some(t) => {
                let base = f.q.saturating_sub(f.max_begin * 4 / 5);
                let more = f.q.saturating_sub(f.max_begin * u32::from(t) / 10);
                (budget + 8 * more.saturating_sub(base)).min(8 * (f.q + f.slots))
            }
            None => budget,
        };
        // S-91 C84 (13 §14.3): the hull-cost draw — the frame's demand counted once moves its
        // budget against the running mean, within the reservoir (PE-free, P-15 ②(a)).
        #[cfg(feature = "experiments")]
        let budget = match self.s91.1 {
            Some(k) => self.hull_draw(st, &f, budget, k),
            None => budget,
        };
        #[cfg(feature = "experiments")]
        let budget = self.start_budget(st, &f, budget);
        let budget = self.short_rule_budget(st, &f, budget);
        // S-99 C101 (14 §2.4.16): the look-ahead water raise (a level rule — D-0151 ③).
        #[cfg(feature = "experiments")]
        let budget = self.look_save(st, &f, budget);
        // R-62: the analysis plan's frame delta (no plan: the input).
        #[cfg(feature = "experiments")]
        let budget = crate::r62::frame_budget(budget, f.q, f.slots, f.max_begin);
        // 14 §3.2.3 C38 (S-54): the bit guard — the reservoir at least half full.
        #[cfg(feature = "experiments")]
        {
            self.band_floor.1 = 2 * f.q >= f.max_begin;
            // S-106 C109: the frame's reservoir level against `theta`%.
            self.s106_level_ok = self
                .s106_level
                .is_none_or(|t| 100 * u64::from(f.q) >= u64::from(t) * u64::from(f.max_begin));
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
        // S-97 C97 (14 §2.4.14): the frame's water — `rho/8` of the reservoir above
        // `⌊floor/10·Q_max⌋`, within what the frame may still take (a level rule, D-0151 ③).
        #[cfg(feature = "experiments")]
        if let Some((_, rho, floor, _)) = self.s97 {
            let above = f.q.saturating_sub(f.max_begin * u32::from(floor) / 10);
            let room = (8 * (f.q + f.slots)).saturating_sub(budget);
            let ngr = u32::from(self.cfg.header.granules());
            #[allow(clippy::cast_possible_truncation)] // ≤ 2
            let units = ngr * self.cfg.channels as u32;
            self.s97_water = (
                (8 * above * u32::from(rho) / 8).min(room),
                8 * f.slots / units.max(1),
            );
        }
        #[cfg(feature = "experiments")]
        let before = main.bit_len();
        #[cfg(feature = "experiments")]
        let water0 = self.s97_water.0;
        // S-108 C111: the frame's allowance, or its repayment (task E-97: both builds — CBR
        // 320's default C112 draw).
        let budget = self.s108_frame(st, &f, budget);
        // R-75: the analysis tool's final budget (nothing set: the input).
        #[cfg(feature = "experiments")]
        let budget = crate::r75::frame_final(budget, f.q, f.slots, f.max_begin);
        // S-108 census: the frame's need, counted before the frame is coded.
        #[cfg(feature = "experiments")]
        let s108_row = self
            .s108_census
            .is_some()
            .then(|| self.s108_row(st, &f, budget));
        self.code_staged(header, st, budget, si, main);
        // S-108 C111: the frame's budget with the extras its units drew; the census row.
        #[cfg(feature = "experiments")]
        let budget = self.s108_frame_end(budget, s108_row, main.bit_len().saturating_sub(before));
        // S-97 C97: the frame's budget with the extras its units were granted.
        #[cfg(feature = "experiments")]
        let budget = if self.s97.is_some() {
            let b = budget + (water0 - self.s97_water.0);
            self.s97_water.0 = 0;
            b
        } else {
            budget
        };
        // D-0502 C96: the frame's own main-data bits, for the after-silence test of the next.
        #[cfg(feature = "experiments")]
        {
            self.s96_prev_used = Some((
                u32::try_from(main.bit_len().saturating_sub(before)).unwrap_or(u32::MAX),
                8 * f.slots,
            ));
        }
        budget
    }

    /// S-99 C101 (design 14 §2.4.16): an all-NORMAL frame with a SHORT or START block among
    /// the next `k` queued granules whose type is decided gives up `u/64` of its slots, never
    /// below the overflow floor `8·(q + S − Q_max)` — the reservoir rises before the attack
    /// for the SHORT draw rule to take. Inputs: block types, `q`, `S`, `Q_max` (no PE).
    #[cfg(feature = "experiments")]
    fn look_save(&mut self, st: &Staged, f: &FrameInput, budget: u32) -> u32 {
        let Some((k, u)) = self.am_look else {
            return budget;
        };
        let ngr = usize::from(self.cfg.header.granules());
        if f.last || st.bt[..ngr].iter().any(|&b| b != BlockType::Normal) {
            return budget;
        }
        let ahead = self
            .queue
            .iter()
            .take(usize::from(k))
            .any(|q| matches!(q.block, Some(BlockType::Short | BlockType::Start)));
        if !ahead {
            return budget;
        }
        let floor = 8 * (f.q + f.slots).saturating_sub(f.max_begin);
        let save = 8 * (f.slots * u32::from(u) / 64);
        let b = budget.saturating_sub(save).max(floor).min(budget);
        if b < budget {
            self.am_look_stats.0 += 1;
            self.am_look_stats.1 += u64::from((budget - b) / 8);
        }
        b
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
    /// S-79 (14 §2.4, C70) / S-80 (14 §3.2.4, C71): whether the sfb 21 noise target (task
    /// E-89) or the near-threshold rescue (task E-90) is on — both builds.
    fn hf21_on(&self) -> bool {
        self.hf21.is_some() || self.rescue.is_some()
    }

    /// The VBR scale and the C70/C71 targets on a granule's mask — the scale first (17 §10.5,
    /// 14 §2.4), or with the S-82 `scaled` guard (14 §2.4.2) the targets first.
    fn vbr_hf21_masked(
        &mut self,
        an: &Analysed,
        m: [f32; MAX_BANDS],
        bt: BlockType,
        ch: usize,
    ) -> [f32; MAX_BANDS] {
        if self.hf21_guard.is_some_and(|g| g.scaled) {
            let m = self.hf21_masked(an, m, bt, ch);
            return self.vbr_masked(m, bt, ch);
        }
        let m = self.vbr_masked(m, bt, ch);
        let m = self.hf21_masked(an, m, bt, ch);
        let m = self.low_margin(an, m);
        let m = self.quiet_floor(an, m);
        self.low_snr(an, m)
    }

    /// S-106 C108 (14 §2.4.23): the granule's S lines `s` reach the weaker of L and R within
    /// `tau` dB of its energy — `E_S/2 ≥ 10^{−tau/10}·E_W` with `E_W = (E_M + E_S − 2|C|)/2`,
    /// `C = Σ m·s` (the encoder's `(l ± r)/√2`). Lines of the one granule only.
    #[cfg(feature = "experiments")]
    fn c108_exposed(mid: &[f32; 576], side: &[f32; 576], tau: u8) -> bool {
        let (mut em, mut es, mut cross) = (0.0f64, 0.0f64, 0.0f64);
        for (&x, &y) in mid.iter().zip(side.iter()) {
            let (x, y) = (f64::from(x), f64::from(y));
            em += x * x;
            es += y * y;
            cross += x * y;
        }
        // 2·E_W; the S signal reaches each channel as E_S/2.
        let weak2 = em + es - 2.0 * cross.abs();
        es > 0.0 && es >= weak2 * f64::from(crate::vbr::scale_of(-i32::from(tau) * 340))
    }

    /// The block types whose M/S granules take C98's S → M move: NORMAL, and with S-121 C119
    /// (14 §2.4.25, experiments) SHORT too.
    #[cfg_attr(not(feature = "experiments"), allow(clippy::unused_self))]
    pub(crate) fn c98_block(&self, bt: BlockType) -> bool {
        #[cfg(feature = "experiments")]
        if bt == BlockType::Short && self.s121_cap.is_some() {
            return true;
        }
        bt == BlockType::Normal
    }

    /// C110's per-granule cap on C98's move; a SHORT granule (S-121) takes its own.
    pub(crate) fn c98_cap(&self, bt: BlockType) -> Option<u16> {
        #[cfg(feature = "experiments")]
        if bt == BlockType::Short {
            return self.s121_cap;
        }
        let _ = bt;
        self.s107_cap
    }

    /// S-97 C98 (14 §2.4.14): the bits the long S unit `(gr, 1)` of an M/S frame needs to
    /// sit `delta` gain steps (1.5 dB each) under its own mask (`rate` at `gg0 − delta`) — the
    /// unit's signal and mask only. Task E-96: both builds (CBR 320's default).
    #[allow(clippy::too_many_arguments)]
    fn s_need(
        &mut self,
        x: &[f32; 576],
        bt: BlockType,
        ratio: Option<(&[f32; 22], &[[f32; 13]; 3])>,
        mask: &[f32; MAX_BANDS],
        delta: u8,
        an: Option<Analysed>,
        gr: usize,
    ) -> (u32, u8) {
        // S-105 ① (14 §2.4.22): the plan's analysis of the S unit when it has one (the
        // energies and lines do not depend on the model ratio), and the preparation is kept
        // for the S unit's own fit — the same values, made once.
        let an = an.unwrap_or_else(|| self.band_mask(x, x, bt, ratio).0);
        let m = self.vbr_hf21_masked(&an, *mask, bt, 1);
        let p = Self::prepare_masked(an, m, self.init_cost(), self.cap_bt(bt));
        let empty = p.init.zero[..p.lay.bands()].iter().all(|&z| z);
        let gg0 = if empty { 0 } else { p.init.gg0 };
        let need = if empty {
            0
        } else {
            let gg =
                (i32::from(p.init.gg0) - i32::from(delta)).max(rate::over_floor(&p.an, &p.sfc));
            rate::rate_at(&p.an, &p.sfc, gg.min(255), self.cfg.sfb_row).unwrap_or(u32::MAX)
        };
        if self.s105_reuse {
            self.s98_prep = Some((gr, p));
        }
        (need, gg0)
    }

    /// S-96 C95 (14 §2.4.13): the bottom long bands `0..=k` keep their noise `s` dB under
    /// their own energy — `M_b ← min(M_b, 10^{−s/10}·E_b)` (the sfb 21 target of C70 at the
    /// other end). Signal energy only (no PE). Unchanged without the knob and for SHORT units.
    #[cfg_attr(not(feature = "experiments"), allow(clippy::unused_self))]
    fn low_snr(&mut self, an: &Analysed, m: [f32; MAX_BANDS]) -> [f32; MAX_BANDS] {
        #[cfg(feature = "experiments")]
        if let Some((snr, k)) = self.s96_low {
            if an.lay.is_short() {
                return m;
            }
            let f = crate::vbr::scale_of(-i32::from(snr) * 340);
            // S-96 round 2: with the gate `g` only a band at least `g` dB under the unit's
            // loudest band (an almost empty bottom) takes the floor.
            let top = an.energy[..an.lay.bands()]
                .iter()
                .copied()
                .fold(0.0f32, f32::max);
            let gate = if self.s96_low_gate > 0 {
                top * crate::vbr::scale_of(-i32::from(self.s96_low_gate) * 340)
            } else {
                f32::INFINITY
            };
            let mut out = m;
            let n = (usize::from(k) + 1).min(an.lay.bands());
            for (v, &e) in out.iter_mut().zip(an.energy.iter()).take(n) {
                if e > gate {
                    continue;
                }
                let t = f * e;
                if t < *v {
                    *v = t;
                    self.s96_low_hits += 1;
                }
            }
            return out;
        }
        let _ = an;
        m
    }

    /// S-96 C93 (14 §2.4.13): a quiet, sparse long unit of a VBR stream takes its mask
    /// `2^{−h/1024}` lower — the unit's level `10·log₁₀(ΣE_b)` below `level` dB and at most
    /// `bands` bands within 30 dB of its loudest one. Signal level and band count only (no PE,
    /// no mask ratio). Unchanged without the knob, for CBR/ABR and for SHORT units.
    #[cfg_attr(not(feature = "experiments"), allow(clippy::unused_self))]
    fn quiet_floor(&mut self, an: &Analysed, m: [f32; MAX_BANDS]) -> [f32; MAX_BANDS] {
        #[cfg(feature = "experiments")]
        if let (Some((level, bands, h)), Some(_)) = (self.s96_quiet, self.vbr_scale) {
            if an.lay.is_short() {
                return m;
            }
            self.s96_stats.2 += 1;
            if quiet_sparse(&an.energy[..an.lay.bands()], level, bands) {
                self.s96_stats.1 += 1;
                let f = crate::vbr::scale_of(-i32::from(h));
                return m.map(|v| v * f);
            }
            return m;
        }
        let _ = an;
        m
    }

    /// S-94 C88: whether the unit being coded takes the low-band margin (never without it).
    #[cfg_attr(not(feature = "experiments"), allow(clippy::unused_self))]
    fn s94_now(&self) -> bool {
        #[cfg(feature = "experiments")]
        {
            self.s94_state.0
        }
        #[cfg(not(feature = "experiments"))]
        {
            false
        }
    }

    /// S-94 C88 (14 §2.4.11): the candidate unit's mask `x/2` dB lower in the long bands that
    /// end at or below 2 kHz and `x/4` dB lower in those that end at or below 18 kHz.
    #[cfg_attr(not(feature = "experiments"), allow(clippy::unused_self))]
    #[allow(clippy::cast_precision_loss)] // line index ≤ 576, sample rate ≤ 48 000
    fn low_margin(&self, an: &Analysed, m: [f32; MAX_BANDS]) -> [f32; MAX_BANDS] {
        #[cfg(feature = "experiments")]
        if let (true, Some((x, _))) = (self.s94_state.0, self.s94.0) {
            if an.lay.is_short() {
                return m;
            }
            // 10^{-d/10} for d in quarter dB: q steps of 10^{-0.025}.
            let down = |q: u32| (0..q).fold(1.0f32, |a, _| a * 0.944_060_9);
            let (lo, mid) = (down(2 * u32::from(x)), down(u32::from(x)));
            let hz = self.cfg.header.sample_rate_hz() as f32 / 1152.0;
            let mut out = m;
            for (b, v) in out.iter_mut().enumerate().take(an.lay.bands()) {
                let top = an.lay.band(b).end as f32 * hz;
                if top <= 2_000.0 {
                    *v *= lo;
                } else if top <= 18_000.0 {
                    *v *= mid;
                }
            }
            return out;
        }
        let _ = an;
        m
    }

    /// S-82 (14 §2.4.2): whether the C70 pull may run on this granule of channel `ch` (block
    /// type `bt`) under the guards; a SHORT granule (re)starts the slot's hold. Counts skips
    /// (`experiments`). Task E-92: both builds.
    fn hf21_pull_ok(&mut self, ch: usize, bt: BlockType) -> bool {
        // S-87 C78: inside the attack window (set by `hf21_masked` for this granule) no pull.
        #[cfg(feature = "experiments")]
        let gate = self.hf21_att.is_some() || self.s92_state.1;
        #[cfg(not(feature = "experiments"))]
        let gate = self.hf21_att.is_some();
        if gate && self.hf21_att_slot.1[ch & 1] {
            #[cfg(feature = "experiments")]
            {
                self.hf21_att_skips += 1;
            }
            if bt == BlockType::Short {
                if let Some(g) = self.hf21_guard {
                    self.hf21_slot.0[ch & 1] = g.hold;
                }
            } else if self.hf21_guard.is_some() {
                let k = ch & 1;
                self.hf21_slot.0[k] = self.hf21_slot.0[k].saturating_sub(1);
            }
            return false;
        }
        let Some(g) = self.hf21_guard else {
            return true;
        };
        let k = ch & 1;
        if bt == BlockType::Short {
            self.hf21_slot.0[k] = g.hold;
            return true;
        }
        let held = g.hold > 0 && (bt != BlockType::Normal || self.hf21_slot.0[k] > 0);
        self.hf21_slot.0[k] = self.hf21_slot.0[k].saturating_sub(1);
        let skip = if held {
            0
        } else if self.hf21_now.0 {
            1
        } else if g.afford.is_some_and(|a| self.hf21_slot.1[k] > i32::from(a)) {
            2
        } else if g.lam0_off && self.leq.is_some() {
            3
        } else {
            return true;
        };
        #[cfg(feature = "experiments")]
        {
            self.hf21_skips[skip] += 1;
        }
        #[cfg(not(feature = "experiments"))]
        let _ = skip;
        false
    }

    /// S-79 (14 §2.4, C70) / S-80 (14 §3.2.4, C71): the mask with the sfb 21 noise target and
    /// the near-threshold rescue (unchanged when both are off).
    #[allow(clippy::needless_pass_by_ref_mut)]
    fn hf21_masked(
        &mut self,
        an: &Analysed,
        m: [f32; MAX_BANDS],
        bt: BlockType,
        ch: usize,
    ) -> [f32; MAX_BANDS] {
        let mut m = m;
        // S-87 (14 §2.4.5, C78): the attack window of this granule — its own block type and the
        // slot's last SHORT only (no look-ahead, no PE).
        self.hf21_att_slot.1[ch & 1] = false;
        if let Some(k) = self.hf21_att.filter(|_| self.hf21.is_some()) {
            let s = &mut self.hf21_att_slot.0[ch & 1];
            let inside = bt != BlockType::Normal || *s > 0;
            *s = if bt == BlockType::Short {
                k
            } else {
                s.saturating_sub(1)
            };
            self.hf21_att_slot.1[ch & 1] = inside;
        }
        // S-92 C85: an unsafe granule takes no C70 target or pull, like the C78 window.
        #[cfg(feature = "experiments")]
        if self.s92_state.1 {
            self.hf21_att_slot.1[ch & 1] = true;
        }
        // S-82 `near`: sfb 21 far under its own mask keeps the plain mask (and no pull). Task
        // E-92: both builds.
        let far = match self.hf21_guard.and_then(|g| g.near) {
            Some(k) if !an.lay.is_short() && an.lay.bands() > 21 => an.energy[21] < k * m[21],
            _ => false,
        };
        self.hf21_now = (far, 0);
        if let Some(h) = self.hf21 {
            if !self.hf21_now.0 && !self.hf21_att_slot.1[ch & 1] {
                h.apply(an.lay.is_short(), &an.energy, &mut m);
            }
        }
        if let Some(r) = self.rescue {
            if !an.lay.is_short() {
                let hit = r.apply(&an.energy, &mut m, self.rescue_prev[ch & 1]);
                #[cfg(feature = "experiments")]
                {
                    self.rescue_hits += u64::from(hit.count_ones());
                }
                self.hf21_now.1 = hit;
            }
        }
        m
    }

    fn vbr_masked(&self, m: [f32; MAX_BANDS], bt: BlockType, ch: usize) -> [f32; MAX_BANDS] {
        let dl = if matches!(bt, BlockType::Short | BlockType::Stop) {
            self.cfg.vbr_short_dl
        } else {
            0
        };
        // S-99 C102 (14 §2.4.16): the SHORT granules' own `ΔL` on top (task E-95: both builds).
        let dl = if bt == BlockType::Short {
            dl + self.am_dl
        } else {
            dl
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
        #[cfg(feature = "experiments")]
        let s = if self.s96_onset.is_some() || self.s96_silence > 0 {
            let w = self.s96_weights(st, ngr, rule, start);
            crate::shortdraw::step_weighted(
                rule,
                &w[..ngr],
                &mut self.sdr.0,
                &st.bt[..ngr],
                f.q,
                q_draw,
                f.slots,
                f.max_begin,
                outer_bits,
                f.last,
            )
        } else {
            crate::shortdraw::step_draw_q(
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
            )
        };
        #[cfg(not(feature = "experiments"))]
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

    /// S-96 C92 / D-0502 C96 (14 §2.4.13): the 10 §4.8 class weight of each granule of the
    /// staged frame — run head / tail SHORT, after-silence NORMAL/START, the rule's STOP and
    /// START weights. Updates the run and silence state.
    #[cfg(feature = "experiments")]
    fn s96_weights(
        &mut self,
        st: &Staged,
        ngr: usize,
        rule: crate::ShortDrawRule,
        start: u8,
    ) -> [u32; 2] {
        // S-96 C92 (14 §2.4.13): a SHORT granule opening a run weighs `head`, one
        // continuing it `tail`; STOP/START keep the rule's weights. D-0502 C96: a frame
        // after a near-silent one (its coded main data at most S/8 of its slots — no PE) gives its NORMAL/START granules the weight `silence`.
        let (head, tail) = self.s96_onset.unwrap_or((8, 8));
        // The last frame's coded bits (not the reservoir's change: a full reservoir
        // overflows in silence and would read as a fully used frame).
        let after_silence = self
            .s96_prev_used
            .is_some_and(|(used, cap)| 8 * used <= cap);
        let mut prev = self.s96_prev_short;
        let mut w = [0u32; 2];
        for (g, &b) in st.bt[..ngr].iter().enumerate() {
            // C96 (D-0502): with `late`, only a run head whose last window holds ≥ 7/8 of
            // the granule's energy (the attack at its very end — the granule is mostly
            // what comes before it) takes `head`; another head weighs 8.
            let late_ok = !self.s96_late || {
                let mut e = [0.0f32; 3];
                for ch in 0..self.cfg.channels {
                    for (win, ew) in e.iter_mut().enumerate() {
                        for sb in 0..32 {
                            for j in 0..6 {
                                let v = st.xr[g][ch][18 * sb + 6 * win + j];
                                *ew += v * v;
                            }
                        }
                    }
                }
                let sum = e[0] + e[1] + e[2];
                sum > 0.0 && 8.0 * e[2] >= 7.0 * sum
            };
            w[g] = match b {
                BlockType::Short if prev => u32::from(tail),
                BlockType::Short if late_ok => u32::from(head),
                BlockType::Short => 8,
                BlockType::Stop => u32::from(rule.stop),
                BlockType::Start => u32::from(start),
                BlockType::Normal => 0,
            };
            if after_silence && matches!(b, BlockType::Normal | BlockType::Start) {
                w[g] = w[g].max(u32::from(self.s96_silence));
                self.s96_silence_hits += 1;
            }
            prev = b == BlockType::Short;
        }
        self.s96_prev_short = prev;
        if st.bt[..ngr].contains(&BlockType::Short) {
            self.s96_stats.0 += 1;
        }
        w
    }

    /// S-92 C85 (14 §2.4.9): which granules of the frame about to be staged are unsafe — the
    /// frame's own block types (queued), the after-SHORT window and the last coded margins.
    #[cfg(feature = "experiments")]
    fn s92_stage(&mut self, ngr: usize, nch: usize) {
        if let Some((tau, k, _)) = self.s92 {
            let bts: [BlockType; 2] = core::array::from_fn(|g| {
                self.queue
                    .get(g)
                    .and_then(|q| q.block)
                    .unwrap_or(BlockType::Normal)
            });
            let attack = bts[..ngr].iter().any(|&b| b != BlockType::Normal);
            let m = self.s92_state.2[..nch]
                .iter()
                .copied()
                .min()
                .unwrap_or(i32::MAX);
            for (g, &b) in bts.iter().enumerate().take(ngr) {
                let after = self.s92_state.3 > 0;
                self.s92_state.3 = if b == BlockType::Short {
                    k
                } else {
                    self.s92_state.3.saturating_sub(1)
                };
                self.s92_state.0[g] = attack || after || m < i32::from(tau);
                self.s92_stats.0 += u64::from(self.s92_state.0[g]);
                self.s92_stats.1 += 1;
            }
        }
    }

    /// S-92 C85: whether granule `gr` of the staged frame is unsafe (never without the gate).
    #[cfg_attr(not(feature = "experiments"), allow(clippy::unused_self))]
    fn s92_unsafe(&self, gr: usize) -> bool {
        #[cfg(feature = "experiments")]
        {
            self.s92.is_some() && self.s92_state.0[gr]
        }
        #[cfg(not(feature = "experiments"))]
        {
            let _ = gr;
            false
        }
    }

    /// S-93 C87 (14 §2.4.10): the frame's units' counts `R_u(gg0_u − δ*)` at the largest
    /// common margin `δ*` (gain steps, −40…160) whose total fits `budget` — each unit
    /// prepared as its gain search will be (its own or the M/S mask), `gg0_u` its closed-form
    /// mask target (not below the overflow floor). An uncodable count is taken as the part
    /// 2 + 3 limit; each count is at least 1. Units are in `gr·nch + ch` order.
    #[cfg(feature = "experiments")]
    fn equal_margin(
        &mut self,
        xr: &[[[f32; 576]; 2]; 2],
        bt: [BlockType; 2],
        masks: Option<&[[[f32; MAX_BANDS]; 2]; 2]>,
        st: &Staged,
        budget: u32,
    ) -> [u64; 4] {
        let use_ratio = self.psy.is_some();
        let ratio =
            |gr: usize, ch: usize| use_ratio.then_some((&st.ratio_l[gr][ch], &st.ratio_s[gr][ch]));
        let row = self.cfg.sfb_row;
        let nch = self.cfg.channels;
        let ngr = usize::from(self.cfg.header.granules());
        let mut units: Vec<(Prepared, i32)> = Vec::with_capacity(4);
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
                        self.init_cost(),
                        self.cap_bt(bt[gr]),
                    ),
                };
                let g0 = i32::from(p.init.gg0).max(rate::over_floor(&p.an, &p.sfc));
                units.push((p, g0));
            }
        }
        let calls = core::cell::Cell::new(0u64);
        let count = |d: i32| -> [u64; 4] {
            calls.set(calls.get() + 1);
            let mut r = [0u64; 4];
            for (u, (p, g0)) in units.iter().enumerate() {
                let gg = (g0 - d).clamp(rate::over_floor(&p.an, &p.sfc), 255);
                r[u] =
                    u64::from(rate::rate_at(&p.an, &p.sfc, gg, row).unwrap_or(MAX_PART23)).max(1);
            }
            r
        };
        // The floor form: each unit gets at least the count at margin `f` when the frame's
        // other units can give it from their equal shares (what they need for `f` kept).
        if let Some(f) = self.fid.1.filter(|&f| f > 0) {
            let n = (ngr * nch) as u64;
            let e = u64::from(budget) / n;
            let need = count(i32::from(f));
            let def: u64 = need[..ngr * nch].iter().map(|&x| x.saturating_sub(e)).sum();
            let sur: u64 = need[..ngr * nch].iter().map(|&x| e.saturating_sub(x)).sum();
            let moved = def.min(sur);
            let mut r = [0u64; 4];
            for u in 0..ngr * nch {
                r[u] = if need[u] > e {
                    e + (need[u] - e) * moved / def.max(1)
                } else {
                    e - (e - need[u]) * moved / sur.max(1)
                }
                .max(1);
            }
            self.fid_stats.0 += 1;
            self.fid_stats.1 += i64::try_from(moved).unwrap_or(i64::MAX);
            return r;
        }
        let fits = |r: &[u64; 4]| r.iter().sum::<u64>() <= u64::from(budget);
        let (mut lo, mut hi) = (-40i32, 160i32);
        // S-95 C91 (14 §2.4.12): the warm start — a bracket around the last frame's δ*,
        // widened by doubling until it holds the answer (same result as the full search).
        if let (true, Some(p)) = (self.s95.2, self.s95_last) {
            let mut w = 4;
            let (mut a, mut b) = ((p - w).max(-40), (p + w).min(160));
            while a > -40 && !fits(&count(a)) {
                b = a - 1;
                w *= 2;
                a = (p - w).max(-40);
            }
            while b < 160 && fits(&count(b + 1)) {
                a = b + 1;
                w *= 2;
                b = (p + w).min(160);
            }
            lo = a;
            hi = b;
        } else if !fits(&count(lo)) {
            hi = lo;
        }
        while hi > lo {
            let mid = (lo + hi + 1) / 2;
            if fits(&count(mid)) {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        self.fid_stats.0 += 1;
        self.fid_stats.1 += i64::from(lo);
        self.s95_last = Some(lo);
        let r = count(lo);
        self.s95_stats.1 += calls.get();
        r
    }

    /// S-118 X2 (10 §4.10): each unit's count `N_u = R_u(gg0_u)` at its own closed-form mask
    /// target (not below the overflow floor) — prepared as its gain search will be, once,
    /// no search and no PE; an uncodable count is the part 2 + 3 limit, each at least 1.
    /// Units in `gr·nch + ch` order.
    #[cfg(feature = "experiments")]
    fn need_counts(
        &mut self,
        xr: &[[[f32; 576]; 2]; 2],
        bt: [BlockType; 2],
        masks: Option<&[[[f32; MAX_BANDS]; 2]; 2]>,
        st: &Staged,
    ) -> [u64; 4] {
        let use_ratio = self.psy.is_some();
        let row = self.cfg.sfb_row;
        let nch = self.cfg.channels;
        let ngr = usize::from(self.cfg.header.granules());
        let mut r = [0u64; 4];
        for gr in 0..ngr {
            for ch in 0..nch {
                let ratio = use_ratio.then_some((&st.ratio_l[gr][ch], &st.ratio_s[gr][ch]));
                let x = &xr[gr][ch];
                let xh = if bt[gr] == BlockType::Short {
                    reorder_short(x, row)
                } else {
                    *x
                };
                if self.s118_smr {
                    let (an, m) = self.band_mask(&xh, x, bt[gr], ratio);
                    let mut sum = 0.0f32;
                    for (&e, &mb) in an.energy.iter().zip(&m).take(an.lay.bands()) {
                        if e > 0.0 && mb > 0.0 && e > mb {
                            sum += 3.010_3 * crate::blocks::log2(e / mb); // 10·log10 = 10·log10(2)·log2
                        }
                    }
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // ≥ 0
                    {
                        r[gr * nch + ch] = ((sum * 10.0) as u64).max(1);
                    }
                    continue;
                }
                let p = match masks {
                    None => self.prepare(&xh, x, bt[gr], ratio),
                    Some(m) => Self::prepare_masked(
                        self.band_mask(&xh, x, bt[gr], ratio).0,
                        m[gr][ch],
                        self.init_cost(),
                        self.cap_bt(bt[gr]),
                    ),
                };
                let g0 = i32::from(p.init.gg0)
                    .max(rate::over_floor(&p.an, &p.sfc))
                    .clamp(0, 255);
                r[gr * nch + ch] =
                    u64::from(rate::rate_at(&p.an, &p.sfc, g0, row).unwrap_or(MAX_PART23)).max(1);
            }
        }
        r
    }

    /// S-91 C84 (13 §14.3): `B'_f = clamp(B_f + ⌊κ/8 · (D_f/D̄ − 1) · 8·slots⌋, lo, hi)` with
    /// `D_f` the frame's demand — Σ over its L/R units of the Huffman bits at the unit's own
    /// `gg0` (the coder's count, once; no PE, no λ, no channel split) — and `D̄` the running
    /// mean (`D̄ ← D̄ + (D_f − D̄)/16`, the first frame's `D_f` to start). `lo` keeps the
    /// reservoir from overflowing (`8·slots − 8·(Q_max − q)`), `hi` keeps a fifth of `Q_max`
    /// in it (`8·(q + slots) − 8·⌊Q_max/5⌋`), and neither undoes the 10 §4.4 draw.
    #[cfg(feature = "experiments")]
    #[allow(
        clippy::many_single_char_names, // D_f, κ, r as in 13 §14.3

        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss
    )]
    fn hull_draw(&mut self, st: &Staged, f: &FrameInput, budget: u32, k: u8) -> u32 {
        let row = self.cfg.sfb_row;
        let use_ratio = self.psy.is_some();
        let mut d = 0u64;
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
                d += u64::from(rate::rate_at(&p.an, &p.sfc, gg.min(255), row).unwrap_or(0));
            }
        }
        let df = d as f64;
        if self.s91_dbar <= 0.0 {
            self.s91_dbar = df;
        }
        let r = if self.s91_dbar > 0.0 {
            df / self.s91_dbar
        } else {
            1.0
        };
        self.s91_dbar += (df - self.s91_dbar) / 16.0;
        let mean = 8.0 * f64::from(f.slots);
        let delta = (f64::from(k) / 8.0 * (r - 1.0) * mean) as i64;
        let lo = i64::from(8 * f.slots) - 8 * i64::from(f.max_begin.saturating_sub(f.q));
        let hi = i64::from(8 * (f.q + f.slots)) - 8 * i64::from(f.max_begin / 5);
        let b = i64::from(budget);
        let nb = (b + delta).clamp(lo.min(b), hi.max(b)).max(0);
        if nb > b {
            self.s91_stats.1 += 1;
        } else if nb < b {
            self.s91_stats.2 += 1;
        }
        (nb as u32).min(8 * (f.q + f.slots))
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
    /// S-108 C111: the frame's allowance for its units' need draw, or — an all-long frame
    /// starting below the refill level — its repayment taken off the budget. Task E-97: both
    /// builds (CBR 320's default C112); the C111 need count, the census and the counters stay
    /// experiments.
    fn s108_frame(&mut self, st: &Staged, f: &FrameInput, budget: u32) -> u32 {
        let Some(n) = self.s108 else {
            return budget;
        };
        let ngr = usize::from(self.cfg.header.granules());
        let long = st.bt[..ngr].iter().all(|&b| b == BlockType::Normal);
        let room = (8 * (f.q + f.slots)).saturating_sub(budget);
        self.s108_allow = n.cap.min(8 * f.q.saturating_sub(n.keep)).min(room);
        #[cfg(feature = "experiments")]
        {
            self.s108_frame_extra = 0;
        }
        if !(long && f.q < n.refill) {
            // C112: the frame's granules draw their table bits at once (no need count).
            if let Some(tab) = n.rise {
                let want: u32 = st.rise[..ngr].iter().map(|&r| tab.of(r)).sum();
                let e = want.min(self.s108_allow);
                #[cfg(feature = "experiments")]
                if self.s108_census.is_some() {
                    let floor_cap = 8 * f.q.saturating_sub(n.keep);
                    let hit = u32::from(want > e && e == floor_cap);
                    self.s128_draws.push([want, e, 0, f.q, hit]);
                }
                self.s108_allow = 0;
                #[cfg(feature = "experiments")]
                if e > 0 {
                    self.s108_stats[0] += 1;
                    self.s108_stats[1] += u64::from(e);
                }
                return budget + e;
            }
            return budget;
        }
        #[cfg(feature = "experiments")]
        let repay_row = self.s108_census.is_some() && n.rise.is_some();
        // Repay: no draw this frame, a constant part of the share back.
        self.s108_allow = 0;
        let floor = 8 * (f.q + f.slots).saturating_sub(f.max_begin);
        let back = (8 * f.slots / u32::from(n.repay.max(1))).min(8 * (n.refill - f.q));
        let b = budget.saturating_sub(back).max(floor).min(budget);
        #[cfg(feature = "experiments")]
        {
            if b < budget {
                self.s108_stats[2] += 1;
                self.s108_stats[3] += u64::from(budget - b);
            }
            if repay_row {
                self.s128_draws.push([0, 0, budget - b, f.q, 0]);
            }
        }
        b
    }

    /// S-108: the census row of a frame about to be coded (`used` filled after).
    #[cfg(feature = "experiments")]
    fn s108_row(&self, st: &Staged, f: &FrameInput, budget: u32) -> [u32; 8] {
        let need = self.s108_need(st);
        let code = |b: BlockType| match b {
            BlockType::Normal => 0u32,
            BlockType::Start => 1,
            BlockType::Short => 2,
            BlockType::Stop => 3,
        };
        [
            f.slots,
            f.q,
            budget,
            need[0],
            need[1],
            code(st.bt[0]) | code(st.bt[1]) << 4,
            u32::from(st.strong[0])
                | u32::from(st.strong[1]) << 1
                | rise_byte(st.rise[0]) << 8
                | rise_byte(st.rise[1]) << 16,
            0,
        ]
    }

    /// S-108: after the frame — its budget with the drawn extras, and the census row.
    #[cfg(feature = "experiments")]
    fn s108_frame_end(&mut self, budget: u32, row: Option<[u32; 8]>, used: usize) -> u32 {
        let e = core::mem::take(&mut self.s108_frame_extra);
        self.s108_allow = 0;
        if e > 0 {
            self.s108_stats[0] += 1;
            self.s108_stats[1] += u64::from(e);
        }
        if let (Some(mut r), Some(v)) = (row, self.s108_census.as_mut()) {
            r[7] = u32::try_from(used).unwrap_or(u32::MAX);
            v.push(r);
        }
        budget + e
    }

    /// S-108: the need of each granule of the staged frame — Σ channels of the rate at the
    /// mask-level gain `gg0` (above the overflow floor), counted once (the `r0` of 13 §7 split
    /// by granule; no quantiser condition).
    #[cfg(feature = "experiments")]
    fn s108_need(&self, st: &Staged) -> [u32; 2] {
        let row = self.cfg.sfb_row;
        let use_ratio = self.psy.is_some();
        let mut out = [0u32; 2];
        for (gr, o) in out
            .iter_mut()
            .enumerate()
            .take(usize::from(self.cfg.header.granules()))
        {
            for ch in 0..self.cfg.channels {
                let x = &st.xr[gr][ch];
                let xh = if st.bt[gr] == BlockType::Short {
                    reorder_short(x, row)
                } else {
                    *x
                };
                let ratio = use_ratio.then_some((&st.ratio_l[gr][ch], &st.ratio_s[gr][ch]));
                let p = self.prepare(&xh, x, st.bt[gr], ratio);
                if p.init.zero[..p.lay.bands()].iter().all(|&z| z) {
                    continue;
                }
                let gg = i32::from(p.init.gg0).max(rate::over_floor(&p.an, &p.sfc));
                *o += rate::rate_at(&p.an, &p.sfc, gg.min(255), row).unwrap_or(0);
            }
        }
        out
    }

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

    /// S-125 kr (09 §6.15): whether S-123 ⓑ rests on this unit — only the granule's own
    /// rise (its block decision's detector output) is read; nothing is carried between granules.
    /// Task E-97: both builds (the count of rested units is an experiment).
    fn s125_rests(&mut self) -> bool {
        let rest = self
            .s125_rest
            .is_some_and(|r| self.s125_rise >= f32::from(r));
        #[cfg(feature = "experiments")]
        {
            self.s125_rested += u64::from(rest);
        }
        rest
    }

    /// Pop the oldest queued frame and run the hybrid filterbank and lowpass (the first
    /// half of [`FrameEncoder::code_frame`]).
    #[allow(clippy::needless_range_loop)] // gr, ch index several per-granule arrays
    /// S-98 C99 (14 §2.4.15): advance the SHORT-run history by one staged granule and mark
    /// it dense when it is SHORT and its run started fewer than `m` granules after the last
    /// run ended. Block types only.
    #[cfg(feature = "experiments")]
    fn s99_step(&mut self, gr: usize, bt: BlockType) {
        let (since, gap, mut dense) = self.s99_state;
        let (since, gap) = if bt == BlockType::Short {
            // `since` counts the granules after the last run; 0 = still inside a run.
            if since > 0 {
                (0, since)
            } else {
                (0, gap)
            }
        } else {
            (since.saturating_add(1), gap)
        };
        dense[gr & 1] = bt == BlockType::Short && self.s99.is_some_and(|m| gap < u32::from(m));
        if bt == BlockType::Short {
            self.s99_stats.1 += 1;
            if dense[gr & 1] {
                self.s99_stats.0 += 1;
            }
        }
        self.s99_state = (since, gap, dense);
    }

    /// S-119 E1 (09 §6.13.6): per frame, the type of the granule before it (already coded)
    /// and the next granule's type if the block decider has already given it.
    #[cfg(feature = "experiments")]
    fn s119_stage(&mut self, before: BlockType) {
        self.s119.1 = before;
        self.s119.2 = self.queue.front().and_then(|q| q.block);
    }

    /// S-98 C100 (14 §2.4.15): which granules of the staged frame the C98 move must leave
    /// alone — a frame with a non-NORMAL granule, or a granule `rise` dB over the one before
    /// it or under the next one in the frame (its own MDCT energy, both channels).
    #[cfg(feature = "experiments")]
    fn s100_stage(
        &mut self,
        xr: &[[[f32; 576]; 2]; 2],
        bt: [BlockType; 2],
        ngr: usize,
        nch: usize,
    ) {
        let Some(rise) = self.s100 else { return };
        let e: [f32; 2] = core::array::from_fn(|gr| {
            if gr < ngr {
                xr[gr][..nch]
                    .iter()
                    .flat_map(|c| c.iter())
                    .map(|v| v * v)
                    .sum()
            } else {
                0.0
            }
        });
        let k = crate::vbr::scale_of(i32::from(rise) * 340);
        let any_block = bt[..ngr].iter().any(|&b| b != BlockType::Normal);
        let mut prev = self.s100_prev_e;
        for gr in 0..ngr {
            let next_up = gr + 1 < ngr && e[gr + 1] > k * e[gr];
            let up = e[gr] > k * prev;
            self.s100_hold[gr] = any_block || up || next_up;
            prev = e[gr];
        }
        self.s100_prev_e = prev;
    }

    #[allow(
        clippy::too_many_lines // S-119 E1 bookkeeping (`experiments`) on top of the staging
    )]
    fn stage(&mut self) -> Staged {
        let nch = self.cfg.channels;
        let ngr = usize::from(self.cfg.header.granules());
        // S-119 E1: the type of the granule before this frame (already coded; the staging
        // below moves `prev_block` on).
        #[cfg(feature = "experiments")]
        let e1_before = self.prev_block;
        let mut xr = [[[0.0f32; 576]; 2]; 2];
        let mut bt = [BlockType::Normal; 2];
        let mut ratio_l = [[[0.0f32; 22]; 2]; 2];
        let mut ratio_s = [[[[0.0f32; 13]; 3]; 2]; 2];
        let mut ath_l = [[[f32::INFINITY; 22]; 2]; 2];
        #[cfg(feature = "experiments")]
        let mut strong = [false; 2];
        let mut rise = [0.0f32; 2];
        let guard_seq = self.guard_seq();
        // S-92 C85 (14 §2.4.9): which granules of this frame are unsafe.
        #[cfg(feature = "experiments")]
        self.s92_stage(ngr, nch);
        for gr in 0..ngr {
            // `ready()` guarantees the entries; a missing one codes as silence.
            let q = self.queue.pop_front().unwrap_or_else(Queued::silent);
            bt[gr] = q.block.unwrap_or(BlockType::Normal);
            rise[gr] = q.rise_db;
            #[cfg(feature = "experiments")]
            {
                strong[gr] = q.strong;
                self.s99_step(gr, bt[gr]);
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
                // S-87 (14 §2.4.6, C79): the block type's own cut (no look-ahead).
                let cut = match self.att_cut {
                    Some(c) if bt[gr] != BlockType::Normal || self.s92_unsafe(gr) => c,
                    _ => self.cfg.cut,
                };
                lowpass(&mut xr[gr][ch], bt[gr], cut);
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
        #[cfg(feature = "experiments")]
        self.s100_stage(&xr, bt, ngr, nch);
        #[cfg(feature = "experiments")]
        self.s119_stage(e1_before);
        Staged {
            xr,
            bt,
            ratio_l,
            ratio_s,
            ath_l,
            #[cfg(feature = "experiments")]
            strong,
            rise,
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
        // S-118: the frame's draw per granule (read by X2 with `experiments`).
        #[cfg(feature = "experiments")]
        let drawn = self.sdr.1;
        if self.sdr.1 != [0; 2] {
            let e = core::mem::take(&mut self.sdr.1);
            let base = u64::from(budget_bits - e[0] - e[1]);
            wts = [0, 1].map(|gr| base + u64::from(e[gr]) * ngr as u64 + 1);
            weighted = true;
        }
        // S-118 X2 (10 §4.10): the units' need counts; with X2 on, the granules' weights
        // (the frame's budget with its draw) follow their need — `(8 − α)·mean + α·N_gr`,
        // `N_gr = Σ_ch N_u` — in place of (a1)/`target`; the channel split inside a granule
        // (09 §4, 12 §3.2.1 S2) is unchanged.
        #[cfg(feature = "experiments")]
        let s118_need: Option<[u64; 4]> =
            (self.s118.is_some() || self.s118_floor.is_some() || self.s118_census.is_some())
                .then(|| self.need_counts(&xr, bt, masks.as_ref(), st));
        #[cfg(feature = "experiments")]
        if let (Some(a), Some(n)) = (self.s118, s118_need) {
            let g = [0, 1].map(|gr| n[gr * nch..(gr + 1) * nch].iter().sum::<u64>());
            let r = x2_shares([g[0], g[1], 0, 0], a, ngr);
            if self.s118_keep {
                // the draw stays on its granule (10 §4.8 `target`); only the frame's own
                // share follows the need.
                let base = u64::from(budget_bits - drawn[0] - drawn[1]);
                let sum = (r[0] + r[1]).max(1);
                wts = [0, 1].map(|gr| {
                    base * ngr as u64 * r[gr] / sum + u64::from(drawn[gr]) * ngr as u64 + 1
                });
            } else {
                wts = [r[0], r[1]];
            }
            weighted = true;
        }
        // R-75: the granule extras' weights (nothing taken: unchanged).
        #[cfg(feature = "experiments")]
        if let Some(w) = crate::r75::weights(budget_bits) {
            wts = w;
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
        // S-95 C89 (14 §2.4.12): W only in all-NORM frames.
        #[cfg(feature = "experiments")]
        let w_skip = self.s95.0 && bt[..ngr].iter().any(|&b| b != BlockType::Normal);
        #[cfg(feature = "experiments")]
        if w_skip && self.fid.1.is_some() {
            self.s95_stats.0 += 1;
        }
        // S-93 C87 (14 §2.4.10): the worst-granule-first shares of the frame's units.
        #[cfg(feature = "experiments")]
        let fid_r: Option<[u64; 4]> = (self.fid.1.is_some() && !w_skip)
            .then(|| self.equal_margin(&xr, bt, masks.as_ref(), st, budget_bits))
            .map(|mut r| {
                // S-94 (14 §2.4.11): no unit under `φ/8` of the frame's mean count.
                if let Some(phi) = self.s94.1 {
                    let n = (ngr * nch) as u64;
                    let fl = r[..ngr * nch].iter().sum::<u64>() / n * u64::from(phi) / 8;
                    for v in &mut r[..ngr * nch] {
                        *v = (*v).max(fl);
                    }
                }
                // S-95 C90 (14 §2.4.12): no unit above `ψ/8` of the frame's mean count.
                if let Some(psi) = self.s95.1 {
                    let n = (ngr * nch) as u64;
                    let cap = r[..ngr * nch].iter().sum::<u64>() / n * u64::from(psi) / 8;
                    for v in &mut r[..ngr * nch] {
                        *v = (*v).min(cap.max(1));
                    }
                }
                r
            });
        #[cfg(feature = "experiments")]
        let mut s118_row = [0u32; 13];
        #[cfg(feature = "experiments")]
        if let Some(n) = s118_need {
            #[allow(clippy::cast_possible_truncation)] // ≤ MAX_PART23
            for u in 0..4 {
                s118_row[1 + u] = n[u] as u32;
            }
        }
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
                #[cfg(feature = "experiments")]
                let s91_equal = budget;
                let budget = if gms.w.is_some() {
                    let b = gms
                        .weighted_budget(remaining, gr, ch, [ngr, nch])
                        .unwrap_or(budget);
                    // S-91 C83 (13 §14.2): granule-local — the granule's pot, split by S2.
                    #[cfg(feature = "experiments")]
                    #[allow(clippy::cast_possible_truncation)] // ≤ 2
                    let b = match gms.w {
                        Some(w) if self.s91.2 && !gms.cap[gr] => {
                            let pot = rem_gr / (ngr - gr) as u32;
                            let left_pot = pot.saturating_sub(rem_gr - remaining);
                            let u = gr * nch;
                            crate::stereo::audible_budget(
                                left_pot,
                                &w[u..u + nch],
                                &gms.live[u..u + nch],
                                ch,
                            )
                        }
                        _ => b,
                    };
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
                // S-91 C83 (13 §14.2): the weighted split's share floor, `⌊φ/8 · equal⌋`.
                #[cfg(feature = "experiments")]
                let budget = match self.s91.0 {
                    Some(phi) if gms.w.is_some() => {
                        let fl = s91_equal / 8 * u32::from(phi);
                        if budget < fl {
                            self.s91_stats.0 += 1;
                            fl
                        } else {
                            budget
                        }
                    }
                    _ => budget,
                };
                // S-101 C105 (14 §2.4.18): the SHORT granule's second channel. (i) A weighted
                // split gives each unit of a SHORT granule at least `⌊φ/8 · equal⌋`; (ii) the
                // unweighted split gives M the granule's whole pot when the granule's S is silent
                // (MDCT energy under 10⁻⁶ of M's) — S then needs no bits.
                #[cfg(feature = "experiments")]
                let budget = match self.s101_split {
                    Some(phi) if ms_frame && bt[gr] == BlockType::Short => {
                        if gms.w.is_some() {
                            let fl = s91_equal / 8 * u32::from(phi);
                            if budget < fl {
                                self.s101_split_stats.0 += 1;
                                fl
                            } else {
                                budget
                            }
                        } else if ch == 0 && !gms.has_shift() && left >= 2 {
                            let em: f32 = xr[gr][0].iter().map(|v| v * v).sum();
                            let es: f32 = xr[gr][1].iter().map(|v| v * v).sum();
                            if em > 0.0 && es <= em * 1e-6 {
                                self.s101_split_stats.1 += 1;
                                // both units of a granule weigh the same: M takes S's share too
                                budget.saturating_mul(2).min(remaining)
                            } else {
                                budget
                            }
                        } else {
                            budget
                        }
                    }
                    _ => budget,
                };
                // E-06i diagnosis (tests only, off by default): the granule keeps the equal
                // split of 09 §4 instead of S2/S1 (counterfactual).
                #[cfg(test)]
                let budget = if crate::e06i_tests::reverted(e06i_k, gr) {
                    e06i_equal
                } else {
                    budget
                };
                // S-93 C87 (14 §2.4.10): the unit's share of what is left, by the counts at
                // the frame's common margin.
                #[cfg(feature = "experiments")]
                #[allow(clippy::cast_possible_truncation)] // ≤ remaining
                let budget = match fid_r {
                    Some(r) => {
                        let u = gr * nch + ch;
                        let rest: u64 = r[u..ngr * nch].iter().sum();
                        (u64::from(remaining) * r[u])
                            .checked_div(rest)
                            .map_or(budget, |v| v as u32)
                    }
                    None => budget,
                };
                // S-118 X2 floor form (10 §4.10): at least `κ·N_u` of what is left.
                #[cfg(feature = "experiments")]
                #[allow(clippy::cast_possible_truncation)] // ≤ remaining
                let budget = match (self.s118_floor, s118_need) {
                    (Some(k), Some(n)) => {
                        let fl = (u64::from(k) * n[gr * nch + ch]).min(u64::from(remaining));
                        budget.max(fl as u32)
                    }
                    _ => budget,
                };
                // 17 §10.5: the VBR first pass has no budget to split — every unit may use
                // the part 2 + 3 limit.
                let budget = if self.vbr_direct { MAX_PART23 } else { budget };
                let budget = budget.min(MAX_PART23);
                // E-06g diagnosis (tests) / S-90 C80 (experiments): an M unit of an M/S frame
                // takes the shares of the frame's remaining all-zero S units as well.
                #[cfg(test)]
                let to_m = crate::e06g_tests::s_share_to_m() || self.eff.0;
                #[cfg(not(test))]
                let to_m = crate::EXPERIMENTS && self.eff.0;
                let budget = if ms_frame && ch == 0 && to_m {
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
                self.cur_gr = gr;
                // S-92 C85 (14 §2.4.9): unsafe granules keep the equal split, safe ones blend
                // the weighted share by `s/4`; the granule's gate for C70 below.
                #[cfg(feature = "experiments")]
                let budget = match self.s92 {
                    Some((_, _, sv)) if gms.w.is_some() => {
                        if self.s92_state.0[gr] {
                            s91_equal
                        } else {
                            let (e, b) = (i64::from(s91_equal), i64::from(budget));
                            u32::try_from(e + (b - e) * i64::from(sv) / 4).unwrap_or(budget)
                        }
                    }
                    _ => budget,
                };
                #[cfg(feature = "experiments")]
                {
                    self.s92_state.1 = self.s92.is_some() && self.s92_state.0[gr];
                    // S-94 C88 (14 §2.4.11): a NORM unit of an all-NORM frame after a coarse
                    // granule of its channel.
                    self.s94_state.0 = self.s94.0.is_some_and(|(_, g)| {
                        bt[..ngr].iter().all(|&b| b == BlockType::Normal)
                            && self.s94_state.1[ch & 1] >= g
                    });
                    if self.s94.0.is_some() {
                        self.s94_stats.0 += u64::from(self.s94_state.0);
                        self.s94_stats.1 += 1;
                    }
                }
                let zero = gms.zero.then(|| self.ms_zero[gr][ch]);
                // E-23: the plan's analysis of this unit (G1's zeroing changes the lines).
                let an = if zero.is_none() {
                    gms.take_an(gr * nch + ch)
                } else {
                    None
                };
                // S-97 C98 (14 §2.4.14): in a long M/S granule the S unit's surplus over its
                // mask-level need moves to the M unit, whose sfb 21 then takes it.
                #[cfg(feature = "experiments")]
                if self.s98.is_some()
                    && ms_frame
                    && ch == 0
                    && masks.is_some()
                    && nch == 2
                    && self.c98_block(bt[gr])
                    && zero.is_none()
                {
                    self.s98_stats[0] += 1;
                }
                // Task E-96: C98 + C107 + C110 in both builds (CBR 320's default); the C100,
                // C108 and C109 holds stay experiments.
                #[cfg(feature = "experiments")]
                let s98 = self.s98.filter(|_| !crate::r75::holds_c98(gr));
                #[cfg(not(feature = "experiments"))]
                let s98 = self.s98;
                let budget = match (s98, ms_frame, ch, &masks) {
                    #[cfg(feature = "experiments")]
                    (Some(_), true, 0, Some(_))
                        if nch == 2
                            && bt[gr] == BlockType::Normal
                            && zero.is_none()
                            && self.s100.is_some()
                            && self.s100_hold[gr] =>
                    {
                        // S-98 C100: the guard keeps this granule's S → M move off.
                        self.s100_held += 1;
                        budget
                    }
                    #[cfg(feature = "experiments")]
                    (Some(_), true, 0, Some(_))
                        if nch == 2
                            && bt[gr] == BlockType::Normal
                            && zero.is_none()
                            && !self.s106_level_ok =>
                    {
                        // S-106 C109: the reservoir is still refilling — no move, no count.
                        self.s106_lvl_held += 1;
                        budget
                    }
                    #[cfg(feature = "experiments")]
                    (Some(_), true, 0, Some(_))
                        if nch == 2
                            && bt[gr] == BlockType::Normal
                            && zero.is_none()
                            && self
                                .s106_expo
                                .is_some_and(|t| Self::c108_exposed(&xr[gr][0], &xr[gr][1], t)) =>
                    {
                        // S-106 C108: the S → M move would coarsen an S that reaches the
                        // weaker channel near its level — held before any need is counted.
                        self.s106_held += 1;
                        budget
                    }
                    (Some((delta, share)), true, 0, Some(mk))
                        if nch == 2 && self.c98_block(bt[gr]) && zero.is_none() =>
                    {
                        // The S unit's share if M keeps `budget`: the granule's fair pot less M.
                        #[allow(clippy::cast_possible_truncation)] // ≤ 2
                        let pot = remaining / (left / nch as u32).max(1);
                        #[cfg(feature = "experiments")]
                        let pot = if crate::r75::weights(budget_bits).is_some() {
                            2 * budget
                        } else {
                            pot
                        };
                        let s_est = pot.saturating_sub(budget);
                        // S-105 ①: with no room for a move the need is not counted (the same
                        // result — the surplus is 0 whatever the need).
                        let (need, gg0_s) = if self.s105_reuse && s_est * u32::from(share) < 8 {
                            (s_est, 0)
                        } else {
                            let an_s = if self.s105_reuse {
                                gms.peek_an(gr * nch + 1).cloned()
                            } else {
                                None
                            };
                            self.s_need(
                                &xr[gr][1],
                                bt[gr],
                                ratio(gr, 1),
                                &mk[gr][1],
                                delta,
                                an_s,
                                gr,
                            )
                        };
                        let surplus = s_est.saturating_sub(need) * u32::from(share) / 8;
                        // S-105 ② C107: the M unit's mask-level gain (its preparation is kept
                        // for its own fit), and the hold when S's would not be `k` steps finer.
                        #[cfg(feature = "experiments")]
                        let census = self.s105_census.is_some();
                        #[cfg(not(feature = "experiments"))]
                        let census = false;
                        let gg0_m = if surplus > 0 && (self.s105_guard.is_some() || census) {
                            let an_m = an.clone().unwrap_or_else(|| {
                                self.band_mask(&xr[gr][0], &xr[gr][0], bt[gr], ratio(gr, 0))
                                    .0
                            });
                            let mm = self.vbr_hf21_masked(&an_m, mk[gr][0], bt[gr], 0);
                            let p = Self::prepare_masked(
                                an_m,
                                mm,
                                self.init_cost(),
                                self.cap_bt(bt[gr]),
                            );
                            // sfb 21's energy over its mask, dB × 10 + 1000 (census).
                            let (e, mk21) = (p.an.energy[21], p.mask[21]);
                            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                            let r = if e > 0.0 && mk21 > 0.0 {
                                (100.0 * crate::blocks::log2(e / mk21) * core::f32::consts::LOG10_2
                                    + 1000.0)
                                    .clamp(0.0, 2000.0) as u32
                            } else {
                                0
                            };
                            // M's own mask-level need, as S's (`rate at gg0 − δ`).
                            let need_m = if p.init.zero[..p.lay.bands()].iter().all(|&z| z) {
                                0
                            } else {
                                let gg = (i32::from(p.init.gg0) - i32::from(delta))
                                    .max(rate::over_floor(&p.an, &p.sfc));
                                rate::rate_at(&p.an, &p.sfc, gg.min(255), self.cfg.sfb_row)
                                    .unwrap_or(u32::MAX)
                            };
                            self.s98_prep_m = Some((gr, p));
                            (need_m, r)
                        } else {
                            (0, 0)
                        };
                        let (need_m, r21) = gg0_m;
                        let surplus = match self.s105_guard {
                            Some(k)
                                if surplus > 0
                                    && gg0_s > 0
                                    && 8 * u64::from(need) >= u64::from(k) * u64::from(need_m) =>
                            {
                                #[cfg(feature = "experiments")]
                                {
                                    self.s105_held += 1;
                                }
                                0
                            }
                            _ => surplus,
                        };
                        // S-107 C110: the granule's move is capped at `c` bits.
                        let surplus = match self.c98_cap(bt[gr]) {
                            Some(c) if surplus > u32::from(c) => {
                                #[cfg(feature = "experiments")]
                                {
                                    self.s107_capped += 1;
                                }
                                u32::from(c)
                            }
                            _ => surplus,
                        };
                        #[cfg(feature = "experiments")]
                        {
                            self.s105_row = [s_est, need, surplus, r21, need_m];
                            if surplus > 0 {
                                self.s98_stats[1] += 1;
                                self.s98_stats[2] += u64::from(surplus);
                            }
                        }
                        #[cfg(not(feature = "experiments"))]
                        let _ = r21;
                        (budget + surplus).min(MAX_PART23)
                    }
                    _ => budget,
                };
                #[cfg(feature = "experiments")]
                let an_again = if self.s97.is_some() { an.clone() } else { None };
                #[cfg(feature = "experiments")]
                {
                    self.s97_last = 0;
                }
                // R-75: the M/S share rule (nothing set: the input).
                #[cfg(feature = "experiments")]
                let budget = if ms_frame {
                    crate::r75::split(gr, ch, budget, remaining)
                } else {
                    budget
                };
                // S-132 (14 §2.4.28): the side-energy split of an M/S granule's equal shares
                // (task E-97: both builds, CBR 320's default).
                let budget = match self.s132 {
                    Some((a, c)) if ms_frame && nch == 2 => {
                        if ch == 0 {
                            let short = bt[gr] == BlockType::Short;
                            let from = crate::s132::start_line(
                                sfb_row,
                                self.cfg.header.sample_rate_hz(),
                                short,
                            );
                            let order = |x: &[f32; 576]| {
                                if short {
                                    reorder_short(x, sfb_row)
                                } else {
                                    *x
                                }
                            };
                            let em = crate::s132::energy(&order(&xr[gr][0]), from);
                            let es = crate::s132::energy(&order(&xr[gr][1]), from);
                            let phi = crate::s132::phi_permille(em, es, a, c);
                            let (m, s) = crate::s132::shares(budget, phi, remaining);
                            self.s132_kept = Some(s);
                            #[cfg(feature = "experiments")]
                            {
                                let st = &mut self.s132_stats;
                                st[0] += 1;
                                st[1] += u64::from(phi);
                                st[2] += u64::from(phi > 0);
                                st[3] += u64::from(budget - s);
                            }
                            m
                        } else {
                            self.s132_kept
                                .take()
                                .map_or(budget, |s| crate::s132::s_budget(s, remaining))
                        }
                    }
                    _ => budget,
                };
                #[cfg(feature = "experiments")]
                let budget = crate::r75::rest_of_granule(gr, ch, budget, remaining);
                // R-62: the analysis plan's unit delta (no plan: the input).
                #[cfg(feature = "experiments")]
                let budget = crate::r62::unit_budget(gr, ch, budget, remaining);
                // S-119 E1 (09 §6.13.6): C39 off unless this granule and its known
                // neighbours are NORM (decided types only; an undecided next counts as NORM).
                #[cfg(feature = "experiments")]
                {
                    let before = if gr == 0 { self.s119.1 } else { bt[gr - 1] };
                    let after = if gr + 1 < ngr {
                        Some(bt[gr + 1])
                    } else {
                        self.s119.2
                    };
                    self.s119.3 = self.s119.0 && !e1_steady(before, bt[gr], after);
                }
                // S-125 kr: the granule's own rise, read by S-123 ⓑ in `fit`.
                self.s125_rise = st.rise[gr];
                #[cfg(feature = "experiments")]
                crate::r72::record_rise(self.s125_rise);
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
                // S-97 C97 (14 §2.4.14): one more fit of a unit whose first quantisation left
                // `d` or more bands above the mask, with an extra from the frame's water (no
                // loop: at most once per unit; the extra comes on top of `remaining`).
                #[cfg(feature = "experiments")]
                let budget = match self.s97 {
                    Some((d, _, _, cap)) if !self.vbr_direct => {
                        self.s97_stats[0] += 1;
                        let (water, share) = self.s97_water;
                        let extra = water.min(share * u32::from(cap) / 8);
                        if self.s97_last >= u32::from(d) && extra >= 64 {
                            let b2 = (budget + extra).min(MAX_PART23);
                            let extra = b2 - budget;
                            let first = coded.bits();
                            coded = self.fit(
                                &xr[gr][ch],
                                ch,
                                b2,
                                bt[gr],
                                ratio(gr, ch),
                                m,
                                zero.as_ref(),
                                an_again,
                            );
                            let used = coded.bits().saturating_sub(first).min(extra);
                            self.s97_water.0 -= extra;
                            remaining += extra;
                            self.s97_stats[1] += 1;
                            self.s97_stats[2] += u64::from(extra);
                            self.s97_stats[3] += u64::from(used);
                            self.s97_stats[match bt[gr] {
                                BlockType::Normal => 4,
                                BlockType::Short => 6,
                                _ => 5,
                            }] += 1;
                            b2
                        } else {
                            budget
                        }
                    }
                    _ => budget,
                };
                // 14 §3.2.4 (S-80, C71): which long bands this channel slot coded (the hold;
                // task E-90: both builds).
                if self.rescue.is_some_and(|r| r.hold) {
                    let lay = crate::rate::Layout::long(self.cfg.sfb_row);
                    let mut bits = 0u32;
                    if bt[gr] != BlockType::Short {
                        for b in 0..=20 {
                            if coded.ix[lay.band(b)].iter().any(|&v| v != 0) {
                                bits |= 1 << b;
                            }
                        }
                    }
                    self.rescue_prev[ch & 1] = bits;
                }
                // 14 §3.2.5 (S-83): the hold's ages from the coded granule (E-93: both builds).
                if self.hf_keep.is_some() {
                    let lay = crate::rate::Layout::long(self.cfg.sfb_row);
                    let now = self.keep_now;
                    let ages = &mut self.keep_age[ch & 1];
                    if bt[gr] == BlockType::Short {
                        *ages = [255; 22];
                    } else {
                        for (b, a) in ages.iter_mut().enumerate().skip(14) {
                            let on = coded.ix[lay.band(b)].iter().any(|&v| v != 0);
                            *a = if !on {
                                255
                            } else if now & (1 << b) != 0 {
                                a.saturating_add(1).min(254)
                            } else {
                                0
                            };
                        }
                    }
                }
                // 14 §3.2.5 (S-83, measurement only): the on/off census of the coded granule.
                #[cfg(feature = "experiments")]
                if let (Some(c), Some(st)) = (self.flip_census.as_mut(), self.flip_stash.take()) {
                    let lay = crate::rate::Layout::long(self.cfg.sfb_row);
                    let last_on = &mut self.flip_prev[self.flip_slot];
                    for (k, b) in (17..=21).enumerate() {
                        let (z, cap, act, near) = st[k];
                        if !act {
                            continue;
                        }
                        let on = coded.ix[lay.band(b)].iter().any(|&v| v != 0);
                        let row = &mut c[k];
                        row[0] += 1;
                        if on {
                            row[1] += 1;
                        } else if z {
                            row[2] += 1;
                            if near {
                                row[7] += 1;
                            }
                        } else if cap {
                            row[3] += 1;
                        } else {
                            row[4] += 1;
                        }
                        match (last_on[k], on) {
                            (2, false) => row[5] += 1,
                            (1, true) => row[6] += 1,
                            _ => {}
                        }
                        last_on[k] = if on { 2 } else { 1 };
                    }
                }
                // 14 §3.2.4 (S-80, measurement only): the census of the coded granule.
                #[cfg(feature = "experiments")]
                if let (Some(c), Some(st)) = (self.hole_census.as_mut(), self.hole_stash.take()) {
                    let lay = crate::rate::Layout::long(self.cfg.sfb_row);
                    for (k, b) in (17..=20).enumerate() {
                        let (z, cap, act) = st[k];
                        if !act {
                            continue;
                        }
                        c[0] += 1;
                        if coded.ix[lay.band(b)].iter().any(|&v| v != 0) {
                            c[1] += 1;
                        } else if z {
                            c[2] += 1;
                        } else if cap {
                            c[3] += 1;
                        } else {
                            c[4] += 1;
                        }
                    }
                }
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
                // S-130 `ra` (09 §2.3.2): gain and scalefactors are final here; one more
                // quantisation with the midpoints, kept when its bits fit the budget the gain
                // search used (and the format: ≤ 8206, a Huffman plan, part2_3 ≤ 4095).
                #[cfg(feature = "experiments")]
                if let Some(an) = self.s130_an.take() {
                    #[cfg(test)]
                    let (before, kept0) =
                        (s130_key(&coded), self.s130_stats[1] + self.s130_stats[5]);
                    self.s130_try(&an, &mut coded, budget, sfb_row, bt[gr] == BlockType::Short);
                    #[cfg(test)]
                    {
                        let after = s130_key(&coded);
                        let kept = self.s130_stats[1] + self.s130_stats[5] > kept0;
                        let (bits, b) = (coded.bits(), budget);
                        let row = [
                            before.0,
                            before.1,
                            after.0,
                            after.1,
                            bits,
                            b,
                            u32::from(kept),
                        ];
                        self.s130_log.push(row);
                    }
                }
                // Task E-94: the final plan with the region search (fewer bits, same values).
                self.region_final(&mut coded);
                budgets[ch] = budget;
                #[cfg(feature = "experiments")]
                {
                    s118_row[5 + gr * nch + ch] = budget;
                }
                #[cfg(test)]
                crate::e06i_tests::log_unit(e06i_k, gr, ch, remaining, budget, coded.bits());
                #[cfg(feature = "experiments")]
                {
                    let [s_est, need, moved, m21, need_m] = core::mem::take(&mut self.s105_row);
                    let gi = self.s105_gran;
                    if let Some(v) = self.s105_census.as_mut() {
                        #[allow(clippy::cast_possible_truncation)] // ch ≤ 1
                        v.push([
                            gi,
                            ch as u32,
                            budget,
                            coded.bits(),
                            s_est,
                            need,
                            moved,
                            u32::from(coded.gg),
                            m21,
                            need_m,
                        ]);
                    }
                    if ch + 1 == nch {
                        self.s105_gran += 1;
                    }
                }
                remaining -= coded.bits();
                // S-108 C111: the unit's drawn extra came from the reservoir, not the frame;
                // C113: part of the unit's unused bits goes to the reservoir.
                #[cfg(feature = "experiments")]
                {
                    let e = core::mem::take(&mut self.s108_extra);
                    if let Some(c) = self.s108_carry {
                        let unused = (budget + e).saturating_sub(coded.bits());
                        let w = (unused * u32::from(8 - c.min(8)) / 8).min(remaining);
                        remaining -= w;
                        self.s108_withheld += u64::from(w);
                    }
                    remaining += e;
                    self.s108_frame_extra += e;
                }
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
                        self.region_final(g);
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
                #[cfg(feature = "experiments")]
                {
                    s118_row[9 + gr * nch + ch] = coded.bits();
                }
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
                // S-109: the SHORT census (what the side info says).
                #[cfg(feature = "experiments")]
                if let (Some(c), true) = (self.s109_census.as_mut(), coded.sfc.short) {
                    c[0] += 1;
                    c[1] += u64::from(coded.sfc.sbg != [0; 3]);
                    c[2] += u64::from(coded.sfc.scale);
                    c[3] += u64::from(bits);
                }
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
                #[cfg(test)]
                if let Some(log) = self.plan_log.as_mut() {
                    log.push((coded.ix, coded.plan));
                }
                // 09 §9 ② (and ⑥c for `sf_repr`): part 2 + part 3 = the bits written.
                #[cfg(test)]
                assert_eq!(main.bit_len() - start, coded.bits() as usize);
            }
        }
        #[cfg(feature = "experiments")]
        if let Some(v) = &mut self.s118_census {
            #[allow(clippy::cast_possible_truncation)] // frames < 2^32
            {
                s118_row[0] = v.len() as u32;
            }
            v.push(s118_row);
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
            MsStereo::MsRule => {
                // S-126 (12 §3.2.5): the level ① rule with its `ρ` thresholds (task E-97:
                // both builds — CBR 320 drops both `ρ` conditions).
                st.fast_with(stats, self.ms_rho)
            }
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
        // R-70: the analysis plan's M/S choice (no plan: the input).
        #[cfg(feature = "experiments")]
        let ms = crate::r62::ms(ms);
        // S-126: the frame's mode before, the coded mode and the rule inputs (CBR trace; VBR
        // re-codes are not rolled back).
        #[cfg(feature = "experiments")]
        if let Some(t) = self.ms_stats_trace.as_mut() {
            if stats.len() == 2 {
                t.push((self.stereo.ms, ms, [stats[0], stats[1]]));
            }
        }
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

/// S-96 C93 (14 §2.4.13): whether a long unit's band energies `e` are quiet and sparse — the
/// sum below `level` dB (`10·log₁₀ ΣE_b`, decoder scale) and at most `bands` bands within
/// 30 dB of the loudest. `10^{d/10}` is read as `2^{340·d/1024}` ([`crate::vbr::scale_of`]).
#[cfg(feature = "experiments")]
pub(crate) fn quiet_sparse(e: &[f32], level: i8, bands: u8) -> bool {
    let sum: f32 = e.iter().sum();
    if sum <= 0.0 || sum >= crate::vbr::scale_of(i32::from(level) * 340) {
        return false;
    }
    let top = e.iter().copied().fold(0.0f32, f32::max);
    let floor = top * crate::vbr::scale_of(-30 * 340);
    e.iter().filter(|&&v| v >= floor).count() <= usize::from(bands)
}

/// S-97 C97 (14 §2.4.14): the bands of a coded unit whose reconstruction noise is above its
/// mask (bands with energy and a mask only) — the unit's own quantisation result, no PE.
#[cfg(feature = "experiments")]
#[allow(clippy::needless_range_loop)] // b indexes the energies, the mask and the layout
fn distorted_bands(
    x: &[f32; 576],
    g: &Granule,
    lay: Layout,
    an: &Analysed,
    mask: &[f32; rate::MAX_BANDS],
) -> u32 {
    let mut n = 0;
    for b in 0..lay.bands() {
        if an.energy[b] > 0.0 && mask[b] > 0.0 {
            let e = g.sfc.exponent(i32::from(g.gg), b);
            if rate::band_noise_in(x, &g.ix, e, &lay, b) > mask[b] {
                n += 1;
            }
        }
    }
    n
}

/// S-118 X2 (design 10 §4.10): the units' shares `r_u = (8 − α)·mean(N) + α·N_u` (α in
/// eighths), each at least 1; units past `n` are 0.
#[cfg(feature = "experiments")]
pub(crate) fn x2_shares(need: [u64; 4], alpha: u8, n: usize) -> [u64; 4] {
    let a = u64::from(alpha.min(8));
    let mean = need[..n].iter().sum::<u64>() / n.max(1) as u64;
    let mut r = [0u64; 4];
    for u in 0..n {
        r[u] = ((8 - a) * mean + a * need[u]).max(1);
    }
    r
}

/// S-119 E1 (design 09 §6.13.6): a granule is steady when it and the granule before it are
/// NORM and the next granule, if already decided, is neither START nor SHORT.
#[cfg(feature = "experiments")]
pub(crate) fn e1_steady(prev: BlockType, cur: BlockType, next: Option<BlockType>) -> bool {
    cur == BlockType::Normal
        && prev == BlockType::Normal
        && !matches!(next, Some(BlockType::Start | BlockType::Short))
}

/// S-130 test: a unit's gain and an FNV hash of all its scalefactor fields.
#[cfg(all(test, feature = "experiments"))]
fn s130_key(g: &Granule) -> (u32, u32) {
    let s = &g.sfc;
    let mut h = 0x811c_9dc5u32;
    let mut eat = |v: u32| h = (h ^ v).wrapping_mul(0x0100_0193);
    s.sf.iter().chain(&s.sbg).for_each(|&v| eat(u32::from(v)));
    s.scfsi.iter().for_each(|&v| eat(u32::from(v)));
    eat(u32::from(s.short));
    eat(u32::from(s.scale));
    eat(u32::from(s.preflag));
    eat(u32::from(s.compress));
    eat(s.part2);
    (u32::from(g.gg), h)
}
