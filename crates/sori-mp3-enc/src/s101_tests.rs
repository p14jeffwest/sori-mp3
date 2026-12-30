//! S-101 (design 14 §2.4.18, C104·C105): attack mode step 2 — engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::rate::{self, Analysed, Layout};
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode};
use sori_mp3_core::BlockType;

fn cbr(kbps: u16) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, kbps);
    c.info_tag = InfoTagMode::None;
    c
}

/// Loud broadband bursts (≈ full scale, 4 ms) every 0.5 s over a quiet tone; `same`
/// makes both channels equal (L = R, so an M/S frame has a silent S).
fn bursts(secs: usize, same: bool, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for n in 0..44_100 * secs {
        let t = n as f32 / 44_100.0;
        let k = n % 22_050;
        let hit = if n >= 22_050 && k < 180 {
            0.9 * rng.gauss().clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let bed = 0.02 * (core::f32::consts::TAU * 440.0 * t).sin();
        let l = bed + hit;
        let r = if same { l } else { bed + 0.7 * hit };
        out.push(l);
        out.push(r);
    }
    out
}

fn run(c: EncoderConfig, pcm: &[f32], f: impl FnOnce(&mut Encoder)) -> (Vec<u8>, Encoder) {
    let mut e = Encoder::new(c).unwrap();
    f(&mut e);
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    (out, e)
}

#[test]
fn s101_ranges() {
    let mut e = Encoder::new(cbr(320)).unwrap();
    assert_eq!(
        e.set_shape_headroom(61),
        Err(EncodeError::Unsupported(Feature::BandFloor))
    );
    assert!(e.set_shape_headroom(60).is_ok());
    for p in [0, 9] {
        assert_eq!(
            e.set_short_split(p),
            Err(EncodeError::Unsupported(Feature::BandFloor))
        );
    }
    assert!(e.set_short_split(8).is_ok());
    e.push(&[0.0; 2 * 1152]).unwrap();
    assert!(e.set_shape_headroom(8).is_err());
    assert!(e.set_short_split(4).is_err());
}

/// C104 on one short granule: a band whose scalefactor lifts its overflow floor above the
/// flat one by more than `h` is lowered just enough; with room enough nothing changes.
#[test]
fn s101_headroom_lowers_only_the_loud_band() {
    let lay = Layout::new(0, BlockType::Short, [0; 3]);
    let mut x = [0.0f32; 576];
    // band 0 (window 0) loud, band 30 quiet
    for i in lay.band(0) {
        x[i] = 20_000.0;
    }
    for i in lay.band(30) {
        x[i] = 10.0;
    }
    let an = Analysed::with_layout(&x, lay);
    let mut sf = [0u8; 39];
    sf[0] = 12;
    sf[30] = 12;
    let sfc = rate::represent_short(&sf, false, [0; 3]);
    let got = rate::short_headroom(&an, &sfc, 0).expect("band 0 lowered");
    assert!(got.sf[0] < 12, "loud band lowered: {}", got.sf[0]);
    assert_eq!(got.sf[30], 12, "quiet band kept");
    // the quiet band's floor stays under the flat floor (the loud band's own), so only
    // band 0 moves; a headroom of 2·12 steps or more leaves the shape as it is
    assert!(rate::short_headroom(&an, &sfc, 24).is_none());
    // long granules are not touched
    let long = rate::represent(&[0u8; 39], false);
    let anl = Analysed::with_layout(&x, Layout::long(0));
    assert!(rate::short_headroom(&anl, &long, 0).is_none());
}

/// The fit census is measurement only; C104 on loud bursts lets the capped SHORT units use
/// their budget (fewer capped units), and changes only streams with SHORT granules.
#[test]
fn s101_census_and_headroom() {
    let pcm = bursts(4, false, 11);
    let (b0, _) = run(cbr(320), &pcm, |_| {});
    let (b1, e1) = run(cbr(320), &pcm, Encoder::set_fit_census);
    assert_eq!(b0, b1, "the census keeps the bytes");
    let c1 = e1.s101_fit_census().unwrap();
    assert!(c1[2][0] > 0, "SHORT units coded");
    let (b2, e2) = run(cbr(320), &pcm, |e| {
        e.set_fit_census();
        e.set_shape_headroom(0).unwrap();
    });
    let c2 = e2.s101_fit_census().unwrap();
    assert!(e2.s101_head_units() > 0, "C104 acted");
    assert!(c2[2][2] <= c1[2][2], "capped {} → {}", c1[2][2], c2[2][2]);
    assert_ne!(b0, b2);
    // a faded-in steady tone has no SHORT granule: C104 changes nothing
    let tone: Vec<f32> = (0..2 * 2 * 44_100)
        .map(|n| {
            let t = (n / 2) as f32 / 44_100.0;
            0.3 * t.min(1.0) * (core::f32::consts::TAU * 440.0 * t).sin()
        })
        .collect();
    let (t0, _) = run(cbr(320), &tone, |_| {});
    let (t1, _) = run(cbr(320), &tone, |e| e.set_shape_headroom(0).unwrap());
    assert_eq!(t0, t1);
}

/// C105 (ii): L = R bursts at 320 (equal split) — M/S frames with a silent S give M the
/// granule's pot.
#[test]
fn s101_silent_s_gives_m_the_pot() {
    let pcm = bursts(4, true, 5);
    let (b0, _) = run(cbr(320), &pcm, |_| {});
    let (b1, e1) = run(cbr(320), &pcm, |e| e.set_short_split(4).unwrap());
    let (floor, pot) = e1.s101_split_stats();
    assert_eq!(floor, 0, "no weighted split at 320");
    assert!(pot > 0, "silent-S SHORT granules seen");
    assert_ne!(b0, b1);
}
