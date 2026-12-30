//! Task E-16 (design 19 §3, §6): the LSF flags `lsf_quant` (L1, with α — L2) and
//! `lsf_lowpass` (L3) through the public interface — 19 §6 ① default bytes (FNV-1a
//! fingerprints of the default LSF encodes taken from main `634de75`, before E-16, with this
//! file's inputs; both builds), ② the MPEG-1 rates ignore both flags, ⑤ round trip, ⑥ the L3
//! cut, ⑦ refusals, ⑧ determinism. Inputs use `+ − ×` only.

// D-0138 ①: the experiment-value tests (and their helpers) need `experiments`.
#![cfg_attr(not(feature = "experiments"), allow(dead_code, unused_imports))]
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::needless_range_loop,
    clippy::many_single_char_names
)]

use std::process::Command;

use sori_mp3_core::tables::ISO_BIG_VALUE_TABLES;
use sori_mp3_core::{BlockType, FrameIter, SideInfo};
use sori_mp3_dec::granule::decode_main_data;
use sori_mp3_dec::reservoir::{Assembled, BitReservoir};
use sori_mp3_dec::spectrum::decode_granule;
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};
use sori_mp3_enc::lab::bandwidth::{table_cutoff, Cutoff};
use sori_mp3_enc::{
    lab::{EncoderConfig, InfoTagMode},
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

/// FNV-1a 64.
fn fnv(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Noise through a one-pole low-pass, a triangle wave, a slow level wobble and a burst every
/// 0.25 s (SHORT blocks); the right channel is mostly the left one.
fn signal(n: usize, nch: usize, fs: usize, seed: u64) -> Vec<f32> {
    let mut s = seed;
    let mut lp = 0.0f32;
    let mut out = Vec::with_capacity(n * nch);
    for i in 0..n {
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let u = ((s >> 33) % 20_001) as f32 / 10_000.0 - 1.0;
        lp = 0.7 * lp + 0.3 * u;
        let p = (i % 160) as f32 / 80.0 - 1.0;
        let tri = if p < 0.0 { -p } else { p } - 0.5;
        let w = (i % 7000) as f32 / 3500.0 - 1.0;
        let wob = 0.02 + 0.15 * if w < 0.0 { -w } else { w };
        let burst = if i % (fs / 4) < fs / 200 {
            0.6 * u
        } else {
            0.0
        };
        let l = 0.15 * lp + wob * u + 0.3 * tri + burst;
        out.push(l);
        if nch == 2 {
            let q = ((s >> 13) % 2001) as f32 / 1000.0 - 1.0;
            out.push(0.85 * l + 0.03 * q);
        }
    }
    out
}

/// 19 §6 ①: the default LSF configurations of the fingerprint table — rate × channels ×
/// kbps (blocks on), plus two with block switching off.
fn default_grid() -> Vec<(u32, u8, u16, bool)> {
    let mut g = Vec::new();
    for fs in [24_000u32, 22_050, 16_000] {
        for nch in [1u8, 2] {
            for kbps in [32u16, 64] {
                g.push((fs, nch, kbps, true));
            }
        }
    }
    g.push((24_000, 2, 64, false));
    g.push((22_050, 1, 32, false));
    g
}

fn default_cfg(fs: u32, nch: u8, kbps: u16, blocks: bool) -> EncoderConfig {
    let mut c =
        EncoderConfig::cbr(fs, nch, kbps).with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
    c.overrides.block_switching = blocks;
    c
}

fn default_pcm(fs: u32, nch: u8, kbps: u16) -> Vec<f32> {
    signal(
        fs as usize * 7 / 10,
        usize::from(nch),
        fs as usize,
        u64::from(fs) + u64::from(kbps) * 7 + u64::from(nch),
    )
}

/// FNV-1a of [`default_grid`]'s default encodes on main `634de75` (before E-16).
const MAIN: [u64; 14] = [
    0x2d7c_c9e8_e4e1_2bc5, // 24000 1 32 blocks=true
    0x722b_7553_f223_53a2, // 24000 1 64 blocks=true
    0x904d_22d7_4210_d4be, // 24000 2 32 blocks=true
    0xc005_1cd1_c5fa_a295, // 24000 2 64 blocks=true
    0x4abf_a925_744a_4f6b, // 22050 1 32 blocks=true
    0xc588_74b9_6054_4f78, // 22050 1 64 blocks=true
    0x9d85_603f_8ab4_2252, // 22050 2 32 blocks=true
    0xdca6_a919_aa91_c164, // 22050 2 64 blocks=true
    0xbb7b_dde4_bdd9_eb5d, // 16000 1 32 blocks=true
    0xe219_539a_17e7_700d, // 16000 1 64 blocks=true
    0x15d0_5182_cec3_1e53, // 16000 2 32 blocks=true
    0xb082_a7d4_99fd_6358, // 16000 2 64 blocks=true
    0x0515_71a2_c31b_21b7, // 24000 2 64 blocks=false
    0xa69b_0fd4_55ed_87ba, // 22050 1 32 blocks=false
];

/// Prints the fingerprints of [`default_grid`] (run on main to refresh [`MAIN`]).
#[test]
#[ignore = "prints the fingerprint table"]
fn print_fingerprints() {
    for (fs, nch, kbps, blocks) in default_grid() {
        let c = default_cfg(fs, nch, kbps, blocks);
        let b = encode_to_vec(c, &default_pcm(fs, nch, kbps)).unwrap();
        println!(
            "    0x{:016x}, // {fs} {nch} {kbps} blocks={blocks}",
            fnv(&b)
        );
    }
}

/// 19 §6 ①: the default (`lsf_quant = Flat`, `lsf_lowpass = Table`) keeps main's LSF bytes
/// in both builds; with the feature, the explicit default values too.
#[test]
fn default_lsf_keeps_main_bytes() {
    for (k, (fs, nch, kbps, blocks)) in default_grid().into_iter().enumerate() {
        let c = default_cfg(fs, nch, kbps, blocks);
        let pcm = default_pcm(fs, nch, kbps);
        let b = encode_to_vec(c, &pcm).unwrap();
        assert_eq!(fnv(&b), MAIN[k], "{fs} {nch} {kbps} blocks={blocks}");
        #[cfg(feature = "experiments")]
        {
            let mut e = c;
            e.overrides.lsf_quant = sori_mp3_enc::lab::LsfQuant::Flat;
            e.overrides.lsf_lowpass = sori_mp3_enc::lab::LsfLowpass::Table;
            assert_eq!(encode_to_vec(e, &pcm).unwrap(), b);
        }
    }
}

#[cfg(feature = "experiments")]
mod lsf {
    use super::*;
    use sori_mp3_enc::{
        lab::{
            Feature, HfHoleFill, LsfLowpass, LsfQuant, Outer, QuantSearch, QuantShape, Quantiser,
            SfCap, SfRepr, SfSmooth,
        },
        EncodeError,
    };

    const L1: LsfQuant = LsfQuant::Gain;
    const L3: LsfLowpass = LsfLowpass::NyquistPct(90);

    fn gain(fs: u32, nch: u8, kbps: u16) -> EncoderConfig {
        let mut c = EncoderConfig::cbr(fs, nch, kbps)
            .with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
        c.overrides.lsf_quant = L1;
        c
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
            out[..info.len()].copy_from_slice(info);
        }
        out
    }

    /// Per stream: largest `part2_3_length`, coded lines at or above the cut, granules whose
    /// main data the decoder read with a different length than `part2_3_length`, and
    /// granules with a non-zero scalefactor (the L1 path sends some).
    fn scan(mp3: &[u8], cut: Cutoff) -> (u16, usize, usize, usize) {
        let mut res = BitReservoir::new();
        let (mut max23, mut viol, mut len_bad, mut sf_on) = (0u16, 0usize, 0usize, 0usize);
        for f in FrameIter::new(mp3) {
            if f.is_info_tag() {
                continue;
            }
            let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
            let Ok(Assembled::Ready(main)) = res.push(&f.header, f.bytes, &si) else {
                panic!("main data not available");
            };
            let md = decode_main_data(&f.header, &si, &main, &ISO_BIG_VALUE_TABLES);
            assert!(!md.corrupt);
            for gr in 0..usize::from(si.granules()) {
                let spec = decode_granule(&f.header, &si, &md, gr);
                for ch in 0..usize::from(si.channels()) {
                    let g = &si.gr[gr][ch];
                    max23 = max23.max(g.part2_3_length);
                    if md.granules[gr][ch].bits_used != g.part2_3_length {
                        len_bad += 1;
                    }
                    if g.scalefac_compress != 0 {
                        sf_on += 1;
                    }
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
        (max23, viol, len_bad, sf_on)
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

    /// 19 §6 ②: at the MPEG-1 rates `lsf_quant = Gain` and `lsf_lowpass = NyquistPct(90)`
    /// are not read — the default bytes.
    #[test]
    fn mpeg1_ignores_lsf_flags() {
        for fs in [48_000u32, 44_100, 32_000] {
            for nch in [1u8, 2] {
                for kbps in [64u16, 128] {
                    let pcm = default_pcm(fs, nch, kbps);
                    let d = encode_to_vec(
                        EncoderConfig::cbr(fs, nch, kbps)
                            .with_output_rate(sori_mp3_enc::lab::RateSelect::Input),
                        &pcm,
                    )
                    .unwrap();
                    let mut c = gain(fs, nch, kbps);
                    c.overrides.lsf_lowpass = L3;
                    assert_eq!(encode_to_vec(c, &pcm).unwrap(), d, "{fs} {nch} {kbps}");
                }
            }
        }
    }

    /// 19 §6 ⑤: 24/22.05/16 kHz × mono/stereo × 32/48/64/96 kbps × blocks on/off × α ½
    /// (`Auto`) and 1 (`Mask`): our decoder decodes N samples without concealment and reads
    /// every granule's part 2 + 3 with its `part2_3_length`, ffmpeg (when installed) N too,
    /// push chunks 577 give the same bytes, `part2_3_length` ≤ 4095, no line at or above the
    /// cut, and the streams send scalefactors.
    #[test]
    fn round_trip() {
        let (mut ffmpeg, mut n) = (0usize, 0usize);
        for fs in [24_000u32, 22_050, 16_000] {
            for nch in [1u8, 2] {
                for kbps in [32u16, 48, 64, 96] {
                    let pcm = signal(
                        fs as usize * 4 / 10,
                        usize::from(nch),
                        fs as usize,
                        u64::from(fs) ^ u64::from(kbps),
                    );
                    let cut = table_cutoff(fs, nch, kbps).unwrap();
                    let mut sf_on = 0usize;
                    for blocks in [true, false] {
                        for shape in [QuantShape::Auto, QuantShape::Mask] {
                            let mut c = gain(fs, nch, kbps);
                            c.overrides.block_switching = blocks;
                            c.overrides.quant_shape = shape;
                            let tag = format!("{fs} {nch} {kbps} blocks={blocks} {shape:?}");
                            let mp3 = encode_to_vec(c, &pcm).unwrap();
                            assert_eq!(encode_chunked(c, &pcm, 577), mp3, "{tag}: chunk");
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
                            let name = format!("e16_{fs}_{nch}_{kbps}_{blocks}_{shape:?}.mp3");
                            if let Some(m) = ffmpeg_len(&mp3, &name) {
                                assert_eq!(m, pcm.len(), "{tag}: ffmpeg");
                                ffmpeg += 1;
                            }
                            let (max23, viol, len_bad, on) = scan(&mp3, cut);
                            assert!(max23 <= 4095, "{tag}: part2_3_length {max23}");
                            assert_eq!(viol, 0, "{tag}: line above the cut");
                            assert_eq!(len_bad, 0, "{tag}: part 2 + 3 length");
                            sf_on += on;
                            n += 1;
                        }
                    }
                    assert!(sf_on > 0, "{fs} {nch} {kbps}: no scalefactors sent");
                }
            }
        }
        println!("E-16 ⑤: {n} streams, ffmpeg checked {ffmpeg}");
    }

    /// 19 §6 ⑥: L3 cut lines — `⌊p·f_s/200⌋` through the 14 §2.1 rounding (sfb boundary below
    /// long sfb 21): p 90 at 24 kHz → line 540 (11.25 kHz, the table's 543 is above), 22.05
    /// and 16 kHz → 522 (9.99 / 7.25 kHz, table Nyquist / 576); p 70 → 394 (24 kHz) / 396;
    /// p 100 → the table. Checked as the coded lines of a stream (flat and L1 paths), not
    /// through the function under test.
    #[test]
    fn l3_cut_lines() {
        let cases: [(u32, u8, u16, u8, u16); 8] = [
            (24_000, 2, 64, 90, 540),
            (22_050, 2, 64, 90, 522),
            (16_000, 2, 64, 90, 522),
            (24_000, 1, 48, 70, 394),
            (22_050, 1, 48, 70, 396),
            (24_000, 2, 64, 100, 543),
            (22_050, 2, 64, 100, 576),
            (16_000, 1, 32, 90, 522),
        ];
        for (fs, nch, kbps, p, line) in cases {
            let table = table_cutoff(fs, nch, kbps).unwrap();
            let want = if line < table.long {
                Cutoff::from_hz(fs, (u32::from(line) * fs).div_ceil(1152)).unwrap()
            } else {
                table
            };
            assert_eq!(want.long, line.min(table.long), "{fs} {p}: expected cut");
            let pcm = default_pcm(fs, nch, kbps);
            for q in [LsfQuant::Flat, L1] {
                let mut c = EncoderConfig::cbr(fs, nch, kbps)
                    .with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
                c.overrides.lsf_quant = q;
                c.overrides.lsf_lowpass = LsfLowpass::NyquistPct(p);
                let mp3 = encode_to_vec(c, &pcm).unwrap();
                let (_, viol, _, _) = scan(&mp3, want);
                assert_eq!(viol, 0, "{fs} {nch} {kbps} p {p} {q:?}: above the cut");
                if line < table.long {
                    // Something is coded just below the new cut (the cut is not lower).
                    let lower = Cutoff {
                        long: want.long - 6,
                        short: want.short - 2,
                    };
                    let (_, below, _, _) = scan(&mp3, lower);
                    assert!(below > 0, "{fs} {p} {q:?}: nothing near the cut");
                    // And the table cut alone codes above the new one.
                    let mut t = c;
                    t.overrides.lsf_lowpass = LsfLowpass::Table;
                    let (_, above, _, _) = scan(&encode_to_vec(t, &pcm).unwrap(), want);
                    assert!(above > 0, "{fs} {p} {q:?}: table codes nothing above");
                }
            }
            // An explicit lowpass is the caller's: L3 does not touch it.
            let mut e = EncoderConfig::cbr(fs, nch, kbps)
                .with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
            e.lowpass_hz = Some(fs / 2);
            let mut l = e;
            l.overrides.lsf_lowpass = LsfLowpass::NyquistPct(p);
            assert_eq!(
                encode_to_vec(l, &pcm).unwrap(),
                encode_to_vec(e, &pcm).unwrap()
            );
        }
    }

    /// L3 with the internal resampler (E-15, design 18 §6): the cut follows the stream rate,
    /// not the input rate — 48 kHz input to a 24 kHz stream cuts at 0.7 · 12 kHz.
    #[cfg(feature = "resample")]
    #[test]
    fn l3_cut_uses_stream_rate() {
        use sori_mp3_enc::lab::RateSelect;
        let (fs_in, fs, nch, kbps, p) = (48_000u32, 24_000u32, 2u8, 64u16, 70u8);
        let want = Cutoff::from_hz(fs, u32::from(p) * fs / 200).unwrap();
        let table = table_cutoff(fs, nch, kbps).unwrap();
        assert!(want.long < table.long);
        let pcm = signal(
            fs_in as usize * 7 / 10,
            usize::from(nch),
            fs_in as usize,
            4801,
        );
        let mut c = EncoderConfig::cbr(fs_in, nch, kbps)
            .with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
        c.output_rate = RateSelect::Fixed(fs);
        c.overrides.lsf_lowpass = LsfLowpass::NyquistPct(p);
        let (_, viol, _, _) = scan(&encode_to_vec(c, &pcm).unwrap(), want);
        assert_eq!(viol, 0, "coded above the stream-rate cut");
        let mut t = c;
        t.overrides.lsf_lowpass = LsfLowpass::Table;
        let (_, above, _, _) = scan(&encode_to_vec(t, &pcm).unwrap(), want);
        assert!(above > 0, "the table cut codes nothing above");
    }

    fn refused(c: EncoderConfig) -> Option<Feature> {
        match encoder_new(c) {
            Err(EncodeError::Unsupported(f)) => Some(f),
            Err(e) => panic!("{e:?}"),
            Ok(_) => None,
        }
    }

    /// 19 §6 ⑦: refusals and allowed combinations.
    #[test]
    fn refusals() {
        let base = gain(24_000, 2, 64);
        assert_eq!(refused(base), None);
        let combo = Some(Feature::LsfQuantCombo);
        let mut c = base;
        c.overrides.quant_search = QuantSearch::Hull;
        assert_eq!(refused(c), combo);
        let mut c = base;
        c.overrides.quantiser = Quantiser::Flat;
        assert_eq!(refused(c), combo);
        let mut c = base;
        c.overrides.hf_hole_fill = HfHoleFill::On { t_db: 0 };
        assert_eq!(refused(c), combo);
        // The earlier LSF refusals stay.
        let mut c = base;
        c.overrides.quant_search = QuantSearch::IsoLoop(sori_mp3_enc::lab::IsoParts::Full);
        assert_eq!(refused(c), Some(Feature::IsoLoopLsf));
        let mut c = base;
        c.overrides.outer = Outer::FastV1;
        assert_eq!(refused(c), Some(Feature::OuterLsf));
        let mut c = base;
        c.overrides.sf_repr = SfRepr::Bits;
        assert_eq!(refused(c), Some(Feature::SfReprLsf));
        let mut c = base;
        c.overrides.sf_cap = SfCap::Lower { max_units: 2 };
        assert_eq!(refused(c), Some(Feature::SfSmoothLsf));
        let mut c = base;
        c.overrides.sf_smooth = SfSmooth::Scfsi { margin_tenths: 5 };
        assert_eq!(refused(c), Some(Feature::SfSmoothLsf));
        let mut c = base;
        c.overrides.ath_offset_db = 3;
        assert_eq!(refused(c), Some(Feature::PsyFlagsLsf));
        let mut c = base;
        c.overrides.quant_shape_hi = Some(sori_mp3_enc::lab::QuantShapeHi {
            lo: 0,
            hi: 4,
            b_hi: 14,
        });
        assert_eq!(refused(c), Some(Feature::QuantShapeLsf));
        // α: explicit values need the L1 path at an LSF rate (L2).
        for shape in [QuantShape::HALF, QuantShape::None, QuantShape::Mask] {
            let mut c = base;
            c.overrides.quant_shape = shape;
            assert_eq!(refused(c), None, "{shape:?}");
            c.overrides.lsf_quant = LsfQuant::Flat;
            let want = (shape != QuantShape::Mask).then_some(Feature::QuantShapeLsf);
            assert_eq!(refused(c), want, "flat {shape:?}");
        }
        // L1 + α ½ (`Auto`) is not L1 + α 1, and both differ from the flat path.
        let pcm = default_pcm(24_000, 2, 64);
        let a = encode_to_vec(base, &pcm).unwrap();
        let mut m = base;
        m.overrides.quant_shape = QuantShape::Mask;
        let b = encode_to_vec(m, &pcm).unwrap();
        let f = encode_to_vec(
            EncoderConfig::cbr(24_000, 2, 64)
                .with_output_rate(sori_mp3_enc::lab::RateSelect::Input),
            &pcm,
        )
        .unwrap();
        assert_ne!(a, b);
        assert_ne!(a, f);
        assert_ne!(b, f);
        // `Auto` → α ½ on the L1 path = explicit `HALF`.
        let mut h = base;
        h.overrides.quant_shape = QuantShape::HALF;
        assert_eq!(encode_to_vec(h, &pcm).unwrap(), a);
        // The L1 combination rules are not read at the MPEG-1 rates.
        let mut c = gain(44_100, 2, 128);
        c.overrides.quant_search = QuantSearch::Hull;
        assert_eq!(refused(c), None);
        // L3 range, at every rate.
        for fs in [24_000u32, 44_100] {
            for (p, ok) in [(69u8, false), (70, true), (100, true), (101, false)] {
                let mut c = EncoderConfig::cbr(fs, 2, 64)
                    .with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
                c.overrides.lsf_lowpass = LsfLowpass::NyquistPct(p);
                let want = (!ok).then_some(Feature::LsfLowpassRange);
                assert_eq!(refused(c), want, "{fs} {p}");
            }
        }
    }

    /// 19 §6 ⑧: two encodes and push chunks 1/577/8195 give the same bytes (L1, L1 + L3).
    #[test]
    fn deterministic() {
        for (fs, nch, kbps) in [(24_000u32, 2u8, 64u16), (22_050, 1, 32), (16_000, 2, 48)] {
            let pcm = default_pcm(fs, nch, kbps);
            for l3 in [false, true] {
                let mut c = gain(fs, nch, kbps);
                if l3 {
                    c.overrides.lsf_lowpass = L3;
                }
                let mp3 = encode_to_vec(c, &pcm).unwrap();
                assert_eq!(encode_to_vec(c, &pcm).unwrap(), mp3);
                for chunk in [1usize, 577, 8195] {
                    assert_eq!(encode_chunked(c, &pcm, chunk), mp3, "{fs} {chunk} {l3}");
                }
            }
        }
    }
}
