//! S-112 (design 11 §2.6.13, C116): the (b2) gate anchored back towards the attack's first
//! candidate — engineering-sample tests.

use alloc::vec::Vec;

use crate::attack::{AttackInfo, Detector};
use crate::{Encoder, EncoderConfig, InfoTagMode};

/// Granules of slot amplitudes (every subband the same): a quiet bed, then an attack whose
/// first candidate is slot `j0` of granule 3 and whose flux keeps growing for six slots
/// (the flux maximum, i.e. the refined onset, at `j0 + 6`).
fn ramp(j0: usize) -> Vec<[[f32; 32]; 18]> {
    let mut out = Vec::new();
    for g in 0..6 {
        let mut sub = [[0.0f32; 32]; 18];
        for (t, s) in sub.iter_mut().enumerate() {
            let n = 18 * g + t;
            let a0 = 18 * 3 + j0;
            let a = if n < a0 {
                0.01
            } else if n <= a0 + 6 {
                0.05 * (1.6f32).powi(i32::try_from(n - a0).unwrap() * 2)
            } else {
                0.05 * (1.6f32).powi(12)
            };
            *s = [a; 32];
        }
        out.push(sub);
    }
    out
}

fn info(k: u8, j0: usize) -> AttackInfo {
    let mut d = Detector::new();
    d.set_gate_back(k);
    let mut got = AttackInfo::NONE;
    for (g, sub) in ramp(j0).iter().enumerate() {
        if let Some(a) = d.granule(sub) {
            if g == 4 {
                got = a; // granule 3's final info
            }
        }
    }
    got
}

/// The onset stays where the flux peaks; only the gate's anchor moves back (at most `k`
/// slots, never before the first candidate), and the pre window loses the attack's rise.
#[test]
fn s112_anchor() {
    let j0 = 4;
    let off = info(0, j0);
    let on = off.onset.expect("an onset");
    assert!(on > 9, "{off:?}"); // refined well after the first candidate
    assert_eq!(off.anchor, on);
    let k2 = info(2, j0);
    assert_eq!((k2.onset, k2.anchor), (Some(on), on - 2));
    let k8 = info(8, j0);
    assert_eq!(k8.onset, Some(on));
    assert!(k8.anchor < on && k8.anchor <= on - 2, "{k8:?}");
    assert!(k8.gate_pre < 0.5 * off.gate_pre, "{k8:?} {off:?}");
    // Same score inputs.
    assert_eq!((k8.r, k8.phi), (off.r, off.phi));
}

/// `k = 0` keeps the default bytes.
#[test]
fn s112_off_is_default() {
    let mut c = EncoderConfig::cbr(44_100, 2, 192);
    c.info_tag = InfoTagMode::None;
    let pcm: Vec<f32> = (0..2 * 44_100usize)
        .map(|n| {
            let x = f32::from(u16::try_from(n % 60_000).unwrap()) * 0.37;
            let amp = if (n / 2) % 11_025 < 300 { 0.5 } else { 0.001 };
            amp * x.sin()
        })
        .collect();
    let run = |k: Option<u8>| {
        let mut e = Encoder::new(c).unwrap();
        if let Some(k) = k {
            e.set_gate_anchor(k, false).unwrap();
        }
        let mut out = Vec::new();
        e.push(&pcm).unwrap();
        e.flush().unwrap();
        e.drain_into(&mut out);
        out
    };
    assert_eq!(run(None), run(Some(0)));
    assert!(Encoder::new(c).unwrap().set_gate_anchor(9, false).is_err());
}
