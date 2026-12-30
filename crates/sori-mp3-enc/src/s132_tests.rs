//! S-132 (design 14 §2.4.28): the side-energy M/S split — tests.

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::s132::{phi_permille, s_budget, shares, start_line, S_FLOOR};
use crate::{Encoder, EncoderConfig, InfoTagMode};

/// Two seconds of a centred tone with a little side noise and a few wide bursts (M/S frames,
/// long and SHORT granules, small and large S shares).
fn signal() -> Vec<f32> {
    let mut rng = Rng(29);
    let mut out = Vec::with_capacity(2 * 48_000 * 2);
    for n in 0..48_000 * 2 {
        #[allow(clippy::cast_precision_loss)]
        let t = n as f32 / 48_000.0;
        let w = 2.0 * core::f32::consts::PI * t;
        let m = 0.2 * (w * 523.0).sin() + 0.05 * (w * 2_700.0).sin() + 0.02 * rng.gauss();
        let wide = if n % 24_000 < 2_000 { 0.4 } else { 0.01 };
        let s = wide * rng.gauss();
        out.push(m + s);
        out.push(m - s);
    }
    out
}

fn run(split: Option<(u16, u16)>) -> (Vec<u8>, [u64; 4]) {
    let mut c = EncoderConfig::cbr(48_000, 2, 320);
    c.info_tag = InfoTagMode::None;
    // Task E-97: the knobs on the default before `s40` (as measured).
    c.overrides.no_c320_s40 = true;
    let mut e = Encoder::new(c).unwrap();
    if let Some((a, c)) = split {
        e.set_side_split(a, c).unwrap();
    }
    let mut out = Vec::new();
    e.push(&signal()).unwrap();
    assert!(e.set_side_split(400, 580).is_err(), "after push");
    e.flush().unwrap();
    e.drain_into(&mut out);
    (out, e.side_split_stats())
}

#[test]
fn s132_rule_constants() {
    // a = 0: equal shares
    assert_eq!(phi_permille(1.0, 0.0, 0, 580), 0);
    assert_eq!(shares(1500, 0, 9000), (1500, 1500));
    // r = 0: φ = a; r ≥ c: φ = 0
    assert_eq!(phi_permille(1.0, 0.0, 400, 580), 400);
    assert_eq!(phi_permille(0.42, 0.58, 400, 580), 0);
    assert_eq!(phi_permille(0.1, 0.9, 400, 580), 0);
    // r = c/2: φ = a/2
    assert_eq!(phi_permille(0.71, 0.29, 400, 580), 200);
    // S keeps 125 bits, no unit over 4095
    for b in [0, 60, 125, 126, 400, 2000, 4095] {
        for phi in [0, 300, 400, 1000] {
            let (m, s) = shares(b, phi, 20_000);
            assert!(s >= b.min(S_FLOOR), "b {b} φ {phi}: S {s}");
            assert!(m <= 4095 && s_budget(s, 20_000) <= 4095);
        }
    }
    assert_eq!(shares(3500, 400, 20_000).0, 4095);
    assert_eq!(shares(1000, 400, 1200), (1200, 600));
    // the first counted band starts at 470 Hz or above (long 48 kHz: sfb 3 at line 12 = 500 Hz)
    assert_eq!(start_line(2, 48_000, false), 12);
    assert_eq!(start_line(2, 48_000, true), 3 * 4);
}

/// Off: nothing counted. a = 0: every M/S granule split equally (nothing moved). On: the
/// stream decodes without a concealed frame, every unit ≤ 4095 bits, and bits move.
#[test]
fn s132_split_stream() {
    let (plain, z) = run(None);
    assert_eq!(z, [0; 4]);
    let (_, eq) = run(Some((0, 580)));
    assert!(eq[0] > 0);
    assert_eq!((eq[1], eq[2], eq[3]), (0, 0, 0));
    let (with, st) = run(Some((400, 580)));
    assert!(st[0] > 0 && st[2] > 0 && st[3] > 0, "{st:?}");
    assert_eq!(plain.len(), with.len());
    assert_ne!(plain, with);
    let d =
        sori_mp3_dec::stream::decode_all(&with, sori_mp3_dec::stream::DecoderOptions::default());
    assert!(d.flags.iter().all(|(_, f)| !f.concealed), "concealed frame");
    assert!(d.audio_frames > 0);
}
