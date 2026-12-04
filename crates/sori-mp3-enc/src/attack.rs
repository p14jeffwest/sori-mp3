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
    /// First onset slot (global) assigned to this granule, with `r*`, `φ*` of its group.
    onset: Option<(u64, f32, f32)>,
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

/// Detector state of one channel (design 11 §2.2).
#[derive(Debug, Clone)]
pub struct Detector {
    cfg: DetectorConfig,
    /// `u_t` of the last [`U_RING`] slots, slot `t` at `t % U_RING`.
    u: [f32; U_RING],
    /// C29: `Σ_{s ≥ hf_sb} S_s[t]²` of the same slots (all 0 when `hf_sb = 0`).
    uh: [f32; U_RING],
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
    /// and, when a refinement window closes, the refined onset `(slot, r_{j0}, φ_{j0})`.
    #[allow(clippy::many_single_char_names)] // design 11 §2.2 names
    #[allow(clippy::too_many_lines)] // one slot of 11 §2.2–§2.3 with the C29 high-band sum
    pub fn slot(&mut self, s: &[f32; 32]) -> (SlotMeasure, Option<(u64, f32, f32)>) {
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
                closed = Some((onset, g.r0, g.phi0));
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
            if let Some((on, r0, phi0)) = closed {
                // The onset belongs to the granule it falls in: g − 1 or g (≥ j0).
                let k = usize::from(on / 18 == g);
                debug_assert!(on / 18 + 1 >= g);
                if self.acc[k].onset.is_none() {
                    self.acc[k].onset = Some((on, r0, phi0));
                }
            }
        }
        self.granules += 1;
        (g > 0).then(|| {
            let a = &self.acc[0];
            let base = 18 * (g - 1);
            let (onset, r, phi, o) = match a.onset {
                Some((on, r0, phi0)) => (Some(on), r0, phi0, on),
                None => (None, a.max_r.max(0.0), a.phi_at_max, a.max_t),
            };
            let (post, pre) = self.gate_sums(&self.u, o);
            let (post_hf, pre_hf) = if self.cfg.hf_sb > 0 {
                self.gate_sums(&self.uh, o)
            } else {
                (0.0, 0.0)
            };
            #[allow(clippy::cast_possible_truncation)] // < 18
            AttackInfo {
                onset: onset.map(|on| (on - base) as u8),
                r,
                phi,
                anchor: (o - base) as u8,
                gate_post: post,
                gate_pre: pre,
                gate_post_hf: post_hf,
                gate_pre_hf: pre_hf,
            }
        })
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
