//! Attack detector on the analysis-filterbank slot axis (design 11 §2, R-07 §5.1–5.3 with
//! the two corrections of D-0060 ①): weighted subband energy `e_t`, half-wave rectified flux
//! `f_t`, a slow background average `ē` with a bounded freeze, candidates
//! `r > α ∧ φ > α_φ ∧ e > e_min`, and the onset refined to the flux maximum within
//! `LOOK` slots after the first candidate.
//!
//! Input is the analysis output `S_s[t]` **before** the encoder's frequency inversion (only
//! magnitudes are used). One call per granule (18 slots); the [`AttackInfo`] of granule `a`
//! is final once granule `a + 1` has been seen (a refinement window that starts in `a` ends
//! at most 8 slots into `a + 1`), so [`Detector::granule`] returns the previous granule's.
//!
//! Deterministic (D-0012): sums over subbands in ascending order, the IIR exactly as written,
//! all comparisons in `f32`.

use crate::hybrid::GranuleSubbands;

/// Subband weight `w_s`: 0.25 for subband 0 (low hum and DC), 1 elsewhere (11 §2.1).
const W0: f32 = 0.25;
/// Background average coefficient `β` (≈ 10 slots).
pub const BETA: f32 = 0.9;
/// Rise threshold `α` (+10 dB).
pub const ALPHA: f32 = 10.0;
/// Flux threshold `α_φ`.
pub const ALPHA_PHI: f32 = 3.0;
/// Absolute floor `e_min`: the slot energy of a −60 dBFS sine (a full-scale sine gives 0.5).
pub const E_MIN: f32 = 5e-7;
/// Saturation of the background average `ē`, E-58 / T-162 #1: a finite but huge input
/// (|x| ≳ 1e19 in the subbands) squares to a `+Inf` slot energy, which used to stick in `ē`
/// for good (`0.9·Inf + 0.1·e = Inf`), so `r = Inf/Inf = NaN` for a whole granule and the
/// detector stayed blind afterwards. Capped at `1e30` (`f32::min` also maps `NaN` to the
/// cap) `ē` decays back in ≈ 830 slots. Normal input never comes near it (a full-scale sine
/// gives `e ≈ 0.5`), so its bytes are unchanged. The slot sums themselves are not capped
/// (+0.5 % Ir); a `+Inf`/`NaN` sum only makes that slot's `r`, `φ` or (b2) sums non-finite.
pub const E_SAT: f32 = 1e30;
/// Freeze of the background average after an attack, slots (`H`).
pub const HOLD: u32 = 3;
/// Onset refinement window after the first candidate, slots.
pub const LOOK: u64 = 8;
/// Slots of a refinement window, `LOOK + 1`.
const LOOK_SLOTS: usize = 9;
const _: () = assert!(LOOK_SLOTS as u64 == LOOK + 1);
/// Backward masking span `J_PM`, slots (11 §1): an onset this far into a granule makes the
/// next block short too.
pub const J_PM: u8 = 3;

/// Zero head of the STOP window in slots (ISO 11172-3 block type 3: `w_i = 0`, `i = 0..5`) —
/// C30 ① (11 §3.1, S-50): after a SHORT block `a`, block `a+1` is STOP or SHORT, so an
/// onset at slot `j` of granule `a` leaves only `j − 6` slots of pre-noise in a STOP.
pub const STOP_HEAD: u8 = 6;

/// Rise threshold `α` of the gate flag (b1) `attack_alpha_db` (11 §2.6.1): `10^(dB/10)` for
/// 10, 13 and 16 dB as `f32` literals (no run-time power).
pub fn alpha_of_db(db: u8) -> Option<f32> {
    match db {
        10 => Some(ALPHA),
        13 => Some(19.952_623),
        16 => Some(39.810_72),
        _ => None,
    }
}

/// Threshold `10^(G/10)` of the gate flag (b2) `attack_pre_gate_db` for G = 15 and 20 dB
/// (11 §2.6.2).
pub fn pre_gate_of_db(db: u8) -> Option<f32> {
    match db {
        15 => Some(31.622_776),
        20 => Some(100.0),
        _ => None,
    }
}

/// 10 §4.8.7 C31 draw strength gate (S-51): the linear (b2) ratio of `db` ∈ {20, 25, 30}
/// (`10^(db/10)`, tabulated — no `log` in `no_std`), else `None`.
// E-74: only experiment builds call it now that `attack` is crate-private.
#[cfg_attr(not(feature = "experiments"), allow(dead_code))]
pub fn draw_gate_of_db(db: u8) -> Option<f32> {
    match db {
        20 => Some(100.0),
        25 => Some(316.227_77),
        30 => Some(1000.0),
        _ => None,
    }
}

/// C29 high band of the (b2) gate (11 §2.6.10, S-47).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HfBand {
    /// Subbands from 6 kHz up: the first subband whose lower edge `s·f_s/64` is ≥ 6000 Hz.
    Above6k,
    /// Subbands from `f_s/4` up (subband 16).
    QuarterFs,
}

impl HfBand {
    /// First subband of the band at `sample_rate` (`⌈6000·64/f_s⌉`, or 16), in `1..=31`.
    pub fn first_subband(self, sample_rate: u32) -> u8 {
        match self {
            Self::QuarterFs => 16,
            Self::Above6k => {
                let fs = u64::from(sample_rate.max(1));
                #[allow(clippy::cast_possible_truncation)] // clamped to 1..=31
                let s = (6000u64 * 64).div_ceil(fs).clamp(1, 31) as u8;
                s
            }
        }
    }
}

/// Slot counts `(N_pre, N_post, D)` of the (b2) gate windows (11 §2.6.2 table: `N_pre =
/// rnd(0.009 f_s/32)`, `N_post = rnd(0.010 f_s/32)`, `D = rnd(0.001 f_s/32) + 3`). Taken from
/// the design table rather than computed: the table's 48 kHz `N_pre = 13` comes from the
/// `f64` evaluation of `0.009·48000/32 = 13.4999…`.
pub fn gate_slots(sample_rate: u32) -> Option<(u8, u8, u8)> {
    Some(match sample_rate {
        48_000 => (13, 15, 5),
        44_100 => (12, 14, 4),
        32_000 => (9, 10, 4),
        24_000 => (7, 8, 4),
        22_050 => (6, 7, 4),
        16_000 => (5, 5, 4),
        12_000 => (3, 4, 3),
        11_025 => (3, 3, 3),
        8_000 => (2, 3, 3),
        _ => return None,
    })
}

/// Onset refinement rule after the first candidate `j0` (11 §2.3, §2.6.5, D-0084 ②).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OnsetRule {
    /// The flux maximum in `[j0, j0 + LOOK]` (first on ties) — D-0060 ①, the default.
    #[default]
    FluxMax,
    /// The first slot in `[j0, j0 + LOOK]` whose flux exceeds half of that window's maximum
    /// (D-0084 ② alternative, experiment flag of E-04b).
    HalfMax,
}

/// Detector settings: the (b1) threshold, the onset rule and the sample rate (for the (b2)
/// slot counts).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DetectorConfig {
    /// `α` of the candidate test (and of `z`, applied by the block decider).
    pub alpha: f32,
    /// Onset refinement rule.
    pub onset: OnsetRule,
    /// `(N_pre, N_post, D)` of the (b2) windows.
    pub gate_slots: (u8, u8, u8),
    /// First subband of the C29 high-band (b2) sums (11 §2.6.10, S-47), 0 = off (the
    /// default — the high-band sums stay 0 and nothing else changes).
    pub hf_sb: u8,
}

impl DetectorConfig {
    /// The design 11 §2 detector (α = 10 dB, flux maximum) at 44.1 kHz slot counts.
    pub const DEFAULT: Self = Self {
        alpha: ALPHA,
        onset: OnsetRule::FluxMax,
        gate_slots: (12, 14, 4),
        hf_sb: 0,
    };
}

/// What the detector found in one granule of one channel (design 11 §2.4, R-07 §6). The
/// fields R-06 `pre_attack` and E-07 need (`pre_energy`, `band_rise`) are left to E-07.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AttackInfo {
    /// Slot of the first (refined) onset inside the granule, `0..18`.
    pub onset: Option<u8>,
    /// `r*`: rise ratio at the attack's first candidate slot, or the granule's largest rise
    /// ratio when there is no onset.
    pub r: f32,
    /// `φ*`: flux ratio at the same slot.
    pub phi: f32,
    /// Reference slot `o` of the (b2) gate inside the granule: the onset, or `t*` (the
    /// slot of `r*`, first on ties) when there is none (11 §2.6.2).
    pub anchor: u8,
    /// (b2) numerator `Σ_{t=o}^{o+N_post−1} u_t` (unweighted slot energy, 11 §2.6.2).
    pub gate_post: f32,
    /// (b2) denominator `Σ_{t=o−D−N_pre}^{o−D−1} u_t` (slots before the stream count 0).
    pub gate_pre: f32,
    /// C29 (11 §2.6.10): the same post sum over the subbands `≥ hf_sb` only (0 when off).
    pub gate_post_hf: f32,
    /// C29: the same pre sum over the subbands `≥ hf_sb` only (0 when off).
    pub gate_pre_hf: f32,
    /// S-99 C103 (14 §2.4.16): the most band groups that rose at one slot of the granule
    /// over their own quiet before ([`Detector::set_band_rise`]; 0 when off).
    pub band_count: u8,
    /// C103: the first slot (in the granule) with `band_count` groups risen.
    pub band_slot: u8,
    /// S-115 (design 11 §2.6.14): `[post, pre, post_hf, pre_hf]` of the (b2) gate anchored at
    /// the onset itself — the same as the four fields above unless C116 moved the anchor.
    pub onset_gate: [f32; 4],
    /// S-122 C120 (11 §2.6.16): the first slot `6k` (k = 1, 2) of the granule's own short-block
    /// energies whose sum rose more than the set ratio over the sub-block before it, that one
    /// not silent ([`Detector::set_sub_rise`]; `None` when off or nothing rose).
    pub sub_slot: Option<u8>,
    /// S-127 (11 §2.6.17): the largest `E_k / E_{k−1}` (k = 1, 2, the block before sounding)
    /// of the same short-block sums — measured whenever the C120 leg is on (0 otherwise).
    pub sub_peak: f32,
}

impl AttackInfo {
    /// Nothing happened (no onset, ratios 0).
    pub const NONE: Self = Self {
        onset: None,
        r: 0.0,
        phi: 0.0,
        anchor: 0,
        gate_post: 0.0,
        gate_pre: 0.0,
        gate_post_hf: 0.0,
        gate_pre_hf: 0.0,
        band_count: 0,
        band_slot: 0,
        onset_gate: [0.0; 4],
        sub_slot: None,
        sub_peak: 0.0,
    };

    /// The (b2) gate (11 §2.6.2): `ρ_det > T` as `post > T·pre`; a silent pre window
    /// (`pre ≤ 0`) passes.
    pub fn pre_gate_passes(&self, threshold: f32) -> bool {
        self.gate_pre <= 0.0 || self.gate_post > threshold * self.gate_pre
    }

    /// C29 high-band gate (11 §2.6.10): `post_hf > T·pre_hf` and `post_hf > 0` — a silent
    /// high-band pre window passes only when something arrives up there.
    pub fn pre_gate_hf_passes(&self, threshold: f32) -> bool {
        self.gate_post_hf > 0.0 && self.gate_post_hf > threshold * self.gate_pre_hf
    }

    /// PCM position of the onset inside the granule (`32·j*`, informational).
    pub fn t_attack(&self) -> Option<u16> {
        self.onset.map(|j| 32 * u16::from(j))
    }

    /// Short window holding the onset, `⌊j*/6⌋`.
    pub fn window(&self) -> Option<u8> {
        self.onset.map(|j| j / 6)
    }
}

/// An open refinement window (first candidate `j0`).
#[derive(Debug, Clone, Copy)]
struct Group {
    j0: u64,
    r0: f32,
    phi0: f32,
    best_t: u64,
    best_f: f32,
    /// `f_t` of the window slots `j0 ..= j0 + LOOK` ([`OnsetRule::HalfMax`]).
    flux: [f32; LOOK_SLOTS],
}

/// Per-granule accumulation until the granule is final.
#[derive(Debug, Clone, Copy)]
struct Acc {
    /// First onset slot (global) assigned to this granule, with `r*`, `φ*` and the first
    /// candidate slot `j0` of its group.
    onset: Option<(u64, f32, f32, u64)>,
    /// Largest `r_t` in the granule (first on ties), `φ_t` and the global slot there.
    max_r: f32,
    phi_at_max: f32,
    max_t: u64,
}

impl Acc {
    const EMPTY: Self = Self {
        onset: None,
        max_r: -1.0,
        phi_at_max: 0.0,
        max_t: 0,
    };
}

/// Slots of unweighted energy `u_t` kept for the (b2) windows (11 §2.6.2: 64 suffice).
const U_RING: usize = 64;

/// S-99 C103 (14 §2.4.16): band groups of the 32 subbands — single subbands up to 4, then
/// pairs, fours and eights (≈ log spacing).
#[cfg(feature = "experiments")]
pub const BAND_GROUPS: usize = 10;
/// C103: the group of each subband.
#[cfg(feature = "experiments")]
const BAND_OF: [u8; 32] = [
    0, 1, 2, 3, 4, 4, 5, 5, 6, 6, 6, 6, 7, 7, 7, 7, 8, 8, 8, 8, 8, 8, 8, 8, 9, 9, 9, 9, 9, 9, 9, 9,
];
/// C103: slots of the short window after the slot (3 slots ≈ 2 ms at 48 kHz).
#[cfg(feature = "experiments")]
pub const BAND_POST: u64 = 3;
/// C103: a group counts only when it holds at least this share of the window's energy
/// (−30 dB — a group of the floor alone does not count).
#[cfg(feature = "experiments")]
pub const BAND_SHARE: f32 = 1e-3;

/// `10^(db/10)` without `libm` (integer dB, repeated `10^(1/10)` steps). Task E-97: both
/// builds (CBR 320's (b2) gate at 12 dB).
pub(crate) fn libm_free_db(db: u8) -> f32 {
    let mut v = 1.0f32;
    for _ in 0..db {
        v *= 1.258_925_4;
    }
    v
}

/// Detector state of one channel (design 11 §2.2).
#[derive(Debug, Clone)]
pub struct Detector {
    cfg: DetectorConfig,
    /// `u_t` of the last [`U_RING`] slots, slot `t` at `t % U_RING`.
    u: [f32; U_RING],
    /// C29: `Σ_{s ≥ hf_sb} S_s[t]²` of the same slots (all 0 when `hf_sb = 0`).
    uh: [f32; U_RING],
    /// S-99 C103: the band-group energies of the same slots and the rise threshold (linear
    /// power ratio), `None` off.
    #[cfg(feature = "experiments")]
    band: Option<(f32, [[f32; BAND_GROUPS]; U_RING])>,
    /// S-122 C120: the sub-block rise ratio (linear), `None` off.
    #[cfg(feature = "experiments")]
    sub_rise: Option<f32>,
    /// S-112 C116 (design 11 §2.6.13): the (b2) anchor of an onset moves back to
    /// `max(onset − k, j0)` (`j0` the attack's first candidate slot); 0 = the onset itself.
    gate_back: u8,
    /// S-117 (design 11 §2.6.16): extra (b2) pre windows for an onset — bit 0 M1 (the head
    /// of the block's own MDCT window), bit 1 M2 (the pre window half a window earlier); the
    /// smallest pre sum (the largest ratio) is used. 0 = off.
    #[cfg(feature = "experiments")]
    pre_alt: u8,
    bg: f32,
    prev: [f32; 32],
    hold: u32,
    last_freeze: Option<u64>,
    e_prev: f32,
    /// Next global slot number.
    t: u64,
    group: Option<Group>,
    /// Accumulators of the previous and the current granule.
    acc: [Acc; 2],
    /// Granules seen.
    granules: u64,
    /// Candidate slots counted (tests and statistics).
    pub candidates: u64,
    /// Last candidate slot (tests).
    pub last_candidate: Option<u64>,
}

impl Default for Detector {
    fn default() -> Self {
        Self::new()
    }
}

/// One slot's measures (tests use them directly).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlotMeasure {
    /// Weighted energy `e_t`.
    pub e: f32,
    /// Weighted flux `f_t`.
    pub f: f32,
    /// Unweighted energy `u_t = Σ_s S_s[t]²` (the (b2) gate, 11 §2.6.2).
    pub u: f32,
    /// `r_t = e_t / max(ē, e_min)`.
    pub r: f32,
    /// `φ_t = f_t / max(ē, e_min)`.
    pub phi: f32,
    /// Candidate slot.
    pub candidate: bool,
}

impl Detector {
    /// Initial state: `ē = e_min`, previous magnitudes 0, no freeze; design 11 §2 settings.
    pub const fn new() -> Self {
        Self::with(DetectorConfig::DEFAULT)
    }

    /// Initial state with the settings `cfg` (gate flags of 11 §2.6).
    pub const fn with(cfg: DetectorConfig) -> Self {
        Self {
            cfg,
            u: [0.0; U_RING],
            uh: [0.0; U_RING],
            #[cfg(feature = "experiments")]
            band: None,
            #[cfg(feature = "experiments")]
            sub_rise: None,
            gate_back: 0,
            #[cfg(feature = "experiments")]
            pre_alt: 0,
            bg: E_MIN,
            prev: [0.0; 32],
            hold: 0,
            last_freeze: None,
            e_prev: 0.0,
            t: 0,
            group: None,
            acc: [Acc::EMPTY; 2],
            granules: 0,
            candidates: 0,
            last_candidate: None,
        }
    }

    /// Run one slot (design 11 §2.2) and the onset grouping (§2.3). Returns the measures
    /// and, when a refinement window closes, the refined onset `(slot, r_{j0}, φ_{j0}, j0)`.
    #[allow(clippy::many_single_char_names)] // design 11 §2.2 names
    #[allow(clippy::too_many_lines)] // one slot of 11 §2.2–§2.3 with the C29 high-band sum
    pub fn slot(&mut self, s: &[f32; 32]) -> (SlotMeasure, Option<(u64, f32, f32, u64)>) {
        let t = self.t;
        let mut e = 0.0f32;
        let mut f = 0.0f32;
        let mut u = 0.0f32;
        let mut uh = 0.0f32;
        let hf = usize::from(self.cfg.hf_sb);
        for (sb, &v) in s.iter().enumerate() {
            let w = if sb == 0 { W0 } else { 1.0 };
            let a = v.abs();
            u += v * v;
            if hf > 0 && sb >= hf {
                uh += v * v;
            }
            e += w * v * v;
            let d = (a - self.prev[sb]).max(0.0);
            f += w * d * d;
        }
        if t > 0 {
            if self.hold > 0 {
                self.hold -= 1;
            } else {
                // E-58: saturated, so one `+Inf`/`NaN` slot energy cannot stick in `ē`.
                self.bg = (BETA * self.bg + (1.0 - BETA) * self.e_prev).min(E_SAT);
            }
        }
        let d = self.bg.max(E_MIN);
        let r = e / d;
        let phi = f / d;
        let candidate = r > self.cfg.alpha && phi > ALPHA_PHI && e > E_MIN;
        if candidate {
            self.candidates += 1;
            self.last_candidate = Some(t);
            // Correction 1 (D-0060 ①, amended by D-0084 ①): re-freeze only when
            // `t - last_freeze >= 2H`.
            if self
                .last_freeze
                .is_none_or(|lf| t - lf >= 2 * u64::from(HOLD))
            {
                self.hold = HOLD;
                self.last_freeze = Some(t);
            }
        }
        for (p, &v) in self.prev.iter_mut().zip(s.iter()) {
            *p = v.abs();
        }
        self.e_prev = e;
        #[allow(clippy::cast_possible_truncation)] // t % 64
        {
            self.u[(t % U_RING as u64) as usize] = u;
            self.uh[(t % U_RING as u64) as usize] = uh;
        }
        #[cfg(feature = "experiments")]
        if let Some((_, ring)) = &mut self.band {
            #[allow(clippy::cast_possible_truncation)] // t % 64
            let row = &mut ring[(t % U_RING as u64) as usize];
            *row = [0.0; BAND_GROUPS];
            for (sb, &v) in s.iter().enumerate() {
                row[usize::from(BAND_OF[sb])] += v * v;
            }
        }
        self.t += 1;

        // Correction 2 (D-0060 ①): onset = flux maximum in [j0, j0 + LOOK] (first on ties);
        // other candidates inside the window belong to the same attack.
        let mut closed = None;
        match &mut self.group {
            Some(g) => {
                #[allow(clippy::cast_possible_truncation)] // ≤ LOOK
                {
                    g.flux[(t - g.j0) as usize] = f;
                }
                if f > g.best_f {
                    g.best_f = f;
                    g.best_t = t;
                }
            }
            None if candidate => {
                let mut flux = [0.0; LOOK_SLOTS];
                flux[0] = f;
                self.group = Some(Group {
                    j0: t,
                    r0: r,
                    phi0: phi,
                    best_t: t,
                    best_f: f,
                    flux,
                });
            }
            None => {}
        }
        if let Some(g) = self.group {
            if t == g.j0 + LOOK {
                let onset = match self.cfg.onset {
                    // D-0138 ①: `HalfMax` is an experiment.
                    _ if !crate::EXPERIMENTS => g.best_t,
                    OnsetRule::FluxMax => g.best_t,
                    // First slot whose flux exceeds half the window maximum (D-0084 ②); the
                    // maximum itself qualifies, so one is always found.
                    OnsetRule::HalfMax => {
                        let half = 0.5 * g.best_f;
                        let k = g.flux.iter().position(|&v| v > half).unwrap_or(0);
                        g.j0 + k as u64
                    }
                };
                closed = Some((onset, g.r0, g.phi0, g.j0));
                self.group = None;
            }
        }
        (
            SlotMeasure {
                e,
                f,
                u,
                r,
                phi,
                candidate,
            },
            closed,
        )
    }

    /// Run the 18 slots of the next granule `g`; returns the final [`AttackInfo`] of granule
    /// `g − 1` (`None` for the first granule).
    pub fn granule(&mut self, sub: &GranuleSubbands) -> Option<AttackInfo> {
        let g = self.granules;
        // E-58: `max_t` starts at the granule's first slot, so the (b2) anchor stays inside
        // the granule even if no `r_t` beats the initial −1 (only possible for a NaN `r`).
        self.acc = [
            self.acc[1],
            Acc {
                max_t: self.t,
                ..Acc::EMPTY
            },
        ];
        for s in sub {
            let (m, closed) = self.slot(s);
            let cur = &mut self.acc[1];
            if m.r > cur.max_r {
                cur.max_r = m.r;
                cur.phi_at_max = m.phi;
                cur.max_t = self.t - 1;
            }
            if let Some((on, r0, phi0, j0)) = closed {
                // The onset belongs to the granule it falls in: g − 1 or g (≥ j0).
                let k = usize::from(on / 18 == g);
                debug_assert!(on / 18 + 1 >= g);
                if self.acc[k].onset.is_none() {
                    self.acc[k].onset = Some((on, r0, phi0, j0));
                }
            }
        }
        self.granules += 1;
        (g > 0).then(|| {
            let a = &self.acc[0];
            let base = 18 * (g - 1);
            let (onset, r, phi, o) = match a.onset {
                Some((on, r0, phi0, j0)) => {
                    // S-112 C116: the gate anchor back towards the first candidate (task E-96:
                    // both builds, CBR 320's default).
                    let o = on.saturating_sub(u64::from(self.gate_back)).max(j0);
                    (Some(on), r0, phi0, o)
                }
                None => (None, a.max_r.max(0.0), a.phi_at_max, a.max_t),
            };
            #[allow(unused_mut)] // S-117 lowers `pre` with `experiments`
            let (post, mut pre) = self.gate_sums(&self.u, o);
            #[allow(unused_mut)]
            let (post_hf, mut pre_hf) = if self.cfg.hf_sb > 0 {
                self.gate_sums(&self.uh, o)
            } else {
                (0.0, 0.0)
            };
            // S-117 M1·M2: other pre windows of the same onset, the smallest sum wins.
            #[cfg(feature = "experiments")]
            if self.pre_alt != 0 && onset.is_some() {
                for (lo, hi) in self.pre_alt_windows(base, o) {
                    pre = pre.min(self.ring_sum(&self.u, lo, hi));
                    if self.cfg.hf_sb > 0 {
                        pre_hf = pre_hf.min(self.ring_sum(&self.uh, lo, hi));
                    }
                }
            }
            // S-115: the gate at the onset itself, when C116 moved the anchor away from it.
            let onset_gate = match onset {
                Some(on) if on != o => {
                    let (p0, q0) = self.gate_sums(&self.u, on);
                    let (p1, q1) = if self.cfg.hf_sb > 0 {
                        self.gate_sums(&self.uh, on)
                    } else {
                        (0.0, 0.0)
                    };
                    [p0, q0, p1, q1]
                }
                _ => [post, pre, post_hf, pre_hf],
            };
            #[cfg(feature = "experiments")]
            let (band_count, band_slot) = self.band_rise(base);
            #[cfg(not(feature = "experiments"))]
            let (band_count, band_slot) = (0, 0);
            #[cfg(feature = "experiments")]
            let (sub_slot, sub_peak) = self
                .sub_rise
                .map_or((None, 0.0), |th| self.sub_rise_slot(base, th));
            #[cfg(not(feature = "experiments"))]
            let (sub_slot, sub_peak) = (None, 0.0);
            #[allow(clippy::cast_possible_truncation)] // < 18
            AttackInfo {
                band_count,
                band_slot,
                onset: onset.map(|on| (on - base) as u8),
                r,
                phi,
                anchor: o.saturating_sub(base) as u8,
                gate_post: post,
                gate_pre: pre,
                gate_post_hf: post_hf,
                gate_pre_hf: pre_hf,
                onset_gate,
                sub_slot,
                sub_peak,
            }
        })
    }

    /// S-112 C116 (design 11 §2.6.13): the (b2) gate of a granule with an onset `j*` sums
    /// its windows around `o = max(j* − k, j0)` instead of `j*` — `j0` the attack's first
    /// candidate slot (the refinement window `[j0, j0 + LOOK]` puts `j*` up to 8 slots
    /// after it, and a pre window `[o − D − N_pre, o − D)` that far on holds the attack's
    /// own rise). `k` 0 = off, `LOOK` = always `j0`. Task E-96: both builds (CBR 320's
    /// default `k` 4).
    pub fn set_gate_back(&mut self, k: u8) {
        self.gate_back = k;
    }

    /// S-117 (design 11 §2.6.16): extra (b2) pre windows for a granule with an onset —
    /// `mask` bit 0 **M1** `[w0, min(w0 + N_pre, o − D))` with `w0` the first slot of the
    /// block's own long MDCT window (the granule before), bit 1 **M2** the pre window moved
    /// half its length earlier, `[o − D − N_pre − h, o − D − h)`, `h = N_pre / 2`. The gate
    /// takes the smallest pre sum. Post window, onset, z and path unchanged. Only with
    /// `experiments`.
    #[cfg(feature = "experiments")]
    pub fn set_pre_alt(&mut self, mask: u8) {
        self.pre_alt = mask & 3;
    }

    /// S-117: the enabled extra pre windows `[lo, hi)` (global slots) of the granule starting
    /// at `base` with anchor `o`; empty windows are left out.
    #[cfg(feature = "experiments")]
    pub(crate) fn pre_alt_windows(&self, base: u64, o: u64) -> impl Iterator<Item = (u64, u64)> {
        let (n_pre, _, d) = self.cfg.gate_slots;
        let (n_pre, d) = (u64::from(n_pre), u64::from(d));
        let end = o.saturating_sub(d);
        let w0 = base.saturating_sub(18);
        let m1 = (w0, (w0 + n_pre).min(end));
        let h = n_pre / 2;
        let m2 = (end.saturating_sub(n_pre + h), end.saturating_sub(h));
        [
            (self.pre_alt & 1 != 0).then_some(m1),
            (self.pre_alt & 2 != 0).then_some(m2),
        ]
        .into_iter()
        .flatten()
        .filter(|&(lo, hi)| lo < hi)
    }

    /// S-117: `Σ_{t ∈ [lo, hi)} ring[t]`, slot-ascending (every slot is in the ring).
    #[cfg(feature = "experiments")]
    fn ring_sum(&self, ring: &[f32; U_RING], lo: u64, hi: u64) -> f32 {
        let mut sum = 0.0f32;
        for t in lo..hi {
            debug_assert!(t < self.t && self.t - t <= U_RING as u64);
            #[allow(clippy::cast_possible_truncation)] // t % 64
            {
                sum += ring[(t % U_RING as u64) as usize];
            }
        }
        sum
    }

    /// S-127: whether the C120 measure is on. Only with `experiments`.
    #[cfg(feature = "experiments")]
    pub fn sub_rise_on(&self) -> bool {
        self.sub_rise.is_some()
    }

    /// S-122 C120 (design 11 §2.6.16): turn the sub-block rise measure on — `db` (3…30) the
    /// rise of one short block's slot energy over the one before it inside the granule. Only
    /// with `experiments`.
    #[cfg(feature = "experiments")]
    pub fn set_sub_rise(&mut self, db: u8) {
        self.sub_rise = Some(libm_free_db(db));
    }

    /// C120: over the granule starting at global slot `base`, the three short-block sums
    /// `E_k = Σ_{t=6k}^{6k+5} u_t`; the first `6k` (k = 1, 2) with `E_{k−1} > 6·E_MIN` (a
    /// sounding block, the ring of what came before) and `E_k > T·E_{k−1}`. Only the granule's
    /// own slots — nothing before or after it.
    #[cfg(feature = "experiments")]
    /// Also returns the largest ratio `E_k / E_{k−1}` over the sounding `k` (S-127, 0 if none).
    fn sub_rise_slot(&self, base: u64, th: f32) -> (Option<u8>, f32) {
        let e = |k: u64| self.ring_sum(&self.u, base + 6 * k, base + 6 * k + 6);
        let mut prev = e(0);
        let (mut slot, mut peak) = (None, 0.0f32);
        for k in 1..3u64 {
            let cur = e(k);
            if prev > 6.0 * E_MIN {
                peak = peak.max(cur / prev);
                if slot.is_none() && cur > th * prev {
                    #[allow(clippy::cast_possible_truncation)] // 6 or 12
                    {
                        slot = Some(6 * k as u8);
                    }
                }
            }
            prev = cur;
        }
        (slot, peak)
    }

    /// S-99 C103 (design 14 §2.4.16): turn the band-rise measure on — each band group's
    /// short-window energy (`BAND_POST` slots) against its own mean over the (b2) pre window
    /// before it; `db` the rise threshold (1…40 dB). Only with `experiments`.
    #[cfg(feature = "experiments")]
    pub fn set_band_rise(&mut self, db: u8) {
        let lin = libm_free_db(db);
        self.band = Some((lin, [[0.0; BAND_GROUPS]; U_RING]));
    }

    /// C103: `(count, slot)` — over the slots `t` of the granule starting at global slot
    /// `base`, the most groups `b` with `P_b(t) > T·Q_b(t)` and `P_b(t) ≥ BAND_SHARE·ΣP(t)`,
    /// where `P_b(t)` is the mean of `[t, t + BAND_POST)` and `Q_b(t)` the mean of the (b2)
    /// pre window `[t − D − N_pre, t − D)` (a silent `Q_b` counts when `P_b > 0`); the first
    /// slot on ties. Called when the next granule is complete (`t + BAND_POST` is in).
    #[cfg(feature = "experiments")]
    fn band_rise(&self, base: u64) -> (u8, u8) {
        let Some((th, ring)) = &self.band else {
            return (0, 0);
        };
        let (n_pre, _, gap) = self.cfg.gate_slots;
        let at = |t: u64| {
            #[allow(clippy::cast_possible_truncation)] // t % 64
            &ring[(t % U_RING as u64) as usize]
        };
        let mut best = (0u8, 0u8);
        for j in 0..18u64 {
            let t = base + j;
            let mut post = [0.0f32; BAND_GROUPS];
            for slot in t..t + BAND_POST {
                for (p, v) in post.iter_mut().zip(at(slot)) {
                    *p += v;
                }
            }
            let mut pre = [0.0f32; BAND_GROUPS];
            let hi = t.saturating_sub(u64::from(gap));
            let lo = t.saturating_sub(u64::from(gap) + u64::from(n_pre));
            for slot in lo..hi {
                for (p, v) in pre.iter_mut().zip(at(slot)) {
                    *p += v;
                }
            }
            let total: f32 = post.iter().sum();
            #[allow(clippy::cast_precision_loss)] // small counts
            let (wp, wq) = (BAND_POST as f32, (hi - lo).max(1) as f32);
            let mut count = 0u8;
            for b in 0..BAND_GROUPS {
                let p = post[b] / wp;
                let q = pre[b] / wq;
                if post[b] > 0.0 && post[b] >= BAND_SHARE * total && p > th * q {
                    count += 1;
                }
            }
            #[allow(clippy::cast_possible_truncation)] // < 18
            if count > best.0 {
                best = (count, j as u8);
            }
        }
        best
    }

    /// (b2) window sums around the global slot `o` (11 §2.6.2), slot-ascending: `post` over
    /// `[o, o + N_post)`, `pre` over `[o − D − N_pre, o − D)`; slots before the stream are 0.
    /// Called when granule `⌊o/18⌋ + 1` is complete, so every slot is in the ring.
    fn gate_sums(&self, ring: &[f32; U_RING], o: u64) -> (f32, f32) {
        let (n_pre, n_post, d) = self.cfg.gate_slots;
        let at = |t: u64| {
            debug_assert!(t < self.t && self.t - t <= U_RING as u64);
            #[allow(clippy::cast_possible_truncation)] // t % 64
            ring[(t % U_RING as u64) as usize]
        };
        let mut post = 0.0f32;
        for t in o..o + u64::from(n_post) {
            post += at(t);
        }
        let mut pre = 0.0f32;
        let hi = o.saturating_sub(u64::from(d));
        let lo = o.saturating_sub(u64::from(d) + u64::from(n_pre));
        for t in lo..hi {
            pre += at(t);
        }
        (post, pre)
    }
}
