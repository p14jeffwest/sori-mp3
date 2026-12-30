//! Task E-90 (D-0470, T-181): C71 — the near-threshold rescue of sfb 17–20 (S-80, design 14
//! §3.2.4) — on by default for CBR 112 and 128 only ([`crate::stream::RESCUE_DEFAULT`]).
//!
//! - The changed cells (CBR 112, 128 at 44.1 / 48 kHz, mono and stereo): new byte fingerprints,
//!   different from the off path ([`Overrides::no_rescue`] = main before E-90), and (with
//!   `experiments`) the bytes of the S-80 arm `set_rescue(17, 18, 3, false)` that T-181 judged.
//! - Every other cell: the off switch changes nothing; CBR 128 takes no C70.
//! - Streaming in pieces = one call.

// Test arithmetic on sample counts (small, positive) and short loop names.
#![allow(clippy::many_single_char_names)]

use alloc::vec::Vec;

use crate::stream::{EncoderConfig, Overrides, RateMode, RateSelect, RESCUE_DEFAULT};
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

/// [`signal_w`] with the 4/1000 high tones and 8/100 noise.
fn signal(fs: u32, ch: u8) -> Vec<f32> {
    signal_w(fs, ch, 4, 8)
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

fn config(fs: u32, ch: u8, kbps: u16, off: bool) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, kbps);
    c.overrides.no_rescue = off;
    c
}

/// The changed cells' fingerprints (task E-90): (rate, channels, kbps, `hf`, `nz`) → FNV-1a
/// of `encode_to_vec` of [`signal_w`] — the signal's levels picked per cell so that C71 acts
/// (it only touches bands near their mask).
const CHANGED: [(u32, u8, u16, u8, u8, u64); 8] = [
    (44_100, 2, 112, 4, 8, 0xd4aa_f1e4_93c6_1321),
    (48_000, 2, 112, 4, 8, 0x57ea_967f_683a_537e),
    (44_100, 1, 112, 2, 2, 0xbedc_f66b_2117_8bb5),
    (48_000, 1, 112, 2, 2, 0x519c_049d_f129_46ae),
    (44_100, 2, 128, 8, 8, 0xb701_11db_8b51_2bfd),
    (48_000, 2, 128, 8, 8, 0x0ddb_f6eb_c455_34f6),
    (44_100, 1, 128, 4, 8, 0x3830_7b4d_069b_c6e3),
    (48_000, 1, 128, 4, 8, 0xf7c0_1e3c_f5ff_15fa),
];

#[test]
fn e90_table_is_t181() {
    assert_eq!(
        RESCUE_DEFAULT,
        [
            (112, 17, 18, 3, false, Some(2)),
            (128, 17, 18, 3, false, None)
        ]
    );
    const { assert!(!Overrides::DEFAULT.no_rescue) };
    // CBR 128 takes no C70 (T-181: C70 eats into C71's gain at 128).
    assert!(!crate::stream::HF21_DEFAULT
        .iter()
        .any(|r| r.0 == RateMode::Cbr { kbps: 128 }));
}

#[test]
fn e90_changed_cells() {
    for &(fs, ch, kbps, hf, nz, want) in &CHANGED {
        let pcm = signal_w(fs, ch, hf, nz);
        let on = encode_to_vec(config(fs, ch, kbps, false), &pcm).unwrap();
        let off = encode_to_vec(config(fs, ch, kbps, true), &pcm).unwrap();
        assert_ne!(on, off, "{fs} {ch} {kbps}: C71 changes the bytes");
        assert_eq!(fnv(&on), want, "{fs} {ch} {kbps}");
        assert_eq!(on.len(), off.len(), "{fs} {ch} {kbps}: CBR keeps its size");
        // C70's switch does nothing at 112 / 128.
        let mut h = config(fs, ch, kbps, false);
        h.overrides.no_hf21 = true;
        assert_eq!(
            encode_to_vec(h, &pcm).unwrap(),
            on,
            "{fs} {ch} {kbps}: no C70"
        );
    }
}

#[test]
fn e90_other_cells_unchanged() {
    let modes = [
        RateMode::Cbr { kbps: 96 },
        RateMode::Cbr { kbps: 160 },
        RateMode::Cbr { kbps: 192 },
        RateMode::Cbr { kbps: 256 },
        RateMode::Abr { kbps: 128 },
        RateMode::Abr { kbps: 112 },
        RateMode::Vbr { quality: 2 },
        RateMode::Vbr { quality: 4 },
    ];
    for (fs, ch) in [(44_100, 2u8), (48_000, 1)] {
        let pcm = signal(fs, ch);
        for mode in modes {
            let mut on = EncoderConfig::cbr(fs, ch, 128);
            on.mode = mode;
            let mut off = on;
            off.overrides.no_rescue = true;
            assert_eq!(
                encode_to_vec(on, &pcm).unwrap(),
                encode_to_vec(off, &pcm).unwrap(),
                "{fs} {ch} {mode:?}"
            );
        }
    }
    // The rows' rates off their measured streams: 32 kHz (MPEG-1) and an LSF rate.
    for (fs, kbps) in [(32_000, 112), (32_000, 128), (24_000, 128)] {
        let pcm = signal(fs, 2);
        let mut on = config(fs, 2, kbps, false);
        on.output_rate = RateSelect::Input;
        let mut off = on;
        off.overrides.no_rescue = true;
        assert_eq!(
            encode_to_vec(on, &pcm).unwrap(),
            encode_to_vec(off, &pcm).unwrap(),
            "{fs} {kbps}"
        );
    }
    // The façade presets: `HighQuality`, `Standard` (ABR 160), `Small` (ABR 128).
    let pcm = signal(44_100, 2);
    for q in [Quality::HighQuality, Quality::Standard, Quality::Small] {
        let s = Settings::new(44_100, 2, q);
        let mut off = s.config().unwrap();
        off.overrides.no_rescue = true;
        assert_eq!(
            encode(&s, &pcm).unwrap(),
            crate::stream::encode_to_vec(off, &pcm).unwrap(),
            "{q:?}"
        );
    }
}

#[test]
fn e90_facade_and_stream() {
    for (kbps, fs, ch) in [(128u16, 48_000, 2u8), (112, 44_100, 2), (128, 44_100, 1)] {
        let pcm = signal(fs, ch);
        let s = Settings::new(fs, ch, Quality::Cbr(kbps));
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
        assert_eq!(out, one, "{kbps} {fs} {ch}");
    }
}

/// The default is the S-80 arm T-181 judged: `no_rescue` + `set_rescue(17, 18, 3, false)`.
#[cfg(feature = "experiments")]
#[test]
fn e90_default_is_the_judged_arm() {
    use crate::stream::InfoTagMode;
    for &(fs, ch, kbps, hf, nz, _) in &CHANGED {
        let pcm = signal_w(fs, ch, hf, nz);
        let def = encode_to_vec(config(fs, ch, kbps, false), &pcm).unwrap();
        for off in [true, false] {
            let mut c = config(fs, ch, kbps, off);
            c.info_tag = InfoTagMode::Placeholder;
            let mut e = encoder_new(c).unwrap();
            e.set_rescue(17, 18, 3, false).unwrap();
            // Task E-92: the 112 row reaches with `pull:2` (the default keeps it on; the
            // off path takes it here).
            if kbps == 112 && off {
                e.set_reach(crate::bandwidth::Reach::Pull(2)).unwrap();
            }
            let mut arm = Vec::new();
            e.push(&pcm).unwrap();
            e.flush().unwrap();
            e.drain_into(&mut arm);
            let tag = e.info_frame().unwrap().to_vec();
            arm[..tag.len()].copy_from_slice(&tag);
            assert_eq!(arm, def, "{fs} {ch} {kbps} off={off}");
        }
    }
}
