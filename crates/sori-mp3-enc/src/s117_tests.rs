//! S-117 (design 11 §2.6.15): M1·M2 extra (b2) pre windows — engineering-sample tests.

use crate::attack::{Detector, DetectorConfig};
use alloc::vec;
use alloc::vec::Vec;

fn det(mask: u8) -> Detector {
    let mut d = Detector::with(DetectorConfig {
        gate_slots: (12, 14, 4),
        ..DetectorConfig::DEFAULT
    });
    d.set_pre_alt(mask);
    d
}

/// The windows of an onset at slot 15 of the granule starting at slot 180 (anchor 195):
/// default pre `[179, 191)`; M1 = the head of the block's window `[162, 174)`; M2 = the
/// default moved back by 6, `[173, 185)`.
#[test]
fn s117_pre_windows() {
    let w = |m| det(m).pre_alt_windows(180, 195).collect::<Vec<_>>();
    assert_eq!(w(0), vec![]);
    assert_eq!(w(1), vec![(162, 174)]);
    assert_eq!(w(2), vec![(173, 185)]);
    assert_eq!(w(3), vec![(162, 174), (173, 185)]);
    // An onset at slot 0: M1 is cut at o − D = 176, M2 is [158, 170).
    assert_eq!(
        det(3).pre_alt_windows(180, 180).collect::<Vec<_>>(),
        vec![(162, 174), (158, 170)]
    );
    // Onset 2 slots into the stream: M1 would end before it starts — left out.
    assert_eq!(det(1).pre_alt_windows(0, 2).count(), 0);
}
