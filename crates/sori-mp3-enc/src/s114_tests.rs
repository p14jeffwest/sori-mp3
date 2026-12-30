//! S-114 (design 11 §7.3.1): the C114 guard — engineering-sample tests.

use crate::rate::{self, Init, Layout, MAX_BANDS};
use sori_mp3_core::BlockType;

fn start(sf: &[(usize, u8)]) -> Init {
    let mut s = [0u8; MAX_BANDS];
    for &(b, v) in sf {
        s[b] = v;
    }
    Init {
        gg0: 170,
        scale: true,
        sf: s,
        zero: [false; MAX_BANDS],
        e_star: [0; MAX_BANDS],
    }
}

/// A start clipped by a few steps keeps scale 1; one not clipped, or clipped by more than
/// `G` (a range saturated at scale 1 too), is re-expressed.
#[test]
fn s114_guard() {
    let mut lay = Layout::new(0, BlockType::Short, [0; 3]);
    lay.short_scale0 = true;
    lay.short_scale0_guard = 5;
    // sfb 7 window 0 (band 21, SFMAX 7): sf 5 → 10, short by 3 ≤ 5: kept.
    let mut x = start(&[(21, 5), (0, 3)]);
    assert!(!rate::short_scale0(&lay, &mut x));
    assert!(x.scale);
    // sfb 0 (SFMAX 15): sf 11 → 22, short by 7 > 5: re-expressed.
    let mut y = start(&[(0, 11), (21, 5)]);
    assert!(rate::short_scale0(&lay, &mut y));
    assert_eq!((y.scale, y.sf[0], y.sf[21]), (false, 15, 7));
    // No band clipped: re-expressed as before.
    let mut z = start(&[(0, 3), (21, 3)]);
    assert!(rate::short_scale0(&lay, &mut z));
    assert_eq!((z.sf[0], z.sf[21]), (6, 6));
    // Guard off: the clipped-by-3 start is re-expressed.
    lay.short_scale0_guard = 0;
    let mut w = start(&[(21, 5)]);
    assert!(rate::short_scale0(&lay, &mut w));
}
