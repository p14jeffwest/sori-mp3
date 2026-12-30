//! S-119 (design 09 §6.13.6): E1 — C39 only on steady long granules — engineering-sample tests.

use crate::encoder::e1_steady;
use sori_mp3_core::BlockType::{Normal, Short, Start, Stop};

#[test]
fn s119_steady() {
    assert!(e1_steady(Normal, Normal, Some(Normal)));
    assert!(
        e1_steady(Normal, Normal, None),
        "an undecided next counts as NORM"
    );
    assert!(!e1_steady(Normal, Normal, Some(Start)), "before START");
    assert!(!e1_steady(Normal, Normal, Some(Short)));
    assert!(!e1_steady(Stop, Normal, Some(Normal)), "after STOP");
    assert!(!e1_steady(Short, Normal, None));
    for b in [Start, Short, Stop] {
        assert!(!e1_steady(Normal, b, Some(Normal)), "{b:?} itself");
    }
}
