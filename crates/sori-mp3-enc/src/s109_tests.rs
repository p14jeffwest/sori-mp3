//! S-109 (design 11 §7.3.1, C114): SHORT units at `scalefac_scale = 0` — engineering-sample
//! tests.

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::rate::{self, Init, Layout, MAX_BANDS};
use crate::{Encoder, EncoderConfig, InfoTagMode, RateMode};
use sori_mp3_core::BlockType;

/// Stereo 44.1 kHz: a quiet bed with a loud click every 0.25 s (SHORT runs).
fn clicks(secs: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for n in 0..44_100 * secs {
        let click = if n % 11_025 < 200 {
            0.8 * rng.gauss()
        } else {
            0.0
        };
        let a = 0.002 * rng.gauss() + click;
        out.push(a);
        out.push(0.7 * a + 0.001 * rng.gauss());
    }
    out
}

fn run(c: EncoderConfig, pcm: &[f32], f: impl FnOnce(&mut Encoder)) -> (Vec<u8>, [u64; 4]) {
    let mut e = Encoder::new(c).unwrap();
    f(&mut e);
    e.set_short_census(true);
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    (out, e.short_census().unwrap())
}

fn cfg(kbps: u16, vbr: bool) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, kbps);
    if vbr {
        c.mode = RateMode::Vbr { quality: 2 };
    }
    c.info_tag = InfoTagMode::None;
    // Task E-96: these knobs are measured against the default before the QC bundle.
    c.overrides.no_c320_qc = true;
    c
}

/// The re-expression: a scale-1 SHORT start becomes scale 0 with `sf ← min(2·sf, SFMAX)`;
/// long units, scale-0 starts and the knob off are left alone; `keep:T` leaves a start that
/// would clip `T` or more bands.
#[test]
fn s109_restate() {
    let mut lay = Layout::new(0, BlockType::Short, [0, 1, 0]);
    let mut sf = [0u8; MAX_BANDS];
    sf[0] = 3; // sfb 0 (SFMAX 15): 6
    sf[1] = 9; // sfb 0 window 1: 18 → 15
    sf[30] = 5; // sfb 10 (SFMAX 7): 10 → 7
    let start = Init {
        gg0: 180,
        scale: true,
        sf,
        zero: [false; MAX_BANDS],
        e_star: [0; MAX_BANDS],
    };
    let mut x = start;
    assert!(!rate::short_scale0(&lay, &mut x)); // knob off
    assert_eq!(x, start);
    lay.short_scale0 = true;
    // Round 2 `keep:T`: two bands would clip (sf 9 → 18 > 15, sf 5 → 10 > 7).
    lay.short_scale0_keep = 2;
    assert!(!rate::short_scale0(&lay, &mut x));
    assert_eq!(x, start);
    lay.short_scale0_keep = 3;
    assert!(rate::short_scale0(&lay, &mut x));
    assert_eq!((x.scale, x.sf[1]), (false, 15));
    x = start;
    lay.short_scale0_keep = 0;
    assert!(rate::short_scale0(&lay, &mut x));
    assert!(!x.scale);
    assert_eq!((x.gg0, x.sf[0], x.sf[1], x.sf[30]), (180, 6, 15, 7));
    assert!(!rate::short_scale0(&lay, &mut x)); // already scale 0
    let mut long = Layout::long(0);
    long.short_scale0 = true;
    let mut y = start;
    assert!(!rate::short_scale0(&long, &mut y));
    assert_eq!(y, start);
}

/// C114 off: the census does not change the bytes; on: no SHORT unit codes scale 1 (CBR 128,
/// CBR 320 and V2), the SHORT units are the same in number, and the default uses scale 1
/// somewhere (the test signal reaches the knob).
#[test]
fn s109_no_scale1() {
    let pcm = clicks(2, 0x1090);
    let mut seen = 0;
    for (kbps, vbr) in [(128, false), (320, false), (128, true)] {
        let mut e = Encoder::new(cfg(kbps, vbr)).unwrap();
        let mut plain = Vec::new();
        e.push(&pcm).unwrap();
        e.flush().unwrap();
        e.drain_into(&mut plain);
        let (a, ca) = run(cfg(kbps, vbr), &pcm, |_| {});
        assert_eq!(a, plain);
        let (b, cb) = run(cfg(kbps, vbr), &pcm, |e| e.set_short_scale0(true).unwrap());
        assert!(cb[0] > 0 && cb[0] == ca[0], "{kbps} {vbr}: {ca:?} {cb:?}");
        assert_eq!(cb[2], 0, "{kbps} {vbr}");
        seen += ca[2];
        if ca[2] > 0 {
            assert_ne!(a, b);
        }
    }
    assert!(seen > 0);
}

/// S-110 (D-0540): C114 (with the window-gain cap) on CBR only — a VBR or ABR stream keeps
/// the default bytes, a CBR stream is the same as [`Encoder::set_short_scale0`] +
/// [`Encoder::set_sbg_cap`].
#[test]
fn s110_cbr_only() {
    let pcm = clicks(2, 0x1100);
    let mut abr = cfg(128, false);
    abr.mode = RateMode::Abr { kbps: 160 };
    for c in [cfg(128, true), abr] {
        let (a, _) = run(c, &pcm, |_| {});
        let (b, _) = run(c, &pcm, |e| {
            e.set_short_scale0_cbr(None).unwrap();
        });
        assert_eq!(a, b);
        let (b, _) = run(c, &pcm, |e| {
            e.set_short_scale0_cbr(Some(0)).unwrap();
        });
        assert_eq!(a, b);
    }
    let (a, _) = run(cfg(192, false), &pcm, |e| e.set_short_scale0(true).unwrap());
    let (b, cb) = run(cfg(192, false), &pcm, |e| {
        e.set_short_scale0_cbr(None).unwrap();
    });
    assert_eq!(a, b);
    assert_eq!(cb[2], 0);
    let (a, _) = run(cfg(192, false), &pcm, |e| {
        e.set_short_scale0(true).unwrap();
        e.set_sbg_cap(0).unwrap();
    });
    let (b, cb) = run(cfg(192, false), &pcm, |e| {
        e.set_short_scale0_cbr(Some(0)).unwrap();
    });
    assert_eq!(a, b);
    assert_eq!(cb[1], 0);
}
