//! Task E-94b (D-0487): the Huffman region search (E-94, [`crate::huffman::refine_regions`])
//! is every stream's default — long granules take the split of fewest bits of the 128, the
//! same values. Every cell's bytes change; [`Overrides::no_region_search`] gives main's bytes
//! before E-94b.
//!
//! - [`CELLS`]: (rate, channels, setting) → FNV-1a of the default (`on`) and of the off path
//!   (`off` — main `49764d0e4`'s default bytes, taken there with this file's signal).
//! - The façade presets and `Quality` steps go through the same default.
//! - Streaming in pieces = one call.

// Test arithmetic on sample counts (small, positive) and short loop names.
#![allow(clippy::many_single_char_names)]

use alloc::vec::Vec;

use crate::stream::{encode_to_vec, EncoderConfig, Overrides, RateMode};
use crate::{encode, Encoder, Quality, Settings};

/// 64-bit FNV-1a of the output bytes (a fingerprint; no `md5` crate in `no_std` tests).
fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &x| {
        (h ^ u64::from(x)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Two seconds of tones (330/440 Hz, a 5 kHz partial, faint 12.5 and 14.5 kHz), a decaying
/// 2 kHz click every 0.25 s and white noise whose level swings (×0.2 … ×1) — an LCG,
/// interleaved.
#[allow(clippy::cast_precision_loss)]
fn signal(fs: u32, ch: u8) -> Vec<f32> {
    let n = 2 * fs as usize;
    let mut s = 0x0e94_b0e9_u32;
    let mut v = Vec::with_capacity(n * usize::from(ch));
    let tau = core::f32::consts::TAU;
    for t in 0..n {
        let x = t as f32 / fs as f32;
        let swing = 0.6 + 0.4 * sin(tau * 1.5 * x);
        let ph = (t % (fs as usize / 4)) as f32 / fs as f32;
        let click = 0.4 * (-ph * 300.0).exp2();
        for c in 0..ch {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = ((s >> 8) as f32 / 16_777_216.0 - 0.5) * 0.04 * swing;
            let f = 330.0 + 110.0 * f32::from(c);
            let tone = 0.3 * sin(tau * f * x)
                + 0.05 * sin(tau * 5_000.0 * x)
                + 0.004 * sin(tau * 12_500.0 * x)
                + 0.003 * sin(tau * 14_500.0 * x);
            v.push(tone + noise + click * sin(tau * 2_000.0 * x));
        }
    }
    v
}

/// A deterministic sine without `std` (Taylor series on the reduced argument).
fn sin(x: f32) -> f32 {
    let tau = core::f32::consts::TAU;
    let mut r = x - tau * (x / tau).floor();
    if r > core::f32::consts::PI {
        r -= tau;
    }
    let r2 = r * r;
    r * (1.0 - r2 / 6.0 * (1.0 - r2 / 20.0 * (1.0 - r2 / 42.0 * (1.0 - r2 / 72.0))))
}

fn config(fs: u32, ch: u8, mode: RateMode) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = mode;
    // Task E-95: the V2 cells predate C102 (`e95_tests` pins it) — its off path.
    c.overrides.no_short_dl = true;
    // Task E-96: the CBR 320 stereo cell predates the QC bundle (`e96_tests` pins it).
    c.overrides.no_c320_qc = true;
    c
}

fn off(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.no_region_search = true;
    c
}

const fn cbr(kbps: u16) -> RateMode {
    RateMode::Cbr { kbps }
}

const fn vbr(quality: u8) -> RateMode {
    RateMode::Vbr { quality }
}

const fn abr(kbps: u16) -> RateMode {
    RateMode::Abr { kbps }
}

/// (rate, channels, setting, FNV-1a on, FNV-1a off). `on` = main `49764d0e4` with E-94's
/// measurement knob (`region_search = true`), `off` = main's default — both taken there.
const CELLS: [(u32, u8, RateMode, u64, u64); 24] = [
    (
        44_100,
        2,
        cbr(128),
        0xbbfa_6781_4085_43f0,
        0x3555_74ad_aee5_c62a,
    ),
    (
        44_100,
        2,
        cbr(192),
        0x135e_c0c1_b721_07e9,
        0x15e0_5ac0_f289_884d,
    ),
    (
        44_100,
        2,
        cbr(256),
        0xdeca_4c18_7671_0ba0,
        0x5498_1c78_3697_290b,
    ),
    (
        44_100,
        2,
        cbr(320),
        0x7e02_f7b2_a983_ab56,
        0xca9a_40a7_c0c9_787c,
    ),
    (
        44_100,
        2,
        vbr(0),
        0xa42f_ccb6_e437_2391,
        0xb454_06a7_522f_e6d4,
    ),
    (
        44_100,
        2,
        vbr(2),
        0x076c_bf01_09e4_8add,
        0xd382_d509_8d98_4698,
    ),
    (
        44_100,
        2,
        vbr(4),
        0xfcfc_afad_49ec_67e8,
        0xae60_a17c_8c90_a62b,
    ),
    (
        44_100,
        2,
        vbr(6),
        0x161f_d41f_ef84_2805,
        0x4a86_4a19_340f_6f06,
    ),
    (
        44_100,
        2,
        abr(128),
        0x8ea2_9c9d_b0ff_be05,
        0x81b5_2157_d76e_c6a2,
    ),
    (
        44_100,
        2,
        abr(160),
        0x8967_78d1_1960_b7f6,
        0xae10_5d1e_5f87_d81f,
    ),
    (
        44_100,
        2,
        abr(256),
        0x7252_9333_a796_9642,
        0xf553_78e3_4595_21d9,
    ),
    (
        48_000,
        1,
        cbr(112),
        0xee7f_a171_e0e5_4d2e,
        0xec6c_d6de_1450_a1f9,
    ),
    (
        48_000,
        1,
        cbr(160),
        0x3cc7_97d0_904d_79ed,
        0x003a_ef4d_788e_4e8c,
    ),
    (
        48_000,
        1,
        vbr(2),
        0xb46f_90e0_f8b9_0097,
        0x3fc3_6ccc_1036_c60a,
    ),
    (
        48_000,
        1,
        vbr(5),
        0x373c_38b2_3dc7_673f,
        0xfa6c_946e_14c9_754e,
    ),
    (
        48_000,
        1,
        abr(96),
        0xdb9f_4b86_15c5_0665,
        0x6745_eec8_5026_8587,
    ),
    (
        48_000,
        2,
        cbr(320),
        0x1b30_b6e5_4f46_6663,
        0x5310_a52c_eca9_abdc,
    ),
    (
        48_000,
        2,
        vbr(1),
        0x932d_f619_f80e_33b7,
        0x2aec_c727_506e_eb36,
    ),
    (
        32_000,
        2,
        cbr(128),
        0x1829_273c_8231_9aeb,
        0x2844_b0ab_82e6_38fd,
    ),
    (
        32_000,
        2,
        vbr(2),
        0x5970_53de_ce05_a86b,
        0x3abc_5220_6037_ade6,
    ),
    (
        44_100,
        2,
        cbr(64),
        0x6446_1152_c5b9_b3b4,
        0x3656_b000_17a5_86f4,
    ),
    (
        24_000,
        2,
        cbr(64),
        0xbbd3_4837_216a_c737,
        0xe91f_5360_a4c1_26f8,
    ),
    (
        22_050,
        1,
        cbr(32),
        0xe27b_6e16_bc05_c138,
        0xfff5_5184_49fc_44b6,
    ),
    (
        44_100,
        1,
        vbr(8),
        0xe190_9791_6d3c_1074,
        0xd8b7_0e17_6339_70ec,
    ),
];

#[test]
fn e94b_on_by_default() {
    const { assert!(!Overrides::DEFAULT.no_region_search) };
}

/// Every cell: the default's fingerprint, the off path's (= main before E-94b), and they
/// differ (the search frees bits in every stream of this signal); CBR keeps its size.
#[test]
fn e94b_cells() {
    for &(fs, ch, mode, want_on, want_off) in &CELLS {
        let pcm = signal(fs, ch);
        let on = encode_to_vec(config(fs, ch, mode), &pcm).unwrap();
        let o = encode_to_vec(off(config(fs, ch, mode)), &pcm).unwrap();
        assert_ne!(on, o, "{fs} {ch} {mode:?}: the search changes the bytes");
        assert_eq!(fnv(&on), want_on, "{fs} {ch} {mode:?} on");
        assert_eq!(fnv(&o), want_off, "{fs} {ch} {mode:?} off");
        if matches!(mode, RateMode::Cbr { .. }) {
            assert_eq!(on.len(), o.len(), "{fs} {ch} {mode:?}: CBR keeps its size");
        }
    }
}

/// The façade presets (`HighQuality` V1 two passes, `Standard`, `Small`; `Cbr(192)` = `COMPATIBLE`) and
/// `Quality` steps: the default config's bytes, different from the off path.
#[test]
fn e94b_facade() {
    let pcm = signal(44_100, 2);
    for q in [
        Quality::HighQuality,
        Quality::Standard,
        Quality::Small,
        Quality::Cbr(192),
        Quality::Vbr(3),
        Quality::Abr(192),
    ] {
        let s = Settings::new(44_100, 2, q);
        let one = encode(&s, &pcm).unwrap();
        assert_eq!(
            one,
            encode_to_vec(s.config().unwrap(), &pcm).unwrap(),
            "{q:?}"
        );
        assert_ne!(
            one,
            encode_to_vec(off(s.config().unwrap()), &pcm).unwrap(),
            "{q:?}: off"
        );
    }
}

/// Pieces of odd sizes with the tag written back = one call (the search sits in the frame
/// coder, the same for every push pattern).
#[test]
fn e94b_stream_pieces() {
    for (q, fs, ch) in [
        (Quality::Cbr(128), 44_100, 2u8),
        (Quality::Vbr(2), 48_000, 1),
        (Quality::Abr(160), 44_100, 2),
    ] {
        let pcm = signal(fs, ch);
        let s = Settings::new(fs, ch, q);
        let one = encode(&s, &pcm).unwrap();
        let mut e = Encoder::from_settings_with_tag(&s).unwrap();
        let mut out = Vec::new();
        let sizes = [1usize, 577, 4_096, 33];
        let (mut i, mut k) = (0, 0);
        while i < pcm.len() {
            let j = (i + sizes[k % sizes.len()]).min(pcm.len());
            e.push(&pcm[i..j]).unwrap();
            e.drain_into(&mut out);
            i = j;
            k += 1;
        }
        let fin = e.finish_with_tag(&mut out).unwrap();
        let tag = fin.tag.unwrap();
        out[..tag.len()].copy_from_slice(&tag);
        assert_eq!(out, one, "{q:?} {fs} {ch}");
    }
}
