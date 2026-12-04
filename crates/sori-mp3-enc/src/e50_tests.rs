//! Task E-50 (C51, D-0322 ②): the ABR 128·160 rows of `ABR_SEG_FILL` — T-146 `d2` =
//! inheritance + w4 + G2 `abr_guard_short = 2` on ABR `N` with `inherit_kbps(N)` ∈
//! {128, 160} (113 ..= 176), the E-42 streams, both builds; one off switch.

use crate::abr::AbrKnobs;
use crate::stream::{abr_seg_fill, RateTable, ABR_SEG_FILL, ABR_W4_KNOBS};
use crate::{Overrides, Preset, RateMode};

/// (inheritance, knobs, G2 `d`) after the rate table.
fn fill(n: u16, fs: u32, ch: u8, resampled: bool, o: Overrides) -> (bool, AbrKnobs, u8) {
    let f = o.with_rate_table(
        Preset::Normal,
        RateMode::Abr { kbps: n },
        fs,
        ch,
        resampled,
        true,
    );
    (f.abr_inherit_segment, f.abr_knobs, f.abr_guard_short)
}

const D2: (bool, AbrKnobs, u8) = (true, ABR_W4_KNOBS, 2);
const W4: (bool, AbrKnobs, u8) = (true, ABR_W4_KNOBS, 0);
const OFF: (bool, AbrKnobs, u8) = (false, AbrKnobs::DEFAULT, 0);

/// The one table: 96·192 = E-42 (no G2), 128·160 = `d2`; nothing at 256.
#[test]
fn e50_table() {
    assert_eq!(ABR_SEG_FILL.len(), 4);
    for (rate, d) in [(96u16, 0u8), (128, 2), (160, 2), (192, 0)] {
        let r = abr_seg_fill(rate).unwrap();
        assert!(r.inherit && r.w4, "{rate}");
        assert_eq!(r.guard_short, d, "{rate}");
    }
    assert_eq!(abr_seg_fill(256), None);
}

/// 113 ..= 176 take `d2`; the neighbours keep their rows (E-42 w4 at 112·177, nothing at
/// 225); 44.1/48 kHz, mono and stereo.
#[test]
fn e50_segment_and_boundaries() {
    let d = Overrides::DEFAULT;
    for fs in [44_100u32, 48_000] {
        for ch in [1u8, 2] {
            for n in [113u16, 128, 144, 145, 160, 176] {
                assert_eq!(fill(n, fs, ch, false, d), D2, "{fs} {ch} ABR {n}");
            }
            for n in [96u16, 112, 177, 192, 224] {
                assert_eq!(fill(n, fs, ch, false, d), W4, "{fs} {ch} ABR {n}");
            }
            for n in [225u16, 256, 320] {
                assert_eq!(fill(n, fs, ch, false, d), OFF, "{fs} {ch} ABR {n}");
            }
        }
    }
}

/// A native 32 kHz stream, the LSF streams, `Fast` and `RateTable::Off` fill nothing.
#[test]
fn e50_scope() {
    let d = Overrides::DEFAULT;
    assert_eq!(fill(128, 32_000, 2, false, d), OFF, "native 32 kHz");
    assert_eq!(fill(160, 24_000, 1, true, d), OFF, "LSF");
    let f = d.with_rate_table(
        Preset::Fast,
        RateMode::Abr { kbps: 128 },
        44_100,
        2,
        false,
        true,
    );
    assert_eq!(f.abr_guard_short, 0, "Fast");
    let mut off = d;
    off.rate_table = RateTable::Off;
    assert_eq!(fill(160, 44_100, 2, false, off), OFF, "RateTable::Off");
}

/// `no_abr_d2_128_160` turns the whole 128·160 row off and leaves 96·192 alone; E-42's two
/// switches leave 128·160 alone.
#[test]
fn e50_switches() {
    let mut o = Overrides::DEFAULT;
    o.no_abr_d2_128_160 = true;
    assert_eq!(fill(128, 44_100, 2, false, o), OFF);
    assert_eq!(fill(160, 48_000, 1, false, o), OFF);
    assert_eq!(fill(192, 44_100, 2, false, o), W4);
    let mut o = Overrides::DEFAULT;
    o.no_abr_inherit = true;
    o.no_abr_w4 = true;
    assert_eq!(fill(128, 44_100, 2, false, o), D2);
    assert_eq!(fill(96, 44_100, 1, false, o), OFF);
}
