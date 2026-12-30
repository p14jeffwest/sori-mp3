//! Task E-93 (D-0475, T-184 Ⓚ): C74 — the high-band hold of VBR long granules (S-83, design 14
//! §3.2.5) — on by default for VBR V0, V2 and V4 ([`crate::stream::HF_KEEP_DEFAULT`],
//! `17:8:2:s:f`), with V2's all3 (E-91) and C70 (E-89) and V4's G-k + C68 (E-83) as they are.
//!
//! - The changed cells (V0·V2·V4 at 44.1 / 48 kHz, mono and stereo): new byte fingerprints,
//!   different from the off path ([`Overrides::no_hf_keep`] = main before E-93), and (with
//!   `experiments`) the bytes of the arm `set_hf_keep(17:8:2:s:f)` that T-184 judged.
//! - Every other cell: the off switch changes nothing.
//! - Streaming in pieces = one call.

// Test arithmetic on sample counts (small, positive) and short loop names.
#![allow(clippy::many_single_char_names)]

use alloc::vec::Vec;

use crate::bandwidth::HfKeep;
use crate::stream::{EncoderConfig, Overrides, RateMode, HF_KEEP_DEFAULT};
use crate::{encode, Encoder, OutputRate, Quality, Settings};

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

/// [`signal_w`] with the 16/1000 high tones and 1/100 noise — the 12–16 kHz bands come and
/// go with the level swing, where the hold acts.
fn signal(fs: u32, ch: u8) -> Vec<f32> {
    signal_w(fs, ch, 16, 1)
}

/// Two seconds of tones over white noise whose level swings slowly (×0.2 … ×1, 1.5 Hz) plus
/// faint 12.5 and 14.5 kHz tones (`hf`/1000 and ¾ of it; noise `nz`/100) — the 12–16 kHz
/// bands sit near their mask in part of the granules, where C71 acts. An LCG, interleaved.
#[allow(clippy::cast_precision_loss)]
fn signal_w(fs: u32, ch: u8, hf: u8, nz: u8) -> Vec<f32> {
    let n = 2 * fs as usize;
    let mut s = 0x2468_ace1_u32;
    let mut v = Vec::with_capacity(n * usize::from(ch));
    let tau = core::f32::consts::TAU;
    let (a, z) = (f32::from(hf) * 0.001, f32::from(nz) * 0.01);
    for t in 0..n {
        let x = t as f32 / fs as f32;
        let swing = 0.6 + 0.4 * libm_sin(tau * 1.5 * x);
        for c in 0..ch {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = ((s >> 8) as f32 / 16_777_216.0 - 0.5) * z * swing;
            let f = 330.0 + 110.0 * f32::from(c);
            let tone = 0.3 * libm_sin(tau * f * x)
                + a * libm_sin(tau * 12_500.0 * x)
                + 0.75 * a * libm_sin(tau * 14_500.0 * x);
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

fn config(fs: u32, ch: u8, quality: u8, off: bool) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = RateMode::Vbr { quality };
    c.overrides.no_hf_keep = off;
    c
}

/// T-184 Ⓚ: `--hf-keep 17:8:2:s:f`.
const K: HfKeep = HfKeep {
    lo: 17,
    age: 8,
    start: true,
    pull: 2,
    floor: true,
};

/// The changed cells' fingerprints (task E-93): (rate, channels, V) → FNV-1a of
/// `encode_to_vec` of [`signal`].
const CHANGED: [(u32, u8, u8, u64); 12] = [
    (44_100, 2, 0, 0x1f9d_db39_1980_b7ec),
    (48_000, 2, 0, 0x3ae6_58ac_6c02_4674),
    (44_100, 1, 0, 0xb91d_9bf7_5129_1762),
    (48_000, 1, 0, 0x3e40_feb5_a822_ad0b),
    (44_100, 2, 2, 0x076a_060d_9436_0d95),
    (48_000, 2, 2, 0x85b8_9778_f3c4_fe0f),
    (44_100, 1, 2, 0x93db_890c_5bf9_bef2),
    (48_000, 1, 2, 0xfeb3_cc01_ae8d_0389),
    (44_100, 2, 4, 0x6f5b_a2a6_ab4a_4156),
    (48_000, 2, 4, 0xc84e_57f2_811a_68b3),
    (44_100, 1, 4, 0xb97b_1fc1_f64c_aaef),
    (48_000, 1, 4, 0xbad9_7f39_6bfd_b766),
];

#[test]
fn e93_table_is_t184() {
    assert_eq!(HF_KEEP_DEFAULT, [(0, K), (2, K), (4, K)]);
    assert!(K.is_valid());
    const { assert!(!Overrides::DEFAULT.no_hf_keep) };
}

#[test]
fn e93_changed_cells() {
    for &(fs, ch, q, want) in &CHANGED {
        let pcm = signal(fs, ch);
        let on = encode_to_vec(config(fs, ch, q, false), &pcm).unwrap();
        let off = encode_to_vec(config(fs, ch, q, true), &pcm).unwrap();
        assert_ne!(on, off, "{fs} {ch} V{q}: C74 changes the bytes");
        assert_eq!(fnv(&on), want, "{fs} {ch} V{q}");
    }
}

#[test]
fn e93_other_cells_unchanged() {
    let modes = [
        RateMode::Vbr { quality: 1 },
        RateMode::Vbr { quality: 3 },
        RateMode::Vbr { quality: 5 },
        RateMode::Vbr { quality: 9 },
        RateMode::Cbr { kbps: 128 },
        RateMode::Cbr { kbps: 192 },
        RateMode::Cbr { kbps: 256 },
        RateMode::Cbr { kbps: 320 },
        RateMode::Abr { kbps: 128 },
        RateMode::Abr { kbps: 192 },
        RateMode::Abr { kbps: 256 },
    ];
    for (fs, ch) in [(44_100, 2u8), (48_000, 1)] {
        let pcm = signal(fs, ch);
        for mode in modes {
            let mut on = config(fs, ch, 2, false);
            on.mode = mode;
            let mut off = on;
            off.overrides.no_hf_keep = true;
            assert_eq!(
                encode_to_vec(on, &pcm).unwrap(),
                encode_to_vec(off, &pcm).unwrap(),
                "{fs} {ch} {mode:?}"
            );
        }
    }
    // The rows' steps off their measured streams: 32 kHz (MPEG-1), kept (an LSF stream is
    // off `on_c7x_path` by its version, as for E-89–E-92).
    for (fs, q) in [(32_000, 0u8), (32_000, 2), (32_000, 4)] {
        let pcm = signal(fs, 2);
        let mut s = Settings::new(fs, 2, Quality::Vbr(q));
        s.output_rate = OutputRate::Keep;
        let on = s.config().unwrap();
        let mut off = on;
        off.overrides.no_hf_keep = true;
        assert_eq!(
            encode_to_vec(on, &pcm).unwrap(),
            encode_to_vec(off, &pcm).unwrap(),
            "{fs} V{q}"
        );
    }
    // The façade presets: `HighQuality` (V1, two passes), `Standard` (ABR 160), `Small`.
    let pcm = signal(44_100, 2);
    for q in [Quality::HighQuality, Quality::Standard, Quality::Small] {
        let s = Settings::new(44_100, 2, q);
        let mut off = s.config().unwrap();
        off.overrides.no_hf_keep = true;
        assert_eq!(
            encode(&s, &pcm).unwrap(),
            crate::stream::encode_to_vec(off, &pcm).unwrap(),
            "{q:?}"
        );
    }
}

#[test]
fn e93_facade_and_stream() {
    for (q, fs, ch) in [
        (0u8, 48_000, 2u8),
        (2, 44_100, 2),
        (4, 48_000, 1),
        (4, 44_100, 2),
    ] {
        let pcm = signal(fs, ch);
        let s = Settings::new(fs, ch, Quality::Vbr(q));
        let one = encode(&s, &pcm).unwrap();
        assert_eq!(
            one,
            crate::stream::encode_to_vec(s.config().unwrap(), &pcm).unwrap()
        );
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
        assert_eq!(out, one, "V{q} {fs} {ch}");
    }
}

/// The default is the arm T-184 judged on top of main after E-92 (V2's all3 and C70, V4's
/// G-k + C68 in force): `no_hf_keep` + `set_hf_keep(17:8:2:s:f)`, and the experiment setter on
/// the default replaces it with the same values.
#[cfg(feature = "experiments")]
#[test]
fn e93_default_is_the_judged_arm() {
    use crate::stream::InfoTagMode;
    for &(fs, ch, q, _) in &CHANGED {
        let pcm = signal(fs, ch);
        let def = encode_to_vec(config(fs, ch, q, false), &pcm).unwrap();
        for off in [true, false] {
            let mut c = config(fs, ch, q, off);
            c.info_tag = InfoTagMode::Placeholder;
            let mut e = encoder_new(c).unwrap();
            e.set_hf_keep(K).unwrap();
            e.decide_on_whole(&pcm);
            let mut arm = Vec::new();
            e.push(&pcm).unwrap();
            e.flush().unwrap();
            e.drain_into(&mut arm);
            let tag = e.info_frame().unwrap().to_vec();
            arm[..tag.len()].copy_from_slice(&tag);
            assert_eq!(arm, def, "{fs} {ch} V{q} off={off}");
        }
    }
}
