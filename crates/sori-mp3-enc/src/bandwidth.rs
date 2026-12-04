//! Bandwidth, part ① (task E-08a, design 14 §2, §4, §6): the lowpass upper-limit table, the
//! cut itself (MDCT coefficients after the alias butterflies, before stereo coding and
//! quantisation) and the sample-rate advice for callers.
//!
//! The cut is a fixed policy chosen from the configuration (14 §4, the "fast" preset level):
//! every line at or above `k_c` is set to 0 in every granule.
//!
//! Part ② (task E-08b, 14 §3): the boundary zone `Z = [b_max−2, b_max]` of long granules on
//! the hull path ([`crate::QuantSearch::Hull`]) — [`BandHysteresis`] scales or removes the
//! "band zero" point of those bands from the state of the last final long granule
//! (`BandState`), and [`Overrides::s_band_offset`](crate::Overrides) lowers the zone of
//! the S channel by one band with its `b_max` band zero (14 §3.4). Both are experiment
//! flags, off by default (D-0111). Task E-08c (14 §3.2.1, S-25) adds
//! [`BandHysteresis::Audible`] and [`BandHysteresis::Smoothed`].
//!
//! Determinism (D-0012, 14 §5): the table is integer constants and the cut is assignment of
//! 0; [`Cutoff::from_hz`] is integer arithmetic only.

use sori_mp3_core::tables::{SFB_LONG, SFB_SHORT};
use sori_mp3_core::BlockType;

use crate::rate::MAX_BANDS;

/// Where a granule is cut: long line `k_c` (`0..=576`, lines ≥ `long` are 0) and the short
/// line of every window (`0..=192`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cutoff {
    /// First zeroed line of long, start and stop blocks (576 = no cut).
    pub long: u16,
    /// First zeroed line of each short window (192 = no cut).
    pub short: u8,
}

impl Cutoff {
    /// No cut at all.
    pub const NONE: Self = Self {
        long: 576,
        short: 192,
    };

    /// Whether nothing is cut.
    pub fn is_none(self) -> bool {
        self.long >= 576 && self.short >= 192
    }

    /// The cut for a lowpass frequency `f` Hz at sample rate `fs` (design 14 §2.1 rounding,
    /// `EncoderConfig.lowpass_hz`): `f_c = min(f, fs/2)`; if `f_c` is at or above the start
    /// of long sfb 21, line-level inside sfb 21 with `k_c = min(576, round(f_c·1152/fs))`,
    /// else the long sfb boundary `SFB_LONG[b]` (`b = 1..=21`) nearest to `f_c`, ties to the
    /// wider one. The short cut is the same rule on the short table at the realised long
    /// frequency `k_c·fs/1152` (short line ↔ `fs/384`, so the short position is `k_c/3`).
    /// Integer arithmetic only: Hz distances are compared multiplied by 1152.
    ///
    /// `None` if `fs` is not an MPEG-1/2 rate.
    pub fn from_hz(fs: u32, f: u32) -> Option<Self> {
        let row = sfb_row_of(fs)?;
        let fs = u64::from(fs);
        let f = u64::from(f).min(fs / 2);
        let long = &SFB_LONG[row];
        // Positions scaled by 1152/fs·fs = everything in "Hz·1152" units.
        let fc = f * 1152;
        let k_long = if fc >= u64::from(long[21]) * fs {
            // round(f·1152/fs) = ⌊(2·f·1152 + fs) / (2·fs)⌋ (Python floor(x + 0.5)).
            (2 * fc + fs) / (2 * fs)
        } else {
            nearest(&long[1..=21], |b| u64::from(b) * fs, fc)
        }
        .min(576);
        #[allow(clippy::cast_possible_truncation)] // ≤ 576
        let k_long = k_long as u16;
        Some(Self {
            long: k_long,
            short: short_of(row, k_long),
        })
    }
}

/// Short cut for a realised long cut `k_long` (design 14 §2.1 "short 블록"): short line
/// `k_long/3`; inside short sfb 12 line-level `round(k_long/3)`, else the nearest short
/// boundary (`b = 1..=12`, ties wider), compared as `|3·Sh[b] − k_long|`.
fn short_of(row: usize, k_long: u16) -> u8 {
    let sh = &SFB_SHORT[row];
    let k = u64::from(k_long);
    let s = if k >= 3 * u64::from(sh[12]) {
        (2 * k + 3) / 6
    } else {
        nearest(&sh[1..=12], |b| 3 * u64::from(b), k)
    }
    .min(192);
    #[allow(clippy::cast_possible_truncation)] // ≤ 192
    let s = s as u8;
    s
}

/// The boundary of `bounds` (ascending) whose scaled position `pos(b)` is nearest to `x`;
/// ties go to the later (wider) one. Returns the boundary itself (a line number).
fn nearest(bounds: &[u16], pos: impl Fn(u16) -> u64, x: u64) -> u64 {
    let mut best = (u64::MAX, 0u16);
    for &b in bounds {
        let d = pos(b).abs_diff(x);
        if d <= best.0 {
            best = (d, b);
        }
    }
    u64::from(best.1)
}

/// Row of [`SFB_LONG`] / [`SFB_SHORT`] for an MPEG-1/2 sample rate (`sfb_table_index`
/// order: 44.1, 48, 32, 22.05, 24, 16 kHz).
fn sfb_row_of(fs: u32) -> Option<usize> {
    Some(match fs {
        44_100 => 0,
        48_000 => 1,
        32_000 => 2,
        22_050 => 3,
        24_000 => 4,
        16_000 => 5,
        _ => return None,
    })
}

/// One row of the lowpass upper-limit table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LowpassRow {
    /// Sample rate, Hz.
    pub fs: u32,
    /// CBR bitrate (or nominal bitrate), kbit/s.
    pub kbps: u16,
    /// Long cut line `k_c`.
    pub long: u16,
    /// Channels (1 or 2).
    pub ch: u8,
    /// Short cut line.
    pub short: u8,
}

const fn row(fs: u32, ch: u8, kbps: u16, long: u16, short: u8) -> LowpassRow {
    LowpassRow {
        fs,
        kbps,
        long,
        ch,
        short,
    }
}

/// Lowpass upper limits (design 14 §2, D-0069 ①): `(fs, channels, kbps) → (k_c long,
/// k_c short)`, every `L` row of `docs/design/tables/lowpass-table.txt` as generated by
/// `docs/design/tables/gen_lowpass_table.py --write` (columns 2, 3, 4, 8, 11). Rule:
/// `R_eff = kbps` (stereo) / `2·kbps` (mono), `f_c = min(16000·√(R_eff/128), cap, fs/2)`,
/// cap 19.5 kHz at 44.1 kHz and 20 kHz at 48 kHz, rounded as [`Cutoff::from_hz`]. The test
/// `table_equals_design_file` compares this with the file.
pub const LOWPASS_TABLE: [LowpassRow; 168] = [
    row(32000, 2, 32, 296, 104),
    row(32000, 2, 40, 296, 104),
    row(32000, 2, 48, 364, 138),
    row(32000, 2, 56, 364, 138),
    row(32000, 2, 64, 448, 138),
    row(32000, 2, 80, 448, 138),
    row(32000, 2, 96, 448, 138),
    row(32000, 2, 112, 550, 183),
    row(32000, 2, 128, 576, 192),
    row(32000, 2, 160, 576, 192),
    row(32000, 2, 192, 576, 192),
    row(32000, 2, 224, 576, 192),
    row(32000, 2, 256, 576, 192),
    row(32000, 2, 320, 576, 192),
    row(32000, 1, 32, 448, 138),
    row(32000, 1, 40, 448, 138),
    row(32000, 1, 48, 448, 138),
    row(32000, 1, 56, 550, 183),
    row(32000, 1, 64, 576, 192),
    row(32000, 1, 80, 576, 192),
    row(32000, 1, 96, 576, 192),
    row(32000, 1, 112, 576, 192),
    row(32000, 1, 128, 576, 192),
    row(32000, 1, 160, 576, 192),
    row(32000, 1, 192, 576, 192),
    row(32000, 1, 224, 576, 192),
    row(32000, 1, 256, 576, 192),
    row(32000, 1, 320, 576, 192),
    row(44100, 2, 32, 196, 66),
    row(44100, 2, 40, 238, 84),
    row(44100, 2, 48, 238, 84),
    row(44100, 2, 56, 288, 106),
    row(44100, 2, 64, 288, 106),
    row(44100, 2, 80, 342, 106),
    row(44100, 2, 96, 342, 106),
    row(44100, 2, 112, 418, 139),
    row(44100, 2, 128, 418, 139),
    row(44100, 2, 160, 467, 156),
    row(44100, 2, 192, 509, 170),
    row(44100, 2, 224, 509, 170),
    row(44100, 2, 256, 509, 170),
    row(44100, 2, 320, 509, 170),
    row(44100, 1, 32, 288, 106),
    row(44100, 1, 40, 342, 106),
    row(44100, 1, 48, 342, 106),
    row(44100, 1, 56, 418, 139),
    row(44100, 1, 64, 418, 139),
    row(44100, 1, 80, 467, 156),
    row(44100, 1, 96, 509, 170),
    row(44100, 1, 112, 509, 170),
    row(44100, 1, 128, 509, 170),
    row(44100, 1, 160, 509, 170),
    row(44100, 1, 192, 509, 170),
    row(44100, 1, 224, 509, 170),
    row(44100, 1, 256, 509, 170),
    row(44100, 1, 320, 509, 170),
    row(48000, 2, 32, 190, 64),
    row(48000, 2, 40, 230, 80),
    row(48000, 2, 48, 230, 80),
    row(48000, 2, 56, 276, 100),
    row(48000, 2, 64, 276, 100),
    row(48000, 2, 80, 330, 100),
    row(48000, 2, 96, 330, 100),
    row(48000, 2, 112, 384, 128),
    row(48000, 2, 128, 384, 128),
    row(48000, 2, 160, 429, 143),
    row(48000, 2, 192, 470, 157),
    row(48000, 2, 224, 480, 160),
    row(48000, 2, 256, 480, 160),
    row(48000, 2, 320, 480, 160),
    row(48000, 1, 32, 276, 100),
    row(48000, 1, 40, 330, 100),
    row(48000, 1, 48, 330, 100),
    row(48000, 1, 56, 384, 128),
    row(48000, 1, 64, 384, 128),
    row(48000, 1, 80, 429, 143),
    row(48000, 1, 96, 470, 157),
    row(48000, 1, 112, 480, 160),
    row(48000, 1, 128, 480, 160),
    row(48000, 1, 160, 480, 160),
    row(48000, 1, 192, 480, 160),
    row(48000, 1, 224, 480, 160),
    row(48000, 1, 256, 480, 160),
    row(48000, 1, 320, 480, 160),
    row(16000, 2, 8, 284, 104),
    row(16000, 2, 16, 396, 134),
    row(16000, 2, 24, 522, 174),
    row(16000, 2, 32, 576, 192),
    row(16000, 2, 40, 576, 192),
    row(16000, 2, 48, 576, 192),
    row(16000, 2, 56, 576, 192),
    row(16000, 2, 64, 576, 192),
    row(16000, 2, 80, 576, 192),
    row(16000, 2, 96, 576, 192),
    row(16000, 2, 112, 576, 192),
    row(16000, 2, 128, 576, 192),
    row(16000, 2, 144, 576, 192),
    row(16000, 2, 160, 576, 192),
    row(16000, 1, 8, 396, 134),
    row(16000, 1, 16, 576, 192),
    row(16000, 1, 24, 576, 192),
    row(16000, 1, 32, 576, 192),
    row(16000, 1, 40, 576, 192),
    row(16000, 1, 48, 576, 192),
    row(16000, 1, 56, 576, 192),
    row(16000, 1, 64, 576, 192),
    row(16000, 1, 80, 576, 192),
    row(16000, 1, 96, 576, 192),
    row(16000, 1, 112, 576, 192),
    row(16000, 1, 128, 576, 192),
    row(16000, 1, 144, 576, 192),
    row(16000, 1, 160, 576, 192),
    row(22050, 2, 8, 200, 74),
    row(22050, 2, 16, 284, 100),
    row(22050, 2, 24, 336, 100),
    row(22050, 2, 32, 396, 132),
    row(22050, 2, 40, 464, 174),
    row(22050, 2, 48, 522, 174),
    row(22050, 2, 56, 553, 184),
    row(22050, 2, 64, 576, 192),
    row(22050, 2, 80, 576, 192),
    row(22050, 2, 96, 576, 192),
    row(22050, 2, 112, 576, 192),
    row(22050, 2, 128, 576, 192),
    row(22050, 2, 144, 576, 192),
    row(22050, 2, 160, 576, 192),
    row(22050, 1, 8, 284, 100),
    row(22050, 1, 16, 396, 132),
    row(22050, 1, 24, 522, 174),
    row(22050, 1, 32, 576, 192),
    row(22050, 1, 40, 576, 192),
    row(22050, 1, 48, 576, 192),
    row(22050, 1, 56, 576, 192),
    row(22050, 1, 64, 576, 192),
    row(22050, 1, 80, 576, 192),
    row(22050, 1, 96, 576, 192),
    row(22050, 1, 112, 576, 192),
    row(22050, 1, 128, 576, 192),
    row(22050, 1, 144, 576, 192),
    row(22050, 1, 160, 576, 192),
    row(24000, 2, 8, 194, 62),
    row(24000, 2, 16, 278, 104),
    row(24000, 2, 24, 332, 104),
    row(24000, 2, 32, 394, 136),
    row(24000, 2, 40, 464, 136),
    row(24000, 2, 48, 464, 136),
    row(24000, 2, 56, 540, 180),
    row(24000, 2, 64, 543, 181),
    row(24000, 2, 80, 576, 192),
    row(24000, 2, 96, 576, 192),
    row(24000, 2, 112, 576, 192),
    row(24000, 2, 128, 576, 192),
    row(24000, 2, 144, 576, 192),
    row(24000, 2, 160, 576, 192),
    row(24000, 1, 8, 278, 104),
    row(24000, 1, 16, 394, 136),
    row(24000, 1, 24, 464, 136),
    row(24000, 1, 32, 543, 181),
    row(24000, 1, 40, 576, 192),
    row(24000, 1, 48, 576, 192),
    row(24000, 1, 56, 576, 192),
    row(24000, 1, 64, 576, 192),
    row(24000, 1, 80, 576, 192),
    row(24000, 1, 96, 576, 192),
    row(24000, 1, 112, 576, 192),
    row(24000, 1, 128, 576, 192),
    row(24000, 1, 144, 576, 192),
    row(24000, 1, 160, 576, 192),
];

/// The table cut for `(fs, channels, kbps)` (design 14 §2.2): the row of that bitrate, or
/// of the nearest table bitrate below it (the lowest row if none is below — VBR/ABR
/// nominal rates, 14 §2.2). `None` for a sample rate or channel count without rows.
pub fn table_cutoff(fs: u32, channels: u8, kbps: u16) -> Option<Cutoff> {
    let mut best: Option<&LowpassRow> = None;
    let mut lowest: Option<&LowpassRow> = None;
    for r in LOWPASS_TABLE
        .iter()
        .filter(|r| r.fs == fs && r.ch == channels)
    {
        if lowest.is_none_or(|l| r.kbps < l.kbps) {
            lowest = Some(r);
        }
        if r.kbps <= kbps && best.is_none_or(|b| r.kbps > b.kbps) {
            best = Some(r);
        }
    }
    best.or(lowest).map(|r| Cutoff {
        long: r.long,
        short: r.short,
    })
}

/// Realised cut frequency of long line `k_long` at `fs`, rounded to Hz:
/// `round(k_long·fs/1152)`.
pub fn cut_hz(fs: u32, k_long: u16) -> u32 {
    let v = (u64::from(k_long) * u64::from(fs) + 576) / 1152;
    u32::try_from(v).unwrap_or(u32::MAX)
}

/// LAME tag lowpass byte (design 10 §5.1, 14 §2.2): the realised cut `k_long·fs/1152` Hz in
/// units of 100 Hz, rounded half up (`⌊(k·fs + 57600) / 115200⌋`), at most 255. No cut at
/// all (lines up to Nyquist kept) still writes `fs/2` — the band the stream carries.
pub fn lame_lowpass_byte(fs: u32, cut: Cutoff) -> u8 {
    let v = (u64::from(cut.long) * u64::from(fs) + 57_600) / 115_200;
    u8::try_from(v).unwrap_or(u8::MAX)
}

/// Apply the cut to one granule/channel (design 14 §2.3): `xr` in subband order as the
/// hybrid filterbank gives it — long/start/stop `xr[k]`, `k ≥ cut.long` → 0; short window
/// `w` line `f` at `xr[18·(f/6) + 6w + f%6]`, `f ≥ cut.short` → 0 (all three windows).
pub fn lowpass(xr: &mut [f32; 576], bt: BlockType, cut: Cutoff) {
    if bt == BlockType::Short {
        for f in usize::from(cut.short)..192 {
            for w in 0..3 {
                xr[18 * (f / 6) + 6 * w + f % 6] = 0.0;
            }
        }
    } else {
        for v in &mut xr[usize::from(cut.long).min(576)..] {
            *v = 0.0;
        }
    }
}

/// Why [`crate::Encoder::recommended_sample_rate`] advises its rate (design 14 §6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RateReason {
    /// The cut is well above half the Nyquist frequency: keep the input rate.
    Keep,
    /// Keep the input rate, but `alternative` is reasonable too (`R_eff = 80`).
    KeepBorderline,
    /// The cut is near or below half the input Nyquist: the MPEG-2 half rate
    /// (22.05 / 24 / 16 kHz).
    Half,
    /// `R_eff ≤ 40`: 16 kHz (MPEG-2).
    To16k,
    /// Half would fit but that bitrate is not in the MPEG-2 table (8..160): keep.
    BitrateNotInLsf,
    /// The input rate is not an MPEG-1/2 rate (or the channel count is not 1 or 2): it
    /// cannot be encoded (D-0053 ⑪).
    UnsupportedInput,
}

/// Sample-rate advice (design 14 §6.1): information only — whether to resample is the
/// caller's policy (D-0049 ②).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SampleRateAdvice {
    /// Advised input sample rate (the input rate when keeping).
    pub sample_rate: u32,
    /// Why.
    pub reason: RateReason,
    /// The other reasonable choice: 32 kHz on the borderline row of 44.1/48 kHz input;
    /// the input rate itself with `Half` / `To16k` while the encoder cannot encode MPEG-2
    /// rates from MPEG-1 settings (D-0069 ⑤).
    pub alternative: Option<u32>,
    /// Cut frequency (Hz) realised at `sample_rate` by the table (§2) — for messages.
    pub cutoff_hz: u32,
}

/// MPEG-2 (LSF) bitrates, kbit/s.
pub(crate) const LSF_KBPS: [u16; 14] = [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];

/// Design 14 §6.2 (`A` rows of `lowpass-table.txt`): pure, no allocation.
pub fn recommended_sample_rate(
    input_rate: u32,
    bitrate_kbps: u16,
    channels: u8,
) -> SampleRateAdvice {
    let advice = |sample_rate, reason, alternative| SampleRateAdvice {
        sample_rate,
        reason,
        alternative,
        cutoff_hz: table_cutoff(sample_rate, channels, bitrate_kbps)
            .map_or(0, |c| cut_hz(sample_rate, c.long)),
    };
    let half = match input_rate {
        44_100 => 22_050,
        48_000 => 24_000,
        32_000 => 16_000,
        16_000 | 22_050 | 24_000 if (1..=2).contains(&channels) => {
            // Already MPEG-2: never lower (no MPEG-2.5, D-0053 ⑪).
            return advice(input_rate, RateReason::Keep, None);
        }
        _ => {
            return SampleRateAdvice {
                sample_rate: input_rate,
                reason: RateReason::UnsupportedInput,
                alternative: None,
                cutoff_hz: 0,
            }
        }
    };
    if !(1..=2).contains(&channels) {
        return SampleRateAdvice {
            sample_rate: input_rate,
            reason: RateReason::UnsupportedInput,
            alternative: None,
            cutoff_hz: 0,
        };
    }
    let r_eff = u32::from(bitrate_kbps) * if channels == 1 { 2 } else { 1 };
    if r_eff >= 96 {
        return advice(input_rate, RateReason::Keep, None);
    }
    if r_eff >= 80 {
        let alt = (input_rate != 32_000).then_some(32_000);
        return advice(input_rate, RateReason::KeepBorderline, alt);
    }
    if !LSF_KBPS.contains(&bitrate_kbps) {
        return advice(input_rate, RateReason::BitrateNotInLsf, None);
    }
    // LSF encoding from these settings is not available yet: the input rate stays a valid
    // alternative (D-0069 ⑤).
    // 32 kHz input: the half rate is 16 kHz already, so `R_eff ≤ 40` is `Half` too.
    let target = if r_eff >= 48 { half } else { 16_000 };
    let reason = if target == half {
        RateReason::Half
    } else {
        RateReason::To16k
    };
    advice(target, reason, Some(input_rate))
}

/// Boundary-zone hysteresis of the hull path (design 14 §3.2, §3.2.1; tasks E-08b, E-08c).
/// Experiment flag until 14 §7.3 ③ (D-0111); [`crate::QuantSearch::Gain`] ignores it (14 §4,
/// §3.2.1 "Gain·Hull").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BandHysteresis {
    /// Pure cost: the band-zero point is an ordinary hull point (`ε = 0`, `H_bw = 0` — the
    /// behaviour before E-08b). The default.
    #[default]
    Off,
    /// 14 §3.2: `ε_on = 0.05`, `ε_off = 0.02`, minimum hold `H_bw = 4` long granules.
    Default,
    /// 14 §3.2.1 (S-25 recommendation): the §3.2 scaling, but the hold is
    /// `H_aud = ⌈f_s/1152⌉` long granules after an *audible* flip
    /// (`max(D_0,g−1, D_0,g) > 1`) and binds only audible granules; inaudible flips do not
    /// restart it; and a frame never goes back and forth between its two granules (cleaned
    /// up to (off, off) after finalising).
    Audible,
    /// 14 §3.2.1 (iii), side branch: the decision on the mean of the last `N = 4` granules'
    /// `x = ln(J_on/D_0)` (history at the final `λ*`), exponent clipped to `[−10, 10]`, hold
    /// `H_bw = 4` as [`Self::Default`].
    Smoothed,
    /// 14 §3.2.2 (S-31, task E-08e): [`Self::Audible`] with its two holes closed — a held-on
    /// audible band with no coded point in its 09 §6.1 window takes the coarsest finer
    /// scalefactor (`hi + 1 ..= SFMAX_b`) that codes a non-zero line (none: exception E1,
    /// the band-zero point stays); a held-off audible band whose `D_0,g` exceeds
    /// `θ_rel = 10^{release_db/10}` is released to the §3.2 scaling (an audible flip, age 1).
    /// `release_db` ∈ {6, 10} (else [`crate::Feature::BandReleaseRange`]). Experiment
    /// (D-0138 ①).
    #[cfg(feature = "experiments")]
    #[doc(hidden)]
    AudibleRelease {
        /// `r` of `θ_rel = 10^{r/10}` in dB: 6 or 10.
        release_db: u8,
    },
}

impl BandHysteresis {
    /// [`Self::Audible`] or [`Self::AudibleRelease`]: the 14 §3.2.1 hold, age and frame
    /// clean-up.
    pub(crate) const fn is_audible(self) -> bool {
        match self {
            Self::Audible => true,
            #[cfg(feature = "experiments")]
            Self::AudibleRelease { .. } => true,
            _ => false,
        }
    }

    /// `release_db` ∈ {6, 10} where present (14 §3.2.2).
    #[cfg(feature = "experiments")]
    pub(crate) const fn is_valid(self) -> bool {
        match self {
            Self::AudibleRelease { release_db } => release_db == 6 || release_db == 10,
            _ => true,
        }
    }
}

/// `θ_rel = 10^{r/10}` of [`BandHysteresis::AudibleRelease`] (14 §3.2.2: two `f32`
/// literals, `r` ∈ {6, 10}).
#[cfg(feature = "experiments")]
pub(crate) const fn release_theta(release_db: u8) -> f32 {
    if release_db == 6 {
        3.981_071_7f32
    } else {
        10.0f32
    }
}

/// `1 − ε_on` (14 §3.2, §5: a fixed `f32` literal).
pub(crate) const ON_SCALE: f32 = 0.95f32;
/// `1 / (1 − ε_off)` (14 §3.2, §5: a fixed `f32` literal, folded at compile time).
pub(crate) const OFF_SCALE: f32 = 1.0f32 / 0.98f32;
/// Minimum hold `H_bw` in long granules (14 §3.2).
pub(crate) const H_BW: u8 = 4;
/// `t` of [`BandHysteresis::Smoothed`] for a band that is on: `−ln(1 − ε_off)` (14 §3.2.1
/// (iii), `f32` literal of `−ln 0.98`).
pub(crate) const T_OFF: f32 = 0.020_202_707f32;
/// `t` for a band that is off: `ln(1 − ε_on)` (`f32` literal of `ln 0.95`).
pub(crate) const T_ON: f32 = -0.051_293_294f32;
/// Granules averaged by [`BandHysteresis::Smoothed`] (14 §3.2.1 (iii)).
pub(crate) const SMOOTH_N: usize = 4;
/// Clip of the smoothing exponent and of a stored `x` (14 §3.2.1 (iii), 06 §5.2 kernel).
pub(crate) const X_CLIP: f32 = 10.0;
/// `log10(e)` (`core` constant) — `exp(y) = 10^(y·log10 e)` with the 06 §5.2 kernel.
const LOG10_E: f32 = core::f32::consts::LOG10_E;

/// `H_aud = ⌈f_s/1152⌉` long granules of [`BandHysteresis::Audible`] (14 §3.2.1): the
/// integer table for 44.1/48/32/22.05/24/16 kHz (39/42/28/20/21/14). Other rates (not
/// encodable) take the formula.
pub(crate) fn h_aud(fs: u32) -> u8 {
    match fs {
        44_100 => 39,
        48_000 => 42,
        32_000 => 28,
        22_050 => 20,
        24_000 => 21,
        16_000 => 14,
        _ => u8::try_from(fs.div_ceil(1152)).unwrap_or(u8::MAX),
    }
}

/// What the hull builder does with the band-zero point of one band (14 §3.2–§3.4).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) enum ZeroRule {
    /// Ordinary hull point.
    #[default]
    Keep,
    /// A boundary-zone band of a long granule with [`BandHysteresis::Default`] (and the
    /// unheld granules of [`BandHysteresis::Audible`], the held ones of
    /// [`BandHysteresis::Smoothed`]): `on` = the state, `hold` = inside the minimum hold.
    /// Not held: `D_0 ← D_0/(1−ε_off)` (on) or `D_0·(1−ε_on)` (off). Held: on and
    /// `D_0 > 1` → the band-zero point goes; off → the band-zero point alone.
    Hyst {
        /// The band was non-zero in the last final long granule.
        on: bool,
        /// `age < H_bw`.
        hold: bool,
    },
    /// [`BandHysteresis::Audible`] inside `H_aud` on an audible granule (14 §3.2.1): on →
    /// the band-zero point goes (unless the band has no coded point), off → the band-zero
    /// point alone. No `D_0 > 1` test — audibility was judged on both granules.
    Held {
        /// The state.
        on: bool,
    },
    /// [`BandHysteresis::AudibleRelease`] held on an audible granule (14 §3.2.2): as
    /// `Held { on: true }`, and with no coded point in the window the hull builder widens it
    /// towards finer scalefactors (`hi + 1 ..= SFMAX_b`) to the first non-zero step.
    #[cfg(feature = "experiments")]
    HeldWiden,
    /// [`BandHysteresis::AudibleRelease`] held off on an audible granule with
    /// `D_0,g > θ_rel` (14 §3.2.2 strong entry): released — `D_0 ← D_0·(1 − ε_on)` as the
    /// unheld off band of §3.2.
    #[cfg(feature = "experiments")]
    Release,
    /// [`BandHysteresis::Smoothed`] outside the hold: `D_0 ←` `D_0·factor`
    /// (`factor = exp(clip(N·t − Σ x_{g−j}))`).
    Scale(f32),
    /// The band is zero by policy (14 §3.4, S's `b_max` band): the hull is the band-zero
    /// point with `D = 0`.
    Forced,
    /// The band is coded zero by the M/S mask reassignment (design 12 §2.3.1, E-05e): the
    /// hull is the band-zero point with its own `D = E/M` (≤ 1 there).
    Only,
}

/// Boundary-zone state of one channel slot (design 14 §3.1): band `i` of the zone
/// `[b_lo, b_lo + 2]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct BandState {
    /// The band had a non-zero `ix` in the last final long granule.
    pub on: [bool; 3],
    /// Long granules the state has lasted (the changing granule = 1, at most 255); with
    /// [`BandHysteresis::Audible`] long granules since the last audible flip.
    pub age: [u8; 3],
    /// `D_0 = E_b/M_b` of the last long granule (14 §3.1 `d0_prev`, before any scaling).
    pub d0_prev: [f32; 3],
    /// [`BandHysteresis::Smoothed`]: `x = ln(J_on/D_0)` of the last `N − 1` long granules,
    /// newest first, clipped to `[−10, 10]` (0 before there is a history).
    pub x_hist: [[f32; SMOOTH_N - 1]; 3],
}

impl BandState {
    /// Stream start (and slot 1 switching between R and S): all on, no hold, no history.
    pub const START: Self = Self {
        on: [true; 3],
        age: [u8::MAX; 3],
        d0_prev: [0.0; 3],
        x_hist: [[0.0; SMOOTH_N - 1]; 3],
    };

    /// The rule for zone band `i` under `mode`; `peak = max(D_0,g−1, D_0,g)` of this
    /// granule (only [`BandHysteresis::Audible`] and `AudibleRelease` read it, with
    /// `h_aud`), `d0 = D_0,g` (only `AudibleRelease`'s release test reads it).
    pub fn rule(self, i: usize, mode: BandHysteresis, peak: f32, d0: f32, h_aud: u8) -> ZeroRule {
        #[cfg(not(feature = "experiments"))]
        let _ = d0;
        let on = self.on[i];
        match mode {
            BandHysteresis::Off => ZeroRule::Keep,
            BandHysteresis::Default => ZeroRule::Hyst {
                on,
                hold: self.age[i] < H_BW,
            },
            BandHysteresis::Audible => {
                if self.age[i] < h_aud && peak > 1.0 {
                    ZeroRule::Held { on }
                } else {
                    ZeroRule::Hyst { on, hold: false }
                }
            }
            BandHysteresis::Smoothed => {
                if self.age[i] < H_BW {
                    ZeroRule::Hyst { on, hold: true }
                } else {
                    ZeroRule::Scale(self.smooth_factor(i))
                }
            }
            // 14 §3.2.2 `apply_band_hysteresis_release`.
            #[cfg(feature = "experiments")]
            BandHysteresis::AudibleRelease { release_db } => {
                if self.age[i] < h_aud && peak > 1.0 {
                    if on {
                        ZeroRule::HeldWiden
                    } else if d0 > release_theta(release_db) {
                        ZeroRule::Release
                    } else {
                        ZeroRule::Held { on: false }
                    }
                } else {
                    ZeroRule::Hyst { on, hold: false }
                }
            }
        }
    }

    /// `exp(clip(N·t − Σ_{j=1..N−1} x_{g−j}, −10, 10))` of zone band `i` (14 §3.2.1 (iii)):
    /// the band-zero point scaled by it is chosen exactly when the `N`-granule mean of `x`
    /// crosses `t`. The sum runs oldest first (fixed order, D-0012).
    pub fn smooth_factor(self, i: usize) -> f32 {
        let t = if self.on[i] { T_OFF } else { T_ON };
        #[allow(clippy::cast_precision_loss)] // 4
        let mut y = SMOOTH_N as f32 * t;
        for &x in self.x_hist[i].iter().rev() {
            y -= x;
        }
        let y = y.clamp(-X_CLIP, X_CLIP);
        sori_mp3_core::fmath::exp10_f32(y * LOG10_E)
    }

    /// Record the final result of zone band `i` in one long granule: a changed state starts
    /// at age 1 — also when the result differs from what the hold forced (09 §6.6 fallback,
    /// 14 §3.2) — an unchanged one ages by one. Returns whether it changed.
    pub fn update(&mut self, i: usize, on: bool) -> bool {
        let changed = self.on[i] != on;
        if changed {
            self.on[i] = on;
            self.age[i] = 1;
        } else {
            self.age[i] = self.age[i].saturating_add(1);
        }
        changed
    }

    /// [`Self::update`] under `mode` with this granule's `D_0` and (for
    /// [`BandHysteresis::Smoothed`]) its `x` (14 §3.2.1 `update`): with `Audible` the age
    /// restarts only on an audible flip (`max(d0_prev, d0) > 1`), otherwise it ages;
    /// `d0_prev ← d0` after. Returns `(changed, audible)`.
    pub fn update_with(
        &mut self,
        i: usize,
        on: bool,
        mode: BandHysteresis,
        d0: f32,
        x: f32,
    ) -> (bool, bool) {
        let audible = self.d0_prev[i].max(d0) > 1.0;
        let changed = if mode.is_audible() {
            let changed = self.on[i] != on;
            self.on[i] = on;
            self.age[i] = if changed && audible {
                1
            } else {
                self.age[i].saturating_add(1)
            };
            changed
        } else {
            self.update(i, on)
        };
        self.d0_prev[i] = d0;
        if mode == BandHysteresis::Smoothed {
            let h = &mut self.x_hist[i];
            h.copy_within(0..SMOOTH_N - 2, 1);
            h[0] = x;
        }
        (changed, audible)
    }
}

/// [`BandHysteresis::Audible`]'s frame rule (14 §3.2.1 `after_finalize`): with the state
/// `s` before the frame and the final `(o0, o1)` of a zone band in its two long granules,
/// the granule to zero — `Some(1)` for (on → off → on), `Some(0)` for (off → on → off),
/// both ending (off, off) — or `None`.
pub(crate) fn back_and_forth(s: bool, o0: bool, o1: bool) -> Option<usize> {
    (o0 != s && o1 == s).then_some(usize::from(s))
}

/// `x = ln(J_on/D_0)` stored by [`BandHysteresis::Smoothed`] (14 §3.2.1 (iii)), clipped to
/// `[−10, 10]`: `d0` = the band-zero point's `D` (before the rule), `j_on` = the least
/// `D + λ*·R` over the coded candidates (`None` = the band has none → `+10`, off is
/// favoured). A band without energy (`d0 ≤ 0`) stores 0 (no evidence; its hull is the
/// band-zero point only).
pub(crate) fn smooth_x(d0: f32, j_on: Option<f32>) -> f32 {
    if d0 <= 0.0 {
        return 0.0;
    }
    match j_on {
        None => X_CLIP,
        Some(j) if j <= 0.0 => -X_CLIP,
        Some(j) => sori_mp3_core::fmath::ln_f32(j / d0).clamp(-X_CLIP, X_CLIP),
    }
}

/// `b_max` of long granules (14 §2.1): the last long sfb with a line below `cut.long`
/// (21 with no cut).
pub(crate) fn b_max_long(row: usize, cut: Cutoff) -> usize {
    let long = &SFB_LONG[row];
    (0..22).rev().find(|&b| long[b] < cut.long).unwrap_or(0)
}

/// The boundary-zone bands of one long granule/channel (14 §3.1, §3.4): `[b_max−2, b_max]`,
/// or with `s_low` (the S channel of an M/S frame with `s_band_offset = 1`) one band lower.
pub(crate) fn zone_of(b_max: usize, s_low: bool) -> [usize; 3] {
    let top = if s_low {
        b_max.saturating_sub(1)
    } else {
        b_max
    };
    core::array::from_fn(|i| (top + i).saturating_sub(2))
}

/// Zero rules of one long granule/channel (14 §3.1–§3.4): `b_max` of the cut, the slot's
/// `state`, and `s_low` = this is the S channel of an M/S frame with
/// `s_band_offset = 1` (zone one band lower, `b_max` forced zero). `peak[i]` =
/// `max(D_0,g−1, D_0,g)` of zone band `i` and `h_aud` feed [`BandHysteresis::Audible`],
/// `d0[i] = D_0,g` the release test of `AudibleRelease`. The zone bands it touches are
/// returned too (the state update reads the same bands).
pub(crate) fn zone_rules(
    b_max: usize,
    state: BandState,
    mode: BandHysteresis,
    s_low: bool,
    peak: [f32; 3],
    d0: [f32; 3],
    h_aud: u8,
) -> ([ZeroRule; MAX_BANDS], [usize; 3]) {
    let mut rules = [ZeroRule::Keep; MAX_BANDS];
    if s_low {
        rules[b_max] = ZeroRule::Forced;
    }
    let zone = zone_of(b_max, s_low);
    for (i, &b) in zone.iter().enumerate() {
        if rules[b] == ZeroRule::Keep {
            rules[b] = state.rule(i, mode, peak[i], d0[i], h_aud);
        }
    }
    (rules, zone)
}
