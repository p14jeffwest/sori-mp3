//! Task E-46 (D-0316 ②): E-42's ABR 96·192 segment narrowed to `N ≥ 96` — T-141's side
//! verdict 'narrow' for ABR 80·88 stereo and mono 64. Below 96 neither the inheritance nor
//! w4 is filled (the pre-E-42 path); from 96 up the segment is E-42's.

use crate::abr::{inherit_kbps, AbrKnobs};
use crate::stream::{ABR_W4_KNOBS, ABR_W4_MIN_KBPS};
use crate::{Overrides, Preset, RateMode};

fn abr_fill(n: u16, fs: u32, ch: u8, resampled: bool) -> (bool, AbrKnobs) {
    let f = Overrides::DEFAULT.with_rate_table(
        Preset::Normal,
        RateMode::Abr { kbps: n },
        fs,
        ch,
        resampled,
        true,
    );
    (f.abr_inherit_segment, f.abr_knobs)
}

const ON: (bool, AbrKnobs) = (true, ABR_W4_KNOBS);
const OFF: (bool, AbrKnobs) = (false, AbrKnobs::DEFAULT);

/// The floor is 96, and every `N` below it still maps to the 96 row (the narrowing is the
/// `N ≥ 96` term, not a change of `inherit_kbps`).
#[test]
fn e46_floor_is_96() {
    assert_eq!(ABR_W4_MIN_KBPS, 96);
    for n in [8u16, 32, 64, 80, 88, 95] {
        assert_eq!(inherit_kbps(n), 96, "ABR {n}");
    }
}

/// The boundary 88 | 96 on every measured stream: 44.1/48 kHz mono and stereo, and the
/// default output rate's 32 kHz stream (stereo from 44.1/48 kHz).
#[test]
fn e46_boundary_88_96() {
    for fs in [44_100u32, 48_000] {
        for ch in [1u8, 2] {
            for n in [64u16, 80, 88, 95] {
                assert_eq!(abr_fill(n, fs, ch, false), OFF, "{fs} {ch} ABR {n}");
            }
            for n in [96u16, 104, 112] {
                assert_eq!(abr_fill(n, fs, ch, false), ON, "{fs} {ch} ABR {n}");
            }
        }
    }
    for n in [80u16, 88, 95] {
        assert_eq!(abr_fill(n, 32_000, 2, true), OFF, "s32 ABR {n}");
    }
    for n in [96u16, 100, 111] {
        assert_eq!(abr_fill(n, 32_000, 2, true), ON, "s32 ABR {n}");
    }
}
