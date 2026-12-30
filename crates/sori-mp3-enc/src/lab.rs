//! **Lab** — experiment and measurement items, **outside semver** (API.md §5.2, D-0390 Q2).
//!
//! Everything here may change or disappear in any release without notice: the full
//! configuration ([`EncoderConfig`] with its [`Overrides`] knobs), the knob value types, rate
//! control internals (`L_V_E*`, `GK_V1_*` …), the refusal reasons ([`Feature`]), the pull
//! streaming form and the internal stages the measurement harness (`crates/conformance`)
//! drives directly ([`psy`], [`xform`], [`bandwidth`], [`blocks`]). The stable user surface is the crate
//! root: [`Settings`](crate::Settings), [`Quality`](crate::Quality),
//! [`OutputRate`](crate::OutputRate), [`encode`](crate::encode) and friends,
//! [`Encoder`](crate::Encoder), [`EncodeError`](crate::EncodeError) /
//! [`ErrorKind`](crate::ErrorKind).
//!
//! Task E-74 (API.md §5.1 E-c) made this module the canonical path of these items; since
//! task E-76 (E-d) it is the only one (the crate root no longer re-exports them). Output bytes
//! do not depend on the path used.

/// Task E-41 ①: the cells of `Overrides::abr_inherit_exclude`.
#[cfg(feature = "experiments")]
pub use crate::abr::inherit_cell;
/// Task E-45 (a)·(c): the resets `Overrides::abr_keep_reset` can keep.
#[cfg(feature = "experiments")]
pub use crate::abr::keep_reset;
#[cfg(feature = "experiments")]
pub use crate::abr::{AbrKnobs, AbrRec, LeqRec};
pub use crate::attack::{HfBand, OnsetRule};
pub use crate::bandwidth::{BandHysteresis, RateReason, SampleRateAdvice};
pub use crate::bandwidth::{Hf21, Hf21Guard, HfKeep, Reach, Rescue};
pub use crate::blocks::{AttackStereo, OnsetGate, PreGateHf};
#[cfg(feature = "experiments")]
pub use crate::blocks::{HfTonalGuard, TonalWin};
#[cfg(feature = "experiments")]
pub use crate::e63::E63Frame;
/// S-76 (design 17 §10.20): C67·C68 item size elasticity; task E-83: both builds (VBR V4's
/// default C68 — [`V4_EL`], the streaming look-ahead [`V4_LOOK_S`], [`FeatAcc`]).
pub use crate::elastic::{
    item_features, Elastic, FeatAcc, ItemFeat, Norm, Plan, NORM_S76, V4_EL, V4_LOOK_S,
};
#[cfg(feature = "experiments")]
pub use crate::encoder::Quantiser;
/// S-108 (design 10 §4.9): C111 the need draw.
#[cfg(feature = "experiments")]
pub use crate::encoder::{RiseTable, S108Need};
#[cfg(feature = "experiments")]
pub use crate::guard::{GuardStats, OverflowGuard};
pub use crate::holefill::HfHoleFill;
pub use crate::hull::{HullGg1, HullShift, HullWiden, QuantSearch};
#[cfg(feature = "experiments")]
pub use crate::iso_loop::IsoParts;
#[cfg(feature = "experiments")]
pub use crate::lsf::LsfLowpass;
pub use crate::lsf::LsfQuant;
pub use crate::outer::{Outer, ShortBudgetWeight, ShortDrawRule, ShortReservoirDraw};
pub use crate::psy::fast::{FastEnergy, PsyModel};
#[cfg(feature = "experiments")]
pub use crate::psy::flags::PmGate;
pub use crate::psy::flags::{
    AthShape, PmCap, Sfb21Thr, Sfb21Weight, TemporalPost, Tonality, TonalityMap,
};
pub use crate::psy::profile::{NsProfile, NsScale};
#[cfg(feature = "experiments")]
pub use crate::rate::BandFloor;
pub use crate::rate::QuantShape;
#[cfg(feature = "experiments")]
pub use crate::rate::QuantShapeHi;
#[cfg(feature = "experiments")]
pub use crate::rate::{DenseGuard, KbpsFloor, LoopCap, VbrRef, VbrRefTrace};
pub use crate::rate::{FastGg, GgSearch, SlopeReuse, NMAX};
pub use crate::sfrepr::SfRepr;
pub use crate::shortdraw::DrawStats;
pub use crate::shortmask::ShortMask;
pub use crate::smooth::{SfCap, SfSmooth};
#[cfg(feature = "experiments")]
pub use crate::start::StartReservoir;
#[cfg(feature = "experiments")]
pub use crate::stereo::MsSplitWeight;
#[cfg(feature = "experiments")]
pub use crate::stereo::{diffuse, ms_guard, CorrMeasure, GranuleCorr, MsCorr};
#[cfg(feature = "experiments")]
pub use crate::stereo::{GainMsMask, MsBitShift};
pub use crate::stereo::{GainMsSplit, GainMsStats};
pub use crate::stereo::{MsMaskMono, MsStereo, MsThreshold};
#[cfg(feature = "experiments")]
pub use crate::vbr::GkAttack;
pub use crate::vbr::{
    gk_v1_item_l, gk_v1_item_l_at, item_kbps_tenth, round_tenth, GK_V1_BETA, GK_V1_KBAR, GK_V1_L1,
    GK_V1_LIGHT_F, GK_V1_LIGHT_S, GK_V1_L_PRIME, GK_V1_L_PRIME_F, GK_V1_SHORT_S,
};
/// S-67 G-k; task E-83: both builds (VBR V4's default [`GK_V4`] at [`GK_V4_L_PRIME`]); task
/// E-91: VBR V2's all3 ([`GK_V2`] at [`GK_V2_L_PRIME`], the C72 hold [`V2_HOLD`]).
pub use crate::vbr::{
    GkTilt, ReservoirHold, GK_DL_MAX, GK_V2, GK_V2_L_PRIME, GK_V4, GK_V4_L_PRIME, V2_HOLD,
};
#[cfg(feature = "experiments")]
pub use crate::vbr::{LSchedule, L_SCHEDULE_DELTA_MAX, L_SCHEDULE_MAX};
#[cfg(feature = "experiments")]
pub use crate::vbr::{MsSlope, MS_SLOPE_PRIOR};
pub use crate::vbr::{
    T155Step, L_V, L_V_E43, L_V_E47, L_V_E50, L_V_MONO, L_V_MONO_E50, R_NOM, SEG_V, SEG_V7_OFF,
    SEG_V_E50, VBR_T155,
};
pub use crate::xform::Transform;

// Internal stages used directly by the measurement harness and enc's own integration tests
// (`sori_mp3_enc::lab::psy::Psy`, `xform::dct3_32`, `bandwidth::table_cutoff`,
// `blocks::coded_block_types` …).
#[doc(inline)]
pub use crate::stages::{bandwidth, blocks, psy, xform};

pub use crate::stream::{
    encode_to_vec, EncoderConfig, Feature, InfoTagMode, Overrides, PcmSource, Preset, PullEncoder,
    PullError, RateMode, RateSelect, RateTable, StereoMode,
};
#[cfg(feature = "experiments")]
pub use crate::stream::{encode_to_vec_v1, V1Guard, V1Pass, V1PassReport};
pub use sori_mp3_core::{BlockType, FrameHeader};
