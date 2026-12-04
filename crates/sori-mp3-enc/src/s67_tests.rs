//! S-67 (design 17 §10.19, C61): the VBR item tilt of `L` by the item's own rate (G-k in one
//! pass) — engineering-sample tests.

#![allow(
    clippy::cast_precision_loss,
    clippy::float_cmp,
    clippy::many_single_char_names
)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::e07a_tests::decode;
use crate::{
    EncodeError, Encoder, EncoderConfig, Feature, GkTilt, InfoTagMode, Overrides, RateMode,
    GK_DL_MAX,
};

/// A stereo tone over a noise bed of level `noise` (more noise = a costlier item).
fn mix(n: usize, fs: u32, noise: f32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * n);
    for t in 0..n {
        let ph = 2.0 * core::f32::consts::PI * 440.0 * t as f32 / fs as f32;
        let v = 0.2 * ph.sin() + noise * rng.gauss();
        out.push(v);
        out.push(0.8 * v + 0.5 * noise * rng.gauss());
    }
    out
}

fn vbr(q: u8, channels: u8, f: impl Fn(&mut Overrides)) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, channels, 128);
    c.mode = RateMode::Vbr { quality: q };
    c.overrides.block_switching = true;
    // E-83: the tilt is measured on V4 without its default bundle (the S-67 base).
    c.overrides.no_vbr_v4_gk = true;
    f(&mut c.overrides);
    c
}

/// Encode with the streaming API (no tag), the tilt `g` set before the first push.
fn gk_run(c: &EncoderConfig, pcm: &[f32], g: Option<GkTilt>) -> Vec<u8> {
    let mut c = *c;
    c.info_tag = InfoTagMode::None;
    let mut enc = Encoder::new(c).unwrap();
    if let Some(g) = g {
        enc.set_vbr_gk(g).unwrap();
    }
    let mut out = Vec::new();
    enc.push(pcm).unwrap();
    enc.flush().unwrap();
    enc.drain_into(&mut out);
    out
}

/// `k̄` and the fixed `k` in 10 bit/s (0.01 kbps).
const fn tilt(beta: u16, kbar: u16, fixed: Option<u16>) -> GkTilt {
    GkTilt {
        beta,
        kbar,
        prior: 32,
        back: 4096,
        fixed,
        tau: 0,
    }
}

/// `kbps` of a stream of `n` samples per channel at 44.1 kHz.
fn kbps(bytes: &[u8], n: usize) -> f64 {
    bytes.len() as f64 * 8.0 * 44_100.0 / n as f64 / 1000.0
}

/// `ΔL = round(β·ln(k/k̄))` (half away from zero, ±2048) — the points of the design's
/// closed form (`verify_c61_gk_v4v6.py`), the running rate with its prior, and validity.
#[test]
fn s67_offset() {
    let g = tilt(600, 12_600, None);
    // β600 at k = k̄/2: −415.89 → −416; β1000 at 2k̄: 693.15 → 693 (S-66's test points).
    assert_eq!(g.offset_of(0.5), -416);
    assert_eq!(tilt(1000, 12_600, None).offset_of(2.0), 693);
    assert_eq!(g.offset_of(1.0), 0);
    assert_eq!(tilt(2000, 12_600, None).offset_of(1e-6), -GK_DL_MAX);
    assert_eq!(tilt(2000, 12_600, None).offset_of(1e6), GK_DL_MAX);
    // Running: no frame yet = the prior alone = k̄ → 0; 32 frames at k̄/2 with n₀ 32 → ¾.
    let kb = 3_000.0;
    assert_eq!(g.offset(0, 0.0, kb), 0);
    assert_eq!(g.offset(32, 32.0 * kb / 2.0, kb), g.offset_of(0.75));
    assert_eq!(g.offset_of(0.75), -173); // 600·ln 0.75 = −172.61
                                         // Many frames: the running rate reaches the item's rate.
    assert_eq!(g.offset(100_000, 100_000.0 * kb / 2.0, kb), -416);
    // Fixed (two-pass form): the item's rate whatever the frames.
    let f = tilt(1000, 12_600, Some(6_300));
    assert_eq!((f.offset(0, 0.0, kb), f.offset(500, 9e9, kb)), (-693, -693));
    assert!(g.is_valid() && f.is_valid());
    // Back to the untilted `L`: 2^{ΔL/c}, c = 4096 → ΔL = −4096 halves; c = 0 → 1.
    assert_eq!(g.back_factor(-4096), 0.5);
    assert_eq!(g.back_factor(0), 1.0);
    assert_eq!(g.back_factor(2048), crate::vbr::scale_of(512));
    assert_eq!(GkTilt { back: 0, ..g }.back_factor(-700), 1.0);
    for bad in [
        tilt(0, 12_600, None),
        tilt(2001, 12_600, None),
        tilt(600, 799, None),
        tilt(600, 32_001, None),
        tilt(600, 12_600, Some(40_000)),
        GkTilt { prior: 16, ..g },
        GkTilt { back: 1023, ..g },
        GkTilt { back: 8193, ..g },
    ] {
        assert!(!bad.is_valid(), "{bad:?}");
    }
}

/// Off = today's bytes; the fixed form at `k = k̄` (`ΔL = 0` every frame) = today's bytes on
/// stereo V4 and on the mono V6 column; a starving item (`k < k̄`) codes finer and a
/// spender coarser, a small tilt stays small (no compounding from frame to frame);
/// deterministic and decodable; the tilt composes with S-65's empty schedule and with S-64's
/// slope where the slope does not act (mono).
#[test]
fn s67_bytes() {
    let n = 44_100 * 3;
    let pcm = mix(n, 44_100, 0.02, 0x6701);
    let v4 = vbr(4, 2, |_| {});
    let off = gk_run(&v4, &pcm, None);
    let still = Some(tilt(1000, 12_000, Some(12_000)));
    assert_eq!(gk_run(&v4, &pcm, still), off, "V4 stereo, ΔL = 0");
    let mono: Vec<f32> = pcm.iter().step_by(2).copied().collect();
    let v6m = vbr(6, 1, |_| {});
    assert_eq!(
        gk_run(&v6m, &mono, still),
        gk_run(&v6m, &mono, None),
        "V6 mono column, ΔL = 0"
    );
    let starve = Some(tilt(1000, 12_000, Some(6_000)));
    let (a, b) = (
        gk_run(&v4, &pcm, starve),
        gk_run(&v4, &pcm, Some(tilt(1000, 12_000, Some(24_000)))),
    );
    assert!(
        a.len() > off.len() && off.len() > b.len(),
        "{} {} {}",
        a.len(),
        off.len(),
        b.len()
    );
    assert_eq!(a, gk_run(&v4, &pcm, starve));
    // `ΔL` ≈ +49 every frame (k = 1.05 k̄) moves the stream a few per cent.
    let near = gk_run(&v4, &pcm, Some(tilt(1000, 12_000, Some(12_600))));
    let r = near.len() as f64 / off.len() as f64;
    assert!(r < 1.0 && r > 0.93, "k = 1.05 k̄: {r:.3}");
    let sched = vbr(4, 2, |o| o.vbr_l_schedule = Some(crate::LSchedule::EMPTY));
    assert_eq!(gk_run(&sched, &pcm, starve), a, "empty schedule");
    let slope = vbr(6, 1, |o| {
        o.vbr_l_ms_slope = Some(crate::MsSlope {
            beta: 300,
            prior: crate::MS_SLOPE_PRIOR,
            fixed_pct: None,
        });
    });
    assert_eq!(
        gk_run(&slope, &mono, starve),
        gk_run(&v6m, &mono, starve),
        "mono V6 with the slope"
    );
    let y = decode(&a);
    assert!(y.len() >= 2 * n && y.iter().all(|v| v.is_finite()));
}

/// One pass: at `k̄` = the item's untilted rate the running form stays within 3 % of the
/// untilted stream (no drift); at `k̄` = half of it (a spender) it lands below the untilted
/// stream and no lower than the fixed form at the item's rate (the prior's first frames code
/// near `L`, and taking the bits back at `c` holds the estimate near the untilted rate).
#[test]
fn s67_running() {
    let n = 44_100 * 8;
    let pcm = mix(n, 44_100, 0.01, 0x6702);
    let v4 = vbr(4, 2, |_| {});
    let k0 = kbps(&gk_run(&v4, &pcm, None), n);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let (k, half) = ((k0 * 100.0) as u16, (0.5 * k0 * 100.0) as u16);
    let enc = |g: GkTilt| kbps(&gk_run(&v4, &pcm, Some(g)), n);
    let still = enc(tilt(1000, k, None));
    assert!(
        (still / k0 - 1.0).abs() < 0.03,
        "k̄ = k: {still:.1} vs {k0:.1}"
    );
    let (kf, kr) = (enc(tilt(1000, half, Some(k))), enc(tilt(1000, half, None)));
    assert!(
        kr < 0.97 * k0 && kr >= kf,
        "{k0:.1} running {kr:.1} fixed {kf:.1}"
    );
}

/// Refused: CBR, ABR, an invalid tilt, a tilt after the first push; any VBR step is
/// accepted. The configuration does not carry the tilt (its size is unchanged).
#[test]
fn s67_ranges() {
    let set = |c: EncoderConfig, g: GkTilt| Encoder::new(c).unwrap().set_vbr_gk(g);
    let refused =
        |r: Result<(), EncodeError>| matches!(r, Err(EncodeError::Unsupported(Feature::VbrRef)));
    let ok = tilt(600, 12_600, None);
    let mut cbr = vbr(4, 2, |_| {});
    cbr.mode = RateMode::Cbr { kbps: 128 };
    assert!(refused(set(cbr, ok)));
    let mut abr = cbr;
    abr.mode = RateMode::Abr { kbps: 128 };
    assert!(refused(set(abr, ok)));
    assert!(refused(set(vbr(4, 2, |_| {}), tilt(0, 12_600, None))));
    for q in [1, 4, 6] {
        assert!(set(vbr(q, 2, |_| {}), ok).is_ok());
    }
    let mut e = Encoder::new(vbr(4, 2, |_| {})).unwrap();
    e.push(&[0.0; 2304]).unwrap();
    assert!(refused(e.set_vbr_gk(ok)));
}

/// S-69 (17 §10.19.2): the asymmetric tilt — `ΔL = min(0, round(β·ln(k/(τ·k̄))))`; `τ = 0`
/// is S-67's symmetric form (the tests above), validity of `τ`.
#[test]
fn s69_asym_offset() {
    let a = GkTilt {
        tau: 100,
        ..tilt(1000, 12_000, None)
    };
    let kb = 3_000.0;
    // Starving (k = k̄/2): as the symmetric form; spending (k = 2k̄): 0.
    assert_eq!(a.offset(100_000, 100_000.0 * kb / 2.0, kb), -693);
    assert_eq!(a.offset(100_000, 100_000.0 * kb * 2.0, kb), 0);
    // τ = 80 %: the ratio against 0.8 k̄ — k = k̄ gives 0, k = 0.4 k̄ gives round(1000 ln ½).
    let t80 = GkTilt { tau: 80, ..a };
    assert_eq!(t80.offset(0, 0.0, kb), 0);
    assert_eq!(t80.offset(100_000, 100_000.0 * kb * 0.4, kb), -693);
    assert_eq!(
        GkTilt {
            fixed: Some(4_800),
            ..t80
        }
        .offset(0, 0.0, kb),
        -693
    );
    assert!(a.is_valid() && t80.is_valid() && GkTilt { tau: 50, ..a }.is_valid());
    for t in [1, 49, 101] {
        assert!(!GkTilt { tau: t, ..a }.is_valid(), "τ {t}");
    }
}

/// S-69: an asymmetric tilt on a spender (`k̄` far below the item's rate) never moves a frame
/// — the bytes are today's; on a starving item it codes finer, as the symmetric form does.
#[test]
fn s69_asym_bytes() {
    let n = 44_100 * 3;
    let pcm = mix(n, 44_100, 0.02, 0x6901);
    let v4 = vbr(4, 2, |_| {});
    let off = gk_run(&v4, &pcm, None);
    let asym = |kbar: u16| GkTilt {
        tau: 100,
        ..tilt(1000, kbar, None)
    };
    assert_eq!(gk_run(&v4, &pcm, Some(asym(800))), off, "spender: ΔL = 0");
    let starve = gk_run(&v4, &pcm, Some(asym(32_000)));
    let sym = gk_run(&v4, &pcm, Some(tilt(1000, 32_000, None)));
    assert!(
        starve.len() > off.len(),
        "{} vs {}",
        starve.len(),
        off.len()
    );
    assert_eq!(starve, sym, "starving all the way: as the symmetric form");
}
