//! S-92 (design 14 §2.4.9, C85): the safe-funding gate — engineering-sample tests.

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode};

/// Stereo 44.1 kHz noise (correlated, broadband); `bursts` adds a loud click every 0.5 s.
fn sig(secs: usize, seed: u64, bursts: bool) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for n in 0..44_100 * secs {
        let a = 0.08 * rng.gauss();
        let click = if bursts && n % 22_050 < 200 {
            0.8 * rng.gauss()
        } else {
            0.0
        };
        out.push(a + click);
        out.push(0.8 * a + 0.03 * rng.gauss() + click);
    }
    out
}

/// CBR 320 with C70 (SNR 12, L 4) and the C79 cut 19 485 Hz; `safe` the C85 gate.
fn enc(pcm: &[f32], safe: Option<(u8, u8, u8)>) -> (Vec<u8>, (u64, u64)) {
    let mut c = EncoderConfig::cbr(44_100, 2, 320);
    c.info_tag = InfoTagMode::None;
    let mut e = Encoder::new(c).unwrap();
    e.set_hf21(12, false, 4).unwrap();
    e.set_attack_cut(19_485).unwrap();
    if let Some((t, k, s)) = safe {
        e.set_safe_funding(t, k, s).unwrap();
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    (out, e.safe_funding_stats())
}

/// Ranges and refusals.
#[test]
fn s92_ranges() {
    let pcm = sig(1, 0x9201, false);
    let mut e = Encoder::new(EncoderConfig::cbr(44_100, 2, 320)).unwrap();
    for (t, k, s) in [(61, 2, 4), (20, 9, 4), (20, 2, 0), (20, 2, 5)] {
        assert!(matches!(
            e.set_safe_funding(t, k, s),
            Err(EncodeError::Unsupported(Feature::BandFloor))
        ));
    }
    assert!(e.set_safe_funding(20, 2, 4).is_ok());
    e.push(&pcm[..2304]).unwrap();
    assert!(e.set_safe_funding(20, 2, 4).is_err());
    assert!(Encoder::new(EncoderConfig::cbr(24_000, 2, 64))
        .unwrap()
        .set_safe_funding(20, 2, 4)
        .is_err());
}

/// A steady signal (no attack after the onset, margins above `τ = 0`): nearly every granule
/// is safe, and the stream stays close to the one without the gate (same size).
#[test]
fn s92_steady_is_safe() {
    let pcm = sig(2, 0x9202, false);
    let (a, _) = enc(&pcm, None);
    let (b, st) = enc(&pcm, Some((0, 0, 4)));
    assert!(st.1 > 0 && st.0 * 20 < st.1, "{st:?}");
    assert_eq!(a.len(), b.len());
}

/// Clicks make attack frames (and the after-SHORT window) unsafe; a high `τ` makes nearly all
/// granules unsafe. Unsafe granules change the bytes; frames stay CBR.
#[test]
fn s92_attack_and_margin_gate() {
    let pcm = sig(2, 0x9203, true);
    let (a, _) = enc(&pcm, None);
    let (b, st) = enc(&pcm, Some((0, 2, 4)));
    assert!(st.0 > 0 && st.0 < st.1, "{st:?}");
    assert_eq!(a.len(), b.len());
    assert_ne!(a, b);
    let (_, hi) = enc(&pcm, Some((60, 0, 4)));
    assert!(hi.0 + 2 >= hi.1, "{hi:?}");
}
