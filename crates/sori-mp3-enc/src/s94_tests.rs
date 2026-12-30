//! S-94 (design 14 §2.4.11, C88 + the C87 share floor): engineering-sample tests.

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode};

/// Stereo 44.1 kHz: loud low-passed noise (energy below 2 kHz), steady.
fn sig(secs: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    let (mut a, mut b) = (0.0f32, 0.0f32);
    for _ in 0..44_100 * secs {
        a = 0.95 * a + 0.3 * rng.gauss();
        b = 0.95 * b + 0.3 * rng.gauss();
        out.push(0.5 * a + 0.02 * rng.gauss());
        out.push(0.5 * b + 0.02 * rng.gauss());
    }
    out
}

type Two = (Option<(u8, u8)>, Option<u8>);

fn enc(pcm: &[f32], two: Option<Two>, fid: bool) -> (Vec<u8>, (u64, u64)) {
    let mut c = EncoderConfig::cbr(44_100, 2, 320);
    c.info_tag = InfoTagMode::None;
    let mut e = Encoder::new(c).unwrap();
    if fid {
        e.set_fidelity(None, Some(0)).unwrap();
    }
    if let Some((l, f)) = two {
        e.set_two_places(l, f).unwrap();
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    (out, e.two_places_stats())
}

/// Ranges and refusals; a gain threshold no granule reaches keeps the default bytes.
#[test]
fn s94_ranges_and_identity() {
    let pcm = sig(1, 0x9401);
    let mut e = Encoder::new(EncoderConfig::cbr(44_100, 2, 320)).unwrap();
    for (l, f) in [
        (Some((0, 150)), None),
        (Some((13, 150)), None),
        (None, Some(0)),
        (None, Some(9)),
    ] {
        assert!(matches!(
            e.set_two_places(l, f),
            Err(EncodeError::Unsupported(Feature::BandFloor))
        ));
    }
    assert!(e.set_two_places(Some((6, 150)), Some(8)).is_ok());
    e.push(&pcm[..2304]).unwrap();
    assert!(e.set_two_places(None, Some(8)).is_err());
    let (a, _) = enc(&pcm, None, false);
    let (b, st) = enc(&pcm, Some((Some((6, 255)), None)), false);
    assert_eq!(a, b);
    assert_eq!(st.0, 0);
    assert!(st.1 > 0);
}

/// C88: with a reachable threshold units become candidates and the bytes change (frames CBR).
#[test]
fn s94_low_margin_acts() {
    let pcm = sig(1, 0x9402);
    let (a, _) = enc(&pcm, None, false);
    let (b, st) = enc(&pcm, Some((Some((9, 0)), None)), false);
    assert!(st.0 > 0, "{st:?}");
    assert_eq!(a.len(), b.len());
    assert_ne!(a, b);
}

/// The C87 share floor changes the level split (φ 8: no unit under the mean count).
#[test]
fn s94_share_floor_changes_level() {
    let pcm = sig(1, 0x9403);
    let (w, _) = enc(&pcm, None, true);
    let (f, _) = enc(&pcm, Some((None, Some(8))), true);
    assert_eq!(w.len(), f.len());
    assert_ne!(w, f);
}
