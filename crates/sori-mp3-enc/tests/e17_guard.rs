//! Task E-17 (design 09 §6.12): C24 `overflow_guard` and the `Auto` bit-rate table through
//! the public interface — 09 §6.12.5 ① default bytes (FNV-1a fingerprints of the default
//! MPEG-1 encodes taken from main `3865a66`, before E-17, with this file's inputs; both
//! builds — `Auto` with `AUTO_HI_EIGHTHS = 4` and `overflow_guard = None`), ⑦ refusals,
//! ⑧ determinism. Inputs use `+ − ×` only.

// D-0138 ①: the experiment-value tests (and their helpers) need `experiments`.
#![cfg_attr(not(feature = "experiments"), allow(dead_code, unused_imports))]
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names
)]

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

/// Noise through a one-pole low-pass plus a bright noise share (high bands), a triangle
/// wave, a slow level wobble and a burst every 0.25 s (SHORT blocks); the right channel is
/// mostly the left one.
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

/// 09 §6.12.5 ①: MPEG-1 rate × channels × kbps (blocks on; `R_sel` on both sides of 128,
/// mono 64 = `R_sel` 128), plus two with block switching off.
fn default_grid() -> Vec<(u32, u8, u16, bool)> {
    let mut g = Vec::new();
    for fs in [44_100u32, 48_000, 32_000] {
        for nch in [1u8, 2] {
            for kbps in [64u16, 112, 128, 192] {
                g.push((fs, nch, kbps, true));
            }
        }
    }
    g.push((44_100, 2, 128, false));
    g.push((48_000, 1, 64, false));
    g
}

fn default_cfg(fs: u32, nch: u8, kbps: u16, blocks: bool) -> EncoderConfig {
    let mut c =
        EncoderConfig::cbr(fs, nch, kbps).with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
    c.overrides.block_switching = blocks;
    // E-21 (D-0211 ②): `MAIN` predates the 128 segment's B4 values.
    c.overrides.rate_table = sori_mp3_enc::lab::RateTable::Off;
    c
}

fn default_pcm(fs: u32, nch: u8, kbps: u16) -> Vec<f32> {
    signal(
        fs as usize * 6 / 10,
        usize::from(nch),
        fs as usize,
        u64::from(fs) + u64::from(kbps) * 7 + u64::from(nch),
    )
}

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

/// FNV-1a of [`default_grid`]'s default encodes on main `3865a66` (before E-17).
const MAIN: [u64; 26] = [
    0x5612_c8ac_e9ed_9ff4, // 44100 1 64 blocks=true
    0x3a2a_aaea_f8a1_be84, // 44100 1 112 blocks=true
    0xf637_1368_5002_07e5, // 44100 1 128 blocks=true
    0x5322_35a1_2eb1_acec, // 44100 1 192 blocks=true
    0xfef6_af64_0f4e_be34, // 44100 2 64 blocks=true
    0x391f_b00d_75a0_55a4, // 44100 2 112 blocks=true
    0xfa26_88c4_5b1d_450c, // 44100 2 128 blocks=true
    0x035e_4143_5bff_1e43, // 44100 2 192 blocks=true
    0xb25e_78ba_d7b1_b9db, // 48000 1 64 blocks=true
    0x08a2_cb8e_4093_f648, // 48000 1 112 blocks=true
    0x1c2e_75c8_fe3b_0143, // 48000 1 128 blocks=true
    0x1114_6d38_eb0e_83e7, // 48000 1 192 blocks=true
    0xe17d_d603_b1f6_e667, // 48000 2 64 blocks=true
    0x0e1a_511e_d99d_d40a, // 48000 2 112 blocks=true
    0x716b_916f_53aa_6bab, // 48000 2 128 blocks=true
    0xf529_558f_1ff7_7744, // 48000 2 192 blocks=true
    0x459d_d1ce_ee81_2fed, // 32000 1 64 blocks=true
    0x861f_390e_8284_31bc, // 32000 1 112 blocks=true
    0xf193_7cec_8c39_0aaf, // 32000 1 128 blocks=true
    0xf486_52f3_bf81_a6db, // 32000 1 192 blocks=true
    0xc37a_68e4_2ccd_db85, // 32000 2 64 blocks=true
    0x3431_dd47_23af_f973, // 32000 2 112 blocks=true
    0x2570_7c14_6fb5_765e, // 32000 2 128 blocks=true
    0xe28a_8e7c_c5c0_6d29, // 32000 2 192 blocks=true
    0x7134_1f41_c36c_93c5, // 44100 2 128 blocks=false
    0xd193_2428_7d3b_8165, // 48000 1 64 blocks=false
];

/// 09 §6.12.5 ①: the default (`Auto`, no guard) keeps main's bytes in both builds; with the
/// feature, `overflow_guard = None` explicitly too, and `Auto` = explicit α ½ wherever
/// 09 §6.10 allows α (`AUTO_HI_EIGHTHS = 4` on both sides of `AUTO_HI_KBPS`).
#[test]
fn default_keeps_main_bytes() {
    for (k, (fs, nch, kbps, blocks)) in default_grid().into_iter().enumerate() {
        let c = default_cfg(fs, nch, kbps, blocks);
        let pcm = default_pcm(fs, nch, kbps);
        let b = encode_to_vec(c, &pcm).unwrap();
        assert_eq!(fnv(&b), MAIN[k], "{fs} {nch} {kbps} blocks={blocks}");
        #[cfg(feature = "experiments")]
        {
            let mut e = c;
            e.overrides.overflow_guard = None;
            assert_eq!(encode_to_vec(e, &pcm).unwrap(), b, "explicit None");
            e.overrides.quant_shape = sori_mp3_enc::lab::QuantShape::HALF;
            assert_eq!(encode_to_vec(e, &pcm).unwrap(), b, "explicit α ½");
        }
    }
}

#[cfg(feature = "experiments")]
mod experiments {
    use super::*;
    use sori_mp3_enc::{
        lab::{
            Feature, GgSearch, HfHoleFill, IsoParts, LsfQuant, MsStereo, OverflowGuard,
            QuantSearch, QuantShape, QuantShapeHi, Quantiser, SfCap, SfRepr, SfSmooth,
        },
        EncodeError,
    };

    const OG: Option<OverflowGuard> = Some(OverflowGuard { tau_e: 3 });

    fn guarded(fs: u32, nch: u8, kbps: u16, shape: QuantShape) -> EncoderConfig {
        let mut c = EncoderConfig::cbr(fs, nch, kbps)
            .with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
        c.overrides.quant_shape = shape;
        c.overrides.overflow_guard = OG;
        c
    }

    fn refused(c: EncoderConfig) -> Option<Feature> {
        match encoder_new(c) {
            Err(EncodeError::Unsupported(f)) => Some(f),
            Err(e) => panic!("{e:?}"),
            Ok(_) => None,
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
            out[..info.len()].copy_from_slice(info);
        }
        out
    }

    /// 09 §6.12.5 ⑦: `tau_e` 0·13 → range; `Hull`·`IsoLoop`·`Flat`·LSF·`Lower`·
    /// `quant_shape_hi` → combination; the independent flags and every `quant_shape` are
    /// allowed.
    #[test]
    fn refusals() {
        let base = guarded(44_100, 2, 128, QuantShape::Partial { eighths: 2 });
        assert_eq!(refused(base), None);
        for (t, ok) in [(0u8, false), (1, true), (12, true), (13, false)] {
            let mut c = base;
            c.overrides.overflow_guard = Some(OverflowGuard { tau_e: t });
            let want = (!ok).then_some(Feature::OverflowGuardRange);
            assert_eq!(refused(c), want, "tau_e {t}");
        }
        let combo = Some(Feature::OverflowGuardCombo);
        // α combinations of 09 §6.10 (`quant_shape` Mask/Auto so its own checks pass).
        let mut m = base;
        m.overrides.quant_shape = QuantShape::Mask;
        for q in [QuantSearch::Hull, QuantSearch::IsoLoop(IsoParts::Full)] {
            let mut c = m;
            c.overrides.quant_search = q;
            assert_eq!(refused(c), combo, "{q:?}");
        }
        let mut c = m;
        c.overrides.quantiser = Quantiser::Flat;
        assert_eq!(refused(c), combo, "flat");
        let mut c = m;
        c.overrides.sf_cap = SfCap::Lower { max_units: 2 };
        assert_eq!(refused(c), combo, "lower");
        let mut c = m;
        c.overrides.quant_shape_hi = Some(QuantShapeHi {
            lo: 2,
            hi: 4,
            b_hi: 14,
        });
        assert_eq!(refused(c), combo, "quant_shape_hi");
        for lsf_quant in [LsfQuant::Flat, LsfQuant::Gain] {
            let mut c = guarded(24_000, 2, 64, QuantShape::Mask);
            c.overrides.lsf_quant = lsf_quant;
            assert_eq!(refused(c), combo, "LSF {lsf_quant:?}");
        }
        // Allowed: every quant_shape and the independent flags.
        for shape in [
            QuantShape::Auto,
            QuantShape::Mask,
            QuantShape::None,
            QuantShape::Partial { eighths: 1 },
            QuantShape::HALF,
        ] {
            let mut c = base;
            c.overrides.quant_shape = shape;
            assert_eq!(refused(c), None, "{shape:?}");
        }
        let mut c = base;
        c.overrides.sf_repr = SfRepr::Bits;
        c.overrides.sf_smooth = SfSmooth::Scfsi { margin_tenths: 5 };
        c.overrides.hf_hole_fill = HfHoleFill::On { t_db: 0 };
        c.overrides.ms_stereo = MsStereo::LrOnly;
        c.overrides.gg_search = GgSearch::Fast(sori_mp3_enc::lab::FastGg::default());
        assert_eq!(refused(c), None, "independent flags");
        // The guard needs the feature's own switch only: without it nothing changes.
        let pcm = default_pcm(44_100, 2, 128);
        let on = encode_to_vec(base, &pcm).unwrap();
        let mut off = base;
        off.overrides.overflow_guard = None;
        assert_ne!(
            encode_to_vec(off, &pcm).unwrap(),
            on,
            "the guard changes α ¼ bytes"
        );
    }

    /// 09 §6.12.5 ⑧: two encodes and push chunks 1/577/8195 give the same bytes (α ¼ / ⅛ / 0
    /// / `Mask` with the guard; stereo M/S on, mono).
    #[test]
    fn deterministic() {
        for (fs, nch, kbps, shape) in [
            (44_100u32, 2u8, 128u16, QuantShape::Partial { eighths: 2 }),
            (48_000, 2, 192, QuantShape::Partial { eighths: 1 }),
            (44_100, 1, 64, QuantShape::None),
            (32_000, 2, 128, QuantShape::Mask),
        ] {
            let c = guarded(fs, nch, kbps, shape);
            let pcm = default_pcm(fs, nch, kbps);
            let mp3 = encode_to_vec(c, &pcm).unwrap();
            assert_eq!(encode_to_vec(c, &pcm).unwrap(), mp3);
            for chunk in [1usize, 577, 8195] {
                assert_eq!(
                    encode_chunked(c, &pcm, chunk),
                    mp3,
                    "{fs} {shape:?} {chunk}"
                );
            }
        }
    }
}
