//! Task E-97 (D-0633, T-207 `s40`): CBR 320's bit-split and band bundle on top of QC — S-123 ⓑ
//! `once:12:4` with the S-125 rest at 3 dB, M/S without the `ρ` conditions, the (b2) gate at
//! 12 dB, the C112 change draw, the S-132 side-energy split and the S-131 band
//! ([`crate::stream::C320_S40`]) — on by default for CBR 320 stereo at 44.1/48 kHz only.
//!
//! - The changed cells (CBR 320 at 44.1 / 48 kHz, two channels): new byte fingerprints;
//!   [`Overrides::no_c320_s40`] gives main's bytes before E-97 (the E-96 fingerprints) and
//!   [`Overrides::no_c320_qc`] main's bytes before E-96.
//! - Every other cell (other rates, VBR, ABR, mono, 32 kHz, the presets): the switch changes
//!   nothing.
//! - A caller's own lowpass is kept; the rest of `s40` stays on.
//! - Streaming in pieces = one call; with `experiments`, the default = the judged arm's setters.

// Test arithmetic on sample counts (small, positive) and short loop names.
#![allow(clippy::many_single_char_names)]

use alloc::vec::Vec;

use crate::stream::{encode_to_vec, EncoderConfig, Overrides, RateMode, C320_S40};
use crate::{encode, Encoder, OutputRate, Quality, Settings};

/// 64-bit FNV-1a of the output bytes (a fingerprint; no `md5` crate in `no_std` tests).
fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &x| {
        (h ^ u64::from(x)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// [`crate::e96_tests`]'s signal: two seconds of tones, clicks every 0.25 s and swinging
/// noise (an LCG), interleaved.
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
    c.overrides.no_c320_s40 = off;
    c
}

const C320: RateMode = RateMode::Cbr { kbps: 320 };

/// The changed cells' fingerprints (task E-97): rate → FNV-1a of `encode_to_vec` of [`signal`]
/// at CBR 320 stereo.
const CHANGED: [(u32, u64); 2] = [
    (44_100, 0x402a_dc65_8069_6f4c),
    (48_000, 0xfadb_66c7_cef8_9a0b),
];

/// Main before E-97 (the E-96 default — `crate::e96_tests`' fingerprints).
const BEFORE_E97: [(u32, u64); 2] = [
    (44_100, 0x47dd_8451_6b86_5546),
    (48_000, 0xde92_028c_5922_0406),
];

/// Main before E-96 (`no_c320_qc` on main `c3760c97f`).
const BEFORE_E96: [(u32, u64); 2] = [
    (44_100, 0x7e02_f7b2_a983_ab56),
    (48_000, 0x1b30_b6e5_4f46_6663),
];

#[test]
fn e97_values_are_s40() {
    let s = C320_S40;
    assert_eq!(
        (s.gg_lo, s.gg_hi, s.gg_rest_db, s.b2_gate_db),
        (12, 4, 3, 12)
    );
    assert_eq!((s.rise_edges, s.rise_bits), ([15, 20, 30], [800, 800, 800]));
    assert_eq!(
        (s.draw_cap, s.draw_keep, s.draw_refill, s.draw_repay),
        (3200, 64, 400, 16)
    );
    assert_eq!(s.side_split, (400, 580));
    assert_eq!((s.lowpass_44k1, s.lowpass_48k), (20_098, 20_375));
    const { assert!(!Overrides::DEFAULT.no_c320_s40) };
}

#[test]
fn e97_changed_cells() {
    for (&(fs, want), (&(_, before), &(_, before96))) in
        CHANGED.iter().zip(BEFORE_E97.iter().zip(&BEFORE_E96))
    {
        let pcm = signal(fs, 2);
        let on = encode_to_vec(config(fs, 2, C320, false), &pcm).unwrap();
        let off = encode_to_vec(config(fs, 2, C320, true), &pcm).unwrap();
        assert_ne!(on, off, "{fs}: s40 changes the bytes");
        assert_eq!(on.len(), off.len(), "{fs}: CBR keeps its size");
        assert_eq!(fnv(&on), want, "{fs}");
        assert_eq!(fnv(&off), before, "{fs}: no_c320_s40 = before E-97");
        // `no_c320_qc` turns `s40` off too: the bytes before E-96, whatever `no_c320_s40` says.
        for s40_off in [false, true] {
            let mut c = config(fs, 2, C320, s40_off);
            c.overrides.no_c320_qc = true;
            let b = encode_to_vec(c, &pcm).unwrap();
            assert_eq!(fnv(&b), before96, "{fs}: no_c320_qc = before E-96");
        }
    }
}

#[test]
fn e97_other_cells_unchanged() {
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
        let mono = signal(fs, 1);
        assert_eq!(
            encode_to_vec(config(fs, 1, C320, false), &mono).unwrap(),
            encode_to_vec(config(fs, 1, C320, true), &mono).unwrap(),
            "{fs} mono"
        );
        // Long blocks only (no block switching): QC and `s40` stay off.
        let mut on = config(fs, 2, C320, false);
        on.overrides.block_switching = false;
        let mut off = on;
        off.overrides.no_c320_s40 = true;
        assert_eq!(
            encode_to_vec(on, &pcm).unwrap(),
            encode_to_vec(off, &pcm).unwrap(),
            "{fs} long blocks"
        );
    }
    // CBR 320 at 32 kHz (MPEG-1, kept): off its measured streams.
    let pcm = signal(32_000, 2);
    let mut s = Settings::new(32_000, 2, Quality::Cbr(320));
    s.output_rate = OutputRate::Keep;
    let on = s.config().unwrap();
    let mut off = on;
    off.overrides.no_c320_s40 = true;
    assert_eq!(
        encode_to_vec(on, &pcm).unwrap(),
        encode_to_vec(off, &pcm).unwrap(),
        "32 kHz"
    );
    let pcm = signal(44_100, 2);
    for q in [
        Quality::HighQuality,
        Quality::Standard,
        Quality::Small,
        Quality::COMPATIBLE,
    ] {
        let s = Settings::new(44_100, 2, q);
        let mut off = s.config().unwrap();
        off.overrides.no_c320_s40 = true;
        assert_eq!(
            encode(&s, &pcm).unwrap(),
            encode_to_vec(off, &pcm).unwrap(),
            "{q:?}"
        );
    }
}

/// A caller's own lowpass (`lowpass_hz`, `no_lowpass`) is kept; the rest of `s40` stays on.
#[test]
fn e97_caller_lowpass_kept() {
    for fs in [44_100, 48_000] {
        let pcm = signal(fs, 2);
        let def = encode_to_vec(config(fs, 2, C320, false), &pcm).unwrap();
        for (hz, nolp) in [(Some(18_000), false), (None, true)] {
            let mut on = config(fs, 2, C320, false);
            on.lowpass_hz = hz;
            on.overrides.no_lowpass = nolp;
            let mut off = on;
            off.overrides.no_c320_s40 = true;
            let a = encode_to_vec(on, &pcm).unwrap();
            let b = encode_to_vec(off, &pcm).unwrap();
            assert_ne!(a, b, "{fs} {hz:?} {nolp}: s40 still on");
            assert_ne!(a, def, "{fs} {hz:?} {nolp}: the caller's band");
        }
        // The default band equals the same value given explicitly.
        let mut explicit = config(fs, 2, C320, false);
        explicit.lowpass_hz = Some(if fs == 48_000 {
            C320_S40.lowpass_48k
        } else {
            C320_S40.lowpass_44k1
        });
        assert_eq!(encode_to_vec(explicit, &pcm).unwrap(), def, "{fs} band");
    }
}

#[test]
fn e97_facade_and_stream() {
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

/// The default is the `s40` arm T-207 judged: `no_c320_s40` + the conformance setters of
/// `--gg-driven once:12:4 --gg-rest 3 --ms-rho -:- --b2-gate 12 --rise-draw
/// 15:20:30:800:800:800:3200:64:400:16 --side-split 400:580 --lowpass hz:<band>`, and the
/// setters on the default give the same bytes (also under a caller's own lowpass).
#[cfg(feature = "experiments")]
#[test]
fn e97_default_is_the_judged_arm() {
    use crate::lab::{RiseTable, S108Need};
    use crate::stream::InfoTagMode;
    for &(fs, _) in &CHANGED {
        let pcm = signal(fs, 2);
        let band = if fs == 48_000 { 20_375 } else { 20_098 };
        for user in [None, Some(17_500)] {
            let mut d = config(fs, 2, C320, false);
            d.info_tag = InfoTagMode::None;
            d.lowpass_hz = user;
            let def = encode_to_vec(d, &pcm).unwrap();
            for off in [true, false] {
                let mut c = config(fs, 2, C320, off);
                c.info_tag = InfoTagMode::None;
                c.lowpass_hz = Some(user.unwrap_or(band));
                let mut e = Encoder::new(c).unwrap();
                e.set_pre_gate_db(12).unwrap();
                e.set_side_split(400, 580).unwrap();
                e.set_gg_driven_scale(true, 12, 4, false).unwrap();
                e.set_gg_rest(3).unwrap();
                e.set_ms_rho(None, None).unwrap();
                e.set_need_draw(S108Need {
                    usual: 0,
                    cap: 3200,
                    keep: 64,
                    refill: 400,
                    repay: 16,
                    rise: Some(RiseTable {
                        edges: [15, 20, 30],
                        bits: [800, 800, 800],
                    }),
                })
                .unwrap();
                let mut arm = Vec::new();
                e.push(&pcm).unwrap();
                e.flush().unwrap();
                e.drain_into(&mut arm);
                assert_eq!(arm, def, "{fs} {user:?} off={off}");
            }
        }
    }
}
