//! Design 03 §9.2 ②: the D-04 spectrum stage against an independent `f64` + libm reference
//! (test only; D-0012 restricts run-time code, not tests).
//!
//! The reference follows the ISO text directly and in the **ISO order** (11172-3
//! §2.4.3.4.7–9, 13818-3 §2.4.3.2): requantise with `powf` (`|is|^(4/3)`,
//! `2^(¼(global_gain − 210 − 8·subblock_gain))`, `2^(−scalefac_multiplier·(sf + pretab))`),
//! reorder short blocks by gathering (subband index → Huffman index), then stereo in
//! subband order — M/S with `/√2`, MPEG-1 intensity with `tan(is_pos·π/12)`, LSF intensity
//! with `i0^n`. It shares only the scalefactor band tables and the D-0041 rules with the
//! code under test.
//!
//! Criterion per line: `|ours − ref| ≤ 2⁻²¹·scale`, and `ref == 0 ⇒ ours == 0`. `scale` is
//! `|ref|`, except on M/S lines where it is `(|M| + |S|)/√2`: `(M ± S)/√2` cancels, so the
//! relative error of a single line is unbounded even for a correctly rounded result; the
//! error of each input (≤ 2⁻²³ relative) carries over to that scale.

// Uses the heap API (`decode_all`, `Decoder::push`, …); the heap-free build is covered by
// `tests/noalloc_identity.rs` (task D-13).
#![cfg(feature = "alloc")]
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::too_many_lines,
    clippy::needless_range_loop,
    clippy::many_single_char_names,
    clippy::too_many_arguments,
    clippy::fn_params_excessive_bools,
    clippy::large_types_passed_by_value
)]

use sori_mp3_core::header::{ChannelMode, Emphasis, Version};
use sori_mp3_core::scalefac::Scalefactors;
use sori_mp3_core::sideinfo::{BlockType, GranuleChannel};
use sori_mp3_core::tables::{sfb_table_index, PRETAB, SFB_LONG, SFB_SHORT};
use sori_mp3_core::{FrameHeader, SideInfo};
use sori_mp3_dec::granule::{FrameMainData, GranuleData};
use sori_mp3_dec::spectrum::decode_granule;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Long,
    Short,
    Mixed,
}

fn header(version: Version, sri: u8, mode: ChannelMode, ext: u8) -> FrameHeader {
    FrameHeader {
        version,
        crc_protected: false,
        bitrate_index: 5,
        sample_rate_index: sri,
        padding: false,
        private: false,
        mode,
        mode_extension: ext,
        copyright: false,
        original: false,
        emphasis: Emphasis::None,
    }
}

fn gc_of(kind: Kind, rng: &mut Rng) -> GranuleChannel {
    let mut gc = GranuleChannel {
        global_gain: 120 + rng.below(110) as u8,
        scalefac_scale: rng.chance(50),
        preflag: rng.chance(30),
        ..GranuleChannel::default()
    };
    match kind {
        Kind::Long => {
            if rng.chance(30) {
                gc.window_switching_flag = true;
                gc.block_type = if rng.chance(50) {
                    BlockType::Start
                } else {
                    BlockType::Stop
                };
            }
        }
        Kind::Short | Kind::Mixed => {
            gc.window_switching_flag = true;
            gc.block_type = BlockType::Short;
            gc.mixed_block_flag = kind == Kind::Mixed;
            gc.subblock_gain = [rng.below(8) as u8, rng.below(8) as u8, rng.below(8) as u8];
        }
    }
    gc
}

/// Long-band count of the mixed long part (design 02 §2.4).
fn mixed_long_bands(lsf: bool) -> usize {
    if lsf {
        6
    } else {
        8
    }
}

/// Random scalefactors with per-band widths; `is_right` draws intensity positions
/// (MPEG-1 0..=15 including the illegal 7..=15; LSF up to `2^slen − 1`, the illegal value).
fn sf_of(
    kind: Kind,
    lsf: bool,
    gc: &GranuleChannel,
    is_right: bool,
    rng: &mut Rng,
) -> Scalefactors {
    let mut sf = Scalefactors {
        preflag: gc.preflag,
        ..Scalefactors::default()
    };
    if lsf {
        sf.preflag = rng.chance(20) && !is_right;
        sf.intensity_scale = if is_right { rng.below(2) as u8 } else { 0 };
    }
    let draw = |rng: &mut Rng| -> (u8, u8) {
        let slen = if lsf {
            rng.below(if is_right { 6 } else { 5 }) as u8
        } else {
            rng.below(5) as u8
        };
        let max = (1u32 << slen) - 1;
        let v = if slen > 0 && rng.chance(20) {
            max
        } else {
            (rng.next() % u64::from(max + 1)) as u32
        };
        (v as u8, slen)
    };
    let (nl, first_short) = match kind {
        Kind::Long => (21, 13),
        Kind::Short => (0, 0),
        Kind::Mixed => (mixed_long_bands(lsf), 3),
    };
    for sfb in 0..nl {
        let (v, s) = draw(rng);
        sf.l[sfb] = v;
        sf.slen_l[sfb] = s;
    }
    for sfb in first_short..12 {
        let (v, s) = draw(rng);
        sf.s[sfb][0] = v;
        sf.slen_s[sfb] = s;
        for w in 1..3 {
            sf.s[sfb][w] = (rng.next() % (1u64 << s)) as u8;
        }
    }
    sf
}

/// Random quantised values in Huffman order.
fn is_of(rng: &mut Rng) -> [i16; 576] {
    let mut is = [0i16; 576];
    let end = rng.below(577) as usize;
    for v in is.iter_mut().take(end) {
        if rng.chance(40) {
            continue;
        }
        let mag = match rng.below(20) {
            0 => 1000 + rng.below(7207) as i16, // up to 8206 (D-0044)
            1..=4 => rng.below(200) as i16,
            _ => 1 + rng.below(15) as i16,
        };
        *v = if rng.chance(50) { -mag } else { mag };
    }
    if rng.chance(5) {
        is[575] = 8206;
    }
    is
}

// ---- the reference (ISO order, f64) -------------------------------------------------

/// `(sfb, window)` of Huffman-order line `i` (window `None` for long lines).
fn huff_band(kind: Kind, lsf: bool, row: usize, i: usize) -> (usize, Option<usize>) {
    let l = &SFB_LONG[row];
    let s = &SFB_SHORT[row];
    let long_end = match kind {
        Kind::Long => 576,
        Kind::Short => 0,
        Kind::Mixed => usize::from(l[mixed_long_bands(lsf)]),
    };
    if i < long_end {
        let sfb = (0..22).find(|&b| i < usize::from(l[b + 1])).unwrap();
        return (sfb, None);
    }
    let sfb = (0..13).find(|&b| i < 3 * usize::from(s[b + 1])).unwrap();
    let w = (i - 3 * usize::from(s[sfb])) / usize::from(s[sfb + 1] - s[sfb]);
    (sfb, Some(w))
}

/// `(sfb, window)` of subband-order index `j`, and its Huffman-order index.
fn sub_band(kind: Kind, lsf: bool, row: usize, j: usize) -> (usize, Option<usize>, usize) {
    let s = &SFB_SHORT[row];
    let short_start = match kind {
        Kind::Long => 576,
        Kind::Short => 0,
        Kind::Mixed => 36,
    };
    if j < short_start {
        let (sfb, _) = huff_band(kind, lsf, row, j);
        return (sfb, None, j);
    }
    let sb = j / 18;
    let w = (j % 18) / 6;
    let f = 6 * sb + j % 6; // frequency line within the window
    let sfb = (0..13).find(|&b| f < usize::from(s[b + 1])).unwrap();
    let width = usize::from(s[sfb + 1] - s[sfb]);
    let i = 3 * usize::from(s[sfb]) + w * width + (f - usize::from(s[sfb]));
    (sfb, Some(w), i)
}

fn requant_ref(
    is: &[i16; 576],
    sf: &Scalefactors,
    gc: &GranuleChannel,
    kind: Kind,
    lsf: bool,
    row: usize,
) -> [f64; 576] {
    let mut xr = [0.0; 576];
    let mult = if gc.scalefac_scale { 1.0 } else { 0.5 };
    for i in 0..576 {
        if is[i] == 0 {
            continue;
        }
        let (sfb, w) = huff_band(kind, lsf, row, i);
        let mag = f64::from(is[i].unsigned_abs()).powf(4.0 / 3.0);
        let gg = f64::from(gc.global_gain) - 210.0;
        let g = match w {
            None => {
                let pre = if sf.preflag {
                    f64::from(PRETAB[sfb])
                } else {
                    0.0
                };
                let scf = if sfb < 21 { f64::from(sf.l[sfb]) } else { 0.0 };
                2f64.powf(0.25 * gg) * 2f64.powf(-(mult * (scf + pre)))
            }
            Some(w) => {
                let scf = if sfb < 12 {
                    f64::from(sf.s[sfb][w])
                } else {
                    0.0
                };
                2f64.powf(0.25 * (gg - 8.0 * f64::from(gc.subblock_gain[w])))
                    * 2f64.powf(-(mult * scf))
            }
        };
        xr[i] = is[i].signum() as f64 * mag * g;
    }
    xr
}

fn reorder_ref(x: &[f64; 576], kind: Kind, lsf: bool, row: usize) -> [f64; 576] {
    let mut out = [0.0; 576];
    for j in 0..576 {
        out[j] = x[sub_band(kind, lsf, row, j).2];
    }
    out
}

/// Stereo in subband order. Returns per-line "is M/S" flags for the error scale.
fn stereo_ref(
    l: &mut [f64; 576],
    r: &mut [f64; 576],
    h: &FrameHeader,
    is1: &[i16; 576],
    sf1: &Scalefactors,
    kind1: Kind,
    row: usize,
) -> [bool; 576] {
    let lsf = h.version.is_lsf();
    let ms = h.ms_stereo();
    let mut ms_line = [false; 576];
    let do_ms = |l: &mut f64, r: &mut f64| {
        let (m, s) = (*l, *r);
        *l = (m + s) / 2f64.sqrt();
        *r = (m - s) / 2f64.sqrt();
    };
    if !h.intensity_stereo() {
        if ms {
            for j in 0..576 {
                do_ms(&mut l[j], &mut r[j]);
                ms_line[j] = true;
            }
        }
        return ms_line;
    }
    // Zero part of the right channel, from its subband-order values.
    let mut bound_l = 0usize;
    let first_short = match kind1 {
        Kind::Mixed => 3,
        _ => 0,
    };
    let mut bound_s = [first_short; 3];
    let mut short_nonzero = false;
    for j in 0..576 {
        let (sfb, w, i) = sub_band(kind1, lsf, row, j);
        if is1[i] == 0 {
            continue;
        }
        match w {
            None => bound_l = bound_l.max(sfb + 1),
            Some(w) => {
                bound_s[w] = bound_s[w].max(sfb + 1);
                short_nonzero = true;
            }
        }
    }
    if kind1 == Kind::Mixed && short_nonzero {
        bound_l = mixed_long_bands(lsf); // D-0041 ④
    }
    for j in 0..576 {
        let (sfb, w, _) = sub_band(kind1, lsf, row, j);
        let zone = match w {
            None => sfb >= bound_l,
            Some(w) => sfb >= bound_s[w],
        };
        // D-0041 ①: the last band uses the position (and LSF width) of the band below.
        let (p, slen) = match w {
            None => {
                let b = sfb.min(20);
                (sf1.l[b], sf1.slen_l[b])
            }
            Some(w) => {
                let b = sfb.min(11);
                (sf1.s[b][w], sf1.slen_s[b])
            }
        };
        let illegal = if lsf {
            slen > 0 && u32::from(p) == (1u32 << slen) - 1
        } else {
            p >= 7 // 11172-3 p.36 (7), D-0041 ⑤ (8..15)
        };
        if !zone || illegal {
            if ms {
                do_ms(&mut l[j], &mut r[j]);
                ms_line[j] = true;
            }
            continue;
        }
        let (kl, kr) = if lsf {
            // 13818-3 §2.4.3.2 p.23
            let i0 = if sf1.intensity_scale == 1 {
                1.0 / 2f64.sqrt()
            } else {
                1.0 / 2f64.powf(0.25)
            };
            if p == 0 {
                (1.0, 1.0)
            } else if p % 2 == 1 {
                (i0.powi((i32::from(p) + 1) / 2), 1.0)
            } else {
                (1.0, i0.powi(i32::from(p) / 2))
            }
        } else if p == 6 {
            // is_ratio = tan(π/2) = ∞: the limits of the two ratios (11172-3 p.36).
            (1.0, 0.0)
        } else {
            let ratio = (f64::from(p) * std::f64::consts::PI / 12.0).tan();
            (ratio / (1.0 + ratio), 1.0 / (1.0 + ratio))
        };
        let v = l[j];
        l[j] = v * kl;
        r[j] = v * kr;
    }
    ms_line
}

/// Run one granule through both paths and check every line. Returns the largest error
/// relative to its scale.
fn check(
    h: &FrameHeader,
    kinds: [Kind; 2],
    gcs: [GranuleChannel; 2],
    sfs: [Scalefactors; 2],
    iss: [[i16; 576]; 2],
    label: &str,
) -> f64 {
    let lsf = h.version.is_lsf();
    let row = sfb_table_index(h);
    let mut si = SideInfo::default();
    si.gr[0] = gcs;
    let mut main = FrameMainData {
        granules: Default::default(),
        num_granules: 1,
        num_channels: 2,
        corrupt: false,
    };
    for ch in 0..2 {
        main.granules[0][ch] = GranuleData {
            scalefac: sfs[ch],
            is: iss[ch],
            ..GranuleData::default()
        };
    }
    let ours = decode_granule(h, &si, &main, 0);

    let mut x0 = requant_ref(&iss[0], &sfs[0], &gcs[0], kinds[0], lsf, row);
    let mut x1 = requant_ref(&iss[1], &sfs[1], &gcs[1], kinds[1], lsf, row);
    x0 = reorder_ref(&x0, kinds[0], lsf, row);
    x1 = reorder_ref(&x1, kinds[1], lsf, row);
    let (m0, m1) = (x0, x1);
    let joint = h.ms_stereo() || h.intensity_stereo();
    let ms_line = if joint {
        stereo_ref(&mut x0, &mut x1, h, &iss[1], &sfs[1], kinds[1], row)
    } else {
        [false; 576]
    };
    let mut worst = 0.0f64;
    for (ch, refs) in [x0, x1].iter().enumerate() {
        for j in 0..576 {
            let o = f64::from(ours.xr[ch][j]);
            let r = refs[j];
            assert!(o.is_finite(), "{label}: ch {ch} line {j} not finite");
            if r == 0.0 {
                assert!(o == 0.0, "{label}: ch {ch} line {j}: ref 0, ours {o}");
                continue;
            }
            let scale = if ms_line[j] {
                r.abs().max((m0[j].abs() + m1[j].abs()) / 2f64.sqrt())
            } else {
                r.abs()
            };
            let e = (o - r).abs() / scale;
            assert!(
                e <= 2f64.powi(-21),
                "{label}: ch {ch} line {j}: ours {o}, ref {r}, err {e:e}"
            );
            worst = worst.max(e);
        }
    }
    worst
}

/// Zero the right channel above a random per-window cut, so intensity has a zero part.
fn cut_right(is: &mut [i16; 576], kind: Kind, lsf: bool, row: usize, rng: &mut Rng) {
    if rng.chance(10) {
        *is = [0; 576];
        return;
    }
    let cut_l = rng.below(23) as usize;
    let cut_s = [
        rng.below(14) as usize,
        rng.below(14) as usize,
        rng.below(14) as usize,
    ];
    let mixed_short_zero = kind == Kind::Mixed && rng.chance(50);
    for i in 0..576 {
        let (sfb, w) = huff_band(kind, lsf, row, i);
        let zero = match w {
            None => sfb >= cut_l,
            Some(w) => mixed_short_zero || sfb >= cut_s[w],
        };
        if zero {
            is[i] = 0;
        }
    }
}

const RATES: [(Version, u8, &str); 6] = [
    (Version::Mpeg1, 0, "mpeg1-44k"),
    (Version::Mpeg1, 1, "mpeg1-48k"),
    (Version::Mpeg1, 2, "mpeg1-32k"),
    (Version::Mpeg2, 0, "mpeg2-22k"),
    (Version::Mpeg2, 2, "mpeg2-16k"),
    (Version::Mpeg25, 0, "mpeg25-11k"),
];

const MODES: [(ChannelMode, u8, &str); 5] = [
    (ChannelMode::Stereo, 0b11, "lr-stereo"),
    (ChannelMode::JointStereo, 0b00, "lr-joint"),
    (ChannelMode::JointStereo, 0b10, "ms"),
    (ChannelMode::JointStereo, 0b01, "intensity"),
    (ChannelMode::JointStereo, 0b11, "ms+intensity"),
];

/// Every rate × block kind (both channels) × stereo mode, several random granules each.
#[test]
fn matches_f64_reference_same_block_kinds() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut worst = 0.0f64;
    let mut n = 0;
    for &(v, sri, rate) in &RATES {
        for kind in [Kind::Long, Kind::Short, Kind::Mixed] {
            for &(mode, ext, mname) in &MODES {
                let h = header(v, sri, mode, ext);
                let lsf = v.is_lsf();
                let row = sfb_table_index(&h);
                for _ in 0..20 {
                    let gcs = [gc_of(kind, &mut rng), gc_of(kind, &mut rng)];
                    // Both channels must share the block kind; keep the same block type.
                    let mut gcs = gcs;
                    gcs[1].window_switching_flag = gcs[0].window_switching_flag;
                    gcs[1].block_type = gcs[0].block_type;
                    let right_is = h.intensity_stereo();
                    let sfs = [
                        sf_of(kind, lsf, &gcs[0], false, &mut rng),
                        sf_of(kind, lsf, &gcs[1], right_is, &mut rng),
                    ];
                    let mut iss = [is_of(&mut rng), is_of(&mut rng)];
                    if right_is {
                        cut_right(&mut iss[1], kind, lsf, row, &mut rng);
                    }
                    let label = format!("{rate} {kind:?} {mname}");
                    worst = worst.max(check(&h, [kind; 2], gcs, sfs, iss, &label));
                    n += 1;
                }
            }
        }
    }
    println!(
        "{n} granules, worst error {worst:e} (limit 2^-21 = {:e})",
        2f64.powi(-21)
    );
}

/// D-0041 ③: different block kinds in a joint granule (ISO order, flagged).
#[test]
fn matches_f64_reference_mismatched_block_kinds() {
    let mut rng = Rng(0x1234_5678_9ABC_DEF1);
    let pairs = [
        (Kind::Long, Kind::Short),
        (Kind::Short, Kind::Long),
        (Kind::Mixed, Kind::Short),
        (Kind::Long, Kind::Mixed),
    ];
    for &(v, sri, rate) in &RATES {
        for (k0, k1) in pairs {
            for &(mode, ext, mname) in &MODES[2..] {
                let h = header(v, sri, mode, ext);
                let lsf = v.is_lsf();
                let row = sfb_table_index(&h);
                for _ in 0..10 {
                    let gcs = [gc_of(k0, &mut rng), gc_of(k1, &mut rng)];
                    let sfs = [
                        sf_of(k0, lsf, &gcs[0], false, &mut rng),
                        sf_of(k1, lsf, &gcs[1], h.intensity_stereo(), &mut rng),
                    ];
                    let mut iss = [is_of(&mut rng), is_of(&mut rng)];
                    if h.intensity_stereo() {
                        cut_right(&mut iss[1], k1, lsf, row, &mut rng);
                    }
                    let label = format!("{rate} {k0:?}/{k1:?} {mname}");
                    check(&h, [k0, k1], gcs, sfs, iss, &label);
                }
            }
        }
    }
}
