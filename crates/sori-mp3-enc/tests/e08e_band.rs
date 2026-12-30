//! Task E-08e (design 14 §3.2.2): `BandHysteresis::AudibleRelease { release_db }` through
//! the public interface. The four older values keep main's bytes on `Hull + Search` /
//! `MsHull + Hull` (FNV-1a fingerprints taken from main `8e0b6f7`, before E-08e, with this
//! file's inputs); `release_db` ∉ {6, 10} is refused; `QuantSearch::Gain` ignores the new
//! value; it round-trips (our decoder and ffmpeg when installed), is deterministic for push
//! chunks 1/577/8195, keeps `part2_3_length` ≤ 4095 and codes nothing at or above the cut.
//! Inputs use `+ − ×` only.

// D-0138 ①: the experiment-value tests (and their helpers) need `experiments`.
#![cfg_attr(not(feature = "experiments"), allow(dead_code, unused_imports))]
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::needless_range_loop,
    clippy::many_single_char_names
)]

use std::process::Command;

use sori_mp3_core::tables::{sfb_table_index, ISO_BIG_VALUE_TABLES};
use sori_mp3_core::{BlockType, FrameIter, SideInfo};
use sori_mp3_dec::granule::decode_main_data;
use sori_mp3_dec::reservoir::{Assembled, BitReservoir};
use sori_mp3_dec::spectrum::decode_granule;
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};
use sori_mp3_enc::lab::bandwidth::{table_cutoff, Cutoff};
use sori_mp3_enc::{
    lab::{BandHysteresis, EncoderConfig, HullGg1, InfoTagMode, MsStereo, QuantSearch},
    Encoder,
};

/// Task E-94b (D-0487): the bytes pinned here predate the Huffman region search (on by
/// default since E-94b) and V2's SHORT-granule `ΔL` (E-95) — every encode of this file takes
/// their off paths (`no_region_search`, `no_short_dl`; `e94b_tests`·`e95_tests` pin the new bytes).
fn encode_to_vec(
    mut c: sori_mp3_enc::lab::EncoderConfig,
    pcm: &[f32],
) -> Result<Vec<u8>, sori_mp3_enc::EncodeError> {
    c.overrides.no_region_search = true;
    c.overrides.no_short_dl = true;
    c.overrides.no_c320_qc = true;
    sori_mp3_enc::lab::encode_to_vec(c, pcm)
}

/// Task E-94b (D-0487): `Encoder::new` on this file's off path (as its `encode_to_vec`).
fn encoder_new(
    mut c: sori_mp3_enc::lab::EncoderConfig,
) -> Result<Encoder, sori_mp3_enc::EncodeError> {
    c.overrides.no_region_search = true;
    c.overrides.no_short_dl = true;
    c.overrides.no_c320_qc = true;
    Encoder::new(c)
}

/// E-06f (D-0172): `EncoderConfig::cbr` with the default before `MsRule` + α ½
/// (`ms_stereo = LrOnly`, `quant_shape = Mask`) — the fingerprints here predate it.
fn cbr(fs: u32, nch: u8, kbps: u16) -> EncoderConfig {
    let mut c =
        EncoderConfig::cbr(fs, nch, kbps).with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
    c.overrides.ms_stereo = sori_mp3_enc::lab::MsStereo::LrOnly;
    c.overrides.quant_shape = sori_mp3_enc::lab::QuantShape::Mask;
    c
}

const OLD: [BandHysteresis; 4] = [
    BandHysteresis::Off,
    BandHysteresis::Default,
    BandHysteresis::Audible,
    BandHysteresis::Smoothed,
];

/// FNV-1a 64.
fn fnv(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Noise through a one-pole low-pass, a triangle wave and a slow level wobble (the
/// boundary bands come and go); the right channel is mostly the left one.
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

/// `Hull` (current defaults otherwise) at 44.1/48/32 kHz × mono/stereo × CBR 64/128, then
/// `MsHull + Hull` stereo.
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

fn encode(fs: u32, nch: usize, kbps: u16, ms: bool, mode: BandHysteresis) -> Vec<u8> {
    let mut cfg = cbr(fs, nch as u8, kbps);
    cfg.overrides.quant_search = QuantSearch::Hull;
    cfg.overrides.hull_gg1 = HullGg1::Search; // explicit: the fingerprints' path
    if ms {
        cfg.overrides.ms_stereo = MsStereo::MsHull;
    }
    cfg.overrides.band_hysteresis = mode;
    let pcm = signal(fs as usize / 2, nch, u64::from(fs) + u64::from(kbps));
    encode_to_vec(cfg, &pcm).unwrap()
}

/// Fingerprints of [`grid`] for [`OLD`] (in order) from main `8e0b6f7`, before E-08e.
const MAIN: [[u64; 18]; 4] = [
    // Off
    [
        0xc78d_4946_785f_73a3, // 44100 1 64 ms=false
        0x9967_e01b_f187_15d7, // 44100 1 128 ms=false
        0xd562_5411_e96c_b6df, // 44100 2 64 ms=false
        0x4aa8_a1b2_bb01_21de, // 44100 2 128 ms=false
        0x4ae5_2f6e_1ff0_640f, // 48000 1 64 ms=false
        0xd3ed_7715_d0de_1c0c, // 48000 1 128 ms=false
        0x9e99_767c_1b59_7236, // 48000 2 64 ms=false
        0x49be_52c6_f351_51b1, // 48000 2 128 ms=false
        0x1311_3d17_effe_1650, // 32000 1 64 ms=false
        0x8af2_75fd_2ac8_e434, // 32000 1 128 ms=false
        0xa524_a23e_64d7_2c78, // 32000 2 64 ms=false
        0x7eba_27cc_2209_c9e0, // 32000 2 128 ms=false
        0x39dd_57b4_6974_42f8, // 44100 2 64 ms=true
        0x4f92_3006_ca7b_6210, // 44100 2 128 ms=true
        0x9f4b_9c10_6f94_4d3b, // 48000 2 64 ms=true
        0xfe4f_d91c_13df_fd0b, // 48000 2 128 ms=true
        0xb428_7296_cf91_1ad3, // 32000 2 64 ms=true
        0x982f_c2b0_2c69_9181, // 32000 2 128 ms=true
    ],
    // Default
    [
        0x2c03_cd45_ed5d_1754, // 44100 1 64 ms=false
        0x9967_e01b_f187_15d7, // 44100 1 128 ms=false
        0xaa04_221a_8094_1873, // 44100 2 64 ms=false
        0xb056_09d2_2edd_700c, // 44100 2 128 ms=false
        0x7914_9661_1ca4_07d4, // 48000 1 64 ms=false
        0xd3ed_7715_d0de_1c0c, // 48000 1 128 ms=false
        0xe6d6_9e7d_0b08_f818, // 48000 2 64 ms=false
        0x6b72_729b_f748_cb5a, // 48000 2 128 ms=false
        0x7168_0fac_f4c6_4648, // 32000 1 64 ms=false
        0x8af2_75fd_2ac8_e434, // 32000 1 128 ms=false
        0x36d4_4cbd_3b38_36bf, // 32000 2 64 ms=false
        0xea27_a171_3b31_35c4, // 32000 2 128 ms=false
        0x5de0_ac00_23d2_a520, // 44100 2 64 ms=true
        0x7096_f628_db40_210c, // 44100 2 128 ms=true
        0x6061_804d_bc36_4553, // 48000 2 64 ms=true
        0xe475_56c1_198b_0ae3, // 48000 2 128 ms=true
        0x6f25_6011_34d1_a44b, // 32000 2 64 ms=true
        0xf512_c206_a118_0611, // 32000 2 128 ms=true
    ],
    // Audible
    [
        0x2555_a8a8_b258_e6df, // 44100 1 64 ms=false
        0x9967_e01b_f187_15d7, // 44100 1 128 ms=false
        0x2e6f_2e48_f9ec_3228, // 44100 2 64 ms=false
        0x6c11_6ec1_0a1f_59ce, // 44100 2 128 ms=false
        0x467e_ed9e_e880_4129, // 48000 1 64 ms=false
        0xd3ed_7715_d0de_1c0c, // 48000 1 128 ms=false
        0x71c8_f14e_b598_7d31, // 48000 2 64 ms=false
        0x1c0a_8911_f0ba_f4d6, // 48000 2 128 ms=false
        0x42a4_6fb8_0724_4ccd, // 32000 1 64 ms=false
        0x8af2_75fd_2ac8_e434, // 32000 1 128 ms=false
        0x4e31_f34d_f1b6_e678, // 32000 2 64 ms=false
        0xb2cf_298d_36c8_c147, // 32000 2 128 ms=false
        0x802f_9c5d_7ebd_0d6a, // 44100 2 64 ms=true
        0x574e_25fa_dc47_d564, // 44100 2 128 ms=true
        0x177c_d913_dc46_251d, // 48000 2 64 ms=true
        0xb923_61c2_997e_b721, // 48000 2 128 ms=true
        0xccb7_fe10_1b63_e122, // 32000 2 64 ms=true
        0x4b40_cf0d_a6bb_3b18, // 32000 2 128 ms=true
    ],
    // Smoothed
    [
        0xd653_6f41_da31_8344, // 44100 1 64 ms=false
        0x9967_e01b_f187_15d7, // 44100 1 128 ms=false
        0xccf0_577a_1120_8a98, // 44100 2 64 ms=false
        0xdcc4_3b40_bcdf_fba7, // 44100 2 128 ms=false
        0x01e3_b0f7_448c_8830, // 48000 1 64 ms=false
        0xd3ed_7715_d0de_1c0c, // 48000 1 128 ms=false
        0xb05f_f068_491d_e05e, // 48000 2 64 ms=false
        0xb041_6d84_b17a_626a, // 48000 2 128 ms=false
        0xda13_009f_8708_37c0, // 32000 1 64 ms=false
        0x722a_5751_2173_cf6a, // 32000 1 128 ms=false
        0x194d_f872_7e8e_f094, // 32000 2 64 ms=false
        0xf780_3262_f0d4_0760, // 32000 2 128 ms=false
        0x5de0_ac00_23d2_a520, // 44100 2 64 ms=true
        0x3dc7_b3a4_f9a6_40fe, // 44100 2 128 ms=true
        0x6061_804d_bc36_4553, // 48000 2 64 ms=true
        0xc8dd_f867_bf8b_05a3, // 48000 2 128 ms=true
        0xb0f5_a5cb_cb3a_c896, // 32000 2 64 ms=true
        0x87f9_8e58_67ba_8f38, // 32000 2 128 ms=true
    ],
];

/// Prints the fingerprints of [`grid`] for the four older values (run on main to refresh
/// [`MAIN`]).
#[cfg(feature = "experiments")]
#[test]
#[ignore = "prints the fingerprint table"]
fn print_fingerprints() {
    for mode in OLD {
        println!("    // {mode:?}");
        for (fs, nch, kbps, ms) in grid() {
            let b = encode(fs, nch, kbps, ms, mode);
            println!("    0x{:016x}, // {fs} {nch} {kbps} ms={ms}", fnv(&b));
        }
    }
}

/// Encode with `push` in chunks of `chunk` interleaved samples.
fn encode_chunked(cfg: EncoderConfig, pcm: &[f32], chunk: usize) -> Vec<u8> {
    let mut cfg = cfg;
    cfg.info_tag = InfoTagMode::Placeholder; // as `encode_to_vec`
    let mut enc = encoder_new(cfg).unwrap();
    let mut out = Vec::new();
    for c in pcm.chunks(chunk) {
        enc.push(c).unwrap();
        enc.drain_into(&mut out);
    }
    enc.flush().unwrap();
    enc.drain_into(&mut out);
    if let Some(info) = enc.info_frame() {
        // The placeholder Info frame comes first; it is completed at the end.
        out[..info.len()].copy_from_slice(info);
    }
    out
}

/// Per stream: largest `part2_3_length` and coded lines at or above the cut (14 §7.1 ④).
fn scan(mp3: &[u8], cut: Cutoff) -> (u16, usize) {
    let mut res = BitReservoir::new();
    let (mut max23, mut viol) = (0u16, 0usize);
    for f in FrameIter::new(mp3) {
        if f.is_info_tag() {
            continue;
        }
        let _ = sfb_table_index(&f.header);
        let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
        let Ok(Assembled::Ready(main)) = res.push(&f.header, f.bytes, &si) else {
            panic!("main data not available");
        };
        let md = decode_main_data(&f.header, &si, &main, &ISO_BIG_VALUE_TABLES);
        for gr in 0..usize::from(si.granules()) {
            let spec = decode_granule(&f.header, &si, &md, gr);
            for ch in 0..usize::from(si.channels()) {
                let g = &si.gr[gr][ch];
                max23 = max23.max(g.part2_3_length);
                let short = g.window_switching_flag && g.block_type == BlockType::Short;
                for i in 0..576 {
                    let above = if short {
                        6 * (i / 18) + i % 6 >= usize::from(cut.short)
                    } else {
                        i >= usize::from(cut.long)
                    };
                    if above && spec.xr[ch][i] != 0.0 {
                        viol += 1;
                    }
                }
            }
        }
    }
    (max23, viol)
}

/// Decoded sample count of ffmpeg (`None` when ffmpeg is not installed).
fn ffmpeg_len(mp3: &[u8], name: &str) -> Option<usize> {
    let path = std::env::temp_dir().join(name);
    std::fs::write(&path, mp3).unwrap();
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(&path)
        .args(["-f", "f32le", "-"])
        .output()
        .ok()?;
    let _ = std::fs::remove_file(&path);
    assert!(out.status.success(), "{name}: ffmpeg failed");
    Some(out.stdout.len() / 4)
}

#[cfg(feature = "experiments")]
const R6: BandHysteresis = BandHysteresis::AudibleRelease { release_db: 6 };
#[cfg(feature = "experiments")]
const R10: BandHysteresis = BandHysteresis::AudibleRelease { release_db: 10 };

/// 14 §3.2.2 enc test plan (3): the four older values keep main's bytes (this build has
/// `experiments` on; the default-path bytes without it are `e04g_default`'s), the default
/// is still `Off`, and both new values change something somewhere.
#[cfg(feature = "experiments")]
#[test]
fn older_values_keep_main_bytes() {
    assert_eq!(
        cbr(44_100, 2, 128).overrides.band_hysteresis,
        BandHysteresis::Off
    );
    let mut changed = [0usize; 2];
    for (k, (fs, nch, kbps, ms)) in grid().into_iter().enumerate() {
        for (m, mode) in OLD.into_iter().enumerate() {
            let b = encode(fs, nch, kbps, ms, mode);
            assert_eq!(fnv(&b), MAIN[m][k], "{fs} {nch} {kbps} ms={ms} {mode:?}");
            if mode == BandHysteresis::Audible {
                for (n, r) in [R6, R10].into_iter().enumerate() {
                    changed[n] += usize::from(encode(fs, nch, kbps, ms, r) != b);
                }
            }
        }
    }
    assert!(changed[0] > 0 && changed[1] > 0, "{changed:?}");
}

/// `release_db` ∉ {6, 10} is refused on every quantisation search; 6 and 10 are accepted;
/// `QuantSearch::Gain` ignores the new value (14 §3.2.1 "Gain·Hull"), L/R and M/S rule.
#[cfg(feature = "experiments")]
#[test]
fn refusals_and_gain_path() {
    use sori_mp3_enc::{lab::Feature, EncodeError};
    for q in [QuantSearch::Gain, QuantSearch::Hull] {
        for r in [0u8, 3, 5, 7, 9, 11, 255] {
            let mut c = cbr(44_100, 2, 128);
            c.overrides.quant_search = q;
            c.overrides.band_hysteresis = BandHysteresis::AudibleRelease { release_db: r };
            assert_eq!(
                encoder_new(c).err(),
                Some(EncodeError::Unsupported(Feature::BandReleaseRange)),
                "{q:?} {r}"
            );
        }
        for m in [R6, R10] {
            let mut c = cbr(44_100, 2, 128);
            c.overrides.quant_search = q;
            c.overrides.band_hysteresis = m;
            assert!(encoder_new(c).is_ok());
        }
    }
    for (fs, nch, kbps, ms) in grid() {
        let pcm = signal(fs as usize / 2, nch, 11);
        let cfg = |h: BandHysteresis| {
            let mut c = cbr(fs, nch as u8, kbps);
            if ms {
                c.overrides.ms_stereo = MsStereo::MsRule;
            }
            c.overrides.band_hysteresis = h;
            c
        };
        let base = encode_to_vec(cfg(BandHysteresis::Off), &pcm).unwrap();
        for h in [R6, R10] {
            assert_eq!(
                encode_to_vec(cfg(h), &pcm).unwrap(),
                base,
                "{fs} {nch} {kbps} ms={ms} {h:?}"
            );
        }
    }
}

/// 14 §3.2.2 enc test plan (4) and the task's round trip: `AudibleRelease{6,10}` on
/// `Hull + Search` (L/R) at 44.1/48/32 kHz × mono/stereo × CBR 64/128, and `MsHull + Hull`
/// stereo: two encodes and push chunks 1/577/8195 give the same bytes, our decoder decodes
/// N samples without concealment, ffmpeg (when installed) N too, `part2_3_length` ≤ 4095
/// and no line at or above the cut (14 §7.1 ④).
#[cfg(feature = "experiments")]
#[test]
fn round_trip() {
    let mut ffmpeg = 0usize;
    for (fs, nch, kbps, ms) in grid() {
        let pcm = signal(
            fs as usize * 6 / 10,
            nch,
            u64::from(fs) + u64::from(kbps) + 3,
        );
        let cut = table_cutoff(fs, nch as u8, kbps).unwrap();
        for mode in [R6, R10] {
            let mut c = cbr(fs, nch as u8, kbps);
            c.overrides.quant_search = QuantSearch::Hull;
            c.overrides.hull_gg1 = HullGg1::Search;
            if ms {
                c.overrides.ms_stereo = MsStereo::MsHull;
            }
            c.overrides.band_hysteresis = mode;
            let tag = format!("{fs} {nch} {kbps} ms={ms} {mode:?}");
            let mp3 = encode_to_vec(c, &pcm).unwrap();
            assert_eq!(encode_to_vec(c, &pcm).unwrap(), mp3, "{tag}: twice");
            for chunk in [1usize, 577, 8195] {
                assert_eq!(encode_chunked(c, &pcm, chunk), mp3, "{tag}: chunk {chunk}");
            }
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
            if let Some(n) = ffmpeg_len(&mp3, &format!("e08e_{fs}_{nch}_{kbps}_{ms}_{mode:?}.mp3"))
            {
                assert_eq!(n, pcm.len(), "{tag}: ffmpeg");
                ffmpeg += 1;
            }
            let (max23, viol) = scan(&mp3, cut);
            assert!(max23 <= 4095, "{tag}: part2_3_length {max23}");
            assert_eq!(viol, 0, "{tag}: 14 §7.1 ④");
        }
    }
    println!("ffmpeg checked {ffmpeg}");
}
