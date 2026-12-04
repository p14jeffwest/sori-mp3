//! MPEG-2 LSF scalefactor path (design 19 §3, S-41; task E-16; 정식 판 task E-20).
//!
//! - [`LsfQuant`] (L1): `GainLowRate` (19 §8.10, task E-20) is in both builds — the stereo
//!   48·64 LSF default of the rate table (D-0227). `Gain` (everywhere at the LSF rates) is
//!   still an experiment value. `Gain` opens the MPEG-1 gain path at the LSF rates — the design 06
//!   §2.4 LSF model tables (already in [`crate::psy`]), the 09 §5.2 closed-form
//!   scalefactors and the gain search — with the LSF `scalefac_compress` of 19 §3.2
//!   ([`represent_lsf`]). `Flat` (the default) keeps the E-01 flat quantiser.
//! - `LsfLowpass` (L3, `experiments` only): `NyquistPct(p)` lowers the design 14 table cut
//!   at the LSF rates to `min(f_c, p·f_s/200)` with the 14 §2.1 rounding (`lowpass_cut`).
//!
//! The LSF `scalefac_compress` interpretation (non-intensity channels) is 13818-3 §2.4.3.2
//! as laid out in design 02 §4.1–§4.2 (`nr_of_sfb` from `core::tables::NR_OF_SFB`). Row 2
//! (`scalefac_compress ≥ 500`, `preflag`) is not used (19 §3.2 "preflag(row 2)는 L1 첫판에
//! 쓰지 않는다").
//!
//! [특허 점검] (19 §3.4, 09 §7): the scalefactors are set once by `init` before the gain
//! search, as on the MPEG-1 `Gain` path; nothing here loops or reads PE. The code choice is
//! the standard syntax's fewest-bits choice (09 §3.3).

use sori_mp3_core::tables::NR_OF_SFB;

#[cfg(feature = "experiments")]
use crate::bandwidth::Cutoff;
use crate::huffman::Sink;
use crate::rate::{Scalefac, MAX_BANDS};

/// LSF quantiser (design 19 §3.1 L1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LsfQuant {
    /// The E-01 flat quantiser: scalefactors 0, one gain, no model (the default).
    #[default]
    Flat,
    /// The MPEG-1 gain path with the LSF model tables and LSF `scalefac_compress`.
    Gain,
    /// S-44 v2 (design 19 §8.4 V1, 정식 판 §8.10 / task E-20): `Gain` where the stream's
    /// `R_sel` ([`crate::RateMode::r_sel`] — design 17 §4 / 14 §2.1: the CBR/ABR kbps,
    /// doubled for mono) is at most `LOW_RATE_MAX_KBPS` — the cells the fixed rate rule
    /// moves to LSF (D-0188) — and `Flat` elsewhere (mono 48·64, and VBR, which has no
    /// nominal rate yet). The only value besides `Flat` without the `experiments` feature.
    GainLowRate,
}

/// `R_sel` bound of [`LsfQuant::GainLowRate`] (19 §8.4 V1: stereo ≤ 64, mono ≤ 32 kbit/s).
pub const LOW_RATE_MAX_KBPS: u32 = 64;

impl LsfQuant {
    /// The quantiser this value runs for a stream with `R_sel = r_sel` (`None`: no nominal
    /// rate, VBR): `Gain` or `Flat` (S-44 bytes, 19 §8.10 바이트 조건).
    #[must_use]
    pub const fn resolve(self, r_sel: Option<u32>) -> Self {
        match self {
            Self::GainLowRate => match r_sel {
                Some(r) if r <= LOW_RATE_MAX_KBPS => Self::Gain,
                _ => Self::Flat,
            },
            q => q,
        }
    }
}

/// LSF lowpass (design 19 §3.1 L3).
#[cfg(feature = "experiments")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LsfLowpass {
    /// The design 14 table cut (the default).
    #[default]
    Table,
    /// `min(f_c, p·f_s/200)` with `p` ∈ 70..=100 (others: `Feature::LsfLowpassRange`).
    NyquistPct(u8),
}

#[cfg(feature = "experiments")]
impl LsfLowpass {
    /// `p` within 70..=100 (19 §3.1).
    pub const fn is_valid(self) -> bool {
        match self {
            Self::Table => true,
            Self::NyquistPct(p) => 70 <= p && p <= 100,
        }
    }
}

/// Whether sampling-rate row `row` of the band tables is an LSF row (MPEG-2: rows 3–5,
/// `core::tables::sfb_table_index`).
pub const fn is_lsf_row(row: usize) -> bool {
    row >= 3
}

/// L3 (19 §3.1): the cut of `NyquistPct(p)` at LSF rate `fs` if it lies below `cut`, else
/// `cut`. The frequency `p·f_s/200` goes through [`Cutoff::from_hz`] (14 §2.1 rounding) as
/// whole Hz, `⌊p·f_s/200⌋` — the fraction (½ Hz at 22.05 kHz, odd `p`) never moves the
/// realised line for `p` ∈ 70..=100 (test `lowpass_floor_equals_exact`). `Table` → `cut`.
#[cfg(feature = "experiments")]
pub fn lowpass_cut(fs: u32, cut: Cutoff, l: LsfLowpass) -> Cutoff {
    let LsfLowpass::NyquistPct(p) = l else {
        return cut;
    };
    let f = u32::from(p) * fs / 200;
    match Cutoff::from_hz(fs, f) {
        Some(c) if c.long < cut.long => c,
        _ => cut,
    }
}

/// `(slen[0..4], nr_of_sfb row)` of a non-intensity LSF `scalefac_compress` (02 §4.1).
pub fn decode(sfc: u16) -> ([u8; 4], usize) {
    #[allow(clippy::cast_possible_truncation)] // every slen ≤ 5
    let s = |v: u16| v as u8;
    if sfc < 400 {
        (
            [
                s((sfc >> 4) / 5),
                s((sfc >> 4) % 5),
                s((sfc % 16) >> 2),
                s(sfc % 4),
            ],
            0,
        )
    } else if sfc < 500 {
        let t = sfc - 400;
        ([s((t >> 2) / 5), s((t >> 2) % 5), s(t % 4), 0], 1)
    } else {
        let t = sfc - 500;
        ([s(t / 3), s(t % 3), 0, 0], 2)
    }
}

/// `nr_of_sfb` block kind: 0 long, 1 short (mixed blocks are not coded).
const fn kind(short: bool) -> usize {
    if short {
        1
    } else {
        0
    }
}

/// `bitlen(v)`: bits needed for `v` (0 → 0).
const fn bitlen(v: u8) -> u8 {
    #[allow(clippy::cast_possible_truncation)] // ≤ 8
    let n = (u8::BITS - v.leading_zeros()) as u8;
    n
}

/// Number of transmitted scalefactors: long 21, short 36 (sfb 0–11 × 3 windows, `3b + w`).
const fn count(short: bool) -> usize {
    if short {
        36
    } else {
        21
    }
}

/// Bits per part a row's split of `sf` needs (`bitlen` of each part's maximum). Rows 0 and 1
/// cover all 21 (long) / 36 (short) values.
fn needs(sf: &[u8], short: bool, row: usize) -> [u8; 4] {
    let nr = NR_OF_SFB[row][kind(short)];
    let mut need = [0u8; 4];
    let mut k = 0usize;
    for (p, &n) in nr.iter().enumerate() {
        for _ in 0..n {
            need[p] = need[p].max(bitlen(sf[k]));
            k += 1;
        }
    }
    need
}

/// `choose_compress_lsf` (19 §3.2) by the closed form: row 0 takes `slen_p = need_p`
/// (every combination with `slen_{0,1}` ≤ 4, `slen_{2,3}` ≤ 3 exists), row 1 (`slen_3 = 0`)
/// needs its fourth part zero; the fewest bits wins, ties to the smaller code (row 0 codes
/// are all below row 1's). `None` if no row 0/1 code holds `sf` (a value over the row 0
/// widths — never for scalefactors within `SFMAX`). Returns `(scalefac_compress, bits)`.
pub fn choose_compress_lsf(sf: &[u8], short: bool) -> Option<(u16, u32)> {
    let bits = |row: usize, slen: [u8; 4]| -> u32 {
        let nr = NR_OF_SFB[row][kind(short)];
        (0..4).map(|p| u32::from(nr[p]) * u32::from(slen[p])).sum()
    };
    let mut best: Option<(u16, u32)> = None;
    let n0 = needs(sf, short, 0);
    if n0[0] <= 4 && n0[1] <= 4 && n0[2] <= 3 && n0[3] <= 3 {
        let [a, b, c, d] = n0.map(u16::from);
        best = Some((((a * 5 + b) << 4) + (c << 2) + d, bits(0, n0)));
    }
    let n1 = needs(sf, short, 1);
    if n1[0] <= 4 && n1[1] <= 4 && n1[2] <= 3 && n1[3] == 0 {
        let [a, b, c, _] = n1.map(u16::from);
        let r1 = (400 + ((a * 5 + b) << 2) + c, bits(1, n1));
        if best.is_none_or(|b0| r1.1 < b0.1) {
            best = Some(r1);
        }
    }
    best
}

/// The 19 §3.2 enumeration itself: every row 0/1 code (`0..500`), the fewest-bits one
/// whose parts hold `sf`, ties to the smaller code. The slow reference of
/// [`choose_compress_lsf`] (D-0006).
#[cfg(test)]
pub fn choose_compress_lsf_ref(sf: &[u8], short: bool) -> Option<(u16, u32)> {
    let mut best: Option<(u16, u32)> = None;
    for sfc in 0..500u16 {
        let (slen, row) = decode(sfc);
        let nr = NR_OF_SFB[row][kind(short)];
        let mut k = 0usize;
        let mut ok = true;
        let mut bits = 0u32;
        for p in 0..4 {
            for _ in 0..nr[p] {
                ok &= bitlen(sf[k]) <= slen[p];
                k += 1;
            }
            bits += u32::from(nr[p]) * u32::from(slen[p]);
        }
        ok &= sf[k..count(short)].iter().all(|&v| v == 0);
        if ok && best.is_none_or(|b| bits < b.1) {
            best = Some((sfc, bits));
        }
    }
    best
}

/// LSF representation of the closed-form scalefactors (19 §3.2): no `preflag`, no `scfsi`,
/// the fewest-bits row 0/1 `scalefac_compress`. `sf` long `0..21` or short `3b + w`;
/// `sbg` the window gains (short). The scalefactors stay as given (every step unchanged).
pub fn represent_lsf(sf: &[u8], scale: bool, short: bool, sbg: [u8; 3]) -> Scalefac {
    let n = count(short);
    // Within SFMAX (09 §5.2) every value fits row 0 (19 §3.2 스크립트 2); the all-zero
    // code stands for the impossible case (nothing would be sent — the test asserts `Some`).
    let (compress, part2) = choose_compress_lsf(&sf[..n], short).unwrap_or((0, 0));
    let mut s = [0u8; MAX_BANDS];
    s[..n].copy_from_slice(&sf[..n]);
    Scalefac {
        sf: s,
        short,
        sbg: if short { sbg } else { [0; 3] },
        scale,
        preflag: false,
        compress,
        part2,
        scfsi: [false; 4],
    }
}

/// Write LSF scalefactors (part 2; 13818-3 §2.4.3.2, design 02 §4.3): the values in band
/// order (long `0..21`, short `3b + w`), part `p`'s `nr_of_sfb` values with `slen_p` bits
/// each. Writes exactly `sfc.part2` bits.
pub fn write_part2<S: Sink>(s: &mut S, sfc: &Scalefac) {
    let (slen, row) = decode(sfc.compress);
    let nr = NR_OF_SFB[row][kind(sfc.short)];
    let mut k = 0usize;
    for p in 0..4 {
        for _ in 0..nr[p] {
            if slen[p] > 0 {
                s.put(u32::from(sfc.sf[k]), u32::from(slen[p]));
            }
            k += 1;
        }
    }
}
