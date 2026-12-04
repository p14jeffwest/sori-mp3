//! E-49 (C54 of R-43, D-0324 ③·D-0326·D-0328·D-0331): the mono CBR bundle key. On the
//! filled overrides, both builds: mono 64·112 take the stereo 128 fill, mono 80 the stereo 160
//! fill and mono 96 the stereo 192 fill without B4's ATH offset (and no PDG96), less S2's
//! two-channel values; the off switch, other mono rates, ABR/VBR, the fast
//! preset and a 32 kHz stream are left as they were.

use crate::stream::Overrides;
use crate::{Preset, RateMode};

fn fill(o: Overrides, preset: Preset, mode: RateMode, fs: u32, ch: u8) -> Overrides {
    o.with_rate_table(preset, mode, fs, ch, false, true)
}

fn cbr(kbps: u16) -> RateMode {
    RateMode::Cbr { kbps }
}

/// Mono `R` = the stereo `R_eff` fill with the caller's M/S choice and split.
#[test]
fn mono_takes_the_stereo_key_fill() {
    let d = Overrides::DEFAULT;
    for (r, r_eff) in [(64, 128), (80, 160), (112, 128)] {
        for fs in [44_100, 48_000] {
            let m = fill(d, Preset::Normal, cbr(r), fs, 1);
            let mut s = fill(d, Preset::Normal, cbr(r_eff), fs, 2);
            assert_ne!(s, d, "stereo {r_eff} has a bundle");
            s.ms_stereo = d.ms_stereo;
            s.gain_ms_split = d.gain_ms_split;
            assert_eq!(m, s, "mono {r} → {r_eff} at {fs}");
        }
    }
}

/// Mono 96 = the stereo 192 fill with the caller's M/S choice, split and ATH offset, and
/// none of E-43's PDG96 (T-151 A = `--no-96-bundle` S192 less `--ath-offset -6`).
#[test]
fn mono_96_is_192_less_ath() {
    let d = Overrides::DEFAULT;
    for fs in [44_100, 48_000] {
        let m = fill(d, Preset::Normal, cbr(96), fs, 1);
        let mut s = fill(d, Preset::Normal, cbr(192), fs, 2);
        assert_eq!(s.ath_offset_db, -6);
        s.ms_stereo = d.ms_stereo;
        s.gain_ms_split = d.gain_ms_split;
        s.ath_offset_db = d.ath_offset_db;
        assert_eq!(m, s, "mono 96 at {fs}");
        assert_eq!(m.em_resv_gate, 0, "no PDG96 gate");
        assert_eq!(m.tonality, d.tonality, "no PDG96 tonality");
        // The off switch keeps E-43's PDG96.
        let off = Overrides {
            no_mono_bundle_key: true,
            ..d
        };
        let o = fill(off, Preset::Normal, cbr(96), fs, 1);
        assert_eq!(o.em_resv_gate, 1);
        assert_eq!(o.tonality, Some(crate::Tonality::PredMdct));
    }
}

/// The 160 key carries C39·C41 (no PDG); the 128 key carries PDG (no C41).
#[test]
fn key_values() {
    let d = Overrides::DEFAULT;
    let m80 = fill(d, Preset::Normal, cbr(80), 44_100, 1);
    assert_eq!(m80.gg_shift, 4);
    assert_eq!(m80.ath_shape, crate::AthShape::HfCap(10));
    assert_eq!(m80.tonality, d.tonality);
    assert_eq!(m80.energy_match, d.energy_match);
    for r in [64, 112] {
        let m = fill(d, Preset::Normal, cbr(r), 44_100, 1);
        assert_eq!(m.gg_shift, 4);
        assert_eq!(m.tonality, Some(crate::Tonality::PredMdct));
        assert_eq!(m.energy_match, 10);
        assert_eq!(m.ath_shape, d.ath_shape);
        assert_eq!(m.ath_offset_db, -6);
    }
}

/// The off switch and everything outside the key rows: no change from the pre-E-49 fill
/// (= the fill with the switch on).
#[test]
fn off_and_outside_unchanged() {
    let d = Overrides::DEFAULT;
    let off = Overrides {
        no_mono_bundle_key: true,
        ..d
    };
    for r in [64, 80, 112] {
        assert_eq!(
            fill(off, Preset::Normal, cbr(r), 44_100, 1),
            off,
            "mono {r} off"
        );
    }
    let modes = [
        cbr(32),
        cbr(48),
        cbr(128),
        cbr(160),
        cbr(192),
        cbr(256),
        RateMode::Abr { kbps: 64 },
        RateMode::Abr { kbps: 80 },
        RateMode::Abr { kbps: 96 },
        RateMode::Abr { kbps: 112 },
        RateMode::Vbr { quality: 5 },
        RateMode::Vbr { quality: 7 },
    ];
    for mode in modes {
        for ch in [1, 2] {
            let a = fill(d, Preset::Normal, mode, 44_100, ch);
            let mut b = fill(off, Preset::Normal, mode, 44_100, ch);
            b.no_mono_bundle_key = false;
            assert_eq!(a, b, "{mode:?} {ch} ch");
        }
    }
    // Stereo 64·80·96·112, the fast preset and a 32 kHz mono stream are not keyed.
    for (preset, fs, ch) in [
        (Preset::Normal, 44_100, 2),
        (Preset::Fast, 44_100, 1),
        (Preset::Normal, 32_000, 1),
    ] {
        for r in [64, 80, 96, 112] {
            let a = fill(d, preset, cbr(r), fs, ch);
            let mut b = fill(off, preset, cbr(r), fs, ch);
            b.no_mono_bundle_key = false;
            assert_eq!(a, b, "{preset:?} {r} {fs} {ch} ch");
        }
    }
}
