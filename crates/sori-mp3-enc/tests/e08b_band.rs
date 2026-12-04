//! Task E-08b (design 14 §3): `Overrides::band_hysteresis` and `Overrides::s_band_offset`
//! through the public interface. With both at their defaults the `Hull` and `MsHull + Hull`
//! bytes are main's (FNV-1a fingerprints taken from main `a9dba88` with this file's
//! inputs); `QuantSearch::Gain` ignores both flags; every flag combination decodes with our
//! decoder to the full length, is deterministic and codes no line at or above the cut
//! (14 §7.1 ④). Inputs use `+ − ×` only, so they are the same on every IEEE-754 target.

// D-0138 ①: the experiment-value tests (and their helpers) need `experiments`.
#![cfg_attr(not(feature = "experiments"), allow(dead_code, unused_imports))]
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::needless_range_loop,
    clippy::many_single_char_names,
    clippy::float_cmp
)]

use sori_mp3_core::tables::{sfb_table_index, ISO_BIG_VALUE_TABLES, SFB_LONG};
use sori_mp3_core::{BlockType, FrameIter, SideInfo};
use sori_mp3_dec::granule::decode_main_data;
use sori_mp3_dec::reservoir::{Assembled, BitReservoir};
use sori_mp3_dec::spectrum::decode_granule;
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};
use sori_mp3_enc::lab::bandwidth::{table_cutoff, Cutoff};
use sori_mp3_enc::{
    lab::{encode_to_vec, BandHysteresis, EncoderConfig, Feature, MsStereo, QuantSearch},
    EncodeError,
};

/// E-06f (D-0172): `EncoderConfig::cbr` with the default before `MsRule` + α ½
/// (`ms_stereo = LrOnly`, `quant_shape = Mask`) — the fingerprints here predate it.
fn cbr(fs: u32, nch: u8, kbps: u16) -> EncoderConfig {
    let mut c =
        EncoderConfig::cbr(fs, nch, kbps).with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
    c.overrides.ms_stereo = sori_mp3_enc::lab::MsStereo::LrOnly;
    c.overrides.quant_shape = sori_mp3_enc::lab::QuantShape::Mask;
    c
}

/// FNV-1a 64.
fn fnv(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Noise through a one-pole low-pass plus a triangle wave, interleaved; the right channel
/// is mostly the left one (so M/S frames occur), with a slow level wobble (so the boundary
/// bands come and go).
fn signal(n: usize, nch: usize, seed: u64) -> Vec<f32> {
    let mut s = seed;
    let mut lp = 0.0f32;
    let mut out = Vec::with_capacity(n * nch);
    for i in 0..n {
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let u = ((s >> 33) % 20_001) as f32 / 10_000.0 - 1.0;
        lp = 0.7 * lp + 0.3 * u;
        let p = (i % 200) as f32 / 100.0 - 1.0;
        let tri = if p < 0.0 { -p } else { p } - 0.5;
        let w = (i % 9000) as f32 / 4500.0 - 1.0;
        let wob = 0.02 + 0.2 * if w < 0.0 { -w } else { w };
        let l = 0.15 * lp + wob * u + 0.3 * tri;
        out.push(l);
        if nch == 2 {
            let q = ((s >> 13) % 2001) as f32 / 1000.0 - 1.0;
            out.push(0.9 * l + 0.02 * q);
        }
    }
    out
}

/// The encodes of the byte-identity grid: `Hull` at 44.1/48/32 kHz × mono/stereo × CBR
/// 64/128, then `MsHull + Hull` (stereo).
fn grid() -> Vec<(u32, usize, u16, bool)> {
    let mut v = Vec::new();
    for ms in [false, true] {
        for fs in [44_100u32, 48_000, 32_000] {
            for nch in [1usize, 2] {
                if ms && nch == 1 {
                    continue;
                }
                for kbps in [64u16, 128] {
                    v.push((fs, nch, kbps, ms));
                }
            }
        }
    }
    v
}

fn encode(
    fs: u32,
    nch: usize,
    kbps: u16,
    ms: bool,
    secs_x10: usize,
    edit: impl Fn(&mut EncoderConfig),
) -> Vec<u8> {
    let mut cfg = cbr(fs, nch as u8, kbps);
    cfg.overrides.block_switching = false; // E-04g: the fingerprints predate D-0126
    cfg.overrides.quant_search = QuantSearch::Hull;
    cfg.overrides.hull_gg1 = sori_mp3_enc::lab::HullGg1::Linear; // D-0122: the pre-E-05e start
    if ms {
        cfg.overrides.ms_stereo = MsStereo::MsHull;
    }
    edit(&mut cfg);
    let pcm = signal(
        fs as usize * secs_x10 / 10,
        nch,
        u64::from(fs) + u64::from(kbps),
    );
    encode_to_vec(cfg, &pcm).unwrap()
}

/// Prints the fingerprints of [`grid`] (run on main to refresh [`MAIN`]).
#[test]
#[ignore = "prints the fingerprint table"]
fn print_fingerprints() {
    for (fs, nch, kbps, ms) in grid() {
        let b = encode(fs, nch, kbps, ms, 5, |_| {});
        println!("    0x{:016x}, // {fs} {nch} {kbps} ms={ms}", fnv(&b));
    }
}

/// Fingerprints of [`grid`] from main `a9dba88` (before E-08b).
const MAIN: [u64; 18] = [
    0xfde6_f169_903c_a652, // 44100 1 64
    0x8e1b_3a33_d962_e643, // 44100 1 128
    0xac4d_f440_f987_3f3c, // 44100 2 64
    0xe28c_76a6_c6d3_456f, // 44100 2 128
    0x2464_1323_3110_60ad, // 48000 1 64
    0xea99_11c2_2496_8b9c, // 48000 1 128
    0x6548_79b4_8deb_7328, // 48000 2 64
    0x91e8_bdb2_2fee_5abc, // 48000 2 128
    0xe8db_818a_12ce_56ed, // 32000 1 64
    0x923f_bbfa_c0e6_3e2e, // 32000 1 128
    0xc589_c63b_c7c2_c5ad, // 32000 2 64
    0x2cd6_2e74_a7ad_f9c0, // 32000 2 128
    0xab73_0453_953b_fcb4, // 44100 2 64 MsHull
    0xade5_5192_ddbb_34b9, // 44100 2 128 MsHull
    0x8468_7f26_847d_86e1, // 48000 2 64 MsHull
    0xd935_d3aa_5f34_c7db, // 48000 2 128 MsHull
    0xe3e1_b7a0_413f_d335, // 32000 2 64 MsHull
    0x13a5_c979_3291_6b45, // 32000 2 128 MsHull
];

/// Both flags at their defaults — left alone or set explicitly — give main's bytes on the
/// `Hull` and `MsHull + Hull` paths.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn defaults_are_main_bytes() {
    let d = cbr(44_100, 2, 128).overrides;
    assert_eq!(d.band_hysteresis, BandHysteresis::Off);
    assert_eq!(d.s_band_offset, 0);
    for ((fs, nch, kbps, ms), want) in grid().into_iter().zip(MAIN) {
        assert_eq!(
            fnv(&encode(fs, nch, kbps, ms, 5, |_| {})),
            want,
            "{fs} {nch} {kbps} ms={ms}"
        );
        let b = encode(fs, nch, kbps, ms, 5, |c| {
            c.overrides.band_hysteresis = BandHysteresis::Off;
            c.overrides.s_band_offset = 0;
        });
        assert_eq!(fnv(&b), want, "{fs} {nch} {kbps} ms={ms} explicit");
    }
}

/// `QuantSearch::Gain` (14 §4: table cut only) ignores both flags, L/R and M/S rule.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn gain_path_ignores_band_flags() {
    for (fs, nch, kbps, ms) in grid() {
        let pcm = signal(fs as usize / 2, nch, 11);
        let cfg = |h: BandHysteresis, o: u8| {
            let mut c = cbr(fs, nch as u8, kbps);
            if ms {
                c.overrides.ms_stereo = MsStereo::MsRule;
            }
            c.overrides.band_hysteresis = h;
            c.overrides.s_band_offset = o;
            c
        };
        let base = encode_to_vec(cfg(BandHysteresis::Off, 0), &pcm).unwrap();
        for (h, o) in [
            (BandHysteresis::Default, 0),
            (BandHysteresis::Off, 1),
            (BandHysteresis::Default, 1),
        ] {
            assert_eq!(
                encode_to_vec(cfg(h, o), &pcm).unwrap(),
                base,
                "{fs} {nch} {kbps} ms={ms} {h:?} {o}"
            );
        }
    }
}

#[test]
fn s_band_offset_range() {
    let mut c = cbr(44_100, 2, 128);
    c.overrides.s_band_offset = 2;
    assert_eq!(
        encode_to_vec(c, &[0.0; 4]).unwrap_err(),
        EncodeError::Unsupported(Feature::SBandOffsetRange)
    );
}

/// Per stream: frames, M/S frames, coded lines at or above the cut (14 §7.1 ④), and in
/// M/S frames non-zero S lines of the long `b_max` band.
#[derive(Default, Debug)]
struct Scan {
    frames: usize,
    ms: usize,
    violations: usize,
    s_bmax_nonzero: usize,
}

fn scan(mp3: &[u8], cut: Cutoff) -> Scan {
    let mut s = Scan::default();
    let mut res = BitReservoir::new();
    for f in FrameIter::new(mp3) {
        if f.is_info_tag() {
            continue;
        }
        s.frames += 1;
        let ms = f.header.mode_extension & 2 != 0;
        s.ms += usize::from(ms);
        let row = sfb_table_index(&f.header);
        let b_max = (0..22)
            .rev()
            .find(|&b| SFB_LONG[row][b] < cut.long)
            .unwrap();
        let bm = usize::from(SFB_LONG[row][b_max])..usize::from(SFB_LONG[row][b_max + 1]);
        let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
        let Ok(Assembled::Ready(main)) = res.push(&f.header, f.bytes, &si) else {
            panic!("main data not available");
        };
        let md = decode_main_data(&f.header, &si, &main, &ISO_BIG_VALUE_TABLES);
        for gr in 0..usize::from(si.granules()) {
            let spec = decode_granule(&f.header, &si, &md, gr);
            for ch in 0..usize::from(si.channels()) {
                let g = &si.gr[gr][ch];
                let short = g.window_switching_flag && g.block_type == BlockType::Short;
                let xr = &spec.xr[ch];
                for i in 0..576 {
                    let above = if short {
                        6 * (i / 18) + i % 6 >= usize::from(cut.short)
                    } else {
                        i >= usize::from(cut.long)
                    };
                    if above && xr[i] != 0.0 {
                        s.violations += 1;
                    }
                }
                // Decoded M/S frames are L/R already: S = (L − R)/√2 per line.
                if ms && !short && ch == 1 {
                    let (l, r) = (&spec.xr[0], &spec.xr[1]);
                    s.s_bmax_nonzero += bm.clone().filter(|&i| l[i] != r[i]).count();
                }
            }
        }
    }
    s
}

/// 14 §7.1 ④ and the round trip: `band_hysteresis` 2 values × `s_band_offset` 0/1 ×
/// `Hull` / `MsHull + Hull` × CBR 64/128 × 44.1/48/32 kHz stereo — our decoder decodes N
/// samples without concealment, a second encode gives the same bytes, no line at or above
/// the cut is coded, and with `s_band_offset = 1` no M/S frame codes S in the long `b_max`
/// band. Every non-default combination changes the bytes somewhere.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn flags_round_trip() {
    let mut changed = [0usize; 4];
    let mut ms_frames = 0usize;
    let mut s_bmax_control = 0usize;
    for fs in [44_100u32, 48_000, 32_000] {
        for kbps in [64u16, 128] {
            for ms in [false, true] {
                let pcm = signal(fs as usize * 4 / 10, 2, u64::from(fs) + u64::from(kbps));
                let cut = table_cutoff(fs, 2, kbps).unwrap();
                let mut base = None;
                for (n, (h, o)) in [
                    (BandHysteresis::Off, 0u8),
                    (BandHysteresis::Default, 0),
                    (BandHysteresis::Off, 1),
                    (BandHysteresis::Default, 1),
                ]
                .into_iter()
                .enumerate()
                {
                    let mut c = cbr(fs, 2, kbps);
                    c.overrides.quant_search = QuantSearch::Hull;
                    if ms {
                        c.overrides.ms_stereo = MsStereo::MsHull;
                    }
                    c.overrides.band_hysteresis = h;
                    c.overrides.s_band_offset = o;
                    let mp3 = encode_to_vec(c, &pcm).unwrap();
                    let tag = format!("{fs} {kbps} ms={ms} {h:?} {o}");
                    assert_eq!(mp3, encode_to_vec(c, &pcm).unwrap(), "{tag}: determinism");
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
                    let s = scan(&mp3, cut);
                    println!("{tag}: {s:?}");
                    assert_eq!(s.violations, 0, "{tag}: 14 §7.1 ④");
                    if o == 1 {
                        assert_eq!(s.s_bmax_nonzero, 0, "{tag}: S b_max band");
                    }
                    if ms && n == 0 {
                        ms_frames += s.ms;
                        s_bmax_control += s.s_bmax_nonzero;
                    }
                    match &base {
                        None => base = Some(mp3),
                        Some(b) => changed[n] += usize::from(*b != mp3),
                    }
                }
            }
        }
    }
    println!("changed streams {changed:?}, M/S frames (Off/0) {ms_frames}");
    assert!(ms_frames > 0, "the signal should give M/S frames");
    // Control: with offset 0 S does use its `b_max` band, so the check can fail.
    assert!(s_bmax_control > 0);
    // Hysteresis changes something on every stream set; the S offset only where M/S
    // frames occur.
    assert!(changed[1] > 0 && changed[2] > 0 && changed[3] > 0);
}
