//! E-10d tests: `ns_profile` (design 16 §5.1) — const tables against `ns-profile-init.txt`
//! (and recomputed from the partition and sfb tables), the exact `F[−o_s(p)]` move of every
//! partition's `nbb` (long and short, both models, MPEG-1 and LSF rates), the dB sum and
//! ±8 clamp with `ns_offset`, row picking, the ATH floor, `Off` bytes, stream validity and
//! determinism, plus the `## 결과` measurement (ignored).

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    clippy::too_many_lines,
    clippy::needless_range_loop,
    clippy::type_complexity,
    clippy::many_single_char_names,
    clippy::large_enum_variant
)]

extern crate std;

use alloc::vec;
use alloc::vec::Vec;
use std::format;
use std::println;

use sori_mp3_core::tables::{SFB_LONG, SFB_SHORT};
use sori_mp3_core::{BlockType, FrameIter, InfoTag, SideInfo};
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};

use crate::e04_tests::{music_with_clicks, Rng};
use crate::psy::fast::{FastEnergy, FastPsy};
use crate::psy::flags::{PsyFlags, TemporalPost, ATH_FACTOR};
use crate::psy::profile::{
    f_factor, half_away, partition_map, short_sfb_map, total, NsProfile, NsRow, NsScale, F_FACTOR,
    O_ROWS,
};
use crate::psy::tables;
use crate::psy::Psy;
use crate::stream::{encode_to_vec, Encoder, EncoderConfig, Feature, InfoTagMode, RateMode};
use crate::{EncodeError, Preset, PsyModel, QuantSearch};

const TEXT: &str = include_str!("../../../docs/design/tables/ns-profile-init.txt");
/// The six rates with a model table.
const RATES: [u32; 6] = [48_000, 44_100, 32_000, 24_000, 22_050, 16_000];
/// All nine MPEG rates (`Q`).
const ALL: [u32; 9] = [
    48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
];

fn key(fs: u32) -> &'static str {
    match fs {
        48_000 => "48",
        44_100 => "44.1",
        32_000 => "32",
        24_000 => "24",
        22_050 => "22.05",
        16_000 => "16",
        12_000 => "12",
        11_025 => "11.025",
        _ => "8",
    }
}

/// Row of `SFB_LONG`/`SFB_SHORT` (header order: 44.1, 48, 32 per version).
fn sfb_row(fs: u32) -> usize {
    match fs {
        44_100 => 0,
        48_000 => 1,
        32_000 => 2,
        22_050 => 3,
        24_000 => 4,
        16_000 => 5,
        11_025 => 6,
        12_000 => 7,
        _ => 8,
    }
}

/// Rows `O`, `F`, `P`, `Q` of the text file, bit for bit; `F` = `A` on −6..=6; `P` and `Q`
/// recomputed from the partition tables and the sfb bounds with the integer rule of 16 §5.1.
#[test]
fn tables_match_text() {
    let (mut no, mut nf, mut np, mut nq) = (0, 0, 0, 0);
    for line in TEXT.lines() {
        let t: Vec<&str> = line.split_whitespace().collect();
        match t.first().copied() {
            Some("O") => {
                let i = match t[1] {
                    "64" => 0,
                    "96" => 1,
                    "128" => 2,
                    _ => 3,
                };
                let v: Vec<i8> = t[2..].iter().map(|s| s.parse().unwrap()).collect();
                assert_eq!(v, O_ROWS[i], "O {}", t[1]);
                no += 1;
            }
            Some("F") => {
                let k: i8 = t[1].parse().unwrap();
                let v: f32 = t[2].parse().unwrap();
                assert_eq!(f_factor(k).to_bits(), v.to_bits(), "F {k}");
                nf += 1;
            }
            Some("P") => {
                let fs = ALL.iter().copied().find(|&r| key(r) == t[1]).unwrap();
                let (l, s) = partition_map(fs).unwrap();
                let want = if t[2] == "long" { l } else { s };
                let v: Vec<u8> = t[3..].iter().map(|s| s.parse().unwrap()).collect();
                assert_eq!(v, want, "P {} {}", t[1], t[2]);
                np += 1;
            }
            Some("Q") => {
                let fs = ALL.iter().copied().find(|&r| key(r) == t[1]).unwrap();
                let v: Vec<u8> = t[2..].iter().map(|s| s.parse().unwrap()).collect();
                assert_eq!(v, short_sfb_map(fs).unwrap(), "Q {}", t[1]);
                nq += 1;
            }
            _ => {}
        }
    }
    assert_eq!((no, nf, np, nq), (4, 17, 12, 9));
    assert_eq!(F_FACTOR.len(), 17);
    for k in -6i8..=6 {
        assert_eq!(
            f_factor(k).to_bits(),
            ATH_FACTOR[(k + 12) as usize].to_bits(),
            "F = A at {k}"
        );
    }
    // P: the long sfb holding each partition's FFT-line centre.
    let long = |fs: u32, nfft: u64, start: u64, n: u64| -> u8 {
        let sfb = &SFB_LONG[sfb_row(fs)];
        (0..22)
            .filter(|&s| 2 * u64::from(sfb[s]) * nfft <= 1152 * (2 * start + n - 1))
            .max()
            .unwrap() as u8
    };
    for &fs in &RATES {
        let t = tables::for_rate(fs).unwrap();
        let (pl, ps) = partition_map(fs).unwrap();
        for (parts, map, nfft) in [(t.long, pl, 1024u64), (t.short, ps, 256)] {
            assert_eq!(parts.len(), map.len(), "{fs}");
            let mut start = 0u64;
            for (p, part) in parts.iter().enumerate() {
                let n = u64::from(part.lines);
                assert_eq!(map[p], long(fs, nfft, start, n), "{fs} {nfft} p {p}");
                start += n;
            }
            assert_eq!(map[0], 0);
            assert!(map.windows(2).all(|w| w[0] <= w[1]));
        }
    }
    // Q: the long sfb holding each short sfb's centre `(lo + (w − 1)/2)·fs/384`.
    for &fs in &ALL {
        let sh = &SFB_SHORT[sfb_row(fs)];
        let q = short_sfb_map(fs).unwrap();
        for s in 0..13 {
            let (lo, w) = (u64::from(sh[s]), u64::from(sh[s + 1] - sh[s]));
            assert_eq!(q[s], long(fs, 384, lo, w), "Q {fs} {s}");
        }
    }
}

/// Values, halving and the bitrate rows (16 §5.1): 79/80, 111/112, 143/144, mono = stereo
/// × ½, ABR = its target, VBR = row 128.
#[test]
fn rows_and_values() {
    for (o, h) in [
        (7i8, 4i8),
        (-1, -1),
        (8, 4),
        (-3, -2),
        (3, 2),
        (0, 0),
        (1, 1),
        (2, 1),
    ] {
        assert_eq!(half_away(o), h, "{o}");
    }
    let r = [NsRow::R64, NsRow::R96, NsRow::R128, NsRow::R160];
    for (i, &row) in r.iter().enumerate() {
        assert_eq!(NsProfile::Off.values(row), [0; 22]);
        assert_eq!(NsProfile::Table(NsScale::Full).values(row), O_ROWS[i]);
        assert_eq!(
            NsProfile::Table(NsScale::Half).values(row),
            O_ROWS[i].map(half_away)
        );
    }
    assert_eq!(
        NsProfile::Table(NsScale::Half).values(NsRow::R64)[..8],
        [1, 2, 2, 3, 4, 4, 4, 4]
    );
    for (k, row) in [
        (79u16, NsRow::R64),
        (80, NsRow::R96),
        (111, NsRow::R96),
        (112, NsRow::R128),
        (143, NsRow::R128),
        (144, NsRow::R160),
        (8, NsRow::R64),
        (320, NsRow::R160),
    ] {
        assert_eq!(NsRow::of(k, 2), row, "stereo {k}");
    }
    for (k, row) in [
        (39u16, NsRow::R64),
        (40, NsRow::R96),
        (55, NsRow::R96),
        (56, NsRow::R128),
        (71, NsRow::R128),
        (72, NsRow::R160),
    ] {
        assert_eq!(NsRow::of(k, 1), row, "mono {k}");
    }
    for k in 8u16..=160 {
        assert_eq!(NsRow::of(k, 1), NsRow::of(2 * k, 2), "mono {k}");
    }
    let mut c = EncoderConfig::cbr(44_100, 2, 64).with_output_rate(crate::RateSelect::Input);
    assert_eq!(c.ns_row(), NsRow::R64);
    c.channels = 1;
    assert_eq!(c.ns_row(), NsRow::R128);
    c.mode = RateMode::Abr { kbps: 96 };
    assert_eq!(c.ns_row(), NsRow::R160);
    c.channels = 2;
    assert_eq!(c.ns_row(), NsRow::R96);
    // E-11b (17 §10.3): VBR takes the row of its segment key `SEG_V[v]` (V2 → 160).
    c.mode = RateMode::Vbr { quality: 2 };
    assert_eq!(c.ns_row(), NsRow::R160);
    c.mode = RateMode::Vbr { quality: 5 };
    assert_eq!(c.ns_row(), NsRow::R96);
    assert_eq!(NsRow::VBR, NsRow::R128);
    // The total offset: dB sum, clamped to ±8.
    assert_eq!(total(6, 4), 8);
    assert_eq!(total(-8, -3), -8);
    assert_eq!(total(-8, 6), -2);
    assert_eq!(total(8, 6), 8);
    assert_eq!(total(3, -2), 1);
}

fn noise(n: usize, amp: f32, seed: u64) -> Vec<f32> {
    let mut r = Rng(seed);
    (0..n).map(|_| amp * r.gauss()).collect()
}

fn sine(n: usize, f: f32, amp: f32, fs: u32) -> Vec<f32> {
    (0..n)
        .map(|i| amp * (2.0 * core::f32::consts::PI * f * i as f32 / fs as f32).sin())
        .collect()
}

fn gran(x: &[f32], g: usize) -> [f32; 576] {
    core::array::from_fn(|i| x[576 * g + i])
}

/// One of the two models, fed granule by granule (long and short).
enum M {
    Iso(Psy),
    Fast(FastPsy, u64, crate::analysis::Analysis),
}

impl M {
    fn new(fast: bool, fs: u32, f: PsyFlags) -> Self {
        if fast {
            let mut p = FastPsy::new(fs, 1, FastEnergy::Mdct2Avg2, 4).unwrap();
            assert!(p.set_flags(f), "{fs}");
            Self::Fast(p, 0, crate::analysis::Analysis::new())
        } else {
            let mut p = Psy::new(fs, 1).unwrap();
            assert!(p.set_flags(f), "{fs}");
            Self::Iso(p)
        }
    }
    fn granule(&mut self, x: &[f32; 576]) {
        match self {
            Self::Iso(p) => {
                p.granule(0, x);
            }
            Self::Fast(p, g, a) => {
                let mut sub = [[0.0f32; 32]; 18];
                for (t, s) in sub.iter_mut().enumerate() {
                    let slot: [f32; 32] = core::array::from_fn(|j| x[32 * t + j]);
                    *s = a.slot(&slot);
                }
                p.push(0, *g, &sub);
                p.long(0, *g);
                p.short(x);
                *g += 1;
            }
        }
    }
    fn work(&self) -> &crate::psy::Work {
        match self {
            Self::Iso(p) => &p.work,
            Self::Fast(p, _, _) => &p.work,
        }
    }
}

fn with(profile: [i8; 22], ns_offset: [i8; 3]) -> PsyFlags {
    PsyFlags {
        ns_profile: profile,
        ns_offset,
        ..PsyFlags::BASE
    }
}

/// Runs base and `f` on the same stationary white noise; checks every long partition's
/// `nbb` is exactly the base value × `want(p)` and every short partition above the floor
/// in both runs × `want_s(p)`. Returns the short partitions checked.
fn check_moves(
    fast: bool,
    fs: u32,
    f: PsyFlags,
    want: &dyn Fn(usize) -> f32,
    want_s: &dyn Fn(usize) -> f32,
) -> usize {
    let x = noise(576 * 4, 0.1, 21);
    let mut a = M::new(fast, fs, PsyFlags::BASE);
    let mut b = M::new(fast, fs, f);
    for g in 0..4 {
        a.granule(&gran(&x, g));
        b.granule(&gran(&x, g));
    }
    let (wa, wb) = (a.work(), b.work());
    let t = tables::for_rate(fs).unwrap();
    for p in 0..t.long.len() {
        assert_eq!(wb.nbb[p], wa.nbb[p] * want(p), "{fs} fast {fast} p {p}");
    }
    let mut n = 0;
    for win in 0..3 {
        for p in 0..t.short.len() {
            let q = t.short[p].qthr;
            let (ta, tb) = (wa.thr_s[win][p], wb.thr_s[win][p]);
            if ta > q && tb > q {
                assert_eq!(tb, ta * want_s(p), "{fs} fast {fast} short {p}");
                n += 1;
            }
        }
    }
    n
}

/// 16 §5.1: on stationary white noise every partition's `nbb` moves by exactly
/// `F[−o_s(p)]` with `s(p)` from `P` (long and short rows) — both models, all six rates
/// (LSF included), the row 64 table at both scales and an alternating probe profile that
/// differs between neighbouring sfbs (catches a shifted map).
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn profile_moves_each_partition() {
    let probe: [i8; 22] =
        core::array::from_fn(|s| if s % 2 == 0 { -1 } else { 1 } * (8 - (s / 3) as i8));
    let profiles = [
        NsProfile::Table(NsScale::Full).values(NsRow::R64),
        NsProfile::Table(NsScale::Half).values(NsRow::R128),
        probe,
    ];
    for fast in [false, true] {
        for &fs in &RATES {
            let (pl, ps) = partition_map(fs).unwrap();
            for prof in profiles {
                let n = check_moves(
                    fast,
                    fs,
                    with(prof, [0; 3]),
                    &|p| f_factor(-prof[usize::from(pl[p])]),
                    &|p| f_factor(-prof[usize::from(ps[p])]),
                );
                assert!(n > 20, "{fs} fast {fast}: {n} short partitions");
            }
        }
    }
}

/// 16 §5.1 with §5: the two flags add in dB and are clamped once — +6 + +4 → +8, −8 − 3 →
/// −8, +6 − 2 → +4 per group (MPEG-1 rates, both models).
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn clamp_with_ns_offset() {
    for fast in [false, true] {
        for &fs in &RATES[..3] {
            let rr = crate::psy::flags::rows(fs).unwrap();
            for (prof, off) in [(6i8, [4i8, -2, 0]), (-8, [-3, 3, 6]), (8, [6, 6, -6])] {
                let want = |p: usize, g: &[u8]| f_factor(-total(prof, off[usize::from(g[p])]));
                check_moves(
                    fast,
                    fs,
                    with([prof; 22], off),
                    &|p| want(p, rr.n_long),
                    &|p| want(p, rr.n_short),
                );
            }
        }
    }
    // Spot values of the clamp.
    assert_eq!(f_factor(-total(6, 4)), F_FACTOR[0]);
    assert_eq!(f_factor(-total(-8, -3)), F_FACTOR[16]);
}

/// 16 §5.1: the ATH floor stays — with `o = +8` everywhere (the lowest thresholds) no long
/// or short threshold goes under `qthr`, and the floor binds where the lowered `nbb` is
/// under it (a quiet tone).
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn ath_floor_kept() {
    for fast in [false, true] {
        for &fs in &[44_100u32, 22_050] {
            let x = sine(576 * 4, 1000.0, 1e-4, fs);
            let mut b = M::new(fast, fs, with([8; 22], [0; 3]));
            for g in 0..4 {
                b.granule(&gran(&x, g));
            }
            let w = b.work();
            let t = tables::for_rate(fs).unwrap();
            let mut floor = 0;
            for p in 0..t.long.len() {
                assert!(w.thr[p] >= t.long[p].qthr, "{fs} p {p}");
                if w.nbb[p] < t.long[p].qthr {
                    assert_eq!(w.thr[p], t.long[p].qthr);
                    floor += 1;
                }
            }
            for win in 0..3 {
                for p in 0..t.short.len() {
                    assert!(w.thr_s[win][p] >= t.short[p].qthr, "{fs} short {p}");
                }
            }
            assert!(floor > 10, "{fs}: floor binds in {floor} partitions");
        }
    }
}

fn input(fs: u32, nch: u8, secs: usize) -> Vec<f32> {
    let n = fs as usize * secs;
    let a = music_with_clicks(n, fs, 3);
    if nch == 1 {
        a
    } else {
        a.iter()
            .enumerate()
            .flat_map(|(i, &v)| [v, 0.7 * a[(i + 333) % n]])
            .collect()
    }
}

fn cfg(fs: u32, nch: u8, kbps: u16, p: NsProfile) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
    c.overrides.ns_profile = p;
    c
}

/// `Off` set explicitly = the default bytes (both models, both presets, both searches);
/// `Table` changes the bytes at MPEG-1 rates.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn off_is_default_bytes() {
    let pcm = input(44_100, 2, 2);
    for model in [PsyModel::Iso, PsyModel::Fast] {
        for q in [QuantSearch::Gain, QuantSearch::Hull] {
            for preset in [Preset::Normal, Preset::Fast] {
                let mut d =
                    EncoderConfig::cbr(44_100, 2, 128).with_output_rate(crate::RateSelect::Input);
                d.overrides.psy_model = model;
                d.overrides.quant_search = q;
                d.preset = preset;
                let base = encode_to_vec(d, &pcm).unwrap();
                let mut c = d;
                c.overrides.ns_profile = NsProfile::Off;
                assert_eq!(encode_to_vec(c, &pcm).unwrap(), base, "{model:?} {q:?}");
                c.overrides.ns_profile = NsProfile::Table(NsScale::Half);
                assert_ne!(encode_to_vec(c, &pcm).unwrap(), base, "{model:?} {q:?}");
            }
        }
    }
}

/// Max `part2_3_length` and max `main_data_begin` of a stream.
fn side_max(mp3: &[u8]) -> (u16, u16) {
    let (mut p23, mut mdb) = (0u16, 0u16);
    for f in FrameIter::new(mp3) {
        if InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
            continue;
        }
        let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
        mdb = mdb.max(si.main_data_begin);
        for gr in 0..usize::from(si.granules()) {
            for ch in 0..usize::from(si.channels()) {
                p23 = p23.max(si.gr[gr][ch].part2_3_length);
            }
        }
    }
    (p23, mdb)
}

/// `Table` (both scales) × CBR 64/128 × 44.1/48/32 kHz stereo, mono 44.1 64 and the LSF
/// rates (22.05/24/16 kHz, mono 32 and stereo 64), both models: two encodes and three push
/// sizes give the same bytes, `part2_3_length` ≤ 4095, `main_data_begin` within the
/// reservoir limit, our decoder decodes exactly N samples without concealment.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn table_streams_valid() {
    let mut runs: Vec<(u32, u8, u16)> = vec![(44_100, 1, 64)];
    for fs in [44_100u32, 48_000, 32_000] {
        for kbps in [64u16, 128] {
            runs.push((fs, 2, kbps));
        }
    }
    for fs in [22_050u32, 24_000, 16_000] {
        runs.push((fs, 1, 32));
        runs.push((fs, 2, 64));
    }
    for (fs, nch, kbps) in runs {
        let pcm = input(fs, nch, 1);
        for model in [PsyModel::Iso, PsyModel::Fast] {
            for scale in [NsScale::Full, NsScale::Half] {
                let mut c = cfg(fs, nch, kbps, NsProfile::Table(scale));
                c.overrides.psy_model = model;
                let mp3 = encode_to_vec(c, &pcm).unwrap();
                let tag = format!("{fs} {nch} {kbps} {model:?} {scale:?}");
                assert_eq!(mp3, encode_to_vec(c, &pcm).unwrap(), "{tag}");
                for step in [1usize, 577, 4099] {
                    let mut c = c;
                    c.info_tag = InfoTagMode::Placeholder;
                    let mut e = Encoder::new(c).unwrap();
                    let mut out = Vec::new();
                    for part in pcm.chunks(step * usize::from(nch)) {
                        e.push(part).unwrap();
                        e.drain_into(&mut out);
                    }
                    e.flush().unwrap();
                    e.drain_into(&mut out);
                    let t = e.info_frame().unwrap();
                    out[..t.len()].copy_from_slice(t);
                    assert_eq!(out, mp3, "{tag} step {step}");
                }
                let (p23, mdb) = side_max(&mp3);
                assert!(p23 <= 4095, "{tag}");
                assert!(mdb <= if fs >= 32_000 { 511 } else { 255 }, "{tag}");
                let d = decode_all(
                    &mp3,
                    DecoderOptions {
                        trim: Trim::Gapless,
                        output_channels: None,
                    },
                );
                assert!(
                    d.flags
                        .iter()
                        .all(|(_, f)| !f.concealed && !f.main_data_missing),
                    "{tag}: concealed"
                );
                assert_eq!(d.pcm.len(), pcm.len(), "{tag}: length");
            }
        }
    }
}

/// Validation: the default is `Off`; `Table` is accepted at every encodable rate, LSF
/// included; the other design 16 flags stay refused at LSF rates, also next to a profile;
/// the model refuses a profile value outside ±8.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn validation() {
    assert_eq!(
        EncoderConfig::cbr(44_100, 2, 128)
            .with_output_rate(crate::RateSelect::Input)
            .overrides
            .ns_profile,
        NsProfile::Off
    );
    for fs in RATES {
        let c = cfg(fs, 1, 32, NsProfile::Table(NsScale::Full));
        assert!(Encoder::new(c).is_ok(), "{fs}");
    }
    for fs in [22_050u32, 24_000, 16_000] {
        let mut c = cfg(fs, 1, 32, NsProfile::Table(NsScale::Full));
        c.overrides.temporal_post = TemporalPost::Jesteadt;
        assert_eq!(
            Encoder::new(c).err(),
            Some(EncodeError::Unsupported(Feature::PsyFlagsLsf))
        );
        let mut p = Psy::new(fs, 1).unwrap();
        assert!(p.set_flags(with([3; 22], [0; 3])));
        assert!(!p.set_flags(with([3; 22], [1, 0, 0])));
    }
    let mut f = with([0; 22], [0; 3]);
    f.ns_profile[5] = 9;
    assert!(!f.in_range());
    f.ns_profile[5] = -8;
    assert!(f.in_range());
    assert!(f.lsf_ok());
    assert!(!PsyFlags {
        ath_offset_db: -3,
        ..f
    }
    .lsf_ok());
}

/// Writes `Table` streams (both scales × CBR 64/128 × 44.1/48/32 kHz stereo, 3 s) to
/// `$E10D_OUT/<scale>-<fs>-<kbps>-n<N>.mp3` for an ffmpeg decode check outside the test.
/// `E10D_OUT=dir cargo test --release -p sori-mp3-enc --lib e10d_write_streams -- --ignored`
#[test]
#[ignore = "writes files for the ffmpeg check"]
fn e10d_write_streams() {
    let dir = std::env::var("E10D_OUT").expect("E10D_OUT");
    for (sn, scale) in [("full", NsScale::Full), ("half", NsScale::Half)] {
        for fs in [44_100u32, 48_000, 32_000] {
            for kbps in [64u16, 128] {
                let pcm = input(fs, 2, 3);
                let mp3 = encode_to_vec(cfg(fs, 2, kbps, NsProfile::Table(scale)), &pcm).unwrap();
                let n = pcm.len() / 2;
                std::fs::write(format!("{dir}/{sn}-{fs}-{kbps}-n{n}.mp3"), mp3).unwrap();
            }
        }
    }
}

/// T-28 sori − lame common-mask NMR median per long sfb, tenths of dB (baseline-quality
/// §3.17 — the input of the initial table).
const T28_64: [i16; 22] = [
    13, 34, 26, 59, 99, 107, 106, 89, 76, 58, 48, 38, 26, 12, 5, -3, -10, -10, 0, 5, 2, 0,
];
const T28_128: [i16; 22] = [
    -36, -17, -15, 19, 68, 70, 73, 59, 47, 33, 23, 13, 1, -10, -16, -22, -27, -21, 23, 51, 34, 2,
];

fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// Per-variant sums over the corpus.
#[derive(Default)]
struct Acc {
    /// Common-mask NMR (dB) per long sfb, every granule/channel with a P0 mask.
    nmr: Vec<Vec<f64>>,
    /// Part 3 bits: total, below 2 kHz, sfb 18–21.
    bits: (u64, u64, u64),
    /// Granule/channels and SHORT ones (block switching on).
    grans: (usize, usize),
    secs: f64,
    audio: f64,
}

/// E-10d measurement (16 §5.1 branches, enc side): T-04c corpus × CBR 64/128, P0 (`Off`),
/// P1 (`Table(Full)`), P½ (`Table(Half)`), default iso model and gain search, long blocks.
/// Common-mask NMR = the variant's quantisation noise (MDCT domain) over P0's mask of the
/// same granule/channel, median per long sfb (T-28 form; Δ vs P0 = the change of sori −
/// lame); part 3 bit shares below 2 kHz and in sfb 18–21; SHORT share with block switching
/// on; encode speed (test build, compare within the run).
/// `cargo test --release -p sori-mp3-enc --lib e10d_report -- --ignored --nocapture`
#[test]
#[ignore = "needs the T-04c corpus under refs/"]
fn e10d_report() {
    let items = crate::e04b_tests::corpus();
    assert!(!items.is_empty(), "no corpus");
    println!("E-10d corpus: {} items", items.len());
    let variants = [
        ("P0", NsProfile::Off),
        ("P1", NsProfile::Table(NsScale::Full)),
        ("P½", NsProfile::Table(NsScale::Half)),
    ];
    for kbps in [64u16, 128] {
        let mut acc: Vec<Acc> = (0..3)
            .map(|_| Acc {
                nmr: vec![Vec::new(); 22],
                ..Acc::default()
            })
            .collect();
        for (_, fs, nch, x) in &items {
            let nch8 = *nch as u8;
            let fsu = *fs;
            let lo2k = (0..22)
                .filter(|&s| u64::from(SFB_LONG[sfb_row(fsu)][s]) * u64::from(fsu) < 2000 * 1152)
                .count();
            let mut p0_masks: Vec<[f32; 22]> = Vec::new();
            for (vi, (_, prof)) in variants.iter().enumerate() {
                let c = cfg(fsu, nch8, kbps, *prof);
                let t = std::time::Instant::now();
                let mut enc = Encoder::new(c).unwrap();
                enc.push(x).unwrap();
                enc.flush().unwrap();
                let a = &mut acc[vi];
                a.secs += t.elapsed().as_secs_f64();
                a.audio += x.len() as f64 / (*nch as f64 * f64::from(fsu));
                let log = &enc.coder_mut().log;
                if vi == 0 {
                    p0_masks = log.iter().map(|g| g.bands.mask).collect();
                }
                assert_eq!(log.len(), p0_masks.len());
                for (g, m0) in log.iter().zip(&p0_masks) {
                    for s in 0..22 {
                        let (n, m) = (g.bands.noise[s], m0[s]);
                        if m > 0.0 && n > 0.0 {
                            a.nmr[s].push(10.0 * f64::from(n / m).log10());
                        }
                        let b = u64::from(g.bands.bits[s]);
                        a.bits.0 += b;
                        if s < lo2k {
                            a.bits.1 += b;
                        }
                        if s >= 18 {
                            a.bits.2 += b;
                        }
                    }
                }
                let mut cb = c;
                cb.overrides.block_switching = true;
                let mut enc = Encoder::new(cb).unwrap();
                enc.push(x).unwrap();
                enc.flush().unwrap();
                let log = &enc.coder_mut().log;
                a.grans.0 += log.len();
                a.grans.1 += log.iter().filter(|g| g.block == BlockType::Short).count();
            }
        }
        let t28 = if kbps == 64 { T28_64 } else { T28_128 };
        let meds: Vec<Vec<f64>> = acc
            .iter_mut()
            .map(|a| a.nmr.iter_mut().map(|v| median(v)).collect())
            .collect();
        println!("\n== CBR {kbps}: common-mask NMR median per long sfb (dB; mask = P0's)");
        println!("| sfb | T-28 sori − lame | P0 | P1 | P½ | Δ P1 | Δ P½ | P1 sori − lame (est.) | P½ sori − lame (est.) |");
        let mut dev = [0.0f64; 3];
        let mut within = [0usize; 3];
        for s in 0..22 {
            let d0 = f64::from(t28[s]) / 10.0;
            let (d1, dh) = (meds[1][s] - meds[0][s], meds[2][s] - meds[0][s]);
            println!(
                "| {s} | {d0:+.1} | {:.2} | {:.2} | {:.2} | {d1:+.2} | {dh:+.2} | {:+.1} | {:+.1} |",
                meds[0][s],
                meds[1][s],
                meds[2][s],
                d0 + d1,
                d0 + dh
            );
            if (3..=17).contains(&s) {
                for (k, d) in [0.0, d1, dh].iter().enumerate() {
                    dev[k] += (d0 + d).abs() / 15.0;
                    within[k] += usize::from((d0 + d).abs() <= 2.0);
                }
            }
        }
        println!(
            "sfb 3–17 mean |sori − lame| (est.): P0 {:.2} / P1 {:.2} / P½ {:.2} dB; sfbs within 2 dB: {}/{}/{} of 15",
            dev[0], dev[1], dev[2], within[0], within[1], within[2]
        );
        println!("| variant | 0–2 kHz bit share % | sfb 18–21 bit share % | SHORT % (blocks on) | ×realtime |");
        for ((name, _), a) in variants.iter().zip(&acc) {
            println!(
                "| {name} | {:.2} | {:.2} | {:.2} | {:.1} |",
                100.0 * a.bits.1 as f64 / a.bits.0.max(1) as f64,
                100.0 * a.bits.2 as f64 / a.bits.0.max(1) as f64,
                100.0 * a.grans.1 as f64 / a.grans.0.max(1) as f64,
                a.audio / a.secs
            );
        }
    }
}
