//! Block-type decision (design 11 §2.4, §3, §4): attack score `z`, "block needs short"
//! and the window state machine. E-04 uses [`GreedyDecider`] (one block of delay); E-07
//! replaces it through [`BlockDecider`] (R-05 DP).
//!
//! The perceptual entropy enters only here, as the attack score's `ΔPE` term (D-0030,
//! design 09 §7 ①): never for bits, reservoir or gain.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use sori_mp3_core::fmath::ln_f32;
use sori_mp3_core::BlockType;

use crate::attack::{
    alpha_of_db, gate_slots, pre_gate_of_db, AttackInfo, DetectorConfig, HfBand, OnsetRule, ALPHA,
    ALPHA_PHI, J_PM,
};

/// The gate flags of design 11 §2.6 as the public [`Overrides`](crate::Overrides) give them
/// (integer dB values, so the configuration stays `Eq`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttackFlags {
    /// (b1) `attack_alpha_db ∈ {10, 13, 16}`.
    pub alpha_db: u8,
    /// (b2) `attack_pre_gate_db ∈ {off, 15, 20}`.
    pub pre_gate_db: Option<u8>,
    /// (b3) `attack_run_cap ∈ {off, 2}`.
    pub run_cap: Option<u8>,
    /// (b4) `attack_stereo`.
    pub stereo: AttackStereo,
    /// Onset rule (11 §2.6.5).
    pub onset: OnsetRule,
    /// (b5) `attack_onset_gate` (11 §2.6.9).
    pub onset_gate: OnsetGate,
    /// C30 ① `attack_cover_stop` (11 §3.1, S-50): the spill to block `a+1` asks
    /// `j − STOP_HEAD ≥ J_PM` (the STOP window's zero head) instead of `j ≥ J_PM`; an attack
    /// without an onset still spills. Honoured only with the `experiments` feature.
    pub cover_stop: bool,
    /// C29 `attack_pre_gate_hf` (11 §2.6.10, S-47): the high-band OR leg of (b2), or `None`
    /// (the default). Honoured only with (b2) on.
    pub pre_gate_hf: Option<PreGateHf>,
    /// C34 (b) of 11 §3.2 (S-52, "`attack_run_cap = 1`"): the spill to the next block asks
    /// `j ≥ J_RUN1` (an onset in the granule's first two thirds ends the run with a STOP).
    /// Honoured only with the `experiments` feature; it rides on [`Gates::run_cap`] `= 1`.
    pub run_onset: bool,
}

/// C29 (design 11 §2.6.10, S-47): (b2) passes when the full-band ratio **or** the ratio of
/// the subbands in `band` is over `10^(db/10)` (`db` ∈ {15, 20}).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreGateHf {
    /// The high band.
    pub band: HfBand,
    /// `G_hf` in dB (15 or 20).
    pub db: u8,
}

/// S-57 (design 11 §2.6.11): the C29 guard — a granule whose own signal says its
/// high-band rise belongs to a sustained tonal sound drops the high-band OR leg of (b2)
/// for that channel; the full-band leg is untouched. No state is carried between granules.
/// Only with the `experiments` feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HfTonalGuard {
    /// Tonal high band: the spectral flatness of 6–16 kHz in the reference model's `win`
    /// FFT under `−sfm_db` dB (`sfm_db` ∈ {6, 9, 12, 15}) — and, when `share_db` ≠ 0,
    /// a small high-band share of the detector's post window, `post_hf < 10^(−share_db/10)
    /// ·post` (`share_db` ∈ {12, 15, 18}).
    Tonal {
        /// Which FFT.
        win: TonalWin,
        /// Flatness bound in dB.
        sfm_db: u8,
        /// Share bound in dB (0 = no share test).
        share_db: u8,
    },
    /// The share test alone (`θ` ∈ {12, 15, 18}).
    Share(u8),
    /// Reference arm: the leg never passes (= C29 off at a rate whose table fills it in).
    Drop,
}

/// The FFT [`HfTonalGuard::Tonal`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TonalWin {
    /// The 1024-point long FFT (the granule's whole window).
    Long,
    /// The 256-point short FFT with the most high-band energy.
    Short,
    /// The lower (more tonal) of the two (ES round 2).
    Min,
}

impl HfTonalGuard {
    /// Whether the value is one design 11 §2.6.11 defines.
    pub fn is_valid(&self) -> bool {
        match *self {
            Self::Tonal {
                sfm_db, share_db, ..
            } => {
                matches!(sfm_db, 6 | 9 | 12 | 15)
                    && (share_db == 0 || share_of_db(share_db).is_some())
            }
            Self::Share(d) => share_of_db(d).is_some(),
            Self::Drop => true,
        }
    }

    /// Whether the guard reads the model's high-band flatness.
    pub fn needs_sfm(&self) -> bool {
        matches!(self, Self::Tonal { .. })
    }

    /// Whether the guard drops the high-band leg of `att` (`sfm = [long, short]` dB, the
    /// model's flatness of the same granule and channel).
    pub fn drops(&self, att: &AttackInfo, sfm: [f32; 2]) -> bool {
        let small = |d: u8| share_of_db(d).is_some_and(|k| att.gate_post_hf * k < att.gate_post);
        match *self {
            Self::Tonal {
                win,
                sfm_db,
                share_db,
            } => {
                let v = match win {
                    TonalWin::Long => sfm[0],
                    TonalWin::Short => sfm[1],
                    TonalWin::Min => sfm[0].min(sfm[1]),
                };
                v < -f32::from(sfm_db) && (share_db == 0 || small(share_db))
            }
            Self::Share(d) => small(d),
            Self::Drop => true,
        }
    }
}

/// `10^(θ/10)` of the share bounds (tabulated — no `log` in `no_std`).
fn share_of_db(db: u8) -> Option<f32> {
    match db {
        12 => Some(15.848_932),
        15 => Some(31.622_776),
        18 => Some(63.095_734),
        _ => None,
    }
}

impl AttackFlags {
    /// Every flag at its default (the E-04 detector and decision).
    pub const DEFAULT: Self = Self {
        alpha_db: 10,
        pre_gate_db: None,
        run_cap: None,
        stereo: AttackStereo::Or,
        onset: OnsetRule::FluxMax,
        onset_gate: OnsetGate::Off,
        cover_stop: false,
        pre_gate_hf: None,
        run_onset: false,
    };

    /// Whether every value is one design 11 §2.6 defines.
    pub fn is_valid(&self) -> bool {
        alpha_of_db(self.alpha_db).is_some()
            && self.pre_gate_db.is_none_or(|g| pre_gate_of_db(g).is_some())
            && self.run_cap.is_none_or(|k| k == 2)
            && self
                .pre_gate_hf
                .is_none_or(|h| pre_gate_of_db(h.db).is_some())
    }

    /// The C29 leg in effect: (b2) on. An explicit value needs the `experiments` feature
    /// (refused at validation); the 128 segment's default fills it in (E-22).
    fn hf(&self) -> Option<PreGateHf> {
        self.pre_gate_hf.filter(|_| self.pre_gate_db.is_some())
    }

    /// Detector settings at `sample_rate` (44.1 kHz slot counts for a rate outside the
    /// table; invalid values fall back to the defaults — call [`Self::is_valid`] first).
    pub fn detector(&self, sample_rate: u32) -> DetectorConfig {
        DetectorConfig {
            alpha: alpha_of_db(self.alpha_db).unwrap_or(ALPHA),
            onset: self.onset,
            gate_slots: gate_slots(sample_rate).unwrap_or(DetectorConfig::DEFAULT.gate_slots),
            hf_sb: self.hf().map_or(0, |h| h.band.first_subband(sample_rate)),
        }
    }

    /// Block-decision gates.
    pub fn gates(&self) -> Gates {
        Gates {
            alpha: alpha_of_db(self.alpha_db).unwrap_or(ALPHA),
            pre_gate: self.pre_gate_db.and_then(pre_gate_of_db),
            run_cap: if crate::EXPERIMENTS && self.run_onset {
                Some(1)
            } else {
                self.run_cap
            },
            stereo: self.stereo,
            onset_gate: self.onset_gate,
            pre_gate_hf: self.hf().and_then(|h| pre_gate_of_db(h.db)),
            cover_stop: crate::EXPERIMENTS && self.cover_stop,
            pre_gate_lone: None,
            band_leg: None,
            sub_leg: false,
            sub_gate: None,
        }
    }
}

/// Gate flag (b5) `attack_onset_gate` (design 11 §2.6.9, S-22, D-0104/D-0106): which attack
/// paths ([`AttPath`]) keep `att`. Applied right after `z > 0`, before (b2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OnsetGate {
    /// Every path keeps `att` (the default, the E-04 decision).
    #[default]
    Off,
    /// `att ∧ path ≠ P3`: drop attacks that only the `ΔPE` term made (11 §2.6.9 `no_pe_only`,
    /// the recommended branch).
    NoPeOnly,
    /// `att ∧ path = P1`: an attack needs an onset (11 §2.6.9 `require_onset`, the
    /// comparison branch).
    RequireOnset,
}

impl OnsetGate {
    /// `att` after the gate for the path `path` (`None` = `z ≤ 0`, 11 §2.6.9 `onset_gate`).
    pub fn keeps(self, path: Option<AttPath>) -> bool {
        match self {
            Self::Off => path.is_some(),
            Self::NoPeOnly => path.is_some_and(|p| p != AttPath::P3),
            Self::RequireOnset => path == Some(AttPath::P1),
        }
    }
}

/// How the two channels' `need` combine (gate flag (b4) `attack_stereo`, 11 §2.6.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AttackStereo {
    /// `need = need_L ∨ need_R` (D-0032 ③, the default).
    #[default]
    Or,
    /// `need = need_L ∧ need_R`: short only when both channels want it in the same block.
    Both,
}

/// Gate flags of the block decision (design 11 §2.6; the detector side — (b1) candidate
/// threshold and onset rule — is `crate::attack::DetectorConfig`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gates {
    /// (b1) `α` of the score `z` (the same value as the detector's candidate test).
    pub alpha: f32,
    /// (b2) `10^(G/10)`, or `None` (off).
    pub pre_gate: Option<f32>,
    /// (b3) longest SHORT run `K`, or `None` (off); `Some(1)` = C34 (b) (11 §3.2, S-52 —
    /// the onset-position spill rule, not the (b3) machine).
    pub run_cap: Option<u8>,
    /// (b4) channel combination.
    pub stereo: AttackStereo,
    /// (b5) onset gate.
    pub onset_gate: OnsetGate,
    /// C29 (11 §2.6.10): `10^(G_hf/10)` of the high-band OR leg of (b2), or `None` (off).
    pub pre_gate_hf: Option<f32>,
    /// C30 ① (11 §3.1): STOP-aware spill to the next block.
    pub cover_stop: bool,
    /// S-85 (11 §2.6.12, C77): an attack the (b2) gate stops still passes when the channel's
    /// last attack is more than `k` granules back (a lone attack over a busy floor), `None`
    /// off. Honoured only with the `experiments` feature and (b2) on.
    pub pre_gate_lone: Option<u8>,
    /// S-99 C103 (14 §2.4.16): an attack also when at least `k` band groups rose over their
    /// own quiet before (`crate::attack::AttackInfo::band_count`), whatever `z` and (b2)
    /// say; `None` off. Honoured only with the `experiments` feature.
    pub band_leg: Option<u8>,
    /// S-122 C120 (11 §2.6.16): an attack also when the granule's own short-block energy rose
    /// (`crate::attack::AttackInfo::sub_slot`), whatever `z` and (b2) say. Honoured only with
    /// the `experiments` feature.
    pub sub_leg: bool,
    /// S-127 (11 §2.6.17): the C120 leg counts only when the granule's own (b2) ratio also
    /// passes this linear threshold; `None` = C120 as is. Honoured only with `experiments`.
    pub sub_gate: Option<f32>,
}

impl Gates {
    /// Every flag at its default: the E-04 decision.
    pub const DEFAULT: Self = Self {
        alpha: ALPHA,
        pre_gate: None,
        run_cap: None,
        stereo: AttackStereo::Or,
        onset_gate: OnsetGate::Off,
        pre_gate_hf: None,
        cover_stop: false,
        pre_gate_lone: None,
        band_leg: None,
        sub_leg: false,
        sub_gate: None,
    };
}

/// S-85 (design 11 §2.6.12): `10^(G/10)` for the lower (b2) thresholds C77 measures
/// (3, 6, 9, 12 dB) next to the table's 15 and 20; `None` otherwise.
pub fn pre_gate_low_of_db(db: u8) -> Option<f32> {
    match db {
        3 => Some(1.995_262_3),
        6 => Some(3.981_071_7),
        9 => Some(7.943_282),
        12 => Some(15.848_932),
        _ => pre_gate_of_db(db),
    }
}

/// Which way an attack granule's score crossed 0 (design 11 §8 ⑬): `P1` the granule has an
/// onset; without one, `P2` `z` is positive even without the `ΔPE` term, `P3` only with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttPath {
    /// Onset present (a candidate).
    P1,
    /// No onset; `z > 0` without the `ΔPE` term.
    P2,
    /// No onset; `z > 0` only through the `ΔPE` term.
    P3,
}

/// One channel of one granule as the decider saw it (measurements, 11 §8 ⑪ ⑬).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Trace {
    /// The detector output.
    pub info: AttackInfo,
    /// `z > 0` (before the (b5) and (b2) gates): the path, else `None`.
    pub path: Option<AttPath>,
    /// `att` after the (b5) and (b2) gates.
    pub att: bool,
    /// `need` of this channel (before (b4) and (b3)).
    pub need: bool,
    /// The score `z` of 11 §2.4 (13 §2.1 `p_short = σ₂(z)`).
    pub z: f32,
}

/// C34 (b) of design 11 §3.2 (S-52): with `attack_run_cap = 1` an attack spills to the next
/// block only from an onset at slot `j ≥ 12` (the granule's last third, R-30 §5.1).
pub const J_RUN1: u8 = 12;

/// The run cap (b3) of design 11 §2.6.3 on the combined `need` sequence, in block order:
/// no SHORT run longer than `K` blocks after the state machine (a single non-need block
/// between two needs counts in the run; a dropped need forces two long blocks).
#[derive(Debug, Clone, Copy)]
pub struct RunCap {
    k: u8,
    run: u8,
    gap: u8,
    cool: u8,
}

impl RunCap {
    /// Fresh state for the cap `k` (`run = 0, gap = 2, cool = 0`).
    pub const fn new(k: u8) -> Self {
        Self {
            k,
            run: 0,
            gap: 2,
            cool: 0,
        }
    }

    /// `need'` of the next block.
    pub fn step(&mut self, need: bool) -> bool {
        let out = if self.cool > 0 {
            self.cool -= 1;
            false
        } else if need {
            if self.gap >= 2 {
                self.run = 0;
            }
            let len = self.run + u8::from(self.gap == 1) + 1;
            if len <= self.k {
                self.run = len;
                true
            } else {
                self.cool = 1;
                false
            }
        } else {
            false
        };
        self.gap = if out { 0 } else { self.gap.saturating_add(1) };
        if self.gap >= 2 {
            self.run = 0;
        }
        out
    }
}

/// `log₂ e` (exact `f64` literal rounded once).
#[allow(clippy::cast_possible_truncation)]
const LOG2_E: f32 = core::f64::consts::LOG2_E as f32;

/// Attack score coefficients `c1..c4` (R-07 §5.3; 11 §2.4). `c4 = 0`: audibility check off
/// in E-04 (11 §6).
const C1: f32 = 1.0;
const C2: f32 = 0.5;
const C3: f32 = 2.0;
const C4: f32 = 0.0;
/// Floor of `PE_ref` (06's PE has no clamp and may be ≤ 0).
const PE_REF_MIN: f32 = 100.0;
/// PE history length for `PE_ref = median(...)`.
const PE_HIST: usize = 32;

/// `log₂ x` through the deterministic `ln` of design 06 §5.2; `x ≤ 0` (no rise at all) is
/// fixed at −64 (11 §2.5).
pub fn log2(x: f32) -> f32 {
    if x > 0.0 {
        ln_f32(x) * LOG2_E
    } else {
        -64.0
    }
}

/// Decides block types from the detector output, in block order (design 11 §4.3).
pub trait BlockDecider {
    /// Feed one granule: the detector result per channel (mono: `[a, AttackInfo::NONE]`)
    /// and the long PE per channel (0 when no model runs).
    fn push(&mut self, attack: &[AttackInfo; 2], pe: [f32; 2]);
    /// The next final block type (both channels), oldest first.
    fn pop(&mut self) -> Option<BlockType>;
    /// End of input: make every remaining block final.
    fn finish(&mut self);
    /// Start recording a [`Trace`] per granule (measurements; no-op if unsupported).
    fn trace_on(&mut self) {}
    /// The recorded traces, oldest first.
    fn trace(&self) -> Option<&[[Trace; 2]]> {
        None
    }
    /// S-115 C117 (design 11 §2.6.14): gate an onset at the onset itself (not the C116
    /// anchor) when the previous block is already SHORT or the onset slot is `≥ late`
    /// (18 = the tail test alone). No-op if unsupported. Only with `experiments`.
    #[cfg(feature = "experiments")]
    fn set_anchor_guard(&mut self, _late: u8) {}
    /// S-116 C118 (design 11 §3.4): an attack whose onset slot is `≥ late` does not ask its
    /// own block SHORT — block `b + 1` takes it through the usual spill. No-op if
    /// unsupported. Only with `experiments`.
    #[cfg(feature = "experiments")]
    fn set_late_next(&mut self, _late: u8) {}
    /// S-122 C120 (design 11 §2.6.16): turn the sub-block rise leg on. No-op if unsupported.
    /// Only with `experiments`.
    #[cfg(feature = "experiments")]
    fn set_sub_leg(&mut self) {}
    /// S-127 (design 11 §2.6.17): the C120 leg also asks the granule's own (b2) ratio to pass
    /// `lin`. No-op if unsupported. Only with `experiments`.
    #[cfg(feature = "experiments")]
    fn set_sub_gate(&mut self, _lin: f32) {}
    /// S-127 (design 11 §2.6.17): the (b2) threshold as a linear ratio, any of 3…30 dB (the
    /// config allows only 15 and 20). No-op if unsupported. Task E-97: both builds (CBR 320's
    /// default 12 dB).
    fn set_pre_gate(&mut self, _lin: f32) {}
}

/// `PE_ref` history of one channel and the score `z` (design 11 §2.4).
#[derive(Debug, Clone)]
pub(crate) struct Score {
    hist: [f32; PE_HIST],
    len: usize,
    next: usize,
    pe_prev: f32,
}

impl Score {
    pub(crate) const fn new() -> Self {
        Self {
            hist: [0.0; PE_HIST],
            len: 0,
            next: 0,
            pe_prev: 0.0,
        }
    }

    /// `z_a` of the granule with `att`, long PE `pe` and threshold `alpha`, then remember
    /// `pe`; also the score without the `ΔPE` term (11 §8 ⑬).
    pub(crate) fn z(&mut self, att: &AttackInfo, pe: f32, alpha: f32) -> (f32, f32) {
        self.hist[self.next] = pe;
        self.next = (self.next + 1) % PE_HIST;
        self.len = (self.len + 1).min(PE_HIST);
        // Median of the recent PEs including this one: sort (value, slot) — a total order
        // with fixed tie-break — and take the upper middle element.
        let mut v: [(f32, usize); PE_HIST] = core::array::from_fn(|i| (self.hist[i], i));
        let v = &mut v[..self.len];
        crate::sort::insertion_by(v, |a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).is_lt());
        let pe_ref = v[self.len / 2].0.max(PE_REF_MIN);
        let dpe = (pe - self.pe_prev) / pe_ref;
        self.pe_prev = pe;
        let audibility = 0.0f32; // μ_a; unused while C4 = 0 (11 §6)
        let base = C1 * (log2(att.r) - log2(alpha)) + C2 * (log2(att.phi) - log2(ALPHA_PHI));
        (base + C3 * dpe - C4 * audibility, base - C4 * audibility)
    }
}

/// The greedy state machine of design 11 §4.1: `type[b]` from `need[b]` and `type[b−1]`,
/// rewriting `type[b−1]` (not yet coded) to START or SHORT. Block −1 counts as START, so
/// block 0 may be SHORT at once.
#[derive(Debug, Clone)]
pub struct GreedyDecider {
    gates: Gates,
    run_cap: Option<RunCap>,
    score: [Score; 2],
    /// `(att, on_j)` of the previous granule per channel.
    prev_att: [Option<u8>; 2],
    /// Granules since the channel's last (gated) attack, saturating (S-85 C77).
    since_att: [u8; 2],
    /// `type[b−1]`, not final yet.
    pending: Option<BlockType>,
    out: VecDeque<BlockType>,
    /// Channels taking part (1 or 2).
    channels: usize,
    /// S-115 C117: the late-onset slot of the anchor guard, `None` off.
    #[cfg(feature = "experiments")]
    anchor_guard: Option<u8>,
    /// S-116 C118: the late-onset slot from which an attack asks only the next block.
    #[cfg(feature = "experiments")]
    late_next: Option<u8>,
    /// Per granule and channel, when `Some` (measurements).
    pub trace: Option<Vec<[Trace; 2]>>,
}

impl GreedyDecider {
    /// Fresh state for `channels` (1 or 2) channels, every gate flag at its default.
    pub fn new(channels: usize) -> Self {
        Self::with(channels, Gates::DEFAULT)
    }

    /// Fresh state for `channels` channels and the gate flags `gates` (11 §2.6).
    pub fn with(channels: usize, gates: Gates) -> Self {
        Self {
            gates,
            // `run_cap = 1` is C34 (b) — the spill rule in `need_of`, not the (b3) machine.
            run_cap: gates.run_cap.filter(|&k| k >= 2).map(RunCap::new),
            trace: None,
            score: [Score::new(), Score::new()],
            prev_att: [None; 2],
            since_att: [u8::MAX; 2],
            pending: None,
            out: VecDeque::with_capacity(4),
            channels,
            #[cfg(feature = "experiments")]
            anchor_guard: None,
            #[cfg(feature = "experiments")]
            late_next: None,
        }
    }

    /// S-115 C117 (design 11 §2.6.14): the (b2) sums of `att` at its onset itself (dropping
    /// the C116 anchor) when the previous block is already SHORT (the attack's tail) or the
    /// onset sits at slot `≥ late` (block `b + 1` carries it; block `b` may be START).
    #[cfg(feature = "experiments")]
    fn anchor_guarded(&self, att: &AttackInfo) -> AttackInfo {
        let mut a = *att;
        if let (Some(late), Some(j)) = (self.anchor_guard, att.onset) {
            if self.pending == Some(BlockType::Short) || j >= late {
                [a.gate_post, a.gate_pre, a.gate_post_hf, a.gate_pre_hf] = att.onset_gate;
                a.anchor = j;
            }
        }
        a
    }

    /// `need[b]` of one channel (11 §3): `att[b] ∨ (att[b−1] ∧ on_j[b−1] ≥ J_PM)`; an
    /// attack without an onset (ΔPE alone) counts as `on_j = J_PM`. `att` passes the (b5)
    /// gate, then the (b2) gate when they are on (11 §2.6 order); `on_j` follows the gated
    /// `att`.
    fn need_of(&mut self, ch: usize, att: &AttackInfo, pe: f32) -> Trace {
        #[cfg(feature = "experiments")]
        let guarded = self.anchor_guarded(att);
        #[cfg(feature = "experiments")]
        let att = &guarded;
        let (z, z_base) = self.score[ch].z(att, pe, self.gates.alpha);
        let path = (z > 0.0).then(|| {
            if att.onset.is_some() {
                AttPath::P1
            } else if z_base > 0.0 {
                AttPath::P2
            } else {
                AttPath::P3
            }
        });
        // (b5), 11 §2.6.9: `Off` keeps every path.
        // D-0138 ①: the gate values other than `Off` are experiments.
        let mut is_att = if crate::EXPERIMENTS {
            self.gates.onset_gate.keeps(path)
        } else {
            OnsetGate::Off.keeps(path)
        };
        if let (true, Some(th)) = (is_att, self.gates.pre_gate) {
            // C29 (11 §2.6.10): full band OR high band.
            // C77 (11 §2.6.12, S-85): OR a lone attack (no attack in the last `k` granules).
            is_att = att.pre_gate_passes(th)
                || self
                    .gates
                    .pre_gate_hf
                    .is_some_and(|t| att.pre_gate_hf_passes(t))
                || (crate::EXPERIMENTS
                    && self
                        .gates
                        .pre_gate_lone
                        .is_some_and(|k| self.since_att[ch] > k));
        }
        // C103 (14 §2.4.16, S-99): the band-rise leg, its slot standing in for the onset.
        let mut band_on = false;
        if crate::EXPERIMENTS && !is_att {
            if let Some(k) = self.gates.band_leg {
                band_on = att.band_count >= k;
                is_att = band_on;
            }
        }
        // C120 (11 §2.6.16, S-122): the sub-block rise leg, its slot standing in for the onset.
        let mut sub_on = None;
        if crate::EXPERIMENTS && !is_att && self.gates.sub_leg {
            // S-127 (11 §2.6.17): and the granule's own (b2) ratio passes `sub_gate`.
            sub_on = att
                .sub_slot
                .filter(|_| self.gates.sub_gate.is_none_or(|t| att.pre_gate_passes(t)));
            is_att = sub_on.is_some();
        }
        self.since_att[ch] = if is_att {
            0
        } else {
            self.since_att[ch].saturating_add(1)
        };
        let prev = self.prev_att[ch];
        // An attack without an onset is stored as `u8::MAX`: it spills under both rules
        // (the old `J_PM` stand-in also passed `j ≥ J_PM`).
        self.prev_att[ch] = is_att.then_some(match (att.onset, band_on, sub_on) {
            (Some(j), _, _) | (None, false, Some(j)) => j,
            (None, true, _) => att.band_slot,
            (None, false, None) => u8::MAX,
        });
        // C30 ① (11 §3.1): after a SHORT block the next one is STOP or SHORT; a STOP's
        // first STOP_HEAD slots are zero, so only `j − STOP_HEAD` slots are pre-noise.
        // C34 (b) (11 §3.2, S-52): `attack_run_cap = 1` asks the onset in the last third.
        let spill = if crate::EXPERIMENTS && self.gates.run_cap == Some(1) {
            J_RUN1
        } else if self.gates.cover_stop {
            J_PM + crate::attack::STOP_HEAD
        } else {
            J_PM
        };
        // C118 (11 §3.4, S-116): an onset at slot ≥ L lies past block b's last short window
        // (slots ≤ 11) and in a START's zero tail — its own block is not asked; the spill
        // above (`prev_att`, j ≥ J_PM) asks block b + 1.
        #[cfg(feature = "experiments")]
        let own = is_att && !matches!((self.late_next, att.onset), (Some(l), Some(j)) if j >= l);
        #[cfg(not(feature = "experiments"))]
        let own = is_att;
        Trace {
            info: *att,
            path,
            att: is_att,
            need: own || prev.is_some_and(|j| j >= spill),
            z,
        }
    }

    /// The per-channel traces of one granule after the (b5) and (b2) gates (11 §2.6), with
    /// the score and gate state advanced but not the state machine — [`BlockDecider::push`]
    /// combines them into `need`; the normal outer layer (13 §2.1, D-0149 ①) turns them
    /// into `π`. A missing channel stays at `att = false`, `z = 0`.
    pub fn gated(&mut self, attack: &[AttackInfo; 2], pe: [f32; 2]) -> [Trace; 2] {
        let mut tr = [Trace {
            info: AttackInfo::NONE,
            path: None,
            att: false,
            need: false,
            z: 0.0,
        }; 2];
        for ch in 0..self.channels {
            // Both channels always update their state (no short-circuit).
            tr[ch] = self.need_of(ch, &attack[ch], pe[ch]);
        }
        tr
    }

    /// The gate flags.
    pub fn gate_flags(&self) -> Gates {
        self.gates
    }

    /// Advance the state machine with `need[b]` (11 §4.1; tests drive it directly).
    pub fn push_need(&mut self, need: bool) {
        let prev = self.pending;
        let (prev, cur) = match (prev, need) {
            (Some(BlockType::Normal), true) => (Some(BlockType::Start), BlockType::Short),
            (Some(BlockType::Stop), true) => (Some(BlockType::Short), BlockType::Short),
            (_, true) => (prev, BlockType::Short),
            (Some(BlockType::Short | BlockType::Start), false) => (prev, BlockType::Stop),
            (_, false) => (prev, BlockType::Normal),
        };
        if let Some(p) = prev {
            self.out.push_back(p);
        }
        self.pending = Some(cur);
    }
}

impl BlockDecider for GreedyDecider {
    fn push(&mut self, attack: &[AttackInfo; 2], pe: [f32; 2]) {
        // Order of 11 §2.6: (b5), (b2) inside `need_of` → need → (b4) → (b3) → state machine.
        let tr = self.gated(attack, pe);
        let need = if crate::EXPERIMENTS
            && self.channels == 2
            && self.gates.stereo == AttackStereo::Both
        {
            tr[0].need && tr[1].need
        } else {
            tr[0].need || tr[1].need
        };
        let need = match self.run_cap.as_mut().filter(|_| crate::EXPERIMENTS) {
            Some(c) => c.step(need),
            None => need,
        };
        if let Some(t) = &mut self.trace {
            t.push(tr);
        }
        self.push_need(need);
    }

    fn pop(&mut self) -> Option<BlockType> {
        self.out.pop_front()
    }

    fn finish(&mut self) {
        if let Some(p) = self.pending.take() {
            self.out.push_back(p);
        }
    }

    fn trace_on(&mut self) {
        self.trace.get_or_insert_with(Vec::new);
    }

    fn trace(&self) -> Option<&[[Trace; 2]]> {
        self.trace.as_deref()
    }

    #[cfg(feature = "experiments")]
    fn set_anchor_guard(&mut self, late: u8) {
        self.anchor_guard = Some(late);
    }

    #[cfg(feature = "experiments")]
    fn set_sub_leg(&mut self) {
        self.gates.sub_leg = true;
    }

    #[cfg(feature = "experiments")]
    fn set_sub_gate(&mut self, lin: f32) {
        self.gates.sub_gate = Some(lin);
    }

    fn set_pre_gate(&mut self, lin: f32) {
        self.gates.pre_gate = Some(lin);
    }

    #[cfg(feature = "experiments")]
    fn set_late_next(&mut self, late: u8) {
        self.late_next = Some(late);
    }
}

/// Whether granule `b` of an injected sequence asks for short blocks. Only `Short` counts:
/// `Start`/`Stop` entries are treated like `Normal` and are re-derived by the fix-up.
fn wants_short(seq: &[BlockType], b: usize) -> bool {
    seq.get(b) == Some(&BlockType::Short)
}

/// Block type of granule `b` of an injected sequence after the fix-up into a valid window
/// sequence (R-15 §3 ①, task E-04f): the greedy state machine of design 11 §4.1 run on
/// `need[b] = (seq[b] == Short)` — so a sequence that is already valid comes back unchanged.
///
/// In closed form, with `need[−1] = false` (11 §4.2: the stream start counts as `Start`, a
/// `Short` block 0 stays `Short`) and `need[b] = false` past the end of `seq` (the rest of
/// the stream is long):
///
/// | `need[b−1]` | `need[b]` | `need[b+1]` | type |
/// |---|---|---|---|
/// | any | yes | any | `Short` |
/// | no | no | yes | `Start` (`Normal`/`Stop` before a `Short` is rewritten) |
/// | yes | no | yes | `Short` (a `Stop` cannot precede a `Short`: 11 §4.1 row 2) |
/// | yes | no | no | `Stop` |
/// | no | no | no | `Normal` |
///
/// The result depends on `b − 1 ..= b + 1` only, so the encoder applies it granule by
/// granule with no look-ahead.
pub fn fixed_block(seq: &[BlockType], b: usize) -> BlockType {
    let prev = b > 0 && wants_short(seq, b - 1);
    if wants_short(seq, b) {
        BlockType::Short
    } else if wants_short(seq, b + 1) {
        if prev {
            BlockType::Short
        } else {
            BlockType::Start
        }
    } else if prev {
        BlockType::Stop
    } else {
        BlockType::Normal
    }
}

/// [`fixed_block`] for every granule of `seq`, plus a final `Stop` when `seq` ends in a
/// `Short` (the granule after it is long). The encoder codes exactly this sequence, then
/// `Normal` blocks (a stream that ends earlier simply stops; 11 §4.2).
pub fn fixed_sequence(seq: &[BlockType]) -> Vec<BlockType> {
    let n = seq.len() + usize::from(seq.last() == Some(&BlockType::Short));
    (0..n).map(|b| fixed_block(seq, b)).collect()
}

/// Block types of a Layer III stream as the encoder coded them, one per granule (both
/// channels of a granule share one type, D-0032 ③; the first channel's is returned). An
/// Info/Xing/VBRI tag frame is skipped; frames whose side info does not parse are skipped.
///
/// Use: get the detector's sequence of an encode with block switching on, edit it, and
/// encode again with [`Overrides::block_sequence`](crate::Overrides::block_sequence) —
/// R-15 §3 ① oracle branches:
///
/// ```
/// use sori_mp3_enc::lab::{blocks, encode_to_vec, BlockType, EncoderConfig};
///
/// let pcm = vec![0.0f32; 44_100 * 2];
/// let mut on = EncoderConfig::cbr(44_100, 2, 128);
/// on.overrides.block_switching = true;
/// let mp3 = encode_to_vec(on, &pcm).unwrap();
/// let detected = blocks::coded_block_types(&mp3);
/// // e.g. keep only the shorts an oracle labelled as attacks
/// let oracle: Vec<BlockType> = detected.clone();
/// let mut forced = EncoderConfig::cbr(44_100, 2, 128);
/// // `'static` slice: leak the vector (test/measurement code) or use a `static`.
/// forced.overrides.block_sequence = Some(Vec::leak(oracle));
/// let again = encode_to_vec(forced, &pcm).unwrap();
/// assert_eq!(again, mp3);
/// ```
pub fn coded_block_types(mp3: &[u8]) -> Vec<BlockType> {
    use sori_mp3_core::{FrameIter, InfoTag, SideInfo};
    let mut v = Vec::new();
    for f in FrameIter::new(mp3) {
        if InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
            continue;
        }
        let Ok(si) = SideInfo::parse_frame(&f.header, f.bytes) else {
            continue;
        };
        for gr in 0..usize::from(si.granules()) {
            let g = si.gr[gr][0];
            v.push(if g.window_switching_flag {
                g.block_type
            } else {
                BlockType::Normal
            });
        }
    }
    v
}
