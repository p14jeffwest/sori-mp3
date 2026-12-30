//! Task E-89 (D-0469, T-180): C70 — the sfb 21 noise target and start-gain pull of S-79
//! (design 14 §2.4) — on by default for CBR 256 and VBR V2 only ([`crate::stream::HF21_DEFAULT`]).
//!
//! - The changed cells (CBR 256, V2 at 44.1 / 48 kHz, mono and stereo): new byte
//!   fingerprints, different from the off path ([`Overrides::no_hf21`] = main before E-89),
//!   and (with `experiments`) the bytes of the S-79 arm `set_hf21(12, false, L)` that T-180
//!   judged.
//! - Every other cell: the off switch changes nothing (the default is main's bytes).
//! - Streaming in pieces = one call.

// Test arithmetic on sample counts (small, positive) and short loop names.
#![allow(clippy::many_single_char_names)]

use alloc::vec::Vec;

use crate::stream::{EncoderConfig, RateMode, RateSelect};
use crate::stream::{Overrides, HF21_DEFAULT};
use crate::{encode, Encoder, Quality, Settings};

/// Task E-94b (D-0487): the bytes pinned here predate the Huffman region search (on by
/// default since E-94b) and V2's SHORT-granule `ΔL` (E-95) — every encode of this file takes
/// their off paths (`no_region_search`, `no_short_dl`; `e94b_tests`·`e95_tests` pin the new bytes).
fn encode_to_vec(
    mut c: crate::stream::EncoderConfig,
    pcm: &[f32],
) -> Result<alloc::vec::Vec<u8>, crate::EncodeError> {
    c.overrides.no_region_search = true;
    c.overrides.no_short_dl = true;
    c.overrides.no_c320_qc = true;
    crate::stream::encode_to_vec(c, pcm)
}

/// Task E-94b (D-0487): [`crate::Encoder::new`] on this file's off path (as its
/// `encode_to_vec`).
fn encoder_new(mut c: crate::stream::EncoderConfig) -> Result<Encoder, crate::EncodeError> {
    c.overrides.no_region_search = true;
    c.overrides.no_short_dl = true;
    c.overrides.no_c320_qc = true;
    Encoder::new(c)
}

/// 64-bit FNV-1a of the output bytes (a fingerprint; no `md5` crate in `no_std` tests).
fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &x| {
        (h ^ u64::from(x)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Two seconds of tones over white noise (energy up to Nyquist, so sfb 21 carries some), an
/// LCG, interleaved.
#[allow(clippy::cast_precision_loss)]
fn signal(fs: u32, ch: u8) -> Vec<f32> {
    let n = 2 * fs as usize;
    let mut s = 0x2468_ace1_u32;
    let mut v = Vec::with_capacity(n * usize::from(ch));
    for t in 0..n {
        let x = t as f32 / fs as f32;
        for c in 0..ch {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = ((s >> 8) as f32 / 16_777_216.0 - 0.5) * 0.12;
            let f = 330.0 + 110.0 * f32::from(c);
            let tone = 0.3 * libm_sin(core::f32::consts::TAU * f * x)
                + 0.05 * libm_sin(core::f32::consts::TAU * 9_000.0 * x);
            v.push(tone + noise);
        }
    }
    v
}

/// A deterministic sine without `std` (Taylor series on the reduced argument — the test
/// signal only needs to be the same on every run).
fn libm_sin(x: f32) -> f32 {
    let tau = core::f32::consts::TAU;
    let mut r = x - tau * (x / tau).floor();
    if r > core::f32::consts::PI {
        r -= tau;
    }
    let r2 = r * r;
    r * (1.0 - r2 / 6.0 * (1.0 - r2 / 20.0 * (1.0 - r2 / 42.0 * (1.0 - r2 / 72.0))))
}

fn config(fs: u32, ch: u8, mode: RateMode, off: bool) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = mode;
    c.overrides.no_hf21 = off;
    // Task E-91: V2's all3 is a later default — these fingerprints are C70's alone.
    c.overrides.no_v2_all3 = true;
    c
}

/// The changed cells' fingerprints (task E-89): (rate, channels, mode) → FNV-1a of
/// `encode_to_vec` of [`signal`].
const CHANGED: [(u32, u8, RateMode, u64); 8] = [
    (
        44_100,
        2,
        RateMode::Cbr { kbps: 256 },
        0x1493_ee78_7b88_b78c,
    ),
    (
        48_000,
        2,
        RateMode::Cbr { kbps: 256 },
        0xca10_4a8d_066c_0b44,
    ),
    (
        44_100,
        1,
        RateMode::Cbr { kbps: 256 },
        0x9069_362b_bdd1_51f2,
    ),
    (
        48_000,
        1,
        RateMode::Cbr { kbps: 256 },
        0xce2e_9fc4_4a0c_81ed,
    ),
    (
        44_100,
        2,
        RateMode::Vbr { quality: 2 },
        0xf0eb_29dc_94de_1754,
    ),
    (
        48_000,
        2,
        RateMode::Vbr { quality: 2 },
        0xd5a8_cf09_8404_2bee,
    ),
    (
        44_100,
        1,
        RateMode::Vbr { quality: 2 },
        0xdfe1_5480_0c25_35d1,
    ),
    (
        48_000,
        1,
        RateMode::Vbr { quality: 2 },
        0x68e1_dc1a_b0cd_0295,
    ),
];

#[test]
fn e89_table_is_t180() {
    // Task E-92 put the CBR 192 row (with its near guard) first.
    assert_eq!(HF21_DEFAULT.len(), 3);
    assert_eq!(
        HF21_DEFAULT[1],
        (RateMode::Cbr { kbps: 256 }, 12, false, 4, None)
    );
    assert_eq!(
        HF21_DEFAULT[2],
        (RateMode::Vbr { quality: 2 }, 12, false, 2, None)
    );
    const { assert!(!Overrides::DEFAULT.no_hf21) };
}

#[test]
fn e89_changed_cells() {
    for &(fs, ch, mode, want) in &CHANGED {
        let pcm = signal(fs, ch);
        let on = encode_to_vec(config(fs, ch, mode, false), &pcm).unwrap();
        let off = encode_to_vec(config(fs, ch, mode, true), &pcm).unwrap();
        assert_ne!(on, off, "{fs} {ch} {mode:?}: C70 changes the bytes");
        assert_eq!(fnv(&on), want, "{fs} {ch} {mode:?}");
        // CBR keeps its size; V2 grows a little (T-180: +2.74 % on the public 24).
        if matches!(mode, RateMode::Cbr { .. }) {
            assert_eq!(on.len(), off.len(), "{fs} {ch}");
        }
    }
}

#[test]
fn e89_other_cells_unchanged() {
    // CBR 192 took its own row in task E-92 (`e92_tests`).
    let modes = [
        RateMode::Cbr { kbps: 224 },
        RateMode::Cbr { kbps: 320 },
        RateMode::Vbr { quality: 1 },
        RateMode::Vbr { quality: 3 },
        RateMode::Vbr { quality: 0 },
        RateMode::Abr { kbps: 256 },
        RateMode::Abr { kbps: 160 },
    ];
    for (fs, ch) in [(44_100, 2u8), (48_000, 1)] {
        let pcm = signal(fs, ch);
        for mode in modes {
            let on = encode_to_vec(config(fs, ch, mode, false), &pcm).unwrap();
            let off = encode_to_vec(config(fs, ch, mode, true), &pcm).unwrap();
            assert_eq!(on, off, "{fs} {ch} {mode:?}");
        }
    }
    // The rows' modes off their measured streams: 32 kHz (MPEG-1) and the LSF rates.
    for (fs, mode) in [
        (32_000, RateMode::Cbr { kbps: 256 }),
        (32_000, RateMode::Vbr { quality: 2 }),
        (24_000, RateMode::Cbr { kbps: 160 }),
    ] {
        let pcm = signal(fs, 2);
        let mut on = config(fs, 2, mode, false);
        on.output_rate = RateSelect::Input;
        let mut off = on;
        off.overrides.no_hf21 = true;
        assert_eq!(
            encode_to_vec(on, &pcm).unwrap(),
            encode_to_vec(off, &pcm).unwrap(),
            "{fs} {mode:?}"
        );
    }
    // The façade presets: `HighQuality` (V1, two passes), `Standard`, `Small`.
    let pcm = signal(44_100, 2);
    for q in [Quality::HighQuality, Quality::Standard, Quality::Small] {
        let s = Settings::new(44_100, 2, q);
        let mut off = s.config().unwrap();
        off.overrides.no_hf21 = true;
        assert_eq!(
            encode(&s, &pcm).unwrap(),
            crate::stream::encode_to_vec(off, &pcm).unwrap(),
            "{q:?}"
        );
    }
}

#[test]
fn e89_facade_and_stream() {
    for (q, fs, ch) in [
        (Quality::Cbr(256), 48_000, 2u8),
        (Quality::Vbr(2), 44_100, 2),
        (Quality::Vbr(2), 48_000, 1),
    ] {
        let pcm = signal(fs, ch);
        let s = Settings::new(fs, ch, q);
        let one = encode(&s, &pcm).unwrap();
        // The façade is the configuration of the same meaning.
        assert_eq!(
            one,
            crate::stream::encode_to_vec(s.config().unwrap(), &pcm).unwrap()
        );
        // Pieces of odd sizes, the tag written back = one call.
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

/// The default is the S-79 arm T-180 judged: `no_hf21` + `set_hf21(12, false, L)`.
#[cfg(feature = "experiments")]
#[test]
fn e89_default_is_the_judged_arm() {
    use crate::stream::InfoTagMode;
    for &(fs, ch, mode, _) in &CHANGED {
        let pull = if matches!(mode, RateMode::Cbr { .. }) {
            4
        } else {
            2
        };
        let pcm = signal(fs, ch);
        let def = encode_to_vec(config(fs, ch, mode, false), &pcm).unwrap();
        for off in [true, false] {
            let mut c = config(fs, ch, mode, off);
            c.info_tag = InfoTagMode::Placeholder;
            let mut e = encoder_new(c).unwrap();
            e.set_hf21(12, false, pull).unwrap();
            let mut arm = Vec::new();
            e.push(&pcm).unwrap();
            e.flush().unwrap();
            e.drain_into(&mut arm);
            let tag = e.info_frame().unwrap().to_vec();
            arm[..tag.len()].copy_from_slice(&tag);
            assert_eq!(arm, def, "{fs} {ch} {mode:?} off={off}");
        }
    }
}
