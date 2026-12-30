//! S-116 (design 11 §3.4, C118): a late onset asks the next block — engineering-sample tests.

use crate::attack::AttackInfo;
use crate::blocks::{pre_gate_low_of_db, BlockDecider, Gates, GreedyDecider};

/// An attack at slot `j` that passes every gate.
fn attack(j: u8) -> AttackInfo {
    AttackInfo {
        onset: Some(j),
        r: 1000.0,
        phi: 1000.0,
        anchor: j,
        gate_post: 100.0,
        gate_pre: 1.0,
        onset_gate: [100.0, 1.0, 0.0, 0.0],
        ..AttackInfo::NONE
    }
}

fn decider(late: Option<u8>) -> GreedyDecider {
    let mut d = GreedyDecider::with(
        2,
        Gates {
            pre_gate: pre_gate_low_of_db(15),
            ..Gates::DEFAULT
        },
    );
    if let Some(l) = late {
        d.set_late_next(l);
    }
    d
}

/// (att, need) of granule b, then need of granule b + 1 (no attack there).
fn run(late: Option<u8>, j: u8) -> (bool, bool, bool) {
    let mut d = decider(late);
    let t = d.gated(&[attack(j), AttackInfo::NONE], [0.0, 0.0])[0];
    let n = d.gated(&[AttackInfo::NONE, AttackInfo::NONE], [0.0, 0.0])[0];
    (t.att, t.need, n.need)
}

#[test]
fn s116_late_next() {
    assert_eq!(
        run(None, 17),
        (true, true, true),
        "off: own block and the spill"
    );
    assert_eq!(
        run(Some(14), 13),
        (true, true, true),
        "slot 13 < 14: own block"
    );
    assert_eq!(
        run(Some(14), 14),
        (true, false, true),
        "slot 14: only the next block"
    );
    assert_eq!(
        run(Some(12), 17),
        (true, false, true),
        "slot 17: only the next block"
    );
    assert_eq!(
        run(Some(12), 2),
        (true, true, false),
        "early onset: own block, no spill"
    );
}
