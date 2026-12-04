//! Task E-62 (C65, D-0368 ②·D-0369): the ABR 128 row's M/S correlation rule — the
//! `ms_corr` column of `ABR_SEG_FILL` (T-164 A `x:10:10`) reaches `Config::ms_corr` on the
//! row's streams only, both builds; one off switch `no_abr_ms_corr`.

use crate::stereo::{CorrMeasure, MsCorr};
use crate::stream::{abr_seg_fill, RateTable, ABR128_MS_CORR, ABR_SEG_FILL};
use crate::{EncoderConfig, RateMode};

const X10: MsCorr = MsCorr {
    measure: CorrMeasure::Joint,
    t: 10,
    h: 10,
    k: 1,
};

fn cfg(fs: u32, ch: u8, mode: RateMode) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = mode;
    c
}

fn rule(c: &EncoderConfig) -> Option<MsCorr> {
    c.validate()
        .unwrap_or_else(|e| panic!("{:?} {:?}: {e:?}", c.mode, c.preset))
        .ms_corr
}

const fn abr(kbps: u16) -> RateMode {
    RateMode::Abr { kbps }
}

/// The one table: the 128 row holds `x:10:10`, the other rows nothing.
#[test]
fn e62_table_column() {
    assert_eq!(ABR128_MS_CORR, X10);
    for r in ABR_SEG_FILL {
        let want = if r.rate == 128 { Some(X10) } else { None };
        assert_eq!(r.ms_corr, want, "{}", r.rate);
    }
    assert_eq!(abr_seg_fill(128).unwrap().ms_corr, Some(X10));
}

/// The 128 row's streams (`N` 113 ..= 144, 44.1/48 kHz, mono and stereo) carry the rule; the
/// other ABR rows, CBR 128 and VBR do not.
#[test]
fn e62_rule_reaches_the_row_only() {
    for fs in [44_100u32, 48_000] {
        for ch in [1u8, 2] {
            for n in [113u16, 128, 144] {
                assert_eq!(rule(&cfg(fs, ch, abr(n))), Some(X10), "{fs} {ch} ABR {n}");
            }
            for n in [80u16, 96, 112, 145, 160, 192, 224, 256] {
                assert_eq!(rule(&cfg(fs, ch, abr(n))), None, "{fs} {ch} ABR {n}");
            }
            for m in [RateMode::Cbr { kbps: 128 }, RateMode::Vbr { quality: 2 }] {
                // E-73: CBR 128 has its own row (`CBR_MS_CORR`, `e73_tests`) — off here.
                let mut c = cfg(fs, ch, m);
                c.overrides.no_cbr_ms_corr = true;
                assert_eq!(rule(&c), None, "{fs} {ch} {m:?}");
            }
        }
    }
}

/// The off switch, `RateTable::Off` and the other ABR switches (`Fast` refuses ABR).
#[test]
fn e62_switches_and_scope() {
    let mut c = cfg(44_100, 2, abr(128));
    c.overrides.no_abr_ms_corr = true;
    assert_eq!(rule(&c), None, "no_abr_ms_corr");
    let mut c = cfg(44_100, 2, abr(128));
    c.overrides.rate_table = RateTable::Off;
    assert_eq!(rule(&c), None, "RateTable::Off");
    // E-50's switch leaves the rule alone (its own switch, as the task asks).
    let mut c = cfg(48_000, 2, abr(128));
    c.overrides.no_abr_d2_128_160 = true;
    assert_eq!(rule(&c), Some(X10), "no_abr_d2_128_160");
    // A native 32 kHz input (no segment) takes nothing.
    assert_eq!(rule(&cfg(32_000, 2, abr(128))), None, "32 kHz");
}
