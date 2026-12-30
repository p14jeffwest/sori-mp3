//! S-115 (design 11 §2.6.14, C117): the C116 anchor guard — engineering-sample tests.

use crate::attack::AttackInfo;
use crate::blocks::{pre_gate_low_of_db, BlockDecider, Gates, GreedyDecider};

/// An attack at slot `j` that the C116 anchor lets through (ratio 100) but the gate at the
/// onset itself stops (ratio 2).
fn anchored(j: u8) -> AttackInfo {
    AttackInfo {
        onset: Some(j),
        r: 1000.0,
        phi: 1000.0,
        anchor: j.saturating_sub(4),
        gate_post: 100.0,
        gate_pre: 1.0,
        onset_gate: [2.0, 1.0, 0.0, 0.0],
        ..AttackInfo::NONE
    }
}

fn decider(guard: Option<u8>) -> GreedyDecider {
    let mut d = GreedyDecider::with(
        2,
        Gates {
            pre_gate: pre_gate_low_of_db(15),
            ..Gates::DEFAULT
        },
    );
    if let Some(l) = guard {
        d.set_anchor_guard(l);
    }
    d
}

fn att(d: &mut GreedyDecider, a: AttackInfo) -> bool {
    d.gated(&[a, AttackInfo::NONE], [0.0, 0.0])[0].att
}

/// Off: the anchor decides. On: after a SHORT block (the attack's tail) or at a late onset
/// the gate reads the onset itself; an early onset after a long block keeps the anchor.
#[test]
fn s115_anchor_guard() {
    let mut off = decider(None);
    off.push_need(true);
    assert!(att(&mut off, anchored(4)), "off: anchor passes");

    let mut tail = decider(Some(18));
    tail.push_need(false);
    assert!(
        att(&mut tail, anchored(4)),
        "long before, early onset: anchor"
    );
    tail.push_need(true);
    assert!(
        !att(&mut tail, anchored(4)),
        "after SHORT: onset gate stops it"
    );
    tail.push_need(false); // pending STOP
    assert!(att(&mut tail, anchored(17)), "L 18: no late test");

    let mut late = decider(Some(15));
    late.push_need(false);
    assert!(att(&mut late, anchored(14)), "slot 14 < 15: anchor");
    assert!(!att(&mut late, anchored(15)), "slot 15 ≥ 15: onset gate");

    // Without C116 the two gates are the same sums: the guard changes nothing.
    let mut same = decider(Some(12));
    same.push_need(true);
    let plain = AttackInfo {
        onset_gate: [100.0, 1.0, 0.0, 0.0],
        ..anchored(16)
    };
    assert!(att(&mut same, plain));
}
