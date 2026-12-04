//! Task E-39 (D-0291 ③·D-0294 ④, ES): `Overrides::abr_inherit_segment` — ABR `N` takes the
//! [`RateTable::Auto`] fills of CBR `inherit_kbps(N)` (nearest of {96, 128, 160, 192, 256},
//! ties down), without the CBR slot/reservoir rules (r3, C46) and S2's budget split.

use crate::abr::inherit_kbps;
use crate::encoder::Config;
use crate::outer::ShortReservoirDraw;
use crate::stereo::GainMsSplit;
use crate::{EncoderConfig, Overrides, Preset, RateMode};

/// ABR `kbps` with the knob `inherit`; E-42's 96·192 segment defaults are switched out
/// (`no_abr_inherit` when `inherit` is off, `no_abr_w4` always) so the knob alone is seen.
fn abr(fs: u32, nch: u8, kbps: u16, inherit: bool) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, 128);
    c.mode = RateMode::Abr { kbps };
    c.overrides.abr_inherit_segment = inherit;
    c.overrides.no_abr_inherit = !inherit;
    c.overrides.no_abr_w4 = true;
    // E-50: ABR 128·160 fill T-146 `d2` (w4 + G2) unless switched out.
    c.overrides.no_abr_d2_128_160 = true;
    // E-62: and ABR 128's M/S correlation rule (not a CBR fill).
    c.overrides.no_abr_ms_corr = true;
    c
}

/// The task's mapping table and its boundaries (ties go down).
#[test]
fn e39_inherit_map() {
    for (n, want) in [
        (8u16, 96u16),
        (64, 96),
        (96, 96),
        (112, 96),
        (113, 128),
        (128, 128),
        (144, 128),
        (145, 160),
        (160, 160),
        (170, 160),
        (176, 160),
        (177, 192),
        (192, 192),
        (224, 192),
        (225, 256),
        (256, 256),
        (320, 256),
    ] {
        assert_eq!(inherit_kbps(n), want, "N {n}");
    }
}

/// `with_rate_table` of an inheriting ABR = CBR `inherit_kbps(N)`'s with the caller's SHORT
/// draw and S2 split; the knob off = E-11c's fills.
#[test]
fn e39_overrides_fill_as_cbr() {
    let mut on = Overrides::DEFAULT;
    on.abr_inherit_segment = true;
    // E-42: the knob alone (the 96·192 segment's w4 and default inheritance switched out).
    on.no_abr_w4 = true;
    // E-50: likewise the 128·160 segment's `d2` row.
    on.no_abr_d2_128_160 = true;
    let mut base = Overrides::DEFAULT;
    base.no_abr_inherit = true;
    base.no_abr_w4 = true;
    base.no_abr_d2_128_160 = true;
    for fs in [44_100u32, 48_000] {
        for ch in [1u8, 2] {
            for n in [128u16, 144, 150, 160, 170, 176, 177, 192, 224, 256, 300] {
                let got = on.with_rate_table(
                    Preset::Normal,
                    RateMode::Abr { kbps: n },
                    fs,
                    ch,
                    false,
                    true,
                );
                let k = inherit_kbps(n);
                let mut want = on.with_rate_table(
                    Preset::Normal,
                    RateMode::Cbr { kbps: k },
                    fs,
                    ch,
                    false,
                    true,
                );
                want.short_reservoir_draw = ShortReservoirDraw::Current;
                want.gain_ms_split = GainMsSplit::Equal;
                assert_eq!(got, want, "fs {fs} ch {ch} ABR {n} ≠ CBR {k}");
                let off = base.with_rate_table(
                    Preset::Normal,
                    RateMode::Abr { kbps: n },
                    fs,
                    ch,
                    false,
                    true,
                );
                let mut e11c = off;
                e11c.abr_inherit_segment = true;
                e11c.no_abr_inherit = false;
                // Mono 160/256 hold no bundle (stereo rows only).
                if ch == 2 || matches!(k, 128 | 192) {
                    assert_ne!(
                        got, e11c,
                        "fs {fs} ch {ch} ABR {n}: inheritance changes a fill"
                    );
                }
            }
        }
    }
}

/// The resolved `Config` of ABR N = 160 equals CBR 160's default apart from the left-out
/// fields (r3/C46, S2 split) and the ABR fields; the same at 128 (C33's band included), 192
/// and 256, stereo and mono.
#[test]
fn e39_config_equals_cbr_default() {
    for fs in [44_100u32, 48_000] {
        for ch in [2u8, 1] {
            for n in [128u16, 160, 192, 256] {
                // E-73: CBR 128's M/S correlation row is the caller's CBR mode only.
                let mut cbr = EncoderConfig::cbr(fs, ch, n);
                cbr.overrides.no_cbr_ms_corr = true;
                let cbr = cbr.validate().unwrap();
                let got = abr(fs, ch, n, true).validate().unwrap();
                assert_eq!(got.abr, Some(n));
                let mut g: Config = got;
                g.header.bitrate_index = cbr.header.bitrate_index;
                g.abr = None;
                let mut want = cbr;
                want.short_draw = ShortReservoirDraw::Current;
                want.gain_ms_split = GainMsSplit::Equal;
                assert_eq!(g, want, "fs {fs} ch {ch} ABR {n} ≠ CBR {n}");
                let old = abr(fs, ch, n, false).validate().unwrap();
                if ch == 2 || n == 128 || n == 192 {
                    // Stereo always gains a caller-mode row; mono 128/192 gain d33pg / DH + g0.
                    assert_ne!(got, old, "fs {fs} ch {ch} ABR {n}: knob changes nothing");
                }
            }
        }
    }
}

/// Boundaries on the resolved configuration: 170 and 176 take the 160 bundle (no g0), 177
/// the 192 one (g0, DH) while keeping ABR's own band row `⌊177⌋_tab` = 160.
#[test]
fn e39_config_boundaries() {
    let c160 = EncoderConfig::cbr(44_100, 2, 160).validate().unwrap();
    let c192 = EncoderConfig::cbr(44_100, 2, 192).validate().unwrap();
    for n in [170u16, 176] {
        let g = abr(44_100, 2, n, true).validate().unwrap();
        assert_eq!(g.hf_cap_guard, None, "ABR {n}");
        assert_eq!(g.gg_shift, c160.gg_shift, "ABR {n}");
        assert_eq!(g.psy_flags, c160.psy_flags, "ABR {n}");
    }
    let g = abr(44_100, 2, 177, true).validate().unwrap();
    assert_eq!(g.hf_cap_guard, Some(0));
    assert_eq!(g.hf_cap_guard, c192.hf_cap_guard);
    assert_eq!(g.gg_shift, c192.gg_shift);
    assert_eq!(g.short_draw, ShortReservoirDraw::Current, "C46 left out");
    assert_eq!(g.cut, c160.cut, "band row stays ⌊N⌋_tab");
}

/// No effect on CBR, VBR and the LSF ABR streams; an explicit value wins.
#[test]
fn e39_scope() {
    for kbps in [96u16, 128, 160, 192, 256] {
        let a = EncoderConfig::cbr(44_100, 2, kbps);
        let mut b = a;
        b.overrides.abr_inherit_segment = true;
        assert_eq!(a.validate().unwrap(), b.validate().unwrap(), "CBR {kbps}");
    }
    for quality in 0..=9 {
        let mut a = EncoderConfig::cbr(44_100, 2, 320);
        a.mode = RateMode::Vbr { quality };
        let mut b = a;
        b.overrides.abr_inherit_segment = true;
        assert_eq!(a.validate().unwrap(), b.validate().unwrap(), "V{quality}");
    }
    // Stereo 64 runs at the LSF half rate: the knob leaves it alone.
    let a = abr(44_100, 2, 64, false).validate().unwrap();
    let b = abr(44_100, 2, 64, true).validate().unwrap();
    assert!(a.header.version.is_lsf());
    assert_eq!(a, b, "ABR 64 LSF");
    // A non-experiment explicit value keeps itself (the fill only takes DEFAULT fields).
    let mut c = abr(44_100, 2, 160, true);
    c.overrides.ath_offset_db = -3;
    let o = c
        .overrides
        .with_rate_table(Preset::Normal, c.mode, 44_100, 2, false, true);
    assert_eq!(o.ath_offset_db, -3);
    assert_eq!(o.gg_shift, 4, "C39 still filled");
}
