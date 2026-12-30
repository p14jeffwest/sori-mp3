//! S-93 (design 14 §2.4.10, C86·C87): the CBR fidelity mode — engineering-sample tests.

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode};

/// Stereo 44.1 kHz noise with a loud burst every 0.25 s (the granules of a frame differ).
fn sig(secs: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for n in 0..44_100 * secs {
        let g = if n % 11_025 < 1_152 { 0.5 } else { 0.05 };
        let a = g * rng.gauss();
        out.push(a);
        out.push(0.7 * a + 0.02 * rng.gauss());
    }
    out
}

fn enc(pcm: &[f32], fid: Option<(Option<u8>, Option<u8>)>) -> (Vec<u8>, (u64, f64)) {
    let mut c = EncoderConfig::cbr(44_100, 2, 320);
    c.info_tag = InfoTagMode::None;
    let mut e = Encoder::new(c).unwrap();
    if let Some((m, w)) = fid {
        e.set_fidelity(m, w).unwrap();
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    (out, e.fidelity_stats())
}

/// Ranges and refusals; `m = 0` alone keeps the default bytes.
#[test]
fn s93_ranges_and_identity() {
    let pcm = sig(1, 0x9301);
    let mut e = Encoder::new(EncoderConfig::cbr(44_100, 2, 320)).unwrap();
    for (m, w) in [(Some(21), None), (None, Some(61))] {
        assert!(matches!(
            e.set_fidelity(m, w),
            Err(EncodeError::Unsupported(Feature::BandFloor))
        ));
    }
    assert!(e.set_fidelity(Some(4), Some(10)).is_ok());
    e.push(&pcm[..2304]).unwrap();
    assert!(e.set_fidelity(Some(4), None).is_err());
    assert!(Encoder::new(EncoderConfig::cbr(24_000, 2, 64))
        .unwrap()
        .set_fidelity(Some(4), None)
        .is_err());
    assert_eq!(enc(&pcm, None).0, enc(&pcm, Some((Some(0), None))).0);
}

/// C86: a lower mask changes the stream (fewer bands zeroed); frames stay CBR.
#[test]
fn s93_even_margin_changes() {
    let pcm = sig(1, 0x9302);
    let (a, _) = enc(&pcm, None);
    let (b, st) = enc(&pcm, Some((Some(8), None)));
    assert_eq!(a.len(), b.len());
    assert_ne!(a, b);
    assert_eq!(st.0, 0);
}

/// C87: the floor form moves bits toward the burst granules; the level form splits every
/// frame at a common margin. Frames stay CBR.
#[test]
fn s93_worst_first_splits() {
    let pcm = sig(1, 0x9303);
    let (a, _) = enc(&pcm, None);
    let (f, sf) = enc(&pcm, Some((None, Some(30))));
    let (l, sl) = enc(&pcm, Some((None, Some(0))));
    assert_eq!(a.len(), f.len());
    assert_eq!(a.len(), l.len());
    assert!(sf.0 > 0 && sf.1 > 0.0, "{sf:?}");
    assert!(sl.0 > 0, "{sl:?}");
    assert_ne!(a, f);
    assert_ne!(a, l);
}
