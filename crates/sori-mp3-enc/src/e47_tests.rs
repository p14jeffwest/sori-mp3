//! E-47 (D-0316 ③·D-0319·D-0321 ②): the C44 default of VBR V4 (T-145 `c1`) and V6 (T-140
//! `cd40`) from the one const table `vbr::C44_V`, checked on `validate` (both builds): which
//! steps and streams take a row, the off switches, ABR/CBR, and the calibrated `L`.

use crate::rate::{DenseGuard, LoopCap, VbrRef};
// E-51: these are the tables before E-51 — the C44 path of a step without its T-155 row
// (`no_vbr_t155`, set by `vbr` below; the T-155 rows are checked in `e51_tests`).
use crate::vbr::{default_l, C44_V, L_V_E43, L_V_E50 as L_V, L_V_MONO_E50 as L_V_MONO};
use crate::{EncoderConfig, RateMode};

fn vbr(fs: u32, ch: u8, q: u8) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = RateMode::Vbr { quality: q };
    c.overrides.no_vbr_t155 = true;
    c.overrides.no_v5_t158 = true;
    c
}

#[test]
fn e47_table_rows() {
    let v4 = C44_V[4].unwrap();
    assert_eq!(v4.reference, VbrRef::Loop(5));
    assert_eq!(v4.cap, LoopCap { coarse: 1, fine: 2 });
    assert_eq!(v4.dense, None);
    assert_eq!(v4.short_dl, 768);
    assert_eq!(v4.l, -3865);
    let v6 = C44_V[6].unwrap();
    assert_eq!(v6.reference, VbrRef::Loop(5));
    assert_eq!(v6.cap, LoopCap::DEFAULT);
    assert_eq!(v6.dense, Some(DenseGuard { lo: 40, sep: false }));
    assert_eq!(v6.short_dl, 768);
    assert_eq!(v6.l, -2108);
    for v in [0usize, 1, 2, 3, 5, 7, 8, 9] {
        assert!(C44_V[v].is_none(), "V{v}");
    }
    // `default_l`: the row's `l` replaces the base; the mono column still adds.
    assert_eq!(default_l(6, 2, false, true), -2108);
    assert_eq!(default_l(6, 1, false, true), -2108 + L_V_MONO[6]);
    assert_eq!(default_l(6, 1, true, true), -2108);
    assert_eq!(default_l(4, 1, false, true), -3865);
    for v in 0..10u8 {
        let i = usize::from(v);
        assert_eq!(default_l(v, 2, false, false), L_V[i], "V{v}");
        // E-48: `no_v6_mono_column` reads only its V6 cell; V7's mono column stays.
        let off_mono = if i == 6 {
            L_V_E43[i]
        } else {
            L_V[i] + L_V_MONO[i]
        };
        assert_eq!(default_l(v, 1, true, false), off_mono, "V{v}");
        if C44_V[i].is_none() {
            assert_eq!(default_l(v, 2, false, true), L_V[i], "V{v}");
        }
    }
}

/// V4·V6 on MPEG-1 streams (44.1/48/32 kHz, mono and stereo) take their row.
#[test]
fn e47_rows_filled_on_mpeg1() {
    for fs in [32_000u32, 44_100, 48_000] {
        for ch in [1u8, 2] {
            for q in 0..10u8 {
                let c = vbr(fs, ch, q).validate().unwrap();
                if c.header.version.is_lsf() {
                    continue;
                }
                if let Some(row) = C44_V[usize::from(q)] {
                    assert!(c.vbr_c44, "{fs} {ch} V{q}");
                    assert_eq!(c.vbr_ref, row.reference);
                    assert_eq!(c.vbr_ref_cap, row.cap);
                    assert_eq!(c.vbr_ref_dense, row.dense);
                    assert_eq!(c.vbr_short_dl, row.short_dl);
                } else {
                    assert!(!c.vbr_c44, "{fs} {ch} V{q}");
                    assert_eq!(c.vbr_ref, VbrRef::Max);
                    assert_eq!(c.vbr_short_dl, 0);
                    assert_eq!(c.vbr_ref_dense, None);
                }
            }
        }
    }
}

/// The off switches leave their own step's row out and nothing else; an LSF stream, CBR
/// and ABR never take a row.
#[test]
fn e47_off_switches_lsf_cbr_abr() {
    for ch in [1u8, 2] {
        for q in [4u8, 6] {
            let mut c = vbr(44_100, ch, q);
            c.overrides.no_v4_c44 = true;
            assert_eq!(c.validate().unwrap().vbr_c44, q == 6, "{ch} V{q} no_v4");
            let mut c = vbr(44_100, ch, q);
            c.overrides.no_v6_c44 = true;
            assert_eq!(c.validate().unwrap().vbr_c44, q == 4, "{ch} V{q} no_v6");
            // E-44's off path (`no_v6_mono_column`) = the V6 bytes after E-43: no V6 row.
            let mut c = vbr(44_100, ch, q);
            c.overrides.no_v6_mono_column = true;
            assert_eq!(
                c.validate().unwrap().vbr_c44,
                q == 4,
                "{ch} V{q} no_v6_mono"
            );
            let o = vbr(44_100, ch, q).validate().unwrap();
            let mut c = vbr(44_100, ch, q);
            c.overrides.no_v4_c44 = true;
            c.overrides.no_v6_c44 = true;
            let off = c.validate().unwrap();
            assert!(!off.vbr_c44 && off.vbr_ref == VbrRef::Max && off.vbr_short_dl == 0);
            assert_ne!(o.vbr_scale(), off.vbr_scale(), "{ch} V{q}: the L moves");
        }
        // An LSF stream (16/22.05/24 kHz input) where VBR V4·V6 runs at all.
        for fs in [16_000u32, 22_050, 24_000] {
            for q in [4u8, 6] {
                if let Ok(c) = vbr(fs, ch, q).validate() {
                    if c.header.version.is_lsf() {
                        assert!(!c.vbr_c44 && c.vbr_ref == VbrRef::Max, "{fs} {ch} V{q}");
                    }
                }
            }
        }
        for mode in [RateMode::Cbr { kbps: 128 }, RateMode::Abr { kbps: 128 }] {
            let mut c = EncoderConfig::cbr(44_100, ch, 128);
            c.mode = mode;
            let c = c.validate().unwrap();
            assert!(!c.vbr_c44 && c.vbr_ref == VbrRef::Max && c.vbr_short_dl == 0);
        }
    }
}

/// A caller's own C44 values (`experiments`) take the row's place, and the `L` is then the
/// engine's `L_V` (the S-62/T-140 flags' meaning); `vbr_l` replaces the row's `l`.
#[cfg(feature = "experiments")]
#[test]
fn e47_own_values_win() {
    let mut c = vbr(44_100, 2, 6);
    c.overrides.vbr_ref = VbrRef::Loop(3);
    let got = c.validate().unwrap();
    assert!(!got.vbr_c44);
    assert_eq!(got.vbr_ref, VbrRef::Loop(3));
    assert_eq!(got.vbr_ref_dense, None);
    assert_eq!(got.vbr_short_dl, 0);
    let mut c = vbr(44_100, 2, 4);
    c.overrides.vbr_l = Some(-3865);
    let a = c.validate().unwrap();
    let b = vbr(44_100, 2, 4).validate().unwrap();
    assert!(a.vbr_c44);
    assert_eq!(a.vbr_scale(), b.vbr_scale());
}
