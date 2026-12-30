//! S-111 (design 11 §7.2.2, C115 W1): window gains from the attack edge window on —
//! engineering-sample tests.

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::rate::{self, Init, Layout, MAX_BANDS};
use crate::{Encoder, EncoderConfig, InfoTagMode, RateMode};
use sori_mp3_core::BlockType;

/// A SHORT granule's coefficients with window energies `amp[w]²` (interleaved order).
fn granule(amp: [f32; 3]) -> [f32; 576] {
    let mut x = [0.0f32; 576];
    for sb in 0..32 {
        for w in 0..3 {
            for j in 0..6 {
                x[18 * sb + 6 * w + j] = amp[w];
            }
        }
    }
    x
}

/// The edge is the first window more than `E` dB above the one before; the windows before it
/// lose their gains, the others keep 11 §7.2's.
#[test]
fn s111_edge_gains() {
    // w0 −60 dB, w1 −24 dB, w2 0 dB: 11 §7.2 gives w0 and w1 gains; the edge (E 20) is w1.
    let x = granule([1e-3, 0.063, 1.0]);
    let base = rate::subblock_gains(&x);
    assert!(base[0] > 0 && base[1] > 0 && base[2] == 0, "{base:?}");
    let (g, e) = rate::edge_gains(&x, 20, 0);
    assert_eq!((e, g), (1, [0, base[1], 0]));
    // E 30: w1 is 36 dB above w0 → still w1; E 40: no window rises 40 dB over the one before.
    assert_eq!(rate::edge_gains(&x, 30, 0).1, 1);
    let (g, e) = rate::edge_gains(&x, 40, 0);
    assert_eq!((e, g), (0, base));
    // The loudest window first: no edge.
    let y = granule([1.0, 0.1, 0.01]);
    assert_eq!(rate::edge_gains(&y, 6, 0), (rate::subblock_gains(&y), 0));
}

/// The closed-form start keeps `sf = 0` before the edge only.
#[test]
fn s111_edge_sf() {
    let mut lay = Layout::new(0, BlockType::Short, [0; 3]);
    let start = Init {
        gg0: 170,
        scale: false,
        sf: [4; MAX_BANDS],
        zero: [false; MAX_BANDS],
        e_star: [0; MAX_BANDS],
    };
    let mut x = start;
    assert!(!rate::edge_sf(&lay, &mut x));
    lay.pre_edge = 0b011;
    assert!(rate::edge_sf(&lay, &mut x));
    for b in 0..lay.sf_bands() {
        assert_eq!(x.sf[b], if b % 3 < 2 { 0 } else { 4 }, "band {b}");
    }
    let mut long = Layout::long(0);
    long.pre_edge = 0b011;
    let mut y = start;
    assert!(!rate::edge_sf(&long, &mut y));
}

/// Stereo 44.1 kHz: a quiet bed with a loud click every 0.25 s, the click a few samples late
/// so that it lands in a granule's later windows.
fn clicks(secs: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * 44_100 * secs);
    for n in 0..44_100 * secs {
        let p = (n + 400) % 11_025;
        let click = if p < 200 { 0.8 * rng.gauss() } else { 0.0 };
        let a = 0.0005 * rng.gauss() + click;
        out.push(a);
        out.push(0.7 * a + 0.0003 * rng.gauss());
    }
    out
}

fn enc(c: EncoderConfig, pcm: &[f32], f: impl FnOnce(&mut Encoder)) -> Vec<u8> {
    let mut e = Encoder::new(c).unwrap();
    f(&mut e);
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    out
}

/// W1 CBR only: VBR and ABR keep the default bytes; on CBR it equals [`Encoder::set_edge_window`]
/// and changes the stream.
#[test]
fn s111_cbr_only() {
    let pcm = clicks(2, 0x1110);
    let mut cbr = EncoderConfig::cbr(44_100, 2, 192);
    cbr.info_tag = InfoTagMode::None;
    let mut vbr = cbr;
    vbr.mode = RateMode::Vbr { quality: 2 };
    let mut abr = cbr;
    abr.mode = RateMode::Abr { kbps: 160 };
    for c in [vbr, abr] {
        assert_eq!(
            enc(c, &pcm, |_| {}),
            enc(c, &pcm, |e| {
                e.set_edge_window_cbr(Some(6)).unwrap();
            })
        );
    }
    let a = enc(cbr, &pcm, |e| {
        e.set_edge_window(Some(6)).unwrap();
    });
    let b = enc(cbr, &pcm, |e| {
        e.set_edge_window_cbr(Some(6)).unwrap();
    });
    assert_eq!(a, b);
    assert_ne!(a, enc(cbr, &pcm, |_| {}));
    assert!(Encoder::new(cbr).unwrap().set_edge_window(Some(0)).is_err());
}
