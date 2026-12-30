//! Task E-96 (D-0560, T-194 QC, T-195): CBR 320's attack and high-band bundle — C115 W1 E 12 +
//! G1 D 35, C114 SHORT scale 0 + guard 5, C116 anchor 4, C98 8:4 + C107 k 6 + C110 512
//! ([`crate::stream::C320_QC`]) — on by default for CBR 320 stereo at 44.1/48 kHz only.
//!
//! - The changed cells (CBR 320 at 44.1 / 48 kHz, two channels): new byte fingerprints,
//!   different from the off path ([`Overrides::no_c320_qc`] = main before E-96), and (with
//!   `experiments`) the bytes of the QC arm's setters.
//! - Every other cell (other rates, VBR, ABR, mono, 32 kHz): the off switch changes nothing.
//! - Streaming in pieces = one call.

// Test arithmetic on sample counts (small, positive) and short loop names.
#![allow(clippy::many_single_char_names)]

use alloc::vec::Vec;

use crate::stream::{encode_to_vec, EncoderConfig, Overrides, RateMode, C320_QC};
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
    c.overrides.no_c320_qc = off;
    // Task E-97: the bytes before `s40` (this file pins the QC default of E-96).
    c.overrides.no_c320_s40 = true;
    c
}

const C320: RateMode = RateMode::Cbr { kbps: 320 };

/// The changed cells' fingerprints (task E-96): rate → FNV-1a of `encode_to_vec` of [`signal`]
/// at CBR 320 stereo.
const CHANGED: [(u32, u64); 2] = [
    (44_100, 0x47dd_8451_6b86_5546),
    (48_000, 0xde92_028c_5922_0406),
];

#[test]
fn e96_values_are_qc() {
    let q = C320_QC;
    assert_eq!(
        (q.edge_db, q.edge_depth_db, q.scale0_guard, q.gate_back),
        (12, 35, 5, 4)
    );
    assert_eq!(
        (q.s_delta, q.s_share, q.lr_guard, q.move_cap),
        (8, 4, 6, 512)
    );
    const { assert!(!Overrides::DEFAULT.no_c320_qc) };
}

#[test]
fn e96_changed_cells() {
    for &(fs, want) in &CHANGED {
        let pcm = signal(fs, 2);
        let on = encode_to_vec(config(fs, 2, C320, false), &pcm).unwrap();
        let off = encode_to_vec(config(fs, 2, C320, true), &pcm).unwrap();
        assert_ne!(on, off, "{fs}: QC changes the bytes");
        assert_eq!(on.len(), off.len(), "{fs}: CBR keeps its size");
        assert_eq!(fnv(&on), want, "{fs}");
    }
}

#[test]
fn e96_other_cells_unchanged() {
    let modes = [
        RateMode::Cbr { kbps: 128 },
        RateMode::Cbr { kbps: 192 },
        RateMode::Cbr { kbps: 224 },
        RateMode::Cbr { kbps: 256 },
        RateMode::Vbr { quality: 0 },
        RateMode::Vbr { quality: 2 },
        RateMode::Abr { kbps: 256 },
    ];
    for fs in [44_100, 48_000] {
        let pcm = signal(fs, 2);
        for mode in modes {
            assert_eq!(
                encode_to_vec(config(fs, 2, mode, false), &pcm).unwrap(),
                encode_to_vec(config(fs, 2, mode, true), &pcm).unwrap(),
                "{fs} {mode:?}"
            );
        }
        // Mono CBR 320: C98 moves bits between M/S units — the bundle stays off.
        let mono = signal(fs, 1);
        assert_eq!(
            encode_to_vec(config(fs, 1, C320, false), &mono).unwrap(),
            encode_to_vec(config(fs, 1, C320, true), &mono).unwrap(),
            "{fs} mono"
        );
    }
    // CBR 320 off its measured streams: 32 kHz (MPEG-1), kept.
    let pcm = signal(32_000, 2);
    let mut s = Settings::new(32_000, 2, Quality::Cbr(320));
    s.output_rate = OutputRate::Keep;
    let on = s.config().unwrap();
    let mut off = on;
    off.overrides.no_c320_qc = true;
    assert_eq!(
        encode_to_vec(on, &pcm).unwrap(),
        encode_to_vec(off, &pcm).unwrap(),
        "32 kHz"
    );
    // The façade presets: `HighQuality` (V1, two passes), `Standard` (ABR 160), `Small`, and
    // `COMPATIBLE` (CBR 192).
    let pcm = signal(44_100, 2);
    for q in [
        Quality::HighQuality,
        Quality::Standard,
        Quality::Small,
        Quality::COMPATIBLE,
    ] {
        let s = Settings::new(44_100, 2, q);
        let mut off = s.config().unwrap();
        off.overrides.no_c320_qc = true;
        assert_eq!(
            encode(&s, &pcm).unwrap(),
            encode_to_vec(off, &pcm).unwrap(),
            "{q:?}"
        );
    }
}

#[test]
fn e96_facade_and_stream() {
    for fs in [44_100, 48_000] {
        let pcm = signal(fs, 2);
        let s = Settings::new(fs, 2, Quality::Cbr(320));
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
        if let Some(tag) = fin.tag {
            out[..tag.len()].copy_from_slice(&tag);
        }
        assert_eq!(out, one, "{fs}");
    }
}

/// The default is the QC arm T-194 judged: `no_c320_qc` + the conformance setters of
/// `--edge-win cbr:12:35 --short-scale0 cbr --gate-anchor cbr:4 --short-guard 5 --sm21 8:4:r
/// --c98-guard 6 --c98-cap 512`, and the setters on the default give the same bytes.
#[cfg(feature = "experiments")]
#[test]
fn e96_default_is_the_judged_arm() {
    use crate::stream::InfoTagMode;
    for &(fs, _) in &CHANGED {
        let pcm = signal(fs, 2);
        let mut d = config(fs, 2, C320, false);
        d.info_tag = InfoTagMode::None;
        let def = encode_to_vec(d, &pcm).unwrap();
        for off in [true, false] {
            let mut c = config(fs, 2, C320, off);
            c.info_tag = InfoTagMode::None;
            let mut e = Encoder::new(c).unwrap();
            e.set_short_scale0_cbr(None).unwrap();
            e.set_short_scale0_keep(0).unwrap();
            e.set_short_scale0_guard(5).unwrap();
            e.set_gate_anchor(4, true).unwrap();
            e.set_edge_window_cbr(Some(12)).unwrap();
            e.set_edge_depth(35).unwrap();
            e.set_s_to_m21(8, 4).unwrap();
            e.set_c98_reuse(true).unwrap();
            e.set_c98_guard(6).unwrap();
            e.set_c98_cap(512).unwrap();
            let mut arm = Vec::new();
            e.push(&pcm).unwrap();
            e.flush().unwrap();
            e.drain_into(&mut arm);
            assert_eq!(arm, def, "{fs} off={off}");
        }
    }
}
