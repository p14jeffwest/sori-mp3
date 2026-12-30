//! S-82 (design 14 §2.4.2·§3.2.4.2): the C70 guards, the ABR λ₀ rules and the reach of C71's
//! SFMAX-blocked bands — engineering-sample tests.

#![allow(clippy::cast_precision_loss, clippy::many_single_char_names)]

use alloc::vec::Vec;

use crate::bandwidth::{Hf21Guard, Reach};
use crate::e04_tests::Rng;
use crate::rate::{Init, Layout, MAX_BANDS};
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode, RateMode};

/// Stereo 44.1 kHz: a loud low band, clicks every 0.1 s, and a high band that is faint
/// (`hf` scales it) — sfb 21 far under its mask when `hf` is small.
fn sig(secs: usize, seed: u64, hf: f32) -> Vec<f32> {
    let fs = 44_100;
    let mut rng = Rng(seed);
    let (mut lp, mut prev) = (0.0f32, 0.0f32);
    let mut out = Vec::with_capacity(2 * fs * secs);
    for t in 0..fs * secs {
        let n = rng.gauss();
        lp = 0.97 * lp + 0.03 * n;
        let hp = n - prev;
        prev = n;
        let click = if t % 4410 < 40 {
            0.6 * rng.gauss()
        } else {
            0.0
        };
        let v = 0.3 * lp + hf * hp + click;
        out.push(v);
        out.push(0.8 * v + 0.01 * rng.gauss());
    }
    out
}

fn enc(
    c: EncoderConfig,
    hf21: Option<u8>,
    g: Option<Hf21Guard>,
    pcm: &[f32],
) -> (Vec<u8>, u64, [u64; 5]) {
    let mut c = c;
    c.info_tag = InfoTagMode::None;
    // E-92 (D-0472): CBR 192's default carries the near guard — the arms here start from C70
    // off (an unguarded `set_hf21` is the S-82 baseline).
    c.overrides.no_hf21 = true;
    let mut e = Encoder::new(c).unwrap();
    if let Some(l) = hf21 {
        e.set_hf21(12, false, l).unwrap();
    }
    if let Some(g) = g {
        e.set_hf21_guard(g).unwrap();
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    let st = e.stats();
    (out, st.hf21_pulls, st.hf21_skips)
}

fn guard(hold: u8, near: Option<u8>, afford: Option<u8>, r: bool, z: bool, s: bool) -> Hf21Guard {
    Hf21Guard::new(hold, near, afford, r, z, s).unwrap()
}

/// Ranges; an all-off guard leaves the bytes of C70 alone (CBR and ABR); the setters refuse
/// after a push and at LSF.
#[test]
fn s82_guard_ranges_and_identity() {
    for bad in [(9, None, None), (0, Some(41), None), (0, None, Some(41))] {
        assert!(
            Hf21Guard::new(bad.0, bad.1, bad.2, false, false, false).is_none(),
            "{bad:?}"
        );
    }
    assert!((guard(0, Some(10), None, false, false, false).near.unwrap() - 0.1).abs() < 1e-6);
    let pcm = sig(2, 0x8201, 0.05);
    let off = guard(0, None, None, false, false, false);
    let cbr = EncoderConfig::cbr(44_100, 2, 192);
    assert_eq!(
        enc(cbr, Some(2), None, &pcm).0,
        enc(cbr, Some(2), Some(off), &pcm).0
    );
    let mut abr = cbr;
    abr.mode = RateMode::Abr { kbps: 256 };
    assert_eq!(
        enc(abr, Some(4), None, &pcm).0,
        enc(abr, Some(4), Some(off), &pcm).0
    );
    let mut e = Encoder::new(cbr).unwrap();
    e.push(&pcm[..2304]).unwrap();
    assert!(matches!(
        e.set_hf21_guard(off),
        Err(EncodeError::Unsupported(Feature::BandFloor))
    ));
    assert!(matches!(
        e.set_reach(Reach::Scale),
        Err(EncodeError::Unsupported(Feature::BandFloor))
    ));
    let mut e = Encoder::new(EncoderConfig::cbr(44_100, 2, 192)).unwrap();
    assert!(e.set_reach(Reach::Pull(0)).is_err());
    assert!(e.set_reach(Reach::Pull(16)).is_err());
    assert!(e.set_reach(Reach::Pull(2)).is_ok());
    let mut lsf = Encoder::new(EncoderConfig::cbr(24_000, 2, 64)).unwrap();
    assert!(lsf.set_hf21_guard(off).is_err());
}

/// `near` skips the pulls where sfb 21 is far under its mask (and changes the bytes at the same
/// size); `hold` skips some after the clicks' SHORT granules; deterministic.
#[test]
fn s82_near_and_hold() {
    let pcm = dark(2, 0x8202, 0.000_01);
    let cbr = EncoderConfig::cbr(44_100, 2, 192);
    let (p, pulls, _) = enc(cbr, Some(2), None, &pcm);
    assert!(pulls > 0);
    let (g, gp, sk) = enc(
        cbr,
        Some(2),
        Some(guard(0, Some(10), None, false, false, false)),
        &pcm,
    );
    assert!(sk[1] > 0, "{sk:?}");
    assert!(gp < pulls, "{gp} {pulls}");
    assert_ne!(p, g);
    assert_eq!(p.len(), g.len());
    assert_eq!(
        g,
        enc(
            cbr,
            Some(2),
            Some(guard(0, Some(10), None, false, false, false)),
            &pcm
        )
        .0
    );
    let clicks = sig(2, 0x8202, 0.0005);
    let (_, cp, _) = enc(cbr, Some(2), None, &clicks);
    let (_, hp, hk) = enc(
        cbr,
        Some(2),
        Some(guard(2, None, None, false, false, false)),
        &clicks,
    );
    let pulls = cp;
    assert!(hk[0] > 0 && hp < pulls, "{hk:?} {hp}");
}

/// The ABR λ₀ rules change the ABR stream only: CBR bytes are the same with `r`, `z`, `s`.
#[test]
fn s82_abr_rules() {
    let pcm = sig(2, 0x8203, 0.2);
    let cbr = EncoderConfig::cbr(44_100, 2, 256);
    let base = enc(cbr, Some(4), None, &pcm).0;
    let mut abr = cbr;
    abr.mode = RateMode::Abr { kbps: 256 };
    let a0 = enc(abr, Some(4), None, &pcm).0;
    for (r, z, s) in [
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        let g = guard(0, None, None, r, z, s);
        assert_eq!(enc(cbr, Some(4), Some(g), &pcm).0, base, "{r} {z} {s}");
        let (a, _, sk) = enc(abr, Some(4), Some(g), &pcm);
        if z {
            assert!(sk[3] > 0, "{sk:?}");
        }
        if r || z {
            assert_ne!(a, a0, "{r} {z} {s}");
        }
    }
}

fn init(scale: bool) -> (Init, Layout) {
    let lay = Layout::long(0);
    let mut i = Init {
        gg0: 230,
        scale,
        sf: [0; MAX_BANDS],
        zero: [true; MAX_BANDS],
        e_star: [crate::rate::E_MAX; MAX_BANDS],
    };
    for b in 0..20 {
        i.zero[b] = false;
        i.sf[b] = 1 + u8::try_from(b % 5).unwrap();
        // need = gg0 − 210 − e* = 2·sf (met exactly)
        i.e_star[b] = 20 - 2 * i32::from(i.sf[b]);
    }
    // sfb 18: at SFMAX 7 but needs 20 steps (deficit 6 = three units)
    i.sf[18] = 7;
    i.e_star[18] = 0;
    (i, lay)
}

/// `Pull(L)`: `gg0 − g·L`, the other coded bands `sf − L` (steps kept), the blocked band keeps
/// SFMAX (finer by `g·L`); `Scale`: `g = 4`, the blocked band `⌈need/4⌉`, the others `⌈sf/2⌉`;
/// nothing without a rescued blocked band.
#[test]
fn s82_reach_rule() {
    let (mut i, lay) = init(false);
    let before = i;
    assert!(Reach::Pull(2).apply(&mut i, &lay, 1 << 18));
    assert_eq!(i.gg0, 226);
    assert_eq!(i.sf[18], 7);
    for b in (0..20).filter(|&b| b != 18) {
        assert_eq!(i.sf[b], before.sf[b].saturating_sub(2), "{b}");
    }
    let (mut j, _) = init(false);
    assert!(Reach::Pull(15).apply(&mut j, &lay, 1 << 18));
    assert_eq!(j.gg0, 224, "⌈6/2⌉ = 3 units");
    let (mut k, _) = init(false);
    assert!(Reach::Scale.apply(&mut k, &lay, 1 << 18));
    assert!(k.scale);
    assert_eq!(k.sf[18], 5);
    assert_eq!(k.sf[3], 2);
    let (mut n, _) = init(false);
    assert!(
        !Reach::Pull(2).apply(&mut n, &lay, 1 << 17),
        "17 not blocked"
    );
    assert!(!Reach::Pull(2).apply(&mut n, &lay, 0));
    let (mut s, _) = init(true);
    assert!(!Reach::Scale.apply(&mut s, &lay, 1 << 18), "already g = 4");
}

/// Stereo 44.1 kHz: eight-pole low-passed noise (nothing near 16 kHz) plus a faint white
/// floor `hf` — sfb 21 far under its mask when `hf` is small.
fn dark(secs: usize, seed: u64, hf: f32) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut lp = [0.0f32; 8];
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for _ in 0..44_100 * secs {
        let mut x = rng.gauss();
        for s in &mut lp {
            *s = 0.85 * *s + 0.15 * x;
            x = *s;
        }
        let v = 2.0 * x + hf * rng.gauss();
        out.push(v);
        out.push(0.8 * v + hf * rng.gauss());
    }
    out
}
