//! S-113 (design 11 §7.2.3, G1): W1's depth threshold — engineering-sample tests.

use crate::rate;

/// A SHORT granule's coefficients with window amplitudes `amp[w]` (interleaved order).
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

/// A near-silent window before the edge is zeroed at any depth; a hit's leading edge (only
/// 20 dB below the body) keeps its gains once `D` exceeds that.
#[test]
fn s113_depth() {
    // w0 −60 dB under the body: zeroed for D 0·35·40.
    let quiet = granule([1e-3, 0.063, 1.0]);
    for d in [0, 35, 40] {
        let (g, m) = rate::edge_gains(&quiet, 20, d);
        assert_eq!((m, g[0]), (0b001, 0), "D {d}");
    }
    // w0 −20 dB under the body, w1 the body: edge w1 for E 12; D 0 zeroes w0, D 35 keeps it.
    let hit = granule([0.1, 1.0, 1.0]);
    let base = rate::subblock_gains(&hit);
    assert!(base[0] > 0, "{base:?}");
    assert_eq!(
        rate::edge_gains(&hit, 12, 0),
        ([0, base[1], base[2]], 0b001)
    );
    assert_eq!(rate::edge_gains(&hit, 12, 35), (base, 0));
    // D 15: −20 dB is deeper than 15 → zeroed again.
    assert_eq!(rate::edge_gains(&hit, 12, 15).1, 0b001);
}
