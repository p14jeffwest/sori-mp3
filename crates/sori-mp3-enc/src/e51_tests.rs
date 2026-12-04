//! E-51 (D-0335 ④·D-0341): the T-155 rows of VBR V3·V4·V7·V8·V9 from the one const table
//! `vbr::VBR_T155`, checked on `validate` (both builds): which steps and streams take a row
//! (every version), the knobs and `L`, V9's stereo-only lowpass, and the off switches.

use crate::rate::{DenseGuard, LoopCap, VbrRef};
use crate::vbr::{t155_l, t155_row, C44_V, VBR_T155};
use crate::{EncoderConfig, RateMode};

/// Overrides with the four row switches (`no_vbr_t155`, `no_v4_c44`, `no_v7_seg96`,
/// `no_v5_t158`).
fn ov([a, b, c, d]: [bool; 4]) -> crate::Overrides {
    crate::Overrides {
        no_vbr_t155: a,
        no_v4_c44: b,
        no_v7_seg96: c,
        no_v5_t158: d,
        ..crate::Overrides::default()
    }
}

fn vbr(fs: u32, ch: u8, q: u8) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = RateMode::Vbr { quality: q };
    c
}

#[test]
fn e51_rows() {
    let c1 = |v: usize| {
        let r = VBR_T155[v].unwrap().knobs;
        assert_eq!(r.reference, VbrRef::Loop(5), "V{v}");
        assert_eq!(r.cap, LoopCap { coarse: 1, fine: 2 }, "V{v}");
        assert_eq!(r.dense, None, "V{v}");
        assert_eq!(r.short_dl, 768, "V{v}");
    };
    for v in [3, 4, 8, 9] {
        c1(v);
    }
    let v7 = VBR_T155[7].unwrap().knobs;
    assert_eq!(v7.reference, VbrRef::Loop(5));
    assert_eq!(v7.cap, LoopCap::DEFAULT);
    assert_eq!(v7.dense, Some(DenseGuard { lo: 40, sep: false }));
    assert_eq!(v7.short_dl, 768);
    // (seg, l, l_mono, stereo lowpass) — T-155 RULES arms.
    let want: [(u8, u16, i32, i32, Option<u32>); 5] = [
        (3, 160, -4588, -495, None),
        (4, 160, -3743, -495, None),
        (7, 96, -1562, -495, None),
        (8, 56, -3037, 0, None),
        (9, 48, -1767, 0, Some(11_250)),
    ];
    for (v, seg, l, m, lp) in want {
        let r = VBR_T155[usize::from(v)].unwrap();
        assert_eq!(
            (r.seg, r.knobs.l, r.l_mono, r.stereo_lowpass_hz),
            (seg, l, m, lp),
            "V{v}"
        );
        assert_eq!(t155_l(v, 2), Some((l, 0)), "V{v}");
        assert_eq!(t155_l(v, 1), Some((l, m)), "V{v}");
    }
    // E-55: V5 has a row now (T-158 `F″`, checked in `e55_tests`).
    for v in [0usize, 1, 2, 6] {
        assert!(VBR_T155[v].is_none(), "V{v}");
    }
    // The off switches: the E-51 rows, V4 with `no_v4_c44`, V7 with `no_v7_seg96` (V5's row
    // has its own switch, E-55).
    for v in (0..10u8).filter(|&v| v != 5) {
        assert!(
            t155_row(v, &ov([true, false, false, false])).is_none(),
            "V{v}"
        );
    }
    assert!(t155_row(4, &ov([false, true, false, false])).is_none());
    assert!(t155_row(7, &ov([false, false, true, false])).is_none());
    assert!(t155_row(3, &ov([false, true, true, true])).is_some());
    assert!(t155_row(8, &ov([false, true, true, true])).is_some());
}

/// Every stream version (44.1/48/32 and the LSF 22.05/24/16 kHz inputs, mono and stereo) of a
/// row step takes the row's knobs; V4 does not take its C44 row then; others keep theirs.
#[test]
fn e51_rows_filled_on_every_version() {
    for fs in [16_000u32, 22_050, 24_000, 32_000, 44_100, 48_000] {
        for ch in [1u8, 2] {
            for q in 0..10u8 {
                // A stream the VBR path refuses is refused with or without the rows.
                let Ok(c) = vbr(fs, ch, q).validate() else {
                    let mut o = vbr(fs, ch, q);
                    o.overrides.no_vbr_t155 = true;
                    assert!(o.validate().is_err(), "{fs} {ch} V{q}");
                    continue;
                };
                if let Some(r) = VBR_T155[usize::from(q)] {
                    assert!(c.vbr_t155, "{fs} {ch} V{q}");
                    assert!(!c.vbr_c44, "{fs} {ch} V{q}");
                    assert_eq!(c.vbr_ref, r.knobs.reference, "{fs} {ch} V{q}");
                    assert_eq!(c.vbr_ref_cap, r.knobs.cap, "{fs} {ch} V{q}");
                    assert_eq!(c.vbr_ref_dense, r.knobs.dense, "{fs} {ch} V{q}");
                    assert_eq!(c.vbr_short_dl, r.knobs.short_dl, "{fs} {ch} V{q}");
                } else {
                    assert!(!c.vbr_t155, "{fs} {ch} V{q}");
                    let c44 = C44_V[usize::from(q)].is_some() && !c.header.version.is_lsf();
                    assert_eq!(c.vbr_c44, c44, "{fs} {ch} V{q}");
                }
            }
        }
    }
}

/// The off switch gives every step the configuration of main before E-51: V4 its C44 row
/// (MPEG-1), V3·V7·V8·V9 no knobs; `no_v4_c44` / `no_v7_seg96` take their step's row out too.
// E-56: the default rate table resamples (feature `resample`).
#[cfg(feature = "resample")]
#[test]
fn e51_off_switches() {
    for q in [3u8, 4, 7, 8, 9] {
        let mut c = vbr(44_100, 2, q);
        c.overrides.no_vbr_t155 = true;
        let g = c.validate().unwrap();
        assert!(!g.vbr_t155, "V{q}");
        assert_eq!(g.vbr_c44, q == 4, "V{q}");
        if q != 4 {
            assert_eq!(g.vbr_ref, VbrRef::Max, "V{q}");
            assert_eq!(g.vbr_short_dl, 0, "V{q}");
        }
    }
    let mut c = vbr(44_100, 2, 4);
    c.overrides.no_v4_c44 = true;
    let g = c.validate().unwrap();
    assert!(!g.vbr_t155 && !g.vbr_c44);
    let mut c = vbr(44_100, 2, 7);
    c.overrides.no_v7_seg96 = true;
    let g = c.validate().unwrap();
    assert!(!g.vbr_t155);
    assert_eq!(g.header.sample_rate_hz(), 22_050);
    // CBR and ABR never take a row.
    for mode in [RateMode::Cbr { kbps: 160 }, RateMode::Abr { kbps: 128 }] {
        let mut c = EncoderConfig::cbr(44_100, 2, 128);
        c.mode = mode;
        assert!(!c.validate().unwrap().vbr_t155, "{mode:?}");
    }
}

/// V9's lowpass: stereo only; an explicit cut or `no_lowpass` wins; the off path has none.
#[test]
fn e51_v9_stereo_lowpass() {
    let cut = |c: EncoderConfig| c.validate().unwrap().cut;
    let lp = |ch: u8, hz: u32| {
        let mut e = vbr(44_100, ch, 9);
        e.lowpass_hz = Some(hz);
        cut(e)
    };
    assert_eq!(cut(vbr(44_100, 2, 9)), lp(2, 11_250));
    let mut off = vbr(44_100, 2, 9);
    off.overrides.no_vbr_t155 = true;
    assert_ne!(cut(off), lp(2, 11_250));
    // Mono keeps its band row (the off path's cut).
    let mut mono_off = vbr(44_100, 1, 9);
    mono_off.overrides.no_vbr_t155 = true;
    assert_eq!(cut(vbr(44_100, 1, 9)), cut(mono_off));
    assert_eq!(cut(vbr(44_100, 2, 9)), lp(2, 11_250));
    // An explicit cut wins.
    assert_eq!(lp(2, 9_000), {
        let mut e = vbr(44_100, 2, 9);
        e.lowpass_hz = Some(9_000);
        e.overrides.no_vbr_t155 = true;
        cut(e)
    });
    let mut nl = vbr(44_100, 2, 9);
    nl.overrides.no_lowpass = true;
    assert_eq!(cut(nl), crate::bandwidth::Cutoff::NONE);
    // Other row steps take no lowpass of their own.
    for q in [3u8, 4, 7, 8] {
        let mut o = vbr(44_100, 2, q);
        o.overrides.no_vbr_t155 = true;
        let mut n = vbr(44_100, 2, q);
        // V3·V4 move key, so compare against the CBR band of the new key instead.
        if q == 3 || q == 4 {
            n.overrides.rate_table = crate::RateTable::Auto;
            let k = EncoderConfig::cbr(44_100, 2, 160).validate().unwrap();
            assert_eq!(cut(n).long, k.cut.long, "V{q}");
            continue;
        }
        assert_eq!(cut(n), cut(o), "V{q}");
    }
}
