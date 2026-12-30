//! S-102 (design 14 §2.4.19, C106): long-granule shape headroom — engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::rate::{self, Analysed, Layout};
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode};

fn cbr(kbps: u16) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, kbps);
    c.info_tag = InfoTagMode::None;
    c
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
fn s102_ranges() {
    let mut e = Encoder::new(cbr(320)).unwrap();
    assert_eq!(
        e.set_long_headroom(61),
        Err(EncodeError::Unsupported(Feature::BandFloor))
    );
    assert!(e.set_long_headroom(60).is_ok());
    e.push(&[0.0; 2 * 1152]).unwrap();
    assert!(e.set_long_headroom(8).is_err());
    let mut lsf = EncoderConfig::cbr(22_050, 2, 64);
    lsf.info_tag = InfoTagMode::None;
    let mut e = Encoder::new(lsf).unwrap();
    assert!(e.set_long_headroom(8).is_err(), "MPEG-1 only");
}

/// C106 on one long granule: a band whose (effective, `pretab` included) scalefactor lifts
/// its overflow floor above the flat one by more than `h` is lowered just enough; the quiet
/// band keeps its scalefactor; enough headroom changes nothing; short granules are left alone.
#[test]
fn s102_long_headroom_lowers_only_the_loud_band() {
    let lay = Layout::long(0);
    let mut x = [0.0f32; 576];
    for i in lay.band(3) {
        x[i] = 20_000.0;
    }
    for i in lay.band(15) {
        x[i] = 10.0;
    }
    let an = Analysed::with_layout(&x, lay);
    let mut sf = [0u8; 39];
    sf[3] = 12;
    sf[15] = 12;
    let sfc = rate::represent(&sf, false);
    let got = rate::long_headroom(&an, &sfc, 0).expect("band 3 lowered");
    let eff = |s: &rate::Scalefac, b: usize| {
        s.sf[b]
            + if s.preflag {
                sori_mp3_core::tables::PRETAB[b]
            } else {
                0
            }
    };
    assert!(eff(&got, 3) < 12, "loud band lowered: {}", eff(&got, 3));
    assert_eq!(eff(&got, 15), 12, "quiet band kept");
    assert!(rate::long_headroom(&an, &sfc, 24).is_none());
    let sh = Layout::new(0, sori_mp3_core::BlockType::Short, [0; 3]);
    let shc = rate::represent_short(&sf, false, [0; 3]);
    assert!(rate::long_headroom(&Analysed::with_layout(&x, sh), &shc, 0).is_none());
}

/// A loud low tone over a quiet high one: with `h` 0 the long units are lowered and the
/// stream changes; without the headroom the bytes are the default's.
#[test]
fn s102_headroom_acts_on_long_granules() {
    let pcm: Vec<f32> = (0..2 * 2 * 44_100)
        .map(|n| {
            let t = (n / 2) as f32 / 44_100.0;
            let f = t.min(1.0);
            f * (0.95 * (core::f32::consts::TAU * 220.0 * t).sin()
                + 0.002 * (core::f32::consts::TAU * 9_000.0 * t).sin())
        })
        .collect();
    let (b0, _) = run(cbr(320), &pcm, |_| {});
    let (b1, e1) = run(cbr(320), &pcm, |e| e.set_long_headroom(0).unwrap());
    assert!(e1.s102_lhead_units() > 0, "C106 acted");
    assert_ne!(b0, b1);
    let (b2, e2) = run(cbr(320), &pcm, |e| e.set_long_headroom(60).unwrap());
    assert_eq!(e2.s102_lhead_units(), 0);
    assert_eq!(b0, b2);
}
