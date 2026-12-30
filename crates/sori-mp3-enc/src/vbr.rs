//! VBR core (design 17 §1, §5, §10.5; task E-11a): quality step → noise target `L`, the
//! mask scale `2^{L/1024}`, per-frame bitrate index choice, and the Xing/LAME tag with
//! quality and TOC.
//!
//! E-11b (design 17 §10.1–§10.3): every step `v` runs the CBR judgement functions (rate
//! table bundle, stream rate, version, band) with the segment key `SEG_V[v]`; ABR
//! (E-11c, `crate::abr`) codes its frames through the same path at a controlled `L_f`.

use alloc::vec::Vec;
use sori_mp3_core::info::{crc16_lame, XING_TOC_LEN};
use sori_mp3_core::FrameHeader;

/// `L_v` of the default (`Gain`) path per quality step (design 17 §2.1 / §10.5): the
/// T-103 calibration (17 §10.9 (α)–(γ) passed, `crates/conformance/results/t103/calib.tsv`;
/// D-0264 ⑤, task E-11c) — it replaced the placeholder `512·(v − 5)`. V4 and V6 were
/// recalibrated on their moved segments (C43, R-34 §5.1, D-0289; task E-35): V4 on the 128
/// bundle, V6 on the 96 bundle, each to its T-103 public-24 mean kbps within ±1 %.
/// Task E-44 (D-0307 ④·D-0316, C43 m2): V6 = T-135 Ⓜ's global `L` (−2219 → −2209, the
/// 44-item mean kbps of Ⓝ within ±0.5 %) together with the mono column [`L_V_MONO`].
/// Task E-48 (C53, R-43 A96, D-0321 ⑤·D-0323·D-0326 ②): V7 on its moved segment (the 96
/// bundle, `SEG_V[7]` 64 → 96) takes the bytes R-43 A96 measured — `L` −3603 → −1659 with
/// the mono column −495 ([`L_V_MONO`]`[7]`; A96's `--vbr-l-mono 0` was a no-op, so it ran
/// V6's column): public-24 mean kbps 78.90 = main V7.
///
/// Task E-51 (D-0335 ④·D-0341): the default of the steps with a [`VBR_T155`] row is that
/// row's `l` (V3 −4588, V4 −3743, V7 −1562, V8 −3037, V9 −1767); [`L_V_E50`] keeps the values
/// before E-51 (read by the off path [`crate::Overrides::no_vbr_t155`]). Derived from the two —
/// the row table is the one place a step's setting is written.
pub const L_V: [i32; 10] = {
    let mut t = L_V_E50;
    let mut i = 0;
    while i < 10 {
        if let Some(r) = VBR_T155[i] {
            t[i] = r.knobs.l;
        }
        i += 1;
    }
    t
};

/// `L_V` before E-51 — the base of every step without a [`VBR_T155`] row in force (off path
/// [`crate::Overrides::no_vbr_t155`]; V4's MPEG-1 default was its `C44_V` row's `l` then).
pub const L_V_E50: [i32; 10] = [
    -9206, -6628, -5394, -4774, -3907, -3059, -2209, -1659, -3265, -2109,
];

/// `ΔL_mono` per quality step (task E-44, T-135 Ⓜ = E-38 m2): added to `L_V[v]` on a
/// **mono** stream — the `L_V_mono` column is `L_V + L_V_MONO`. V6 is adopted (T-135 (나)
/// passed at V6, not at V4); task E-48 (D-0326 ②) gives V7 the same −495 (R-43 A96's form).
/// Every other step is 0, so its bytes are unchanged. Task E-51: a step with a
/// [`VBR_T155`] row takes that row's `l_mono` (V3·V4 −495, V7 −495, V8·V9 0); [`L_V_MONO_E50`]
/// is the column before E-51.
pub const L_V_MONO: [i32; 10] = {
    let mut t = L_V_MONO_E50;
    let mut i = 0;
    while i < 10 {
        if let Some(r) = VBR_T155[i] {
            t[i] = r.l_mono;
        }
        i += 1;
    }
    t
};

/// `L_V_MONO` before E-51 (off path [`crate::Overrides::no_vbr_t155`]).
pub const L_V_MONO_E50: [i32; 10] = [0, 0, 0, 0, 0, 0, -495, -495, 0, 0];

/// `L_V` before E-44 (the off path [`crate::Overrides::no_v6_mono_column`]): V6 −2219 and
/// no mono column — the bytes of main after E-43 (T-135 Ⓝ). That switch reads only its V6
/// cell (task E-48: V7 has its own off path, [`L_V_E47`]).
pub const L_V_E43: [i32; 10] = [
    -9206, -6628, -5394, -4774, -3907, -3059, -2219, -3603, -3265, -2109,
];

/// `L_V` before E-48 (the off path [`crate::Overrides::no_v7_seg96`], read at V7 only): V7
/// −3603 on the 64 segment — the V7 bytes of main before E-48.
pub const L_V_E47: [i32; 10] = [
    -9206, -6628, -5394, -4774, -3907, -3059, -2209, -3603, -3265, -2109,
];

/// The default noise target `L` of step `v` (clamped to 9) on a stream of `channels`
/// (task E-44): `L_V[v] + L_V_MONO[v]` on mono, `L_V[v]` on stereo; with `off`
/// ([`crate::Overrides::no_v6_mono_column`]) `L_V_E43[6]` at V6 on both (other steps keep
/// `L_V[v]` and their mono column — task E-48). Task E-47: with `c44` (the step's [`C44_V`]
/// row is in force) the base is that row's calibrated `l` in place of `L_V[v]` /
/// `L_V_E43[v]` — the mono column still adds unless `off`. V7's off path is [`l_v7_off`].
/// Task E-51: this is the path **without** a [`VBR_T155`] row in force (it reads
/// [`L_V_E50`] / [`L_V_MONO_E50`]); a step whose row is in force takes [`t155_l`].
pub const fn default_l(v: u8, channels: usize, off: bool, c44: bool) -> i32 {
    let i = if v > 9 { 9 } else { v as usize };
    let base = match (c44, C44_V[i]) {
        (true, Some(row)) => row.l,
        _ if off && i == 6 => L_V_E43[i],
        _ => L_V_E50[i],
    };
    base + mono_delta(v, channels, off)
}

/// One quality step's C44 default (task E-47, D-0316 ③·D-0319·D-0321 ②): the reference of
/// the VBR gain (17 §10.12), its loop caps (E-37), the dense-mix guard (S-62, 17 §10.12.1),
/// the C45 SHORT offset (17 §10.13) and the global `L` calibrated with them (public-24 mean
/// kbps of the step before E-47 within ±0.5 %; the mono column [`L_V_MONO`] adds on top).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct C44Step {
    /// The reference of the VBR gain.
    pub reference: crate::rate::VbrRef,
    /// The caps of the `Loop` move.
    pub cap: crate::rate::LoopCap,
    /// The dense-mix guard (`None` = none).
    pub dense: Option<crate::rate::DenseGuard>,
    /// C45 `ΔL` of the SHORT granules and the STOP after them.
    pub short_dl: u16,
    /// The calibrated global noise target `L` (replaces `L_V[v]`).
    pub l: i32,
}

/// The C44 default per quality step — one const table (task E-47): **V4** = T-145 `c1`
/// (`loop:5:1:2` with C45 768, no guard; D-0321 ②), **V6** = T-140 `cd40` (`loop:5` with
/// C45 768 and the guard `lo:40`; D-0316 ③). Every other step `None` (its bytes unchanged).
/// The off switches [`crate::Overrides::no_v4_c44`] / [`crate::Overrides::no_v6_c44`] leave a
/// row out; a caller's own C44 values (`experiments`) also take the row's place.
pub const C44_V: [Option<C44Step>; 10] = {
    use crate::rate::{DenseGuard, LoopCap, VbrRef};
    let mut t: [Option<C44Step>; 10] = [None; 10];
    t[4] = Some(C44Step {
        reference: VbrRef::Loop(5),
        cap: LoopCap { coarse: 1, fine: 2 },
        dense: None,
        short_dl: 768,
        l: C44_L_V4,
    });
    t[6] = Some(C44Step {
        reference: VbrRef::Loop(5),
        cap: LoopCap::DEFAULT,
        dense: Some(DenseGuard { lo: 40, sep: false }),
        short_dl: 768,
        l: C44_L_V6,
    });
    t
};

/// V4's calibrated `L` under C44 `c1` (task E-47 = T-145's −3865: public-24 mean kbps
/// +0.05 % of main V4).
const C44_L_V4: i32 = -3865;
/// V6's calibrated `L` under C44 `cd40` on the E-44 mono column (task E-47: public-24 mean
/// kbps −0.01 % of main V6 after E-44; T-140's −2142 was +0.67 % there — it was calibrated
/// before E-44).
const C44_L_V6: i32 = -2108;

/// V7's noise target before E-48 ([`L_V_E47`]`[7]`, the 64 segment) — the base `L` of V7
/// with [`crate::Overrides::no_v7_seg96`]; that off path also drops V7's mono column (main
/// before E-48 had none).
pub const L_V7_OFF: i32 = L_V_E47[7];

/// Whether the task E-48 off path moves step `v` back: V7 with
/// [`crate::Overrides::no_v7_seg96`].
pub const fn v7_off(v: u8, no_v7_seg96: bool) -> bool {
    v == 7 && no_v7_seg96
}

/// The base `L` of step `v` with the E-48 off path in force ([`v7_off`]), else `None`.
pub const fn l_v7_off(v: u8, no_v7_seg96: bool) -> Option<i32> {
    if v7_off(v, no_v7_seg96) {
        Some(L_V7_OFF)
    } else {
        None
    }
}

/// The mono column's `ΔL` of step `v` on a stream of `channels` before E-51
/// ([`L_V_MONO_E50`]; a step with a [`VBR_T155`] row in force reads [`t155_l`]) (0 on stereo, and 0 at V6
/// with `off` = [`crate::Overrides::no_v6_mono_column`] — task E-48: that switch reads only
/// its V6 cell; V7's column goes with its own off path, see [`l_v7_off`]).
pub const fn mono_delta(v: u8, channels: usize, off: bool) -> i32 {
    let i = if v > 9 { 9 } else { v as usize };
    if (off && i == 6) || channels != 1 {
        0
    } else {
        L_V_MONO_E50[i]
    }
}

/// Nominal bitrate `R_nom(v)` (kbit/s) per quality step (design 17 §2.1 / §10.9): the
/// public-24 LAME `-V v` means the T-103 calibration aimed at (T-103, D-0264 ⑤, task E-11c;
/// `SEG_V` = `⌊R_nom⌋_tab` as E-11b set it — V8 56 is the 17 §10.2 table's value — except
/// the two C43 moves V4 → 128, V6 → 96, task E-35, and C53's V7 → 96, task E-48).
pub const R_NOM: [u16; 10] = [227, 191, 162, 146, 126, 104, 88, 79, 71, 56];

/// Segment key `R_sel` (kbit/s) per quality step (design 17 §10.2 table, task E-11b): the
/// CBR bitrate whose tool bundle, stream rate, version and band a VBR stream of step `v`
/// uses — `⌊R_nom(v)⌋_tab` of the public-24 LAME means (T-89 and placeholders). A const
/// table so the two moves 17 §10.2 (i) allows (V4 → 128, V6 → 96) are one-cell edits —
/// both made by C43 (R-34 §5.1, D-0289; task E-35): V4 runs the 128 bundle, V6 the 96
/// bundle (32 kHz stream, 15.1 kHz, ②b). Task E-48 (C53, R-43 A96, D-0321 ⑤·D-0323): V7
/// 64 → 96 as well — the 96 bundle and its 32 kHz stream in place of the 64 key's LSF
/// 24 kHz / 11.3 kHz band (off: [`crate::Overrides::no_v7_seg96`] → [`SEG_V7_OFF`]).
///
/// Task E-51 (D-0341): derived from [`SEG_V_E50`] and the [`VBR_T155`] rows — V3·V4 take the
/// V2 key 160 (128 → 160); V7·V8·V9 keep 96·56·48.
pub const SEG_V: [u16; 10] = {
    let mut t = SEG_V_E50;
    let mut i = 0;
    while i < 10 {
        if let Some(r) = VBR_T155[i] {
            t[i] = r.seg;
        }
        i += 1;
    }
    t
};

/// `SEG_V` before E-51 (off path [`crate::Overrides::no_vbr_t155`]: V3·V4 on the 128 key).
pub const SEG_V_E50: [u16; 10] = [224, 160, 160, 128, 128, 96, 96, 96, 56, 48];

/// One VBR step's T-155 form (task E-51, D-0335 ④·D-0341): the segment key, the C44 knobs
/// with the calibrated `L` (C44 = 17 §10.12–§10.13; `knobs.l` replaces `L_V_E50[v]` and any
/// `C44_V` row), the mono column `ΔL` and a lowpass on **stereo** streams only (the band
/// row of a mono stream is left alone — R-47 §2, the `v9-c1lp11m` half of T-155's V9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct T155Step {
    /// The segment key `SEG_V[v]` (kbit/s).
    pub seg: u16,
    /// Reference, caps, dense guard, C45 offset and the calibrated global `L`.
    pub knobs: C44Step,
    /// `ΔL` added on a mono stream (the `L_V_MONO` column).
    pub l_mono: i32,
    /// File-level lowpass (Hz, `EncoderConfig::lowpass_hz`'s cut) on a stereo stream while
    /// the caller set no cut of its own; `None` = the segment's band row.
    pub stereo_lowpass_hz: Option<u32>,
    /// Task E-55 (S-68, 17 §10.12.2): the loop's kbps floor guard `ρ` (filled with the knobs;
    /// `None` = no guard). Only V5 has one (`ρ` 2 %).
    pub kbps_floor: Option<crate::rate::KbpsFloor>,
}

/// **The VBR step table of task E-51** — the T-155 forms that passed rule D (T-155 `F′`, the
/// bytes of `crates/conformance/results/t155/RULES.md` without recalibration):
///
/// | step | key | knobs | `L` | mono | stereo lowpass | T-155 arm |
/// |---|---|---|---|---|---|---|
/// | V3 | **160 = V2's key** | c1 (`loop:5:1:2` + C45 768) | −4588 | −495 | — | C56 `v3-@160c1M` |
/// | V4 | **160 = V2's key** | c1 | −3743 | −495 | — | C60 `v4-@160M` |
/// | V7 | 96 (E-48) | cd40 (`loop:5` + 768 + `dense lo:40`) | −1562 | −495 | — | C59 `v7-cd40` |
/// | V8 | 56 | c1 | −3037 | 0 | — | C57 `v8-c1` |
/// | V9 | 48 | c1 | −1767 | 0 | **11 250 Hz, stereo only** | C58 `v9-c1lp11` (+`m`) |
///
/// Task E-55 (D-0349 ②·D-0350): **V5** = T-158 `F″` (C56 V5, = S-68 `v5-K20`) — key 96,
/// cd40 knobs, `L` −2895, mono −495 and the kbps floor guard `ρ` 2 % (`kbps_floor`, 17
/// §10.12.2; the only row with a guard). Its off path is [`crate::Overrides::no_v5_t158`]
/// alone (`no_vbr_t155` keeps its E-51 promise for the five rows above).
///
/// V0–V2 and V6 have no row. A row is in force on every
/// stream version (T-155 measured V8·V9 stereo on their LSF streams) unless
/// [`crate::Overrides::no_vbr_t155`] (the five E-51 rows), [`crate::Overrides::no_v4_c44`] (V4 — the
/// form stands on the C44 row), [`crate::Overrides::no_v7_seg96`] (V7 — it stands on the 96
/// key) or [`crate::Overrides::no_v5_t158`] (V5) is set; see `t155_row`. The Xing quality field stays `100 − 10v` (D-0078 ⑧), so V3·V4
/// differ from T-155's `sori v2`-run `F′` files in that field and the tag CRC only.
pub const VBR_T155: [Option<T155Step>; 10] = {
    use crate::rate::{DenseGuard, KbpsFloor, LoopCap, VbrRef};
    const fn c1(l: i32) -> C44Step {
        C44Step {
            reference: VbrRef::Loop(5),
            cap: LoopCap { coarse: 1, fine: 2 },
            dense: None,
            short_dl: 768,
            l,
        }
    }
    const fn cd40(l: i32) -> C44Step {
        C44Step {
            reference: VbrRef::Loop(5),
            cap: LoopCap::DEFAULT,
            dense: Some(DenseGuard { lo: 40, sep: false }),
            short_dl: 768,
            l,
        }
    }
    let mut t: [Option<T155Step>; 10] = [None; 10];
    t[3] = Some(T155Step {
        seg: 160,
        knobs: c1(-4588),
        l_mono: -495,
        stereo_lowpass_hz: None,
        kbps_floor: None,
    });
    t[4] = Some(T155Step {
        seg: 160,
        knobs: c1(-3743),
        l_mono: -495,
        stereo_lowpass_hz: None,
        kbps_floor: None,
    });
    // Task E-55: T-158 `F″` (`--vbr-ref loop:5 --vbr-short-dl 768 --vbr-ref-dense lo:40
    // --vbr-l-mono -495 --vbr-kf 20 --vbr-l v5:-2895`).
    t[5] = Some(T155Step {
        seg: 96,
        knobs: cd40(-2895),
        l_mono: -495,
        stereo_lowpass_hz: None,
        kbps_floor: Some(KbpsFloor { rho: 20 }),
    });
    t[7] = Some(T155Step {
        seg: 96,
        knobs: cd40(-1562),
        l_mono: -495,
        stereo_lowpass_hz: None,
        kbps_floor: None,
    });
    t[8] = Some(T155Step {
        seg: 56,
        knobs: c1(-3037),
        l_mono: 0,
        stereo_lowpass_hz: None,
        kbps_floor: None,
    });
    t[9] = Some(T155Step {
        seg: 48,
        knobs: c1(-1767),
        l_mono: 0,
        stereo_lowpass_hz: Some(11_250),
        kbps_floor: None,
    });
    t
};

/// Step `v`'s [`VBR_T155`] row if it is in force under the overrides `o`: `None` without a row
/// or with its off path —
/// `no_vbr_t155` (the E-51 rows V3·V4·V7·V8·V9), `no_v4_c44` at V4, `no_v7_seg96` at V7 (those
/// two switches keep their promise of main's bytes before E-47 / E-48), `no_v5_t158` at V5
/// (task E-55).
pub const fn t155_row(v: u8, o: &crate::Overrides) -> Option<T155Step> {
    let i = if v > 9 { 9 } else { v as usize };
    let off = if i == 5 {
        o.no_v5_t158
    } else {
        o.no_vbr_t155 || (i == 4 && o.no_v4_c44) || (i == 7 && o.no_v7_seg96)
    };
    if off {
        None
    } else {
        VBR_T155[i]
    }
}

/// The default `L` of step `v` on a stream of `channels` with its [`VBR_T155`] row in force:
/// `knobs.l` (+ `l_mono` on mono); `None` without a row.
pub const fn t155_l(v: u8, channels: usize) -> Option<(i32, i32)> {
    let i = if v > 9 { 9 } else { v as usize };
    match VBR_T155[i] {
        Some(r) => Some((r.knobs.l, if channels == 1 { r.l_mono } else { 0 })),
        None => None,
    }
}

/// V7's segment key before E-48 (`⌊R_nom 79⌋_tab` = 64): the key of the off path
/// [`crate::Overrides::no_v7_seg96`].
pub const SEG_V7_OFF: u16 = 64;

/// `SEG_V` before C43 (task E-35): V4 → 112, V6 → 80. Only the E-38 counterfactual
/// `Overrides::vbr_mono_seg_old` reads it (mono streams).
#[cfg(feature = "experiments")]
pub const SEG_V_E34: [u16; 10] = [224, 160, 160, 128, 112, 96, 80, 64, 56, 48];

/// S-65 (design 17 §10.17, C48b): a per-frame VBR noise-target schedule — up to
/// [`L_SCHEDULE_MAX`] segments `(first, last, δ)` (frame indices inclusive, `δ` in 1/1024
/// octave); frame `f` codes at `L − δ_f`, `δ_f` the largest `δ` of the segments holding `f`
/// (0 outside every segment). The quality-assured VBR's second pass reads it; the first
/// pass and every frame outside a bad window keep `L`. A `'static` slice keeps the
/// configuration `Copy` and small (the caller leaks or embeds the table).
#[cfg(feature = "experiments")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LSchedule(pub &'static [(u32, u32, u16)]);

/// Segments an [`LSchedule`] may hold (bad 3 s windows of one item — the most in the S-65 ES
/// is 18, V2 `vocal-solo-english`).
#[cfg(feature = "experiments")]
pub const L_SCHEDULE_MAX: usize = 32;

/// Largest `δ` of an [`LSchedule`] segment: two octaves of the mask (a V step is ≈ 1234).
#[cfg(feature = "experiments")]
pub const L_SCHEDULE_DELTA_MAX: u16 = 2048;

#[cfg(feature = "experiments")]
impl LSchedule {
    /// No segment.
    pub const EMPTY: Self = Self(&[]);

    /// At most [`L_SCHEDULE_MAX`] segments, each `first ≤ last` and `0 < δ ≤ 2048`.
    pub fn is_valid(&self) -> bool {
        self.0.len() <= L_SCHEDULE_MAX
            && self
                .0
                .iter()
                .all(|&(a, b, d)| a <= b && d > 0 && d <= L_SCHEDULE_DELTA_MAX)
    }

    /// `δ_f` of frame `f`: the largest `δ` of the segments holding it, 0 if none.
    pub fn delta(&self, f: u64) -> u16 {
        self.0
            .iter()
            .filter(|&&(a, b, _)| u64::from(a) <= f && f <= u64::from(b))
            .map(|&(_, _, d)| d)
            .max()
            .unwrap_or(0)
    }
}

/// S-64 (design 17 §10.16, C43-G2): the stereo item offset of the VBR noise target from the
/// share `r` of frames the M/S rule (12 §3.2 `fast_decide`, a shadow run beside the coded
/// mode) picks — `ΔL = −β·(2r − 1)` in `1/1024` octave, `r` in `[0, 1]`: an item the rule
/// already codes M/S (`r → 1`) gets a finer `L`, a wide one (`r → 0`) a coarser one.
#[cfg(feature = "experiments")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MsSlope {
    /// `β ∈ {100, 200, 300, 400}` (1/1024 octave at `r = 1`).
    pub beta: u16,
    /// Prior weight `n₀ ∈ {8, 32}` (frames at `r = ½`) of the running share.
    pub prior: u8,
    /// `None`: `r` is the running share of the frames coded so far with the prior (causal,
    /// the design); `Some(p)`: a fixed `r = p/100` for every frame (the ES oracle — the whole
    /// item's share from a first encode, not a design candidate).
    pub fixed_pct: Option<u8>,
}

/// [`MsSlope::prior`] of the design (17 §10.16): 8 frames (≈ 0.3 s at the V6 stream's
/// 32 kHz).
#[cfg(feature = "experiments")]
pub const MS_SLOPE_PRIOR: u8 = 8;

#[cfg(feature = "experiments")]
impl MsSlope {
    /// The prototype's grid: `β ∈ {100, 200, 300, 400}`, `n₀ ∈ {8, 32}`, fixed share
    /// `≤ 100 %`.
    pub const fn is_valid(self) -> bool {
        matches!(self.beta, 100 | 200 | 300 | 400)
            && matches!(self.prior, 8 | 32)
            && match self.fixed_pct {
                Some(p) => p <= 100,
                None => true,
            }
    }

    /// `ΔL` (1/1024 octave) for the next frame after `frames` coded frames of which `ms`
    /// the rule took M/S: `−β·(2m − n)/(n + n₀)` (running) or `−β·(2p − 100)/100` (fixed),
    /// integer division truncating toward 0.
    pub fn offset(self, frames: u64, ms: u64) -> i32 {
        let b = i64::from(self.beta);
        #[allow(clippy::cast_possible_wrap)] // frame counts < 2^62
        let (num, den) = match self.fixed_pct {
            Some(p) => (2 * i64::from(p) - 100, 100),
            None => (
                2 * ms as i64 - frames as i64,
                frames as i64 + i64::from(self.prior),
            ),
        };
        #[allow(clippy::cast_possible_truncation)] // |ΔL| ≤ β ≤ 400
        let d = (-b * num / den) as i32;
        d
    }
}

/// Task E-52 (C52 `G10`, design 17 §10.18, D-0336·D-0344): `β` of the V1 item `L` —
/// `L_i = L′ + round(β·ln(k_i / k̄))`.
pub const GK_V1_BETA: f64 = 1000.0;
/// Task E-52: `k̄` (kbps) of the V1 item `L` — the geometric mean of the T-139 `S` public-24
/// rates, a fixed constant (17 §10.18).
pub const GK_V1_KBAR: f64 = 174.375;
/// Task E-52: `L′` of the V1 item `L` (S-66 `calib-G10.tsv`).
pub const GK_V1_L_PRIME: i32 = -6191;
/// Task E-52: `L₁` of the V1 first pass — T-139/T-154 `AD` (17 §10.15, `--vbr-l v1:-6078`).
pub const GK_V1_L1: i32 = -6078;
/// Task E-60 (17 §10.18.2 (나), S-70/T-163 N50, D-0359): `F` — the share (%) of the item the
/// V1 light first pass codes.
pub const GK_V1_LIGHT_F: u8 = 50;
/// Task E-60: `S` — the light first pass's longest segment (s).
pub const GK_V1_LIGHT_S: u8 = 4;
/// Task E-60: `L′_F` — `L′` of the item `L` recalibrated for the light pass's `k̂` (N50).
pub const GK_V1_L_PRIME_F: i32 = -6221;
/// Task E-70 (17 §10.18.4, C66 `short@12`, D-0389): `T` — V1 items shorter than this (s) skip
/// the light first pass and take G10's whole-item first pass.
pub const GK_V1_SHORT_S: u16 = 12;

/// Task E-52: `ln x` in `f64` for finite `x > 0` (`no_std`). `x = m·2^e`, `m ∈ [√½, √2)`,
/// `s = (m−1)/(m+1)`, `ln x = e·ln2 + 2(s + s³/3 + … + s²³/23)` — the series of design 06
/// §5.2 carried to twelve odd terms (`|s| ≤ 0.1716`, truncation below `f64` rounding). The
/// item `L` only needs it to round like `f64::ln` on the 0.1 kbps grid (test
/// `e52_gk_l_matches_std_ln_on_the_grid`).
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::many_single_char_names
)]
fn ln_f64(x: f64) -> f64 {
    const LN2: f64 = core::f64::consts::LN_2;
    let bits = x.to_bits();
    let mut e = ((bits >> 52) & 0x7ff) as i64 - 1023;
    let mut m = f64::from_bits((bits & 0x000f_ffff_ffff_ffff) | (1023u64 << 52));
    if m > core::f64::consts::SQRT_2 {
        m *= 0.5;
        e += 1;
    }
    let s = (m - 1.0) / (m + 1.0);
    let s2 = s * s;
    let mut p = 1.0 / 23.0;
    let mut k = 21u32;
    loop {
        p = 1.0 / f64::from(k) + s2 * p;
        if k == 1 {
            break;
        }
        k -= 2;
    }
    (e as f64) * LN2 + 2.0 * s * p
}

/// Task E-52: `round(x)` half away from zero, as `f64::round` then `as i32` (`no_std`).
#[allow(clippy::cast_possible_truncation)]
fn round_half_away(x: f64) -> i32 {
    let t = x as i64;
    #[allow(clippy::cast_precision_loss)]
    let f = x - t as f64;
    let r = if f >= 0.5 {
        t + 1
    } else if f <= -0.5 {
        t - 1
    } else {
        t
    };
    r.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// Task E-52: `x` rounded to one decimal as the harness prints it (`{:.1}`: the exact
/// decimal value of the binary `x`, ties to even) and read back (`c / 10`, the nearest
/// `f64`). `x ≤ 0` or not finite → 0.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]
pub fn round_tenth(x: f64) -> f64 {
    if !(x.is_finite() && x > 0.0) {
        return 0.0;
    }
    let bits = x.to_bits();
    let ex = ((bits >> 52) & 0x7ff) as i32;
    let frac = bits & 0x000f_ffff_ffff_ffff;
    let (m, e) = if ex == 0 {
        (frac, -1074)
    } else {
        (frac | (1u64 << 52), ex - 1075)
    };
    if e >= 0 {
        return x; // an integer (≥ 2^52)
    }
    let sh = e.unsigned_abs();
    // E-57 (T-160 candidate 8): u64 instead of u128. `num = 10·m < 2^57`; for `sh ≥ 58` the
    // half step `2^(sh−1) ≥ 2^57 > num`, so `c = 0`, `r = num < half` and the result is 0.0
    // — what the u128 form gave (it stopped at `sh > 120`). Below that every value fits.
    if sh > 57 {
        return 0.0;
    }
    // 10·x = num / 2^sh exactly; c = ⌊10·x⌋, r its remainder against 2^sh.
    let num = 10u64 * m;
    let c = num >> sh;
    let r = num - (c << sh);
    let half = 1u64 << (sh - 1);
    let c = if r > half || (r == half && c & 1 == 1) {
        c + 1
    } else {
        c
    };
    #[allow(clippy::cast_precision_loss)] // c < 2^57; only ≥ 2^53 is inexact (x ≥ 9e14)
    let cf = c as f64;
    cf / 10.0
}

/// Task E-52: the item's mean rate as the harness counts it — `bytes·8 / (frames / rate) /
/// 1000` kbps (`conformance quality`: whole file incl. the tag frame, input frames at the
/// input rate, duration floored at 1 ns), rounded by [`round_tenth`] (T-154 RULES 2-pass
/// step 1: `k_i` = the `batch.md` kbps).
#[allow(clippy::cast_precision_loss)]
pub fn item_kbps_tenth(bytes: u64, frames: u64, rate: u32) -> f64 {
    let dur = frames as f64 / f64::from(rate.max(1));
    round_tenth(bytes as f64 * 8.0 / dur.max(1e-9) / 1000.0)
}

/// Task E-52 (17 §10.18 G-k, β 1000): the second pass's item `L` from the first pass's rate
/// `k` (kbps, already on the 0.1 grid) — `L′ + round(β·ln(k/k̄))`, the same expression as
/// conformance `c48b gk k k̄ β L′`. A low-rate item (`k < k̄`) codes finer. `k ≤ 0` → `L′`.
pub fn gk_v1_item_l(k: f64) -> i32 {
    if !(k.is_finite() && k > 0.0) {
        return GK_V1_L_PRIME;
    }
    let off = round_half_away(GK_V1_BETA * ln_f64(k / GK_V1_KBAR));
    GK_V1_L_PRIME.saturating_add(off)
}

/// S-70 (design 17 §10.18.2 (나)): [`gk_v1_item_l`] with another `L′` — the light first
/// pass's `k̂` is calibrated with its own `L′` (E-60: [`GK_V1_L_PRIME_F`] on the default path).
pub fn gk_v1_item_l_at(k: f64, l_prime: i32) -> i32 {
    if !(k.is_finite() && k > 0.0) {
        return l_prime;
    }
    l_prime.saturating_add(round_half_away(GK_V1_BETA * ln_f64(k / GK_V1_KBAR)))
}

/// S-67 (design 17 §10.19, C61): the VBR item tilt of the noise target by the item's own
/// rate — G-k (17 §10.18) in one pass. Frame `f` codes at `L + ΔL_f`,
/// `ΔL_f = round(β·ln(k̂_f/k̄))` (half away from zero, clamped to ±[`GK_DL_MAX`]): an item that
/// spends less than the cell's reference rate `k̄` codes finer, one that spends more codes
/// coarser. `k̂_f` is the running rate of the frames coded so far, each frame's bits taken
/// back to the untilted `L` (`× 2^{ΔL_g/c}`, `c` = [`GkTilt::back`] — the cell's `L` per
/// doubling of the rate), with `n₀` prior frames at `k̄` — or, in the two-pass form
/// (`fixed`), the whole item's rate from a first encode for every frame.
///
/// Task E-83 (D-0437): both builds — VBR V4's default ([`GK_V4`]); the setter that sets
/// another tilt stays an experiment (`Encoder::set_vbr_gk`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GkTilt {
    /// `β` in 1/1024 octave per natural-log unit of `k/k̄`, `1 ≤ β ≤ 2000`.
    pub beta: u16,
    /// The cell's reference rate `k̄` in 10 bit/s (= 0.01 kbps), 800 … 32 000.
    pub kbar: u16,
    /// Prior weight `n₀ ∈ {8, 32, 64}` (frames at `k̄`) of the running rate.
    pub prior: u8,
    /// `c`: the `L` (1/1024 octave) per doubling of the rate with which a frame's bits are
    /// taken back to the untilted `L` — 0 (none: the coded rate itself) or 1024 … 8192
    /// (17 §10.19: V4 4096, V6 3584 — the R-46 calibrations).
    pub back: u16,
    /// `None`: the running rate (one pass, the design); `Some(k)`: the item's rate `k` (10
    /// bit/s) for every frame (the two-pass form of 17 §10.18).
    pub fixed: Option<u16>,
    /// S-69 (17 §10.19.2): `0` = symmetric (S-67); `τ ∈ 50 … 100` (percent) = asymmetric —
    /// only a starving item moves, `ΔL = min(0, round(β·ln(k̂/(τ/100·k̄))))`.
    pub tau: u8,
}

/// Largest `|ΔL|` of [`GkTilt`]: two octaves of the mask (as `L_SCHEDULE_DELTA_MAX`).
pub const GK_DL_MAX: i32 = 2048;

/// Task E-83 (D-0437, T-177 Ⓖ — design 17 §10.21): VBR V4's default G-k in one pass —
/// `β` 1000, `k̄` 115.91 kbps, `n₀` 32, `c` 3840 (`--vbr-gk 1000:115.91:32:3840`).
pub const GK_V4: GkTilt = GkTilt {
    beta: 1000,
    kbar: 11_591,
    prior: 32,
    back: 3840,
    fixed: None,
    tau: 0,
};

/// Task E-91 (D-0471, T-182 Ⓥ2 — design 17 §10.23 'all3'): VBR V2's default G-k in one pass,
/// symmetric, with S-77's V2 constants — `β` 1700, `k̄` 146.47 kbps, `n₀` 32, `c` 4352
/// (`--vbr-gk 1700:146.47:32:4352`).
pub const GK_V2: GkTilt = GkTilt {
    beta: 1700,
    kbar: 14_647,
    prior: 32,
    back: 4352,
    fixed: None,
    tau: 0,
};

/// Task E-91 (T-182 Ⓥ2): VBR V2's base `L` (`L′`) under the all3 bundle — re-calibrated on the
/// public 24 to main's mean size (`--vbr-l v2:-5594`).
pub const GK_V2_L_PRIME: i32 = -5594;

/// Task E-91 (T-182 Ⓥ2): VBR V2's default C72 reservoir hold — level 400 B, refill 64 B a
/// frame (`--vbr-hold 400:64`).
pub const V2_HOLD: ReservoirHold = ReservoirHold {
    level: 400,
    fill: 64,
};

/// Task E-83 (T-177 Ⓖ): VBR V4's base `L` (`L′`, the stereo base; the mono column still adds
/// on top) under [`GK_V4`] and the C68 keep — the T-155 row's −3743 re-calibrated with the
/// bundle (`--vbr-l v4:-3933`).
pub const GK_V4_L_PRIME: i32 = -3933;

impl GkTilt {
    /// `1 ≤ β ≤ 2000`, `k̄` and a fixed `k` in 800 … 32 000 (10 bit/s), `n₀ ∈ {8, 32, 64}`,
    /// `c` 0 or 1024 … 8192, `τ` 0 or 50 … 100.
    #[cfg_attr(not(any(test, feature = "experiments")), allow(dead_code))]
    pub const fn is_valid(self) -> bool {
        const fn rate(k: u16) -> bool {
            k >= 800 && k <= 32_000
        }
        self.beta >= 1
            && self.beta <= 2000
            && rate(self.kbar)
            && matches!(self.prior, 8 | 32 | 64)
            && (self.back == 0 || (self.back >= 1024 && self.back <= 8192))
            && (self.tau == 0 || (self.tau >= 50 && self.tau <= 100))
            && match self.fixed {
                Some(k) => rate(k),
                None => true,
            }
    }

    /// `ΔL = round(β·ln(ratio))`, half away from zero, clamped to ±[`GK_DL_MAX`].
    pub fn offset_of(self, ratio: f32) -> i32 {
        let x = f32::from(self.beta) * crate::blocks::log2(ratio) * core::f32::consts::LN_2;
        #[allow(clippy::cast_possible_truncation)] // |x| is clamped first
        let m = (x.abs().min(4096.0) + 0.5) as i32;
        let d = if x < 0.0 { -m } else { m };
        d.clamp(-GK_DL_MAX, GK_DL_MAX)
    }

    /// `ΔL` of the next frame after `frames` coded frames whose bits, taken back to the
    /// untilted `L`, sum to `base_bits`; `kbar_bits` = `k̄` in bits per frame of the stream
    /// ([`Self::kbar_bits`]). Asymmetric (`τ > 0`): the ratio is taken against `τ·k̄` and a
    /// positive `ΔL` is cut to 0.
    pub fn offset(self, frames: u64, base_bits: f64, kbar_bits: f64) -> i32 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
        let ratio = if let Some(k) = self.fixed {
            (f64::from(k) / f64::from(self.kbar)) as f32
        } else {
            let n0 = f64::from(self.prior);
            ((base_bits + n0 * kbar_bits) / ((frames as f64 + n0) * kbar_bits)) as f32
        };
        if self.tau == 0 {
            self.offset_of(ratio)
        } else {
            self.offset_of(ratio * 100.0 / f32::from(self.tau)).min(0)
        }
    }

    /// `k̄` in bits per frame of `spf` samples at `fs` Hz.
    pub fn kbar_bits(self, spf: u32, fs: u32) -> f64 {
        10.0 * f64::from(self.kbar) * f64::from(spf) / f64::from(fs)
    }

    /// The factor that takes a frame coded at `ΔL` back to the untilted `L`:
    /// `2^{ΔL/c}` = `scale_of(⌊1024·ΔL/c⌋)` (truncation toward 0), 1 with `c = 0`.
    pub fn back_factor(self, dl: i32) -> f32 {
        if self.back == 0 || dl == 0 {
            1.0
        } else {
            scale_of(1024 * dl / i32::from(self.back))
        }
    }
}

/// S-78 (design 17 §10.22, C69): the G-k attack guard. A frame whose item has shown enough
/// SHORT granules so far — the running share `ŝ_f = S_f / (G_f + n₀·n_gr)`, the current
/// frame's granules included (the block decision comes before the noise target; no
/// look-ahead), `n₀` prior frames at share 0 — is an *attack* frame, and its G-k offset is
/// held at or above `floor`: `ΔL_f ← max(ΔL_f, floor)`. With `floor = L_today − L′` an attack
/// item never codes finer than today's `L`; a G-k move to coarser is kept.
#[cfg(feature = "experiments")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GkAttack {
    /// `θ`: the SHORT granule share (per mille, 1 … 500) at which a frame is an attack frame.
    pub theta: u16,
    /// Prior `n₀` (0 … 64 frames at share 0) of the running share.
    pub prior: u8,
    /// The floor of `ΔL_f` on attack frames (1/1024 octave, ±[`GK_DL_MAX`]).
    pub floor: i16,
}

#[cfg(feature = "experiments")]
impl GkAttack {
    /// `θ` 1 … 500 ‰, `n₀ ≤ 64`, `|floor| ≤ 2048` ([`GK_DL_MAX`]).
    pub const fn is_valid(self) -> bool {
        self.theta >= 1
            && self.theta <= 500
            && self.prior <= 64
            && self.floor >= -2048
            && self.floor <= 2048
    }

    /// Whether a frame is an attack frame after `short` SHORT granules out of `granules`
    /// (both counting the current frame) in a stream of `n_gr` granules per frame.
    pub fn attack(self, short: u64, granules: u64, n_gr: u64) -> bool {
        1000 * short >= u64::from(self.theta) * (granules + u64::from(self.prior) * n_gr)
    }

    /// The guarded offset: `max(dl, floor)` on an attack frame, `dl` otherwise.
    pub fn guard(self, dl: i32, attack: bool) -> i32 {
        if attack {
            dl.max(i32::from(self.floor))
        } else {
            dl
        }
    }
}

/// `SEG_V[v]` of a resolved frame configuration: [`seg_kbps`], or [`SEG_V_E34`] for a mono
/// stream with the E-38 counterfactual on.
pub(crate) fn seg_kbps_cfg(v: u8, cfg: &crate::encoder::Config) -> u16 {
    if v == 1 && cfg.vbr_seg_v1 == 192 {
        return 192;
    }
    #[cfg(feature = "experiments")]
    if cfg.vbr_mono_seg_old && cfg.channels == 1 {
        return SEG_V_E34[usize::from(v.min(9))];
    }
    if v7_off(v, cfg.no_v7_seg96) {
        return SEG_V7_OFF;
    }
    // Task E-51: a step whose T-155 row is off keeps the key before E-51.
    if !cfg.vbr_t155 {
        return SEG_V_E50[usize::from(v.min(9))];
    }
    seg_kbps(v)
}

/// `SEG_V[v]` (`v` clamped to 9; quality > 9 is refused before anything reads this).
pub const fn seg_kbps(v: u8) -> u16 {
    let i = if v > 9 { 9 } else { v as usize };
    SEG_V[i]
}

/// `2^{1/1024}` rounded to f64.
const POW2_STEP: f64 = 1.000_677_130_693_066_4;

/// `T[m] = 2^{m/1024}` for `m ∈ 0..1024` (design 17 §1), f64 products rounded once to f32
/// (every entry is the correctly rounded value — test `pow2_table_is_exact`). Tests only
/// since E-57: the encoder reads [`pow2_frac_at`], the same values.
#[cfg(test)]
pub const POW2_FRAC: [f32; 1024] = pow2_frac();

/// Spacing of the [`POW2_KNOT`] checkpoints.
const KNOT_STEP: usize = 32;

/// The f64 running product of [`pow2_frac`] at `m = 32·i` (`POW2_STEP^m` formed by the same
/// `m` multiplications, `i ∈ 0..32`) — 256 B instead of the 4 KiB table (E-57, T-160
/// candidate 4).
const POW2_KNOT: [f64; 1024 / KNOT_STEP] = {
    let mut t = [0f64; 1024 / KNOT_STEP];
    let mut v = 1f64;
    let mut m = 0;
    while m < 1024 {
        if m % KNOT_STEP == 0 {
            t[m / KNOT_STEP] = v;
        }
        v *= POW2_STEP;
        m += 1;
    }
    t
};

/// `T[m]` of [`pow2_frac`], `m < 1024`: from the checkpoint at or below `m`, the remaining
/// (< 32) multiplications of the same running product — the same f64 value at `m`, rounded
/// once to f32, so the same bits as the table.
fn pow2_frac_at(m: usize) -> f32 {
    let mut v = POW2_KNOT[m / KNOT_STEP];
    for _ in 0..m % KNOT_STEP {
        v *= POW2_STEP;
    }
    #[allow(clippy::cast_possible_truncation)] // f64 → f32 rounding is the point
    {
        v as f32
    }
}

#[cfg(test)]
const fn pow2_frac() -> [f32; 1024] {
    let mut t = [0f32; 1024];
    let mut v = 1f64;
    let mut m = 0;
    while m < 1024 {
        #[allow(clippy::cast_possible_truncation)] // f64 → f32 rounding is the point
        {
            t[m] = v as f32;
        }
        v *= POW2_STEP;
        m += 1;
    }
    t
}

/// `2^{L/1024}` (design 17 §1): `2^{⌊L/1024⌋}` built from the exponent bits times
/// `T[L mod 1024]` — no runtime exponential (D-0012). `L` within ±126 octaves.
pub fn scale_of(l: i32) -> f32 {
    let oct = l.div_euclid(1024).clamp(-126, 127);
    let frac = l.rem_euclid(1024);
    #[allow(clippy::cast_sign_loss)] // 1 ≤ oct + 127 ≤ 254; 0 ≤ frac < 1024
    let p = f32::from_bits(((oct + 127) as u32) << 23);
    #[allow(clippy::cast_sign_loss)]
    let t = pow2_frac_at(frac as usize);
    p * t
}

/// Mask scale of quality step `v` (`v ≤ 9`) on a stereo stream (the encoder reads
/// [`default_l`] through `Config::vbr_scale`; task E-44).
#[cfg(test)]
pub fn quality_scale(v: u8) -> f32 {
    scale_of(L_V[usize::from(v.min(9))])
}

/// Xing `quality` field of step `v` (design 17 §5.1): `100 − 10v`.
pub const fn xing_quality(v: u8) -> u32 {
    100 - 10 * v as u32
}

/// Highest table bitrate of a version (kbit/s): 320 (MPEG-1) or 160 (LSF).
pub const fn kbps_max(lsf: bool) -> u16 {
    if lsf {
        160
    } else {
        320
    }
}

/// Lowest bitrate index (`i_min`, design 17 §2.2) and highest (`i_max`).
pub const I_MIN: u8 = 1;
/// See [`I_MIN`].
pub const I_MAX: u8 = 14;

/// LAME byte L+20 of a VBR stream: `i_min`'s bitrate (design 17 §5.1).
pub fn min_kbps(template: &FrameHeader) -> u8 {
    let h = FrameHeader {
        bitrate_index: I_MIN,
        ..*template
    };
    h.bitrate_kbps()
        .and_then(|k| u8::try_from(k).ok())
        .unwrap_or(0)
}

/// Frame length in bytes at bitrate index `i` (no padding — VBR/ABR never pad, 10 §4.5).
pub fn frame_len_at(template: &FrameHeader, i: u8) -> usize {
    let h = FrameHeader {
        bitrate_index: i,
        padding: false,
        ..*template
    };
    h.frame_len().unwrap_or(0)
}

/// The smallest index `i ∈ [I_MIN, I_MAX]` with `q + slots(i) ≥ used` (design 17 §2.2),
/// `None` when even `I_MAX` is too small (the capped branch of §10.5).
pub fn pick_index(template: &FrameHeader, overhead: usize, q: usize, used: usize) -> Option<u8> {
    (I_MIN..=I_MAX).find(|&i| q + frame_len_at(template, i).saturating_sub(overhead) >= used)
}

/// S-81 (design 17 §10.23, C72): the VBR reservoir hold — a PE-free level rule (D-0151 ③).
/// A frame takes the smallest index that leaves the reservoir at least at
/// `min(level, q + fill, max_begin)` bytes after it (so the level is refilled by at most `fill`
/// bytes a frame and then held); when no index can (the frame is too large), the plain smallest
/// feasible index — the frame draws the held bytes. Only the bitstream length moves; the noise
/// target and the coded frame are the same (the capped branch reads the reservoir it is given).
///
/// Task E-91 (D-0471, T-182): both builds — part of VBR V2's default ([`V2_HOLD`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReservoirHold {
    /// The held level (bytes, ≤ 511).
    pub level: u16,
    /// The largest refill a frame (bytes, ≥ 1).
    pub fill: u16,
}

impl ReservoirHold {
    /// `level` 1…511, `fill` 1…511.
    pub const fn is_valid(self) -> bool {
        self.level >= 1 && self.level <= 511 && self.fill >= 1 && self.fill <= 511
    }

    /// The index for a frame of `used` main-data bytes with `q` reservoir bytes before it.
    pub fn pick(
        self,
        template: &FrameHeader,
        overhead: usize,
        q: usize,
        used: usize,
        max_begin: usize,
    ) -> Option<u8> {
        let target = usize::from(self.level)
            .min(q + usize::from(self.fill))
            .min(max_begin);
        (I_MIN..=I_MAX)
            .find(|&i| q + frame_len_at(template, i).saturating_sub(overhead) >= used + target)
            .or_else(|| pick_index(template, overhead, q, used))
    }
}

/// Xing flags (frames, bytes, TOC); quality adds `0x8`.
const XING_FLAGS_TOC: u32 = 0x1 | 0x2 | 0x4;
/// Xing quality flag.
const XING_FLAG_QUALITY: u32 = 0x8;
/// Xing body with frames, bytes and TOC: signature, flags, frames, bytes, TOC (quality adds
/// 4 bytes).
const XING_BODY_LEN: usize = 4 + 4 + 4 + 4 + XING_TOC_LEN;
/// LAME extension (design 10 §5.1).
const LAME_EXT_LEN: usize = 36;

/// Header and length of the VBR tag frame: the template's version, rate and mode at the
/// **smallest** bitrate index that holds Xing (with TOC and quality) + LAME (design 17
/// §5.1). Settled by the configuration alone, so the placeholder and the final tag have the
/// same length.
#[cfg(test)]
pub fn tag_header(template: &FrameHeader) -> Option<(FrameHeader, usize)> {
    tag_header_q(template, true)
}

/// [`tag_header`] with or without the Xing quality field (design 17 §5.1: VBR has it, ABR
/// not — task E-11c).
pub fn tag_header_q(template: &FrameHeader, quality: bool) -> Option<(FrameHeader, usize)> {
    let mut h = FrameHeader {
        crc_protected: false,
        padding: false,
        private: false,
        ..*template
    };
    let need = h.main_data_offset() + XING_BODY_LEN + 4 * usize::from(quality) + LAME_EXT_LEN;
    for i in I_MIN..=I_MAX {
        h.bitrate_index = i;
        if h.frame_len().is_some_and(|n| n >= need) {
            return h.frame_len().map(|n| (h, n));
        }
    }
    None
}

/// A placeholder VBR/ABR tag frame: the tag header ([`tag_header_q`]), `"Xing"` with no
/// flags (design 17 §6 — overwritten by the caller after flush).
pub fn placeholder(template: &FrameHeader, quality: bool) -> Option<Vec<u8>> {
    let (h, len) = tag_header_q(template, quality)?;
    let mut f = alloc::vec![0u8; len];
    f[..4].copy_from_slice(&h.to_bytes());
    let x = h.main_data_offset();
    f[x..x + 4].copy_from_slice(b"Xing");
    Some(f)
}

/// Frame index record for the TOC (design 17 §5.2): the bitrate index of every audio frame,
/// two frames per byte (low nibble first).
#[derive(Debug, Clone, Default)]
pub struct IndexLog {
    nibbles: Vec<u8>,
    frames: u64,
}

impl IndexLog {
    /// Record the next frame's index.
    pub fn push(&mut self, i: u8) {
        if self.frames % 2 == 0 {
            self.nibbles.push(i & 0x0F);
        } else if let Some(b) = self.nibbles.last_mut() {
            *b |= (i & 0x0F) << 4;
        }
        self.frames += 1;
    }

    /// Index of frame `j` (`j < frames`).
    fn at(&self, j: u64) -> u8 {
        #[allow(clippy::cast_possible_truncation)] // j/2 < len
        let b = self.nibbles[(j / 2) as usize];
        if j % 2 == 0 {
            b & 0x0F
        } else {
            b >> 4
        }
    }

    /// TOC of the stream (design 17 §5.2): entry `i` = `⌊256·(tag_len + off[j])/total⌋`,
    /// `j = ⌊i·F/100⌋`, `off[j]` the bytes of the audio frames before `j` (one pass, u64).
    pub fn toc(&self, template: &FrameHeader, tag_len: u64) -> [u8; XING_TOC_LEN] {
        let f = self.frames;
        let len = |i: u8| frame_len_at(template, i) as u64;
        let audio: u64 = (0..f).map(|j| len(self.at(j))).sum();
        let total = (tag_len + audio).max(1);
        let mut toc = [0u8; XING_TOC_LEN];
        let mut j = 0u64;
        let mut off = 0u64;
        for (i, t) in toc.iter_mut().enumerate() {
            let target = i as u64 * f / XING_TOC_LEN as u64;
            while j < target {
                off += len(self.at(j));
                j += 1;
            }
            *t = u8::try_from(((tag_len + off) * 256 / total).min(255)).unwrap_or(255);
        }
        toc
    }
}

/// Field values of the VBR Xing/LAME tag (design 17 §5.1).
#[derive(Debug, Clone, Copy)]
pub struct VbrTag {
    /// Audio frames.
    pub frames: u32,
    /// Audio bytes (the tag frame not counted).
    pub audio_bytes: u32,
    /// TOC.
    pub toc: [u8; XING_TOC_LEN],
    /// Xing quality (0..=100); `None` writes no quality field (ABR, design 17 §5.1).
    pub quality: Option<u32>,
    /// Encoder string.
    pub encoder: [u8; 9],
    /// LAME VBR method nibble (3 = VBR, 2 = ABR).
    pub vbr_method: u8,
    /// Lowpass byte (100 Hz units).
    pub lowpass: u8,
    /// LAME byte L+20 (ABR target / VBR minimum bitrate, kbit/s, ≤ 255).
    pub min_kbps: u8,
    /// Encoder delay.
    pub enc_delay: u16,
    /// Encoder padding.
    pub enc_padding: u16,
    /// Music CRC.
    pub music_crc: u16,
}

/// Write the VBR tag frame into `out` (exactly [`tag_header`]'s length); `None` when it
/// does not fit or the byte count overflows 32 bits. Same layout as core's
/// `write_info_frame_fields` plus the Xing quality field and LAME byte L+20 (requested for
/// core — STATUS-enc).
#[allow(clippy::many_single_char_names)] // offsets named as in core's writer
pub fn write_tag(template: &FrameHeader, f: &VbrTag, out: &mut [u8]) -> Option<usize> {
    let (h, len) = tag_header_q(template, f.quality.is_some())?;
    let total = u32::try_from(len).ok()?.checked_add(f.audio_bytes)?;
    let frame = out.get_mut(..len)?;
    frame.fill(0);
    frame[..4].copy_from_slice(&h.to_bytes());
    let x = h.main_data_offset();
    frame[x..x + 4].copy_from_slice(b"Xing");
    let flags = XING_FLAGS_TOC | f.quality.map_or(0, |_| XING_FLAG_QUALITY);
    frame[x + 4..x + 8].copy_from_slice(&flags.to_be_bytes());
    frame[x + 8..x + 12].copy_from_slice(&f.frames.to_be_bytes());
    frame[x + 12..x + 16].copy_from_slice(&total.to_be_bytes());
    frame[x + 16..x + 16 + XING_TOC_LEN].copy_from_slice(&f.toc);
    let q = x + 16 + XING_TOC_LEN;
    let l = match f.quality {
        Some(v) => {
            frame[q..q + 4].copy_from_slice(&v.to_be_bytes());
            q + 4
        }
        None => q,
    };
    frame[l..l + 9].copy_from_slice(&f.encoder);
    frame[l + 9] = f.vbr_method & 0x0F;
    frame[l + 10] = f.lowpass;
    frame[l + 20] = f.min_kbps;
    let gap = (u32::from(f.enc_delay & 0xFFF) << 12) | u32::from(f.enc_padding & 0xFFF);
    frame[l + 21..l + 24].copy_from_slice(&gap.to_be_bytes()[1..]);
    frame[l + 28..l + 32].copy_from_slice(&total.to_be_bytes());
    frame[l + 32..l + 34].copy_from_slice(&f.music_crc.to_be_bytes());
    let crc = crc16_lame(&frame[..l + 34]);
    frame[l + 34..l + 36].copy_from_slice(&crc.to_be_bytes());
    Some(len)
}

/// S-74: [`ln_f64`] for the light pass's segment spread (experiments).
#[cfg(feature = "experiments")]
pub(crate) fn ln_f64_exp(x: f64) -> f64 {
    ln_f64(x)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pow2_table_is_exact() {
        for (m, &t) in POW2_FRAC.iter().enumerate() {
            #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
            let want = libm_exp2(m as f64 / 1024.0) as f32;
            assert_eq!(t.to_bits(), want.to_bits(), "m = {m}");
        }
        assert_eq!(scale_of(0).to_bits(), 1f32.to_bits());
        assert_eq!(scale_of(1024).to_bits(), 2f32.to_bits());
        assert_eq!(scale_of(-2048).to_bits(), 0.25f32.to_bits());
        assert_eq!(scale_of(-512).to_bits(), (POW2_FRAC[512] / 2.0).to_bits());
        // E-57: the checkpointed product is the table bit for bit.
        for (m, &t) in POW2_FRAC.iter().enumerate() {
            assert_eq!(pow2_frac_at(m).to_bits(), t.to_bits(), "knot m = {m}");
        }
    }

    /// `2^x` in f64 by `std` (tests only).
    fn libm_exp2(x: f64) -> f64 {
        extern crate std;
        std::primitive::f64::exp2(x)
    }

    #[test]
    fn tag_header_matches_design_table() {
        // 17 §5.1 table (quality included): (rate, mono?) → (kbps, bytes).
        let cases: [(u32, bool, u16, usize); 12] = [
            (32_000, false, 48, 216),
            (44_100, false, 64, 208),
            (48_000, false, 64, 192),
            (16_000, false, 40, 180),
            (22_050, false, 56, 182),
            (24_000, false, 64, 192),
            (32_000, true, 40, 180),
            (44_100, true, 56, 182),
            (48_000, true, 64, 192),
            (16_000, true, 40, 180),
            (22_050, true, 56, 182),
            (24_000, true, 64, 192),
        ];
        for (fs, mono, kbps, bytes) in cases {
            let c = crate::encoder::Config::new(if mono { 1 } else { 2 }, fs, 32).unwrap();
            let (h, n) = tag_header(&c.header).unwrap();
            assert_eq!(
                (h.bitrate_kbps(), n),
                (Some(kbps), bytes),
                "{fs} mono {mono}"
            );
        }
    }
}
