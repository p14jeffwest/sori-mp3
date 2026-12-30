//! Task E-91 (D-0471, T-182 Ⓥ2): VBR V2's all3 — one-pass symmetric G-k, the C72 reservoir
//! hold and the C71 rescue (design 17 §10.23) — on by default ([`crate::stream`]'s
//! `v2_all3_engaged`), with the base `L′` re-calibrated to main's size.
//!
//! - The changed cells (V2 at 44.1 / 48 kHz, mono and stereo): new byte fingerprints,
//!   different from the off path ([`Overrides::no_v2_all3`] = main before E-91), and (with
//!   `experiments`) the bytes of the S-81 arm T-182 judged.
//! - Every other cell: the off switch changes nothing.
//! - Streaming in pieces = one call (one-pass G-k: no look-ahead).

// Test arithmetic on sample counts (small, positive) and short loop names.
#![allow(clippy::many_single_char_names)]

use alloc::vec::Vec;

use crate::stream::{EncoderConfig, Overrides, RateMode, RateSelect};
use crate::vbr::{GK_V2, GK_V2_L_PRIME, V2_HOLD};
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
    c.overrides.no_v2_all3 = off;
    c
}

const V2: RateMode = RateMode::Vbr { quality: 2 };

/// The changed cells' fingerprints (task E-91): (rate, channels) → FNV-1a of `encode_to_vec`
/// of [`signal`] at V2.
const CHANGED: [(u32, u8, u64); 4] = [
    (44_100, 2, 0x1dac_8d12_31d5_cd58),
    (48_000, 2, 0x7d92_005a_f8f9_8b5e),
    (44_100, 1, 0x84b6_eca3_c4f9_069e),
    (48_000, 1, 0x4076_540a_1289_d93a),
];

#[test]
fn e91_constants_are_t182() {
    assert_eq!(
        (
            GK_V2.beta,
            GK_V2.kbar,
            GK_V2.prior,
            GK_V2.back,
            GK_V2.fixed,
            GK_V2.tau
        ),
        (1700, 14_647, 32, 4352, None, 0)
    );
    assert!(GK_V2.is_valid());
    assert_eq!(GK_V2_L_PRIME, -5594);
    assert_eq!((V2_HOLD.level, V2_HOLD.fill), (400, 64));
    assert!(V2_HOLD.is_valid());
    const { assert!(!Overrides::DEFAULT.no_v2_all3) };
}

#[test]
fn e91_changed_cells() {
    for &(fs, ch, want) in &CHANGED {
        let pcm = signal(fs, ch);
        let on = encode_to_vec(config(fs, ch, V2, false), &pcm).unwrap();
        let off = encode_to_vec(config(fs, ch, V2, true), &pcm).unwrap();
        assert_ne!(on, off, "{fs} {ch}: all3 changes the bytes");
        assert_eq!(fnv(&on), want, "{fs} {ch}");
    }
}

#[test]
fn e91_other_cells_unchanged() {
    let modes = [
        RateMode::Vbr { quality: 0 },
        RateMode::Vbr { quality: 1 },
        RateMode::Vbr { quality: 3 },
        RateMode::Vbr { quality: 4 },
        RateMode::Vbr { quality: 6 },
        RateMode::Cbr { kbps: 128 },
        RateMode::Cbr { kbps: 256 },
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
    // V2 off its measured streams: a 32 kHz stream (MPEG-1).
    let pcm = signal(32_000, 2);
    let mut on = config(32_000, 2, V2, false);
    on.output_rate = RateSelect::Input;
    let mut off = on;
    off.overrides.no_v2_all3 = true;
    assert_eq!(
        encode_to_vec(on, &pcm).unwrap(),
        encode_to_vec(off, &pcm).unwrap(),
        "32 kHz"
    );
    // The façade presets: `HighQuality` (V1), `Standard` (ABR 160), `Small` (ABR 128).
    let pcm = signal(44_100, 2);
    for q in [Quality::HighQuality, Quality::Standard, Quality::Small] {
        let s = Settings::new(44_100, 2, q);
        let mut off = s.config().unwrap();
        off.overrides.no_v2_all3 = true;
        assert_eq!(
            encode(&s, &pcm).unwrap(),
            crate::stream::encode_to_vec(off, &pcm).unwrap(),
            "{q:?}"
        );
    }
}

#[test]
fn e91_facade_and_stream() {
    for (fs, ch) in [(48_000, 2u8), (44_100, 1)] {
        let pcm = signal(fs, ch);
        let s = Settings::new(fs, ch, Quality::Vbr(2));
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
        assert_eq!(out, one, "{fs} {ch}");
    }
}

/// The default is the S-81 arm T-182 judged (`--rescue 17:18:3 --vbr-gk 1700:146.47:32:4352
/// --vbr-hold 400:64 --vbr-l v2:-5594`), on the off path and on the default alike.
#[cfg(feature = "experiments")]
#[test]
fn e91_default_is_the_judged_arm() {
    use crate::stream::InfoTagMode;
    for &(fs, ch, _) in &CHANGED {
        let pcm = signal(fs, ch);
        let def = encode_to_vec(config(fs, ch, V2, false), &pcm).unwrap();
        for off in [true, false] {
            let mut c = config(fs, ch, V2, off);
            c.info_tag = InfoTagMode::Placeholder;
            c.overrides.vbr_l = Some(GK_V2_L_PRIME);
            let mut e = encoder_new(c).unwrap();
            e.set_rescue(17, 18, 3, false).unwrap();
            e.set_vbr_gk(GK_V2).unwrap();
            e.set_vbr_hold(V2_HOLD).unwrap();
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
