//! S-95 (design 14 §2.4.12, C89·C90·C91): the C87 level guards — engineering-sample tests.

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode};

/// Stereo 44.1 kHz: a steady tone bed with a loud click every 0.25 s (attack frames).
fn sig(secs: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for n in 0..44_100 * secs {
        let click = if n % 11_025 < 150 {
            0.8 * rng.gauss()
        } else {
            0.0
        };
        let a = 0.05 * rng.gauss() + click;
        out.push(a);
        out.push(0.8 * a + 0.02 * rng.gauss());
    }
    out
}

type Wg = (bool, Option<u8>, bool);

fn enc(pcm: &[f32], wg: Option<Wg>) -> (Vec<u8>, (u64, u64)) {
    let mut c = EncoderConfig::cbr(44_100, 2, 320);
    c.info_tag = InfoTagMode::None;
    let mut e = Encoder::new(c).unwrap();
    e.set_fidelity(None, Some(0)).unwrap();
    if let Some((n, cap, w)) = wg {
        e.set_w_guard(n, cap, w).unwrap();
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    (out, e.w_guard_stats())
}

/// Ranges and refusals.
#[test]
fn s95_ranges() {
    let pcm = sig(1, 0x9501);
    let mut e = Encoder::new(EncoderConfig::cbr(44_100, 2, 320)).unwrap();
    for c in [8, 33] {
        assert!(matches!(
            e.set_w_guard(false, Some(c), false),
            Err(EncodeError::Unsupported(Feature::BandFloor))
        ));
    }
    assert!(e.set_w_guard(true, Some(12), true).is_ok());
    e.push(&pcm[..2304]).unwrap();
    assert!(e.set_w_guard(true, None, true).is_err());
    assert!(Encoder::new(EncoderConfig::cbr(24_000, 2, 64))
        .unwrap()
        .set_w_guard(true, None, true)
        .is_err());
}

/// C91: the warm start gives the same bytes as the full search, with fewer coder counts.
#[test]
fn s95_warm_start_same_bytes() {
    let pcm = sig(2, 0x9502);
    let (a, sa) = enc(&pcm, Some((false, None, false)));
    let (b, sb) = enc(&pcm, Some((false, None, true)));
    assert_eq!(a, b);
    assert!(sb.1 < sa.1, "{sa:?} {sb:?}");
}

/// C89 skips W in the attack frames (counted, bytes change); C90 caps the shares.
#[test]
fn s95_norm_only_and_cap() {
    let pcm = sig(2, 0x9503);
    let (a, _) = enc(&pcm, None);
    let (b, sb) = enc(&pcm, Some((true, None, false)));
    assert!(sb.0 > 0, "{sb:?}");
    assert_eq!(a.len(), b.len());
    assert_ne!(a, b);
    let (c, _) = enc(&pcm, Some((false, Some(9), false)));
    assert_eq!(a.len(), c.len());
    assert_ne!(a, c);
}
