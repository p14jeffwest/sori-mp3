//! S-80 (design 14 §3.2.4, C71): the near-threshold rescue of the 12–16 kHz bands and the sfb
//! 17–20 hole census — engineering-sample tests.

#![allow(clippy::cast_precision_loss, clippy::float_cmp)]

use alloc::vec::Vec;

use crate::bandwidth::Rescue;
use crate::e04_tests::Rng;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode};

/// Stereo, 48 kHz: a loud low band and a faint, flickering high band (bands near the mask).
fn sig(secs: usize, seed: u64) -> Vec<f32> {
    let fs = 48_000;
    let mut rng = Rng(seed);
    let (mut lp, mut prev) = (0.0f32, 0.0f32);
    let mut out = Vec::with_capacity(2 * fs * secs);
    for t in 0..fs * secs {
        let n = rng.gauss();
        lp = 0.98 * lp + 0.02 * n;
        let hp = n - prev;
        prev = n;
        let gate = if (t / 4800) % 3 == 0 { 0.3 } else { 1.0 };
        let v = 0.4 * lp + 0.004 * gate * hp;
        out.push(v);
        out.push(0.9 * v + 0.002 * rng.gauss());
    }
    out
}

fn run(pcm: &[f32], r: Option<(u8, u8, u8, bool)>, census: bool) -> (Vec<u8>, u64, [u64; 5]) {
    let mut c = EncoderConfig::cbr(48_000, 2, 128);
    c.info_tag = InfoTagMode::None;
    // Task E-90: CBR 128's default now has C71 — "plain" is the off path.
    c.overrides.no_rescue = true;
    let mut e = Encoder::new(c).unwrap();
    if let Some((lo, d, s, h)) = r {
        e.set_rescue(lo, d, s, h).unwrap();
    }
    if census {
        e.set_hole_census();
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    let st = e.stats();
    (out, st.rescue_hits, st.hole_census)
}

/// The window `10^{−δ/10}·M ≤ E < M`, the target `10^{−s/10}·E`, the band range, the hold.
#[test]
fn s80_rescue_rule() {
    let r = Rescue::new(17, 10, 3, false).unwrap();
    assert!((r.near - 0.1).abs() < 1e-6);
    let e = [1.0f32; 22];
    let mut m = [1.0f32; 22];
    m[16] = 2.0; // below lo: untouched
    m[17] = 2.0; // E within 3 dB under M: rescued
    m[18] = 20.0; // E 13 dB under M: outside δ 10
    m[19] = 0.5; // E above M: coded anyway
    m[20] = 1.0; // E = M: not "< M"
    let hit = r.apply(&e, &mut m, 0);
    assert_eq!(hit, 1 << 17);
    assert!((m[17] - 0.501_187_2).abs() < 1e-5, "{}", m[17]);
    assert_eq!((m[16], m[18], m[19], m[20]), (2.0, 20.0, 0.5, 1.0));
    // hold: only bands coded in the previous granule
    let h = Rescue::new(17, 10, 3, true).unwrap();
    let mut m2 = [2.0f32; 22];
    assert_eq!(h.apply(&e, &mut m2, 1 << 18), 1 << 18);
    assert_eq!(m2[17], 2.0);
    for bad in [(10, 6, 3), (21, 6, 3), (17, 31, 3), (17, 6, 21)] {
        assert!(Rescue::new(bad.0, bad.1, bad.2, false).is_none(), "{bad:?}");
    }
}

/// Bytes: the census leaves them; the rescue changes them at the same frame sizes (CBR),
/// rescues bands, codes more of them; deterministic.
#[test]
fn s80_rescue_bytes() {
    let pcm = sig(2, 0x8001);
    let (plain, h0, c0) = run(&pcm, None, false);
    assert_eq!((h0, c0), (0, [0; 5]));
    let (cen, _, c) = run(&pcm, None, true);
    assert_eq!(cen, plain, "the census is measurement only");
    assert!(c[0] > 0 && c[0] == c[1] + c[2] + c[3] + c[4], "{c:?}");
    let (r, hits, cr) = run(&pcm, Some((17, 18, 3, false)), true);
    assert!(hits > 0);
    assert_ne!(r, plain);
    assert_eq!(r.len(), plain.len(), "CBR: the same frames");
    assert!(
        cr[2] < c[2],
        "fewer bands zero at the start: {cr:?} vs {c:?}"
    );
    assert_eq!(run(&pcm, Some((17, 18, 3, false)), true).0, r);
    let (_, hh, _) = run(&pcm, Some((17, 18, 3, true)), false);
    assert!(hh <= hits, "the hold rescues no more");
}

/// The setter's refusals.
#[test]
fn s80_rescue_ranges() {
    let refused =
        |r: Result<(), EncodeError>| matches!(r, Err(EncodeError::Unsupported(Feature::BandFloor)));
    let mut e = Encoder::new(EncoderConfig::cbr(48_000, 2, 128)).unwrap();
    assert!(refused(e.set_rescue(21, 6, 3, false)));
    assert!(refused(e.set_rescue(17, 31, 3, false)));
    assert!(e.set_rescue(17, 18, 3, false).is_ok());
    e.push(&[0.0; 2304]).unwrap();
    assert!(refused(e.set_rescue(17, 18, 3, false)), "after push");
}
