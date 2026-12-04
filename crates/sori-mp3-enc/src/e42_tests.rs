//! Task E-42 (D-0306 ①): the ABR 96·192 segment default — T-137 `aiw4` = bundle inheritance
//! (`Overrides::abr_inherit_segment`, E-39) + w4 (`Overrides::abr_knobs` 32:4:256:8, E-34) on
//! ABR `N` with `inherit_kbps(N)` ∈ {96, 192}, through `RateTable::Auto`, both builds.

use crate::abr::{inherit_kbps, AbrKnobs};
use crate::stream::{RateTable, ABR_W4_KNOBS};
use crate::{EncodeError, EncoderConfig, Feature, Overrides, Preset, RateMode};

fn fill(
    preset: Preset,
    mode: RateMode,
    fs: u32,
    ch: u8,
    resampled: bool,
    o: Overrides,
) -> Overrides {
    o.with_rate_table(preset, mode, fs, ch, resampled, true)
}

fn abr_fill(n: u16, fs: u32, ch: u8, resampled: bool, o: Overrides) -> (bool, AbrKnobs) {
    let f = fill(
        Preset::Normal,
        RateMode::Abr { kbps: n },
        fs,
        ch,
        resampled,
        o,
    );
    (f.abr_inherit_segment, f.abr_knobs)
}

const ON: (bool, AbrKnobs) = (true, ABR_W4_KNOBS);
const OFF: (bool, AbrKnobs) = (false, AbrKnobs::DEFAULT);

/// E-50 moved ABR 128·160 to T-146 `d2` (`e50_tests`); this file keeps those rows off.
fn abr(fs: u32, ch: u8, kbps: u16) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = RateMode::Abr { kbps };
    c.overrides.no_abr_d2_128_160 = true;
    c
}

/// w4 is T-137's `--abr-knobs 32:4:256:8`.
#[test]
fn e42_w4_is_t137_flag() {
    assert_eq!(
        ABR_W4_KNOBS,
        AbrKnobs {
            k_1024: 32,
            lambda0_frames: 4,
            boost_frames: 256,
            boost_gain: 8,
        }
    );
}

/// The segment: 44.1/48 kHz streams, mono and stereo, `inherit_kbps(N)` ∈ {96, 192}; the
/// boundaries of the task (112·177·224 in, 113·176·225 out).
#[test]
fn e42_segment_and_boundaries() {
    // E-50: the 128·160 rows (113 ..= 176) off, as before.
    let d = Overrides {
        no_abr_d2_128_160: true,
        ..Overrides::DEFAULT
    };
    for fs in [44_100u32, 48_000] {
        for ch in [1u8, 2] {
            for n in [96u16, 100, 112, 177, 192, 200, 224] {
                assert_eq!(abr_fill(n, fs, ch, false, d), ON, "{fs} {ch} ABR {n}");
            }
            for n in [113u16, 128, 144, 160, 176, 225, 256, 320] {
                assert_eq!(abr_fill(n, fs, ch, false, d), OFF, "{fs} {ch} ABR {n}");
            }
        }
    }
    for (n, inside) in [
        (112u16, true),
        (113, false),
        (176, false),
        (177, true),
        (224, true),
        (225, false),
    ] {
        assert_eq!(matches!(inherit_kbps(n), 96 | 192), inside, "ABR {n}");
    }
}

/// The default output rate's 32 kHz stream (stereo ABR 96 ..= 111 from 44.1/48 kHz) is in;
/// a native 32 kHz stream, the LSF streams, `Fast`, `RateTable::Off`, CBR and VBR are not.
#[test]
fn e42_scope() {
    let d = Overrides::DEFAULT;
    assert_eq!(abr_fill(96, 32_000, 2, true, d), ON, "s32 stream");
    assert_eq!(abr_fill(96, 32_000, 2, false, d), OFF, "native 32 kHz");
    assert_eq!(abr_fill(192, 32_000, 2, false, d), OFF, "native 32 kHz 192");
    for fs in [16_000u32, 22_050, 24_000] {
        for resampled in [false, true] {
            assert_eq!(abr_fill(64, fs, 2, resampled, d), OFF, "LSF {fs}");
            assert_eq!(abr_fill(96, fs, 1, resampled, d), OFF, "LSF {fs} mono");
        }
    }
    let f = fill(
        Preset::Fast,
        RateMode::Abr { kbps: 192 },
        44_100,
        2,
        false,
        d,
    );
    assert_eq!((f.abr_inherit_segment, f.abr_knobs), OFF, "Fast");
    let mut off = d;
    off.rate_table = RateTable::Off;
    assert_eq!(abr_fill(192, 44_100, 2, false, off), OFF, "RateTable::Off");
    for kbps in [96u16, 192] {
        let f = fill(Preset::Normal, RateMode::Cbr { kbps }, 44_100, 2, false, d);
        assert_eq!((f.abr_inherit_segment, f.abr_knobs), OFF, "CBR {kbps}");
    }
    for quality in 0..=9 {
        let f = fill(
            Preset::Normal,
            RateMode::Vbr { quality },
            44_100,
            2,
            false,
            d,
        );
        assert_eq!((f.abr_inherit_segment, f.abr_knobs), OFF, "V{quality}");
    }
}

/// D-0266 ② form: each half is one setting away from off.
#[test]
fn e42_switches() {
    let mut o = Overrides::DEFAULT;
    o.no_abr_inherit = true;
    assert_eq!(abr_fill(192, 44_100, 2, false, o), (false, ABR_W4_KNOBS));
    let mut o = Overrides::DEFAULT;
    o.no_abr_w4 = true;
    assert_eq!(
        abr_fill(192, 44_100, 2, false, o),
        (true, AbrKnobs::DEFAULT)
    );
    o.no_abr_inherit = true;
    assert_eq!(abr_fill(96, 44_100, 1, false, o), OFF);
}

/// The resolved configuration: the stream's knobs (ABR 96 stereo runs on the 32 kHz stream),
/// the boundaries, and `L_0` after 4 CBR frames instead of 8.
#[cfg(feature = "resample")]
#[test]
fn e42_config() {
    for (n, ch, want) in [
        (96u16, 2u8, ABR_W4_KNOBS),
        (96, 1, ABR_W4_KNOBS),
        (112, 2, ABR_W4_KNOBS),
        (113, 2, AbrKnobs::DEFAULT),
        (128, 2, AbrKnobs::DEFAULT),
        (160, 2, AbrKnobs::DEFAULT),
        (176, 2, AbrKnobs::DEFAULT),
        (177, 2, ABR_W4_KNOBS),
        (192, 2, ABR_W4_KNOBS),
        (192, 1, ABR_W4_KNOBS),
        (224, 2, ABR_W4_KNOBS),
        (225, 2, AbrKnobs::DEFAULT),
    ] {
        let c = abr(44_100, ch, n).validate().unwrap();
        assert_eq!(c.abr_knobs, want, "ch {ch} ABR {n}");
    }
    assert_eq!(
        abr(44_100, 2, 96)
            .validate()
            .unwrap()
            .header
            .sample_rate_hz(),
        32_000
    );
    // ABR 192 inherits the 192 bundle (g0 and DH — E-39 table), the E-11c fill does not.
    let c = abr(44_100, 2, 192).validate().unwrap();
    assert_eq!(c.hf_cap_guard, Some(0));
    let mut e11c = abr(44_100, 2, 192);
    e11c.overrides.no_abr_inherit = true;
    e11c.overrides.no_abr_w4 = true;
    let e = e11c.validate().unwrap();
    assert_eq!(e.hf_cap_guard, None);
    assert_eq!(e.abr_knobs, AbrKnobs::DEFAULT);
}

/// The caller's own knob values: allowed with `experiments` (the T-137 arms), refused
/// without it (D-0138 ①) — the default fill itself is not an experiment value.
#[test]
fn e42_explicit_values() {
    let mut c = abr(44_100, 2, 160);
    c.overrides.abr_inherit_segment = true;
    let mut k = abr(44_100, 2, 160);
    k.overrides.abr_knobs = ABR_W4_KNOBS;
    for c in [c, k] {
        let r = c.validate();
        if crate::EXPERIMENTS {
            assert!(r.is_ok());
        } else {
            assert!(matches!(
                r,
                Err(EncodeError::Unsupported(Feature::Experiments))
            ));
        }
    }
    assert!(abr(44_100, 2, 192).validate().is_ok());
    let mut off = abr(44_100, 2, 192);
    off.overrides.no_abr_inherit = true;
    off.overrides.no_abr_w4 = true;
    assert!(off.validate().is_ok());
}
