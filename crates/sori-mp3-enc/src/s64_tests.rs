//! S-64 (design 17 §10.16, C43-G2): the VBR V6 stereo `L` slope on the M/S rule's share —
//! engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::e07a_tests::{decode, run};
use crate::{EncodeError, Encoder, EncoderConfig, Feature, MsSlope, Overrides, RateMode};

/// Stereo mix: `wide` = false codes as L = R (one tone and noise bed), `true` as two
/// unrelated channels (other tones, independent noise).
fn mix(n: usize, fs: u32, wide: bool, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * n);
    let tone = |f: f32, t: usize| (2.0 * core::f32::consts::PI * f * t as f32 / fs as f32).sin();
    for t in 0..n {
        let l = 0.15 * tone(330.0, t) + 0.05 * rng.gauss();
        let r = if wide {
            0.15 * tone(523.0, t) + 0.05 * rng.gauss()
        } else {
            l
        };
        out.push(l);
        out.push(r);
    }
    out
}

/// White-noise clicks every ⅓ s over a low tone, stereo (energy to the top band: C29's
/// high-band leg).
fn clicks(n: usize, fs: u32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let period = fs as usize / 3;
    let mut out = Vec::with_capacity(2 * n);
    for t in 0..n {
        let k = t % period;
        let tone = 0.1 * (2.0 * core::f32::consts::PI * 110.0 * t as f32 / fs as f32).sin();
        let click = if k < 300 {
            0.6 * (-(k as f32) / 60.0).exp() * rng.gauss()
        } else {
            0.0
        };
        out.push(tone + click);
        out.push(tone + 0.8 * click);
    }
    out
}

/// The VBR `q` measured configuration (the ES `DEF`) on `ch` channels with `f`.
fn vbr(q: u8, ch: u8, f: impl Fn(&mut Overrides)) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, ch, 128);
    c.mode = RateMode::Vbr { quality: q };
    c.overrides.block_switching = true;
    f(&mut c.overrides);
    c
}

const fn slope(beta: u16, fixed_pct: Option<u8>) -> MsSlope {
    MsSlope {
        beta,
        prior: crate::MS_SLOPE_PRIOR,
        fixed_pct,
    }
}

/// 17 §10.16 offsets: `−β·(2m − n)/(n + n₀)` running (0 before the first frame, half way
/// after `n₀` all-M/S frames, → −β), `−β·(2p − 100)/100` fixed; the grid.
#[test]
fn s64_offset() {
    let n0 = u64::from(crate::MS_SLOPE_PRIOR);
    let g = slope(300, None);
    assert_eq!(g.offset(0, 0), 0);
    assert_eq!(g.offset(n0, n0), -150);
    assert_eq!(g.offset(n0, 0), 150);
    assert_eq!(g.offset(100, 50), 0);
    assert_eq!(g.offset(10_000, 10_000), -299);
    assert!(g.offset(100_000, 0) == 299 && g.offset(1, 1) == -33);
    assert_eq!(slope(200, Some(100)).offset(7, 0), -200);
    assert_eq!(slope(200, Some(0)).offset(7, 7), 200);
    assert_eq!(slope(300, Some(50)).offset(5, 5), 0);
    assert_eq!(slope(300, Some(91)).offset(0, 0), -246);
    for b in [100, 200, 300, 400] {
        assert!(slope(b, None).is_valid() && slope(b, Some(100)).is_valid());
    }
    assert!(!slope(250, None).is_valid() && !slope(0, None).is_valid());
    assert!(!slope(300, Some(101)).is_valid());
    let g32 = MsSlope { prior: 32, ..g };
    assert!(g32.is_valid() && !MsSlope { prior: 16, ..g }.is_valid());
    assert_eq!(g32.offset(32, 32), -150);
}

/// Off = today's bytes; a fixed `r = ½` (offset 0) codes today's bytes too while the shadow
/// rule counts every stereo frame; the running slope moves the bytes the way `r` says (a
/// near-L = R item finer, a wide one coarser); deterministic, decodable; a mono V6 stream is
/// untouched.
#[test]
fn s64_bytes_and_direction() {
    let d = Overrides::default();
    assert!(d.vbr_l_ms_slope.is_none() && !d.vbr_c29_off);
    let fs = 44_100;
    let n = fs as usize * 3;
    let narrow = mix(n, fs, false, 0x6401);
    let wide = mix(n, fs, true, 0x6402);
    for (pcm, finer) in [(&narrow, true), (&wide, false)] {
        let off = run(vbr(6, 2, |_| {}), pcm, None).0;
        let (half, e) = run(
            vbr(6, 2, |o| o.vbr_l_ms_slope = Some(slope(300, Some(50)))),
            pcm,
            None,
        );
        assert_eq!(half, off, "r = ½ is the calibrated L");
        let (frames, ms) = e.stats().ms_rule;
        assert_eq!(frames, e.stats().frames, "every stereo frame judged");
        assert_eq!(ms == frames, finer, "rule share {ms}/{frames}");
        assert_eq!(ms == 0, !finer, "rule share {ms}/{frames}");
        let on = vbr(6, 2, |o| o.vbr_l_ms_slope = Some(slope(300, None)));
        let b = run(on, pcm, None).0;
        assert_eq!(b, run(on, pcm, None).0);
        assert_eq!(b.len() > off.len(), finer, "{} vs {}", b.len(), off.len());
        let _ = decode(&b);
    }
    let mono: Vec<f32> = narrow.iter().step_by(2).copied().collect();
    assert_eq!(
        run(vbr(6, 1, |_| {}), &mono, None).0,
        run(
            vbr(6, 1, |o| o.vbr_l_ms_slope = Some(slope(300, None))),
            &mono,
            None
        )
        .0,
        "mono V6 untouched"
    );
}

/// Refused: the slope outside VBR V6 (CBR, ABR, V4), off-grid values; G4 outside VBR. G4
/// on V6 leaves out the segment's C29 and changes the bytes.
#[test]
fn s64_ranges_and_g4() {
    let refused = |c: EncoderConfig| {
        matches!(
            Encoder::new(c),
            Err(EncodeError::Unsupported(Feature::VbrRef))
        )
    };
    let on = |o: &mut Overrides| o.vbr_l_ms_slope = Some(slope(300, None));
    let mut cbr = vbr(6, 2, on);
    cbr.mode = RateMode::Cbr { kbps: 96 };
    assert!(refused(cbr));
    let mut abr = vbr(6, 2, on);
    abr.mode = RateMode::Abr { kbps: 96 };
    assert!(refused(abr));
    assert!(refused(vbr(4, 2, on)));
    assert!(refused(
        vbr(6, 2, |o| o.vbr_l_ms_slope = Some(slope(250, None)))
    ));
    assert!(refused(
        vbr(6, 2, |o| o.vbr_l_ms_slope = Some(slope(300, Some(120))))
    ));
    let mut c29 = vbr(6, 2, |o| o.vbr_c29_off = true);
    c29.mode = RateMode::Cbr { kbps: 96 };
    assert!(refused(c29));
    let g4 = vbr(6, 2, |o| o.vbr_c29_off = true);
    let c0 = vbr(6, 2, |_| {}).validate().unwrap();
    let c4 = g4.validate().unwrap();
    assert!(c0.attack.pre_gate_hf.is_some(), "V6 segment fills C29");
    assert!(c4.attack.pre_gate_hf.is_none());
    let fs = 44_100;
    let pcm = clicks(fs as usize * 2, fs, 0x6403);
    assert_ne!(run(g4, &pcm, None).0, run(vbr(6, 2, |_| {}), &pcm, None).0);
}
