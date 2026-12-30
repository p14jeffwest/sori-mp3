//! S-118 (design 10 §4.10): X2 — the frame split by need — engineering-sample tests.

use crate::encoder::x2_shares;

/// `r_u = (8 − α)·mean + α·N_u`, at least 1; α 8 is the need alone.
#[test]
fn s118_shares() {
    let n = [100, 300, 200, 200];
    assert_eq!(x2_shares(n, 8, 4), [800, 2400, 1600, 1600]);
    // mean 200: α 4 → 4·200 + 4·N
    assert_eq!(x2_shares(n, 4, 4), [1200, 2000, 1600, 1600]);
    // two units (the granule form): mean 150
    assert_eq!(x2_shares([100, 200, 0, 0], 2, 2), [1100, 1300, 0, 0]);
    assert_eq!(x2_shares([0, 0, 0, 0], 8, 2), [1, 1, 0, 0]);
}
