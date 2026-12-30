//! Task E-08c (design 14 §3.2.1, §7.4): `BandHysteresis::{Audible, Smoothed}` through the
//! public interface. `Off` and `Default` keep main's bytes on `Hull` / `MsHull + Hull`
//! (FNV-1a fingerprints taken from main `62ac08b`, before E-08c, with this file's inputs and
//! the current defaults — blocks on + G 15, `hull_gg1 = Log`); `QuantSearch::Gain` ignores
//! the new values; every value round-trips (our decoder and ffmpeg when installed, length
//! N), is deterministic for three push chunk sizes, keeps `part2_3_length` ≤ 4095 and codes
//! no line at or above the cut (14 §7.1 ④). Inputs use `+ − ×` only.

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

const MODES: [BandHysteresis; 4] = [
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
    // The fingerprints were taken with the `Hull` default `hull_gg1 = Log` (before D-0147 ③).
    cfg.overrides.hull_gg1 = HullGg1::Log;
    if ms {
        cfg.overrides.ms_stereo = MsStereo::MsHull;
    }
    cfg.overrides.band_hysteresis = mode;
    let pcm = signal(fs as usize / 2, nch, u64::from(fs) + u64::from(kbps));
    encode_to_vec(cfg, &pcm).unwrap()
}

/// Prints the fingerprints of [`grid`] (run on main to refresh [`OFF`] and [`DEFAULT`]).
#[test]
#[ignore = "prints the fingerprint table"]
fn print_fingerprints() {
    for mode in [BandHysteresis::Off, BandHysteresis::Default] {
        println!("{mode:?}");
        for (fs, nch, kbps, ms) in grid() {
            let b = encode(fs, nch, kbps, ms, mode);
            println!("    0x{:016x}, // {fs} {nch} {kbps} ms={ms}", fnv(&b));
        }
    }
}

/// [`BandHysteresis::Off`] fingerprints of [`grid`] from main `62ac08b`, refreshed at E-05g
/// (D-0141 ①: the default `hull_gg1 = Log` starts a unit more than 24 above the model
/// point at the 09 §5.3 search — this signal starts at full level, so the first frame and
/// some onsets jump; unchanged rows have no such unit).
const OFF: [u64; 18] = [
    0x0fe4_3d74_ca54_55ff, // 44100 1 64
    0xc262_9257_a06f_2e94, // 44100 1 128
    0x5663_6c7a_a5a5_faac, // 44100 2 64
    0x5782_dbfd_c1f1_d7e9, // 44100 2 128
    0xd71e_7c35_e33d_00d1, // 48000 1 64
    0x5ade_f552_c305_d425, // 48000 1 128
    0x31c5_ad3c_1d3c_e79e, // 48000 2 64
    0xa7bb_d9da_07bc_3eaf, // 48000 2 128
    0x05ab_6b58_3fbe_916b, // 32000 1 64
    0xa52a_7cde_b4ea_c704, // 32000 1 128
    0xd59f_06c7_0fe6_e6f0, // 32000 2 64
    0xb918_55dd_f689_e6a6, // 32000 2 128
    0x63a0_9d1f_d5ec_433d, // 44100 2 64 MsHull
    0xcc65_b3cb_36a2_dda8, // 44100 2 128 MsHull
    0x7418_2d6c_cb37_3c80, // 48000 2 64 MsHull
    0xe128_6787_0bc5_6ed6, // 48000 2 128 MsHull
    0xe7c4_a6e2_bf1b_55de, // 32000 2 64 MsHull
    0xc473_f9ea_e938_d7b0, // 32000 2 128 MsHull
];

/// [`BandHysteresis::Default`] fingerprints of [`grid`] from main `62ac08b`, refreshed at
/// E-05g like [`OFF`].
const DEFAULT: [u64; 18] = [
    0xc014_c906_8146_be82, // 44100 1 64
    0xc262_9257_a06f_2e94, // 44100 1 128
    0x62be_bd46_644b_ef2f, // 44100 2 64
    0x9be6_ee9b_9d02_8891, // 44100 2 128
    0x2947_2138_b818_caa1, // 48000 1 64
    0x5ade_f552_c305_d425, // 48000 1 128
    0xa336_b2a1_5f40_2f04, // 48000 2 64
    0x3d52_5fe5_9beb_05b7, // 48000 2 128
    0x3fcb_67bf_61bb_05b9, // 32000 1 64
    0xa52a_7cde_b4ea_c704, // 32000 1 128
    0xd594_8c80_489f_8915, // 32000 2 64
    0x63dc_2058_37df_c72a, // 32000 2 128
    0xbd6f_5a83_68bd_32c5, // 44100 2 64 MsHull
    0x7b8c_da1c_8eed_4d00, // 44100 2 128 MsHull
    0x6fdd_4f39_2e7f_3379, // 48000 2 64 MsHull
    0xdda8_29e5_22ed_31f1, // 48000 2 128 MsHull
    0xaa9e_3f84_c41b_ca04, // 32000 2 64 MsHull
    0x56e3_f3f8_a748_d3f1, // 32000 2 128 MsHull
];

/// 14 §7.4 `defaults_are_main_bytes`: the default is still `Off`, and `Off` and `Default`
/// give main's bytes; `Audible` and `Smoothed` change something somewhere.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn defaults_are_main_bytes() {
    assert_eq!(
        cbr(44_100, 2, 128).overrides.band_hysteresis,
        BandHysteresis::Off
    );
    let mut changed = [0usize; 2];
    for (k, (fs, nch, kbps, ms)) in grid().into_iter().enumerate() {
        let tag = format!("{fs} {nch} {kbps} ms={ms}");
        let off = encode(fs, nch, kbps, ms, BandHysteresis::Off);
        assert_eq!(fnv(&off), OFF[k], "{tag} Off");
        assert_eq!(
            fnv(&encode(fs, nch, kbps, ms, BandHysteresis::Default)),
            DEFAULT[k],
            "{tag} Default"
        );
        for (n, m) in [BandHysteresis::Audible, BandHysteresis::Smoothed]
            .into_iter()
            .enumerate()
        {
            changed[n] += usize::from(encode(fs, nch, kbps, ms, m) != off);
        }
    }
    assert!(changed[0] > 0 && changed[1] > 0, "{changed:?}");
}

/// `QuantSearch::Gain` ignores the new values (14 §3.2.1 "Gain·Hull"), L/R and M/S rule.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn gain_path_ignores_new_modes() {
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
        for h in [BandHysteresis::Audible, BandHysteresis::Smoothed] {
            assert_eq!(
                encode_to_vec(cfg(h), &pcm).unwrap(),
                base,
                "{fs} {nch} {kbps} ms={ms} {h:?}"
            );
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

/// 14 §7.4 round trip: `band_hysteresis` 4 values × `Hull` / `MsHull + Hull` × CBR 64/128 ×
/// 44.1/48/32 kHz stereo (+ LSF 24 kHz 64 kbps `Hull`): our decoder decodes N samples
/// without concealment, ffmpeg (when installed) N too, three push chunk sizes give the
/// same bytes, `part2_3_length` ≤ 4095, no line at or above the cut.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn round_trip() {
    let mut cases = Vec::new();
    for fs in [44_100u32, 48_000, 32_000] {
        for kbps in [64u16, 128] {
            for ms in [false, true] {
                cases.push((fs, kbps, ms));
            }
        }
    }
    cases.push((24_000, 64, false));
    for (fs, kbps, ms) in cases {
        let pcm = signal(fs as usize * 6 / 10, 2, u64::from(fs) + u64::from(kbps) + 3);
        let cut = table_cutoff(fs, 2, kbps).unwrap();
        for mode in MODES {
            let mut c = cbr(fs, 2, kbps);
            c.overrides.quant_search = QuantSearch::Hull;
            if ms {
                c.overrides.ms_stereo = MsStereo::MsHull;
            }
            c.overrides.band_hysteresis = mode;
            let tag = format!("{fs} {kbps} ms={ms} {mode:?}");
            let mp3 = encode_to_vec(c, &pcm).unwrap();
            for chunk in [1usize, 1001 * 2, 4096 * 2] {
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
            if let Some(n) = ffmpeg_len(&mp3, &format!("e08c_{fs}_{kbps}_{ms}_{mode:?}.mp3")) {
                assert_eq!(n, pcm.len(), "{tag}: ffmpeg");
            }
            let (max23, viol) = scan(&mp3, cut);
            assert!(max23 <= 4095, "{tag}: part2_3_length {max23}");
            assert_eq!(viol, 0, "{tag}: 14 §7.1 ④");
        }
    }
}
