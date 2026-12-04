//! ABR — the slow λ control of design 17 §3 on the default (`Gain`) path (§10.7; task
//! E-11c, D-0264 ⑤·D-0270 ③).
//!
//! The stream is a VBR stream (§10.5 `vbr_frame`, Xing + TOC) whose noise target `L_f` is
//! set before each frame by a pure integral of the log-λ error:
//!
//! - frames `0..8`: CBR at the smallest table index at or above the target (`i_cbr`); each
//!   coded granule/channel gives `L_eq = 384·(gg − gg_0(M))` (§10.7 ★ — the scale whose `gg0`
//!   is the gain CBR settled on). `L_0` = their median (silent units left out). Task E-86
//!   (D-0440): the window counts the CBR frames that gave a sample — silent frames neither
//!   count nor hold `i_cbr` (they take the smallest index that holds them) — so a silent
//!   lead-in does not leave `L_0` to the onset frame alone, whose first granule's mask,
//!   remembered from the silence, gives `gg0 = 0` and a sample tens of thousands too high;
//! - then `L_f = L_0 + round(1024·K·A_f / 65536)`, `K = 1/32`, and the frame is a VBR frame at
//!   `2^{L_f/1024}`;
//! - after an **active** frame (§3.3 — not one that fits the `i_min` slots even at
//!   `L_min = L_0 − 6144`): `e = clamp((8N − R_t)/R_t, −1, 8N(i_max)/R_t − 1)` (the upper
//!   bound is the natural limit of §10.7, 17 §9 ⑩), `A ← clamp(A + round(65536·e), ±A_max)`.
//!
//! Everything is integer arithmetic on bytes, rates and samples per frame (`R_t·fs =
//! 1000·kbps·spf`), rounding half away from zero — deterministic (D-0012). No PE anywhere
//! (D-0030): the error is the frame's real byte count.

use alloc::vec::Vec;
use sori_mp3_core::FrameHeader;

/// `1024·K` of the default `K = 1/32` (design 17 §3.2).
pub const K_1024: u16 = 32;
/// Clamp of `|L − L_0|` (±6 octaves, design 17 §3.2).
pub const L_SPAN: i32 = 6144;
/// The accumulator is `L − L_0` in Q16 (task E-34): `A_L = 1024·K·A` of design 17 §3.2, so the
/// clamp `±A_max` is `±6144·65536` whatever `K` is, and `K` may change from frame to frame
/// (the start schedule) without moving `L`. With a constant `K = 1/32` every value is 32
/// times the E-11c accumulator — the same `L`, the same clamps, the same bytes.
const A_L_MAX: i64 = L_SPAN as i64 * Q16;
/// `e = 1` in Q16.
const Q16: i64 = 65_536;
/// CBR frames before the control starts (design 17 §3.4, D-0064 ⑧).
pub const LAMBDA0_FRAMES: u16 = 8;
/// `L` per `global_gain` step (design 17 §10.5: noise `∝ 2^{3e/8}` → one gain step = 384).
pub const L_PER_GG: i32 = 384;

/// Diagnosis knobs of the ABR control (task E-34, D-0280 ③; design 17 §3.2·§3.4). The
/// default is the E-11c control: `K = 1/32`, λ₀ from 8 CBR frames, no start schedule.
///
/// - `k_1024`: `1024·K` (32 = `1/32`; 16 / 64 / 128 = `1/64`, `1/16`, `1/8`), 1…1024;
/// - `lambda0_frames`: the λ₀ CBR frames (design 17 §3.4's 8), 1…1024;
/// - `boost_frames` `N` and `boost_gain` `m`: the gain of the `j`-th controlled active frame
///   is `K·(1 + (m − 1)·max(0, N − j)/N)` — `m·K` at the first, falling linearly to `K` at
///   the `N`-th (`N = 0`: no schedule; `m` 1…64).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbrKnobs {
    /// `1024·K`.
    pub k_1024: u16,
    /// λ₀ CBR frames.
    pub lambda0_frames: u16,
    /// Start schedule length `N` (active frames; 0 = off).
    pub boost_frames: u16,
    /// Start gain multiplier `m`.
    pub boost_gain: u8,
}

impl AbrKnobs {
    /// The E-11c control.
    pub const DEFAULT: Self = Self {
        k_1024: K_1024,
        lambda0_frames: LAMBDA0_FRAMES,
        boost_frames: 0,
        boost_gain: 1,
    };

    /// All values in range.
    #[cfg(any(test, feature = "experiments"))]
    pub const fn valid(self) -> bool {
        self.k_1024 >= 1
            && self.k_1024 <= 1024
            && self.lambda0_frames >= 1
            && self.lambda0_frames <= 1024
            && self.boost_gain >= 1
            && self.boost_gain <= 64
    }
}

impl Default for AbrKnobs {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// `⌊target⌋_tab` (design 17 §10.1): the largest table bitrate at or below `target` — of
/// the MPEG-1 table (32…320), of the LSF 8/16/24 below 32 — the segment key `R_sel` of an
/// ABR stream (task E-11c). Targets below 8 give 8, above 320 give 320 (refused by the
/// convergence check anyway).
pub const fn seg_kbps(target: u16) -> u16 {
    const MPEG1: [u16; 14] = [
        32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ];
    const LSF_LOW: [u16; 3] = [8, 16, 24];
    if target < 32 {
        let mut k = LSF_LOW[0];
        let mut i = 0;
        while i < LSF_LOW.len() {
            if LSF_LOW[i] <= target {
                k = LSF_LOW[i];
            }
            i += 1;
        }
        return k;
    }
    let mut k = MPEG1[0];
    let mut i = 0;
    while i < MPEG1.len() {
        if MPEG1[i] <= target {
            k = MPEG1[i];
        }
        i += 1;
    }
    k
}

/// Task E-39 (D-0291 ③, ES knob `Overrides::abr_inherit_segment`): the CBR rate whose
/// default bundle an ABR target `N` inherits — the nearest of the bundled rates {96, 128,
/// 160, 192, 256}, a tie going to the lower one:
///
/// | `N` (kbit/s)  | rate |
/// |---------------|------|
/// | ≤ 112         | 96   |
/// | 113 ..= 144   | 128  |
/// | 145 ..= 176   | 160  |
/// | 177 ..= 224   | 192  |
/// | ≥ 225         | 256  |
///
/// (A target below 96 maps to 96; its stream — the LSF half rate at ≤ 64 stereo, else
/// 44.1/48 kHz — holds none of the 96 bundle's 32 kHz rows, so nothing is filled there.)
/// Task E-42: both builds (the ABR 96·192 segment keys on it; since task E-46 the segment
/// also needs the target itself ≥ 96, so a target below 96 takes neither the inheritance
/// nor w4).
pub const fn inherit_kbps(target: u16) -> u16 {
    const RATES: [u16; 5] = [96, 128, 160, 192, 256];
    let mut best = RATES[0];
    let mut i = 1;
    while i < RATES.len() {
        // Strictly nearer only: a tie keeps the lower rate found first.
        if RATES[i].abs_diff(target) < best.abs_diff(target) {
            best = RATES[i];
        }
        i += 1;
    }
    best
}

/// Task E-41 ① (D-0306 ②): the cells of the C51 inheritance
/// ([`crate::Overrides::abr_inherit_segment`]) that `Overrides::abr_inherit_exclude` can
/// leave out — each a group of fields the CBR fill sets on the inherited rate:
///
/// | bit | cell | field(s) | inherited at |
/// |---|---|---|---|
/// | [`C39`](inherit_cell::C39) | C39 | `gg_shift` | 128 (d33pg), 160 (C39·C41), 192 (dhgr) |
/// | [`C41`](inherit_cell::C41) | C41 | `ath_shape` | 160 (`HfCap`), 192 (dhgr), 256 (`CMpA`) |
/// | [`C40`](inherit_cell::C40) | C40 | `energy_match` | 128 |
/// | [`PA2`](inherit_cell::PA2) | Ⓟ+a2 | `tonality`, `pm_cap` | 128 |
/// | [`C33`](inherit_cell::C33) | C33 | the 128 lowpass (`EncoderConfig::lowpass_hz`) | 128 |
/// | [`G0`](inherit_cell::G0) | g0 | `hf_cap_attack_guard` | 192 |
/// | [`ATH`](inherit_cell::ATH) | ATH −12 | `ath_offset_db` | 256 (`CMpA`) |
/// | [`MS`](inherit_cell::MS) | M/S | `ms_stereo` | 256 (`CMpA`); S2 where `⌊N⌋_tab` ≠ the rate |
/// | [`REST`](inherit_cell::REST) | the rest | every other filled field (B4·C29·S2 rows, the 32 kHz band) | where `⌊N⌋_tab` and the rate differ |
///
/// At `N` = 128 the inherited cells are C39·C40·Ⓟ+a2·C33, at `N` = 160 C39·C41 (the B4 row
/// is the same on both keys). Excluding [`ALL`](inherit_cell::ALL) gives the knob-off bytes.
#[cfg_attr(not(feature = "experiments"), allow(dead_code))]
pub mod inherit_cell {
    /// C39 (`gg_shift`).
    pub const C39: u16 = 1 << 0;
    /// C41 (`ath_shape`).
    pub const C41: u16 = 1 << 1;
    /// C40 (`energy_match`).
    pub const C40: u16 = 1 << 2;
    /// Ⓟ+a2 (`tonality`, `pm_cap`).
    pub const PA2: u16 = 1 << 3;
    /// C33 (the 128 segment's lowpass).
    pub const C33: u16 = 1 << 4;
    /// g0 (`hf_cap_attack_guard`).
    pub const G0: u16 = 1 << 5;
    /// `ath_offset_db`.
    pub const ATH: u16 = 1 << 6;
    /// `ms_stereo`.
    pub const MS: u16 = 1 << 7;
    /// Every other filled field.
    pub const REST: u16 = 1 << 8;
    /// Every cell.
    pub const ALL: u16 = (1 << 9) - 1;
    /// Names for the measurement tools (`c39`, `c41`, `c40`, `pa2`, `c33`, `g0`, `ath`,
    /// `ms`, `rest`, `all`), comma-separated; `None` on an unknown name.
    pub fn parse(s: &str) -> Option<u16> {
        let mut m = 0;
        for w in s.split(',').map(str::trim).filter(|w| !w.is_empty()) {
            m |= match w {
                "c39" => C39,
                "c41" => C41,
                "c40" => C40,
                "pa2" => PA2,
                "c33" => C33,
                "g0" => G0,
                "ath" => ATH,
                "ms" => MS,
                "rest" => REST,
                "all" => ALL,
                _ => return None,
            };
        }
        Some(m)
    }
}

/// Task E-45 (a)·(c) (D-0308): the 17 §10.3 resets an inheriting ABR stream may keep
/// (`Overrides::abr_keep_reset`) — the values the CBR fill of the inherited rate sets and
/// VBR/ABR resets:
///
/// | bit | reset | field | CBR value kept (stereo, 44.1/48 kHz) | acts on |
/// |---|---|---|---|---|
/// | [`R3`](keep_reset::R3) | SHORT draw | `short_reservoir_draw` → `Config::short_draw` | r3 `Rule` at 128·160, C46 at 192, r3 at 256 | the λ₀ CBR frames only (an outer-layer rule; the VBR frames code at `L_f`) — so it is also counterfactual (c) |
/// | [`S2`](keep_reset::S2) | S2's split | `gain_ms_split` | `AudibleCapped` at 64–192 | every frame's M/S plan |
///
/// Mono streams and rates without the fill keep nothing (the CBR value is the default).
#[cfg_attr(not(feature = "experiments"), allow(dead_code))]
pub mod keep_reset {
    /// Keep the SHORT draw (r3/C46).
    pub const R3: u8 = 1 << 0;
    /// Keep S2's budget split.
    pub const S2: u8 = 1 << 1;
    /// Both.
    pub const ALL: u8 = R3 | S2;
}

/// Frame length at index `i` of `h`'s version and rate, no padding.
fn len_at(h: &FrameHeader, i: u8) -> u64 {
    crate::vbr::frame_len_at(h, i) as u64
}

/// The convergence condition of design 17 §3.3: `8·N(i_min) ≤ R_t ≤ 8·N(i_max)` on the
/// stream's version and rate (`h` any header of the stream), as `8·N·fs` against
/// `1000·kbps·spf`.
pub fn target_ok(h: &FrameHeader, kbps: u16) -> bool {
    let fs = u64::from(h.sample_rate_hz());
    let rt = 1000 * u64::from(kbps) * u64::from(h.samples_per_frame());
    let lo = 8 * len_at(h, crate::vbr::I_MIN) * fs;
    let hi = 8 * len_at(h, crate::vbr::I_MAX) * fs;
    kbps > 0 && lo <= rt && rt <= hi
}

/// `round(num/den)`, half away from zero (`den > 0`).
const fn div_round(num: i64, den: i64) -> i64 {
    let q = (2 * num.abs() + den) / (2 * den);
    if num < 0 {
        -q
    } else {
        q
    }
}

/// Median of `v` (sorted in place; the lower middle for an even count — integers, so the
/// order is total and fixed).
fn median(v: &mut [i32]) -> i32 {
    crate::sort::insertion_by(v, |a, b| a < b);
    v[(v.len() - 1) / 2]
}

/// One coded ABR frame — the controller's trace (tests; with `experiments`, the hook
/// [`crate::Encoder::abr_trace`] of task E-34).
#[cfg(any(test, feature = "experiments"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbrRec {
    /// `L_f` (`None` in the λ₀ CBR frames).
    pub l: Option<i32>,
    /// Frame bytes.
    pub len: u32,
    /// Bitrate index of the frame.
    pub index: u8,
    /// Entered the integral (design 17 §3.3).
    pub active: bool,
    /// The accumulator update hit `±A_max`.
    pub clamped: bool,
}

/// One CBR-coded unit's λ₀ sample `L_eq = 384·(gg − gg_0(M))` (design 17 §10.7 ★) — the
/// hook [`crate::Encoder::leq_trace`] of task E-34.
#[cfg(feature = "experiments")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeqRec {
    /// Audio frame (0-based, the Info tag frame not counted).
    pub frame: u32,
    /// `L_eq`.
    pub l_eq: i32,
}

/// What the stream coder does with the next frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbrStep {
    /// A λ₀ CBR frame at this bitrate index.
    Cbr(u8),
    /// A VBR frame at noise target `L_f` (with `L_min` for the activity test).
    Vbr {
        /// `L_f`.
        l: i32,
        /// `L_min = L_0 − 6144`.
        l_min: i32,
    },
}

/// ABR controller state (design 17 §3.2, §6: the accumulator, `L_0`, the λ₀ samples).
#[derive(Debug, Clone)]
pub struct AbrState {
    /// `R_t·fs` = `1000·kbps·spf` (bits per frame times the sample rate).
    rt_fs: i64,
    /// Sample rate.
    fs: i64,
    /// Upper clamp of the Q16 error: `round(65536·(8N(i_max)/R_t − 1))`.
    e_hi: i64,
    /// λ₀ CBR index (`i_cbr`).
    i_cbr: u8,
    /// Gain, λ₀ window and start schedule (E-34; default = E-11c).
    knobs: AbrKnobs,
    /// `L_0`, once known.
    l0: Option<i32>,
    /// λ₀ samples `L_eq` (at most 4 per frame).
    leq: Vec<i32>,
    /// Q16 accumulator `A_L = L − L_0` (see [`A_L_MAX`]).
    acc: i64,
    /// Frames controlled so far (λ₀ frames included).
    frames: u64,
    /// λ₀ CBR frames that gave a sample (task E-86: the λ₀ window counts these only).
    lambda0_seen: u64,
    /// Active VBR frames since the control started (the start schedule's `j`).
    controlled: u64,
    /// Active frames and their bytes.
    pub active_frames: u64,
    /// See [`Self::active_frames`].
    pub active_bytes: u64,
    /// Frames whose accumulator update hit `±A_max`.
    pub clamped: u64,
    /// Keep [`Self::log`] (always in tests; with `experiments` when asked, task E-34).
    #[cfg(any(test, feature = "experiments"))]
    pub(crate) trace: bool,
    /// Per frame (tests, E-34 hook).
    #[cfg(any(test, feature = "experiments"))]
    pub(crate) log: Vec<AbrRec>,
    /// Task E-41 ② (`Overrides::abr_cbr_budget`): every frame is a λ₀ CBR frame at `i_cbr`
    /// (the controller still records, `L_0` is never used).
    #[cfg(feature = "experiments")]
    pub(crate) cbr_only: bool,
    /// Task E-45 G1 (`Overrides::abr_guard_head`): `M`, the frames after the λ₀ window whose
    /// index is held at `i_cbr` or above (0 = off).
    #[cfg(feature = "experiments")]
    pub(crate) guard_head: u16,
    /// Task E-45 G3 (`Overrides::abr_guard_emin`): `e_min` in Q16 — the running active rate's
    /// floor below the target inside the boost window (0 = off).
    #[cfg(feature = "experiments")]
    pub(crate) guard_emin: i64,
}

impl AbrState {
    /// Controller for target `kbps` on the stream of header `h` (the target passed
    /// [`target_ok`]) with the E-11c control.
    #[cfg(test)]
    pub fn new(h: &FrameHeader, kbps: u16) -> Self {
        Self::with_knobs(h, kbps, AbrKnobs::DEFAULT)
    }

    /// Controller for target `kbps` on the stream of header `h` with `knobs` (valid).
    pub fn with_knobs(h: &FrameHeader, kbps: u16, knobs: AbrKnobs) -> Self {
        let fs = i64::from(h.sample_rate_hz());
        let rt_fs = 1000 * i64::from(kbps) * i64::from(h.samples_per_frame());
        #[allow(clippy::cast_possible_wrap)] // a frame is < 2^16 bytes
        let n_max = len_at(h, crate::vbr::I_MAX) as i64;
        let e_hi = div_round(Q16 * (8 * n_max * fs - rt_fs), rt_fs);
        let i_cbr = (crate::vbr::I_MIN..=crate::vbr::I_MAX)
            .find(|&i| {
                FrameHeader {
                    bitrate_index: i,
                    ..*h
                }
                .bitrate_kbps()
                .is_some_and(|k| k >= kbps)
            })
            .unwrap_or(crate::vbr::I_MAX);
        Self {
            rt_fs,
            fs,
            e_hi,
            i_cbr,
            knobs,
            l0: None,
            // λ₀ frames × 2 granules × 2 channels, plus one more frame when all are silent.
            leq: Vec::with_capacity(4 * usize::from(knobs.lambda0_frames) + 4),
            acc: 0,
            frames: 0,
            lambda0_seen: 0,
            controlled: 0,
            active_frames: 0,
            active_bytes: 0,
            clamped: 0,
            #[cfg(any(test, feature = "experiments"))]
            trace: cfg!(test),
            #[cfg(any(test, feature = "experiments"))]
            log: Vec::new(),
            #[cfg(feature = "experiments")]
            cbr_only: false,
            #[cfg(feature = "experiments")]
            guard_head: 0,
            #[cfg(feature = "experiments")]
            guard_emin: 0,
        }
    }

    /// Task E-45 G1/G3: the head guard's `M` and the boost window's rate floor `e_min` in
    /// percent (0 = off each).
    #[cfg(feature = "experiments")]
    pub(crate) fn set_guards(&mut self, head: u8, emin_pct: u8) {
        self.guard_head = u16::from(head);
        self.guard_emin = Q16 * i64::from(emin_pct) / 100;
    }

    /// Task E-45 G3: the running active rate is below `(1 − e_min)·R_t`.
    #[cfg(feature = "experiments")]
    fn below_floor(&self) -> bool {
        #[allow(clippy::cast_possible_wrap)] // byte and frame counts < 2^40
        let (b, n) = (self.active_bytes as i64, self.active_frames as i64);
        // 8·B·fs/(n·R_t·fs) < 1 − e_min/Q16, in integers.
        8 * b * self.fs * Q16 < (Q16 - self.guard_emin) * n * self.rt_fs
    }

    /// Task E-45 G1: the bitrate index floor `i_cbr` of the next frame while it is one of the
    /// stream's first `W + M` frames (`W` the λ₀ frames), `None` otherwise or with the guard
    /// off. The condition is the frame number only (D-0030).
    #[cfg(feature = "experiments")]
    pub fn floor_index(&self) -> Option<u8> {
        let end = u64::from(self.knobs.lambda0_frames) + u64::from(self.guard_head);
        (self.guard_head > 0 && self.frames < end).then_some(self.i_cbr)
    }

    /// Task E-41 ②′ (`Overrides::abr_target_permille`): the control's target `R_t` (and
    /// with it the error's upper clamp) scaled by `p/1000` — the bitrate steps, `i_cbr`,
    /// the fills and the tag keep `N`. `p = 1000` is the E-11c control.
    #[cfg(feature = "experiments")]
    pub(crate) fn scale_target(&mut self, h: &FrameHeader, kbps: u16, p: u16) {
        self.rt_fs = i64::from(kbps) * i64::from(h.samples_per_frame()) * i64::from(p);
        #[allow(clippy::cast_possible_wrap)] // a frame is < 2^16 bytes
        let n_max = len_at(h, crate::vbr::I_MAX) as i64;
        self.e_hi = div_round(Q16 * (8 * n_max * self.fs - self.rt_fs), self.rt_fs);
    }

    /// `L_0`, once the λ₀ frames have given it.
    #[cfg(any(test, feature = "experiments"))]
    pub fn l0(&self) -> Option<i32> {
        self.l0
    }

    /// The next frame's step (design 17 §10.7 `abr_frame`).
    pub fn step(&self) -> AbrStep {
        #[cfg(feature = "experiments")]
        if self.cbr_only {
            return AbrStep::Cbr(self.i_cbr);
        }
        match self.l0 {
            None => AbrStep::Cbr(self.i_cbr),
            Some(l0) => {
                #[allow(clippy::cast_possible_truncation)] // |A_L/65536| ≤ 6144
                let d = div_round(self.acc, Q16) as i32;
                AbrStep::Vbr {
                    l: l0 + d,
                    l_min: l0 - L_SPAN,
                }
            }
        }
    }

    /// After the frame of `step` (bitrate index `index`, `len` bytes): [`Self::after_cbr`]
    /// with its samples `leq`, or [`Self::after_vbr`] with its activity.
    pub fn after(&mut self, step: AbrStep, leq: &[i32], active: bool, index: u8, len: usize) {
        match step {
            AbrStep::Cbr(_) => self.after_cbr(leq, index, len),
            AbrStep::Vbr { l, .. } => self.after_vbr(l, active, index, len),
        }
    }

    /// After a λ₀ CBR frame: its `L_eq` samples (`leq`, silent units already left out) and
    /// its length. The frame is active when it has a sample.
    pub fn after_cbr(&mut self, leq: &[i32], index: u8, len: usize) {
        self.leq.extend_from_slice(leq);
        self.lambda0_seen += u64::from(!leq.is_empty());
        self.update(!leq.is_empty(), index, len, None);
        if self.lambda0_seen >= u64::from(self.knobs.lambda0_frames) {
            self.l0 = Some(median(&mut self.leq));
            self.leq = Vec::new();
        }
    }

    /// After a VBR frame at `l` of `len` bytes; `active` per design 17 §3.3.
    pub fn after_vbr(&mut self, l: i32, active: bool, index: u8, len: usize) {
        self.update(active, index, len, Some(l));
    }

    /// `1024·K_j·e` in Q16 for the `j`-th controlled active frame (E-34 start schedule;
    /// with no schedule `1024·K·e` exactly).
    fn gain_step(&self, e: i64) -> i64 {
        let k = i64::from(self.knobs.k_1024);
        let n = u64::from(self.knobs.boost_frames);
        if n == 0 || self.controlled >= n {
            return k * e;
        }
        #[allow(clippy::cast_possible_wrap)] // < 2^16
        let (n, left) = (n as i64, (n - self.controlled) as i64);
        let m = i64::from(self.knobs.boost_gain);
        div_round(k * e * (n + (m - 1) * left), n)
    }

    #[cfg_attr(not(any(test, feature = "experiments")), allow(unused_variables))]
    fn update(&mut self, active: bool, index: u8, len: usize, l: Option<i32>) {
        self.frames += 1;
        let hit = active && {
            self.active_frames += 1;
            self.active_bytes += len as u64;
            #[allow(clippy::cast_possible_wrap)] // < 2^16
            let n = len as i64;
            let e =
                div_round(Q16 * (8 * n * self.fs - self.rt_fs), self.rt_fs).clamp(-Q16, self.e_hi);
            // Task E-45 G3: inside the boost window, while the running active rate (λ₀
            // frames included, this frame too) is more than `e_min` below the target, a
            // controlled frame cannot raise `L` (its error enters as `min(e, 0)`) — a floor
            // on the head's rate error, frame counts and bytes only (D-0030).
            #[cfg(feature = "experiments")]
            let e = if self.guard_emin > 0
                && l.is_some()
                && self.controlled < u64::from(self.knobs.boost_frames)
                && self.below_floor()
            {
                e.min(0)
            } else {
                e
            };
            let a = self.acc + self.gain_step(e);
            self.acc = a.clamp(-A_L_MAX, A_L_MAX);
            if l.is_some() {
                self.controlled += 1;
            }
            a.abs() > A_L_MAX
        };
        self.clamped += u64::from(hit);
        #[cfg(any(test, feature = "experiments"))]
        if self.trace {
            #[allow(clippy::cast_possible_truncation)] // < 2^16
            self.log.push(AbrRec {
                l,
                len: len as u32,
                index,
                active,
                clamped: hit,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(fs: u32, ch: u8) -> FrameHeader {
        crate::encoder::Config::new(ch, fs, 32).unwrap().header
    }

    #[test]
    fn seg_is_floor_of_table() {
        for (t, k) in [
            (8u16, 8u16),
            (15, 8),
            (24, 24),
            (31, 24),
            (32, 32),
            (63, 56),
            (64, 64),
            (95, 80),
            (96, 96),
            (127, 112),
            (128, 128),
            (150, 128),
            (191, 160),
            (192, 192),
            (319, 256),
            (320, 320),
            (400, 320),
            (1, 8),
        ] {
            assert_eq!(seg_kbps(t), k, "{t}");
        }
    }

    #[test]
    fn convergence_condition() {
        let h = header(44_100, 2);
        // 8·N(1) = 832 ≤ R_t(32) = 835.9; R_t(320) = 8359.2 > 8·N(14) = 8352.
        assert!(target_ok(&h, 32));
        assert!(!target_ok(&h, 31));
        assert!(target_ok(&h, 319));
        assert!(!target_ok(&h, 320));
        let h = header(48_000, 2);
        assert!(target_ok(&h, 320) && target_ok(&h, 32) && !target_ok(&h, 321));
        let h = header(22_050, 2);
        assert!(target_ok(&h, 8) && target_ok(&h, 159) && !target_ok(&h, 7));
    }

    #[test]
    fn rounding_is_half_away_from_zero() {
        assert_eq!(div_round(3, 2), 2);
        assert_eq!(div_round(-3, 2), -2);
        assert_eq!(div_round(1, 4), 0);
        assert_eq!(div_round(-1, 4), 0);
        assert_eq!(div_round(2047, 2048), 1);
        assert_eq!(div_round(1023, 2048), 0);
        assert_eq!(div_round(1024, 2048), 1);
        assert_eq!(div_round(-1024, 2048), -1);
    }

    /// λ₀: CBR frames at the smallest index ≥ target until eight of them gave samples,
    /// `L_0` the median of the samples; silent CBR frames do not count (task E-86).
    #[test]
    fn lambda0_from_cbr_frames() {
        let h = header(44_100, 2);
        let mut a = AbrState::new(&h, 100);
        assert_eq!(a.step(), AbrStep::Cbr(8)); // 112 kbps
        for f in 0..10 {
            assert_eq!(a.step(), AbrStep::Cbr(8));
            let s: &[i32] = if f < 2 { &[] } else { &[f * 10, -f * 10] };
            a.after_cbr(s, 8, 365);
            assert_eq!(a.l0().is_some(), f == 9, "{f}");
        }
        // Samples ±20…±90: 16 values, lower middle of the sorted list = −20.
        assert_eq!(a.l0(), Some(-20));
        // Task E-86: a silent lead-in, then one onset frame whose samples are far off (the
        // mask remembered from the silence, `gg0 = 0`) — eight frames of content decide.
        let mut c = AbrState::new(&h, 100);
        for _ in 0..30 {
            c.after_cbr(&[], 8, 104);
        }
        c.after_cbr(&[69_504, 67_200], 8, 365);
        assert_eq!(c.l0(), None);
        for f in 0..7 {
            c.after_cbr(&[384 * f, -384], 8, 365);
        }
        // Seven −384, then 0, 384 … 2304, 67 200, 69 504: the lower middle is 0.
        assert_eq!(c.l0(), Some(0));
        let mut b = AbrState::new(&h, 100);
        for _ in 0..9 {
            b.after_cbr(&[], 8, 365);
        }
        assert_eq!(b.l0(), None);
        for f in 0..8 {
            assert_eq!(b.l0(), None, "{f}");
            b.after_cbr(&[500], 8, 365);
        }
        assert_eq!(b.l0(), Some(500));
        assert_eq!(b.active_frames, 8);
    }

    /// The integral: a frame on target leaves `L`; a frame 2048/65536 over raises it by one
    /// (no dead band — the Q16 accumulator); inactive frames change nothing; the clamp.
    #[test]
    fn integral_and_clamp() {
        let h = header(48_000, 2);
        // 48 kHz, 128 kbps: R_t = 3072 bits = 384 bytes exactly.
        let mut a = AbrState::new(&h, 128);
        for _ in 0..8 {
            a.after_cbr(&[0], 9, 384);
        }
        assert_eq!(a.step(), AbrStep::Vbr { l: 0, l_min: -6144 });
        a.after_vbr(0, true, 9, 384);
        assert_eq!(a.step(), AbrStep::Vbr { l: 0, l_min: -6144 });
        // 3 bytes over = e 1/128 = 512 in Q16: four such frames = 2048 = one L step.
        for _ in 0..4 {
            a.after_vbr(0, true, 9, 387);
        }
        assert_eq!(a.step(), AbrStep::Vbr { l: 1, l_min: -6144 });
        a.after_vbr(1, false, 9, 1);
        assert_eq!(a.step(), AbrStep::Vbr { l: 1, l_min: -6144 });
        assert_eq!(a.clamped, 0);
        // The upper error bound: 8N(i_max)/R_t − 1 = 7680/3072 − 1 = 1.5.
        assert_eq!(a.e_hi, 98_304);
        for _ in 0..200 {
            a.after_vbr(0, true, 9, 960);
        }
        assert_eq!(
            a.step(),
            AbrStep::Vbr {
                l: 6144,
                l_min: -6144
            }
        );
        assert!(a.clamped > 0);
        // The lower bound e = −1.
        let mut b = AbrState::new(&h, 128);
        for _ in 0..8 {
            b.after_cbr(&[0], 9, 384);
        }
        b.after_vbr(0, true, 9, 0);
        assert_eq!(b.acc, -32 * 65_536);
    }

    /// E-34 knobs: `K` scales the step, the start schedule falls linearly from `m·K` to `K`
    /// over `N` controlled active frames (λ₀ frames and inactive frames do not count), the
    /// λ₀ window moves `L_0`'s frame.
    #[test]
    #[allow(clippy::many_single_char_names)]
    fn knobs_gain_schedule_window() {
        let h = header(48_000, 2);
        let run = |kn: AbrKnobs| {
            let mut a = AbrState::with_knobs(&h, 128, kn);
            for _ in 0..kn.lambda0_frames {
                assert!(matches!(a.step(), AbrStep::Cbr(_)));
                a.after_cbr(&[0], 9, 384);
            }
            a.after_vbr(0, false, 9, 1);
            // 3 bytes over: e = 512 in Q16.
            for _ in 0..5 {
                a.after_vbr(0, true, 9, 387);
            }
            a
        };
        let d = run(AbrKnobs::DEFAULT);
        assert_eq!(d.acc, 5 * 32 * 512);
        assert_eq!(d.step(), AbrStep::Vbr { l: 1, l_min: -6144 });
        let k = run(AbrKnobs {
            k_1024: 128,
            ..AbrKnobs::DEFAULT
        });
        assert_eq!(k.acc, 5 * 128 * 512);
        // 32·512·(4 + 2·(4 − j))/4 for j = 0…3, then 32·512.
        let b = run(AbrKnobs {
            boost_frames: 4,
            boost_gain: 3,
            ..AbrKnobs::DEFAULT
        });
        assert_eq!(b.acc, 49_152 + 40_960 + 32_768 + 24_576 + 16_384);
        assert_eq!(b.step(), AbrStep::Vbr { l: 3, l_min: -6144 });
        let w = run(AbrKnobs {
            lambda0_frames: 3,
            ..AbrKnobs::DEFAULT
        });
        assert_eq!(w.frames, 3 + 1 + 5);
        assert!(!AbrKnobs {
            k_1024: 0,
            ..AbrKnobs::DEFAULT
        }
        .valid());
        assert!(AbrKnobs::DEFAULT.valid());
    }
}
