//! S-90 (design 13 §13, C80–C82): high-rate coding-efficiency knobs — engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode};

/// Stereo 44.1 kHz pink-ish noise; `same` = L = R (an empty S channel under M/S).
fn sig(secs: usize, seed: u64, same: bool) -> Vec<f32> {
    let mut rng = Rng(seed);
    let (mut a, mut b) = (0.0f32, 0.0f32);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for _ in 0..44_100 * secs {
        a = 0.9 * a + 0.1 * rng.gauss();
        b = 0.9 * b + 0.1 * rng.gauss();
        let l = 0.5 * a + 0.05 * rng.gauss();
        out.push(l);
        out.push(if same { l } else { 0.6 * l + 0.4 * b });
    }
    out
}

fn enc(
    kbps: u16,
    pcm: &[f32],
    eff: Option<(bool, Option<u8>, Option<u8>)>,
) -> (Vec<u8>, (u64, u64)) {
    let mut c = EncoderConfig::cbr(44_100, 2, kbps);
    c.info_tag = InfoTagMode::None;
    let mut e = Encoder::new(c).unwrap();
    if let Some((m, d, t)) = eff {
        e.set_efficiency(m, d, t).unwrap();
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    (out, e.stats().eff_floor)
}

/// Σ `part2_3` over the stream / Σ main-data bits (decoder side info only).
fn fill(mp3: &[u8]) -> f64 {
    use sori_mp3_core::{FrameIter, SideInfo};
    let (mut used, mut cap) = (0u64, 0u64);
    for f in FrameIter::new(mp3) {
        let si = SideInfo::parse_frame(&f.header, f.bytes).expect("side info");
        for gr in 0..2 {
            for ch in 0..2 {
                used += u64::from(si.gr[gr][ch].part2_3_length);
            }
        }
        cap += 8 * (f.bytes.len() - 4 - f.header.side_info_len()) as u64;
    }
    used as f64 / cap as f64
}

/// Ranges and refusals; all off = default bytes.
#[test]
fn s90_ranges_and_identity() {
    let pcm = sig(1, 0x9001, false);
    let mut e = Encoder::new(EncoderConfig::cbr(44_100, 2, 320)).unwrap();
    assert!(matches!(
        e.set_efficiency(false, Some(61), None),
        Err(EncodeError::Unsupported(Feature::BandFloor))
    ));
    assert!(e.set_efficiency(false, None, Some(0)).is_err());
    assert!(e.set_efficiency(false, None, Some(8)).is_err());
    assert!(e.set_efficiency(true, Some(8), Some(5)).is_ok());
    e.push(&pcm[..2304]).unwrap();
    assert!(e.set_efficiency(true, None, None).is_err());
    assert!(Encoder::new(EncoderConfig::cbr(24_000, 2, 64))
        .unwrap()
        .set_efficiency(true, None, None)
        .is_err());
    assert_eq!(
        enc(320, &pcm, None).0,
        enc(320, &pcm, Some((false, None, None))).0
    );
}

/// C80: L = R at CBR 320 — the M unit takes the empty S shares, main data fills up
/// (R-57 §3: 0.58–0.69 → ≥ 0.95); on an L ≠ R signal the frames stay CBR and the fill does
/// not fall (an S unit quantised to all-zero can still pass its share on).
#[test]
fn s90_zero_s_to_m_fills() {
    let same = sig(2, 0x9002, true);
    let (a, _) = enc(320, &same, None);
    let (b, _) = enc(320, &same, Some((true, None, None)));
    assert_eq!(a.len(), b.len());
    let (fa, fb) = (fill(&a), fill(&b));
    assert!(fa < 0.9 && fb > 0.95, "{fa} {fb}");
    let wide = sig(2, 0x9003, false);
    let (c, _) = enc(320, &wide, None);
    let (d, _) = enc(320, &wide, Some((true, None, None)));
    assert_eq!(c.len(), d.len());
    assert!(fill(&d) >= fill(&c) - 1e-9, "{} {}", fill(&c), fill(&d));
}

/// C81: the floor raises some units' gains (counted, bits freed > 0) and changes the
/// bytes; the frame sizes stay CBR. C82 alone changes nothing while the reservoir stays low.
#[test]
fn s90_floor_and_draw() {
    let pcm = sig(2, 0x9004, false);
    let (a, _) = enc(256, &pcm, None);
    let (b, st) = enc(256, &pcm, Some((false, Some(2), None)));
    assert!(st.0 > 0 && st.1 > 0, "{st:?}");
    assert_ne!(a, b);
    assert_eq!(a.len(), b.len());
    let (c, _) = enc(256, &pcm, Some((false, Some(2), Some(3))));
    assert_eq!(c.len(), a.len());
    assert!(fill(&c) >= fill(&b) - 1e-9, "{} {}", fill(&c), fill(&b));
}
