//! Task E-73 (C65, D-0396): the CBR 128 row of `CBR_MS_CORR` (T-171 Ⓕ — `x:20:10`, guard
//! `short,trans,near`, diffuse `sfm ≥ 0.139`) reaches `Config::{ms_corr, ms_guard,
//! ms_diffuse}` on the row's streams only, both builds; one off switch `no_cbr_ms_corr`.

use crate::stereo::diffuse::{Guard, Term};
use crate::stereo::{ms_guard, CorrMeasure, MsCorr};
use crate::stream::{cbr_ms_corr, RateTable, CBR_MS_CORR};
use crate::{EncoderConfig, MsStereo, Preset, RateMode, StereoMode};

const X20: MsCorr = MsCorr {
    measure: CorrMeasure::Joint,
    t: 20,
    h: 10,
    k: 1,
};
const GBLK: u8 = ms_guard::SHORT | ms_guard::TRANS | ms_guard::NEAR;

fn cfg(fs: u32, ch: u8, mode: RateMode) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = mode;
    c
}

/// `(rule, guard, diffuse)` of the validated configuration.
fn row(c: &EncoderConfig) -> (Option<MsCorr>, u8, Option<Guard>) {
    let v = c
        .validate()
        .unwrap_or_else(|e| panic!("{:?} {:?}: {e:?}", c.mode, c.preset));
    (v.ms_corr, v.ms_guard, v.ms_diffuse)
}

const fn cbr(kbps: u16) -> RateMode {
    RateMode::Cbr { kbps }
}

/// The one table: one row, CBR 128 = T-171 Ⓕ (`f14` = feature 6 `≥ 0.139`, one term).
#[test]
fn e73_table() {
    assert_eq!(CBR_MS_CORR.len(), 1);
    let r = CBR_MS_CORR[0];
    assert_eq!((r.kbps, r.rule, r.guard), (128, X20, 7));
    let g = r.diffuse.expect("diffuse");
    assert_eq!(g.n, 1);
    assert_eq!(
        g.terms[0],
        Term {
            feat: 6,
            ge: true,
            milli: 139
        }
    );
    assert!(cbr_ms_corr(Preset::Normal, cbr(128), 44_100, 2, true).is_some());
    for (p, m, fs, ch, rule) in [
        (Preset::Fast, cbr(128), 44_100, 2, true),
        (Preset::Normal, cbr(128), 32_000, 2, true),
        (Preset::Normal, cbr(128), 44_100, 1, true),
        (Preset::Normal, cbr(128), 44_100, 2, false),
        (Preset::Normal, cbr(160), 48_000, 2, true),
        (Preset::Normal, RateMode::Abr { kbps: 128 }, 48_000, 2, true),
        (
            Preset::Normal,
            RateMode::Vbr { quality: 3 },
            48_000,
            2,
            true,
        ),
    ] {
        assert_eq!(
            cbr_ms_corr(p, m, fs, ch, rule),
            None,
            "{p:?} {m:?} {fs} {ch} {rule}"
        );
    }
}

/// The row's streams (44.1/48 kHz stereo CBR 128) carry the rule and both guards; mono, the
/// other CBR rates, ABR (E-62's rule alone) and VBR do not.
#[test]
fn e73_row_reaches_cbr128_stereo_only() {
    for fs in [44_100u32, 48_000] {
        assert_eq!(row(&cfg(fs, 2, cbr(128))), CBR_MS_CORR[0].parts(), "{fs}");
        assert_eq!(row(&cfg(fs, 1, cbr(128))), (None, 0, None), "{fs} mono");
        for k in [32u16, 48, 64, 80, 96, 112, 160, 192, 224, 256, 320] {
            assert_eq!(row(&cfg(fs, 2, cbr(k))), (None, 0, None), "{fs} CBR {k}");
        }
        let abr = row(&cfg(fs, 2, RateMode::Abr { kbps: 128 }));
        assert_eq!((abr.1, abr.2), (0, None), "{fs} ABR 128 guards");
        assert_ne!(abr.0, Some(X20), "{fs} ABR 128 rule");
        for q in 0..=9 {
            let v = row(&cfg(fs, 2, RateMode::Vbr { quality: q }));
            assert_eq!(v, (None, 0, None), "{fs} V{q}");
        }
    }
    // A native 32 kHz stream is not measured.
    assert_eq!(row(&cfg(32_000, 2, cbr(128))), (None, 0, None), "32 kHz");
    assert_eq!(GBLK, 7);
}

/// The off switch, `RateTable::Off`, forced L/R and the other M/S decisions.
#[test]
fn e73_switches_and_scope() {
    let none = (None, 0, None);
    let mut c = cfg(44_100, 2, cbr(128));
    c.overrides.no_cbr_ms_corr = true;
    assert_eq!(row(&c), none, "no_cbr_ms_corr");
    let mut c = cfg(44_100, 2, cbr(128));
    c.overrides.rate_table = RateTable::Off;
    assert_eq!(row(&c), none, "RateTable::Off");
    let mut c = cfg(48_000, 2, cbr(128));
    c.stereo = StereoMode::LeftRight;
    assert_eq!(row(&c), none, "LeftRight");
    let mut c = cfg(48_000, 2, cbr(128));
    c.overrides.ms_stereo = MsStereo::LrOnly;
    assert_eq!(row(&c), none, "LrOnly");
    // The measured decision is S2's `MsAlways` fill (the default `MsRule` is filled over).
    let v = cfg(48_000, 2, cbr(128)).validate().unwrap();
    assert_eq!(v.ms, MsStereo::MsAlways);
    #[cfg(feature = "experiments")]
    {
        let mut c = cfg(48_000, 2, cbr(128));
        c.overrides.ms_stereo = MsStereo::MsHull;
        assert_eq!(row(&c), none, "MsHull");
        // An explicit `MsAlways` (the same value as the fill) is the caller's: no rule. The
        // value is an experiment one: the default build refuses it (checked below).
        let mut c = cfg(48_000, 2, cbr(128));
        c.overrides.ms_stereo = MsStereo::MsAlways;
        assert_eq!(row(&c), none, "explicit MsAlways");
    }
    #[cfg(not(feature = "experiments"))]
    {
        let mut c = cfg(48_000, 2, cbr(128));
        c.overrides.ms_stereo = MsStereo::MsAlways;
        assert!(
            matches!(
                c.validate(),
                Err(crate::EncodeError::Unsupported(crate::Feature::Experiments))
            ),
            "explicit MsAlways without experiments"
        );
    }
    // The ABR switch leaves CBR alone, and this switch leaves ABR 128 alone.
    let mut c = cfg(44_100, 2, cbr(128));
    c.overrides.no_abr_ms_corr = true;
    assert_eq!(row(&c), CBR_MS_CORR[0].parts(), "no_abr_ms_corr");
    let mut a = cfg(44_100, 2, RateMode::Abr { kbps: 128 });
    let want = row(&a);
    a.overrides.no_cbr_ms_corr = true;
    assert_eq!(row(&a), want, "ABR 128 with no_cbr_ms_corr");
}
