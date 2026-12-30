//! Task E-95 (D-0513, T-192 Ⓒv): C102 — the SHORT granules' VBR noise target `ΔL` 1536
//! (S-99, design 14 §2.4.16) — on by default for VBR V2 only ([`crate::stream::V2_SHORT_DL`]),
//! with V2's all3 (E-91), C70 (E-89), C74 (E-93) and the region search (E-94b) as they are.
//!
//! - The changed cells (V2 at 44.1 / 48 kHz, mono and stereo): new byte fingerprints,
//!   different from the off path ([`Overrides::no_short_dl`] = main before E-95), and (with
//!   `experiments`) the bytes of the arm `set_short_dl(1536)` that T-192 judged.
//! - Every other cell: the off switch changes nothing.
//! - Streaming in pieces = one call.

// Test arithmetic on sample counts (small, positive) and short loop names.
#![allow(clippy::many_single_char_names)]

use alloc::vec::Vec;

use crate::stream::{encode_to_vec, EncoderConfig, Overrides, RateMode, V2_SHORT_DL};
use crate::{encode, Encoder, OutputRate, Quality, Settings};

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

fn config(fs: u32, ch: u8, mode: RateMode, off: bool) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = mode;
    c.overrides.no_short_dl = off;
    c
}

const V2: RateMode = RateMode::Vbr { quality: 2 };

/// The changed cells' fingerprints (task E-95): (rate, channels) → FNV-1a of `encode_to_vec`
/// of [`signal`] at V2.
const CHANGED: [(u32, u8, u64); 4] = [
    (44_100, 2, 0xd909_d82d_3f42_1dd5),
    (48_000, 2, 0x1b6e_189a_7a3e_ea47),
    (44_100, 1, 0x176a_8e35_b630_cfa9),
    (48_000, 1, 0x08dc_6136_9ab0_54ee),
];

#[test]
fn e95_value_is_t192() {
    assert_eq!(V2_SHORT_DL, 1536);
    const { assert!(!Overrides::DEFAULT.no_short_dl) };
}

#[test]
fn e95_changed_cells() {
    for &(fs, ch, want) in &CHANGED {
        let pcm = signal(fs, ch);
        let on = encode_to_vec(config(fs, ch, V2, false), &pcm).unwrap();
        let off = encode_to_vec(config(fs, ch, V2, true), &pcm).unwrap();
        assert_ne!(on, off, "{fs} {ch}: C102 changes the bytes");
        assert_eq!(fnv(&on), want, "{fs} {ch}");
    }
}

#[test]
fn e95_other_cells_unchanged() {
    let modes = [
        RateMode::Vbr { quality: 0 },
        RateMode::Vbr { quality: 1 },
        RateMode::Vbr { quality: 3 },
        RateMode::Vbr { quality: 4 },
        RateMode::Vbr { quality: 6 },
        RateMode::Cbr { kbps: 128 },
        RateMode::Cbr { kbps: 192 },
        RateMode::Cbr { kbps: 320 },
        RateMode::Abr { kbps: 128 },
        RateMode::Abr { kbps: 160 },
        RateMode::Abr { kbps: 256 },
    ];
    for (fs, ch) in [(44_100, 2u8), (48_000, 1)] {
        let pcm = signal(fs, ch);
        for mode in modes {
            assert_eq!(
                encode_to_vec(config(fs, ch, mode, false), &pcm).unwrap(),
                encode_to_vec(config(fs, ch, mode, true), &pcm).unwrap(),
                "{fs} {ch} {mode:?}"
            );
        }
    }
    // V2 off its measured streams: 32 kHz (MPEG-1), kept.
    let pcm = signal(32_000, 2);
    let mut s = Settings::new(32_000, 2, Quality::Vbr(2));
    s.output_rate = OutputRate::Keep;
    let on = s.config().unwrap();
    let mut off = on;
    off.overrides.no_short_dl = true;
    assert_eq!(
        encode_to_vec(on, &pcm).unwrap(),
        encode_to_vec(off, &pcm).unwrap(),
        "32 kHz V2"
    );
    // The façade presets: `HighQuality` (V1, two passes), `Standard` (ABR 160), `Small`.
    let pcm = signal(44_100, 2);
    for q in [Quality::HighQuality, Quality::Standard, Quality::Small] {
        let s = Settings::new(44_100, 2, q);
        let mut off = s.config().unwrap();
        off.overrides.no_short_dl = true;
        assert_eq!(
            encode(&s, &pcm).unwrap(),
            encode_to_vec(off, &pcm).unwrap(),
            "{q:?}"
        );
    }
}

#[test]
fn e95_facade_and_stream() {
    for (fs, ch) in [(44_100, 2u8), (48_000, 1)] {
        let pcm = signal(fs, ch);
        let s = Settings::new(fs, ch, Quality::Vbr(2));
        let one = encode(&s, &pcm).unwrap();
        assert_eq!(one, encode_to_vec(s.config().unwrap(), &pcm).unwrap());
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
        assert_eq!(out, one, "{fs} {ch}");
    }
}

/// The default is the arm T-192 judged on main `93be78fd0` (V2's all3, C70, C74 and the region
/// search in force): `no_short_dl` + `set_short_dl(1536)`; the setter on the default replaces
/// it with the same value.
#[cfg(feature = "experiments")]
#[test]
fn e95_default_is_the_judged_arm() {
    use crate::stream::InfoTagMode;
    for &(fs, ch, _) in &CHANGED {
        let pcm = signal(fs, ch);
        let def = encode_to_vec(config(fs, ch, V2, false), &pcm).unwrap();
        for off in [true, false] {
            let mut c = config(fs, ch, V2, off);
            c.info_tag = InfoTagMode::Placeholder;
            let mut e = Encoder::new(c).unwrap();
            e.set_short_dl(1536).unwrap();
            let mut arm = Vec::new();
            e.push(&pcm).unwrap();
            e.flush().unwrap();
            e.drain_into(&mut arm);
            let tag = e.info_frame().unwrap().to_vec();
            arm[..tag.len()].copy_from_slice(&tag);
            assert_eq!(arm, def, "{fs} {ch} off={off}");
        }
    }
}
