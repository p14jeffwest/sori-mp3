//! S-91 (design 13 §14, C83·C84): the S2 split guard and the hull-cost reservoir draw —
//! engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::stereo::GainMsSplit;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode};

/// Stereo 44.1 kHz: a steady three-tone chord (correlated, few audible lines) with a wide
/// noise burst every 2 304 samples lasting 576 — granules of one frame differ.
fn sig(secs: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for n in 0..44_100 * secs {
        let t = n as f32 / 44_100.0;
        let tone = [440.0f32, 554.4, 659.3]
            .iter()
            .map(|f| 0.12 * libm_sin(2.0 * core::f32::consts::PI * f * t))
            .sum::<f32>();
        let burst = n % 2304 >= 1152 && n % 2304 < 1728;
        let (a, b) = if burst {
            (0.3 * rng.gauss(), 0.3 * rng.gauss())
        } else {
            (0.0, 0.0)
        };
        out.push(tone + a);
        out.push(0.9 * tone + b);
    }
    out
}

/// `sin` without `std` (a short Taylor series after range reduction — test signal only).
fn libm_sin(x: f32) -> f32 {
    let tau = 2.0 * core::f32::consts::PI;
    let mut y = x - tau * (x / tau).floor();
    if y > core::f32::consts::PI {
        y -= tau;
    }
    let y2 = y * y;
    y * (1.0 - y2 / 6.0 * (1.0 - y2 / 20.0 * (1.0 - y2 / 42.0 * (1.0 - y2 / 72.0))))
}

fn enc(
    kbps: u16,
    pcm: &[f32],
    split: GainMsSplit,
    guard: Option<(bool, Option<u8>, Option<u8>)>,
) -> (Vec<u8>, (u64, u64, u64)) {
    let mut c = EncoderConfig::cbr(44_100, 2, kbps);
    c.info_tag = InfoTagMode::None;
    // Task E-97: the knobs on the default before `s40` (as measured).
    c.overrides.no_c320_s40 = true;
    c.overrides.gain_ms_split = split;
    let mut e = Encoder::new(c).unwrap();
    if let Some((g, f, k)) = guard {
        e.set_split_guard(g, f, k).unwrap();
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    (out, e.split_guard_stats())
}

/// Per frame `(gr0 part2_3, gr1 part2_3)` summed over channels (decoder side info only).
fn granules(mp3: &[u8]) -> Vec<(u32, u32)> {
    use sori_mp3_core::{FrameIter, SideInfo};
    FrameIter::new(mp3)
        .map(|f| {
            let si = SideInfo::parse_frame(&f.header, f.bytes).expect("side info");
            let g = |gr: usize| {
                (0..2)
                    .map(|ch| u32::from(si.gr[gr][ch].part2_3_length))
                    .sum()
            };
            (g(0), g(1))
        })
        .collect()
}

/// The smallest granule share of its frame, `min(g0, g1) / ((g0 + g1)/2)`, over frames with
/// both granules coded.
fn min_share(mp3: &[u8]) -> f64 {
    granules(mp3)
        .iter()
        .filter(|&&(a, b)| a > 0 && b > 0)
        .map(|&(a, b)| f64::from(a.min(b)) / (f64::from(a + b) / 2.0))
        .fold(f64::INFINITY, f64::min)
}

/// σ/μ of the granule bits.
fn cv(mp3: &[u8]) -> f64 {
    let v: Vec<f64> = granules(mp3)
        .iter()
        .flat_map(|&(a, b)| [f64::from(a), f64::from(b)])
        .collect();
    let m = v.iter().sum::<f64>() / v.len() as f64;
    (v.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / v.len() as f64).sqrt() / m
}

/// Ranges and refusals; all off = default bytes.
#[test]
fn s91_ranges_and_identity() {
    let pcm = sig(1, 0x9101);
    let mut e = Encoder::new(EncoderConfig::cbr(44_100, 2, 320)).unwrap();
    for (f, k) in [
        (Some(0), None),
        (Some(9), None),
        (None, Some(0)),
        (None, Some(17)),
    ] {
        assert!(matches!(
            e.set_split_guard(false, f, k),
            Err(EncodeError::Unsupported(Feature::BandFloor))
        ));
    }
    assert!(e.set_split_guard(true, Some(4), Some(8)).is_ok());
    e.push(&pcm[..2304]).unwrap();
    assert!(e.set_split_guard(true, None, None).is_err());
    assert!(Encoder::new(EncoderConfig::cbr(24_000, 2, 64))
        .unwrap()
        .set_split_guard(true, None, None)
        .is_err());
    let eq = GainMsSplit::Equal;
    assert_eq!(
        enc(320, &pcm, eq, None).0,
        enc(320, &pcm, eq, Some((false, None, None))).0
    );
    // C83 alone does nothing without a weighted split.
    assert_eq!(
        enc(320, &pcm, eq, None).0,
        enc(320, &pcm, eq, Some((true, Some(4), None))).0
    );
}

/// C83: under `AudibleCapped` the steady granule next to a burst loses most of its share
/// (the cross-granule move of S-90 (a)); granule-local keeps it near the frame's half. The
/// floor (here the full equal share) raises some units (counted) and changes the bytes. Frames stay CBR.
#[test]
fn s91_granule_local_keeps_share() {
    let pcm = sig(2, 0x9102);
    let ac = GainMsSplit::AudibleCapped;
    let (a, _) = enc(320, &pcm, ac, None);
    let (g, _) = enc(320, &pcm, ac, Some((true, None, None)));
    let (f, st) = enc(320, &pcm, ac, Some((false, Some(8), None)));
    assert_eq!(a.len(), g.len());
    assert_eq!(a.len(), f.len());
    let (ma, mg) = (min_share(&a), min_share(&g));
    assert!(mg > ma + 0.2, "{ma} {mg}");
    assert!(st.0 > 0, "{st:?}");
    assert_ne!(a, f);
}

/// C84: the bursty signal's frames draw above and save below the outer budget; the granule
/// bits spread more; frames stay CBR.
#[test]
fn s91_hull_draw_spreads() {
    let pcm = sig(2, 0x9103);
    let eq = GainMsSplit::Equal;
    let (a, _) = enc(320, &pcm, eq, None);
    let (h, st) = enc(320, &pcm, eq, Some((false, None, Some(8))));
    assert_eq!(a.len(), h.len());
    assert!(st.1 > 0 && st.2 > 0, "{st:?}");
    assert!(cv(&h) > cv(&a), "{} {}", cv(&a), cv(&h));
}
