//! E-55 (D-0349 ②·D-0350): VBR V5's T-158 `F″` row in `vbr::VBR_T155` — cd40 knobs, `L`
//! −2895, mono column −495 and the kbps floor guard `ρ` 2 % (S-68, 17 §10.12.2) — checked on
//! `validate` (both builds), the off switch `no_v5_t158`, and the guard's cap rule.

use crate::rate::{DenseGuard, KbpsFloor, LoopCap, VbrRef};
use crate::vbr::{t155_l, t155_row, VBR_T155};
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
fn e55_v5_row() {
    let r = VBR_T155[5].unwrap();
    assert_eq!(r.seg, 96);
    assert_eq!(r.knobs.reference, VbrRef::Loop(5));
    assert_eq!(r.knobs.cap, LoopCap::DEFAULT);
    assert_eq!(r.knobs.dense, Some(DenseGuard { lo: 40, sep: false }));
    assert_eq!(r.knobs.short_dl, 768);
    assert_eq!((r.knobs.l, r.l_mono), (-2895, -495));
    assert_eq!(r.stereo_lowpass_hz, None);
    assert_eq!(r.kbps_floor, Some(KbpsFloor { rho: 20 }));
    assert_eq!(t155_l(5, 2), Some((-2895, 0)));
    assert_eq!(t155_l(5, 1), Some((-2895, -495)));
    // Only V5 has a guard.
    for v in (0..10).filter(|&v| v != 5) {
        assert_eq!(VBR_T155[v].and_then(|r| r.kbps_floor), None, "V{v}");
    }
    // V5's switch is its own: `no_vbr_t155` and the V4/V7 switches leave it in force.
    assert!(t155_row(5, &ov([true, true, true, false])).is_some());
    assert!(t155_row(5, &ov([false, false, false, true])).is_none());
    for v in (0..10u8).filter(|&v| v != 5) {
        assert_eq!(
            t155_row(v, &ov([false, false, false, true])),
            t155_row(v, &ov([false, false, false, false])),
            "V{v}"
        );
    }
}

/// The guard goes with the row: every V5 stream takes it, no other step or mode does, the
/// off switch and a caller's own C44 knobs leave it out.
#[test]
fn e55_guard_filled_at_v5_only() {
    for fs in [16_000u32, 22_050, 24_000, 32_000, 44_100, 48_000] {
        for ch in [1u8, 2] {
            for q in 0..10u8 {
                let Ok(c) = vbr(fs, ch, q).validate() else {
                    continue;
                };
                let want = (q == 5).then_some(KbpsFloor { rho: 20 });
                assert_eq!(c.vbr_kf, want, "{fs} {ch} V{q}");
                if q == 5 {
                    assert!(c.vbr_t155 && !c.vbr_c44, "{fs} {ch}");
                    assert_eq!(c.vbr_ref, VbrRef::Loop(5), "{fs} {ch}");
                    assert_eq!(c.vbr_ref_dense, Some(DenseGuard { lo: 40, sep: false }));
                    assert_eq!(c.vbr_short_dl, 768, "{fs} {ch}");
                }
                let mut off = vbr(fs, ch, q);
                off.overrides.no_v5_t158 = true;
                let o = off.validate().unwrap();
                assert_eq!(o.vbr_kf, None, "{fs} {ch} V{q}");
                if q == 5 {
                    assert!(!o.vbr_t155 && !o.vbr_c44, "{fs} {ch}");
                    assert_eq!(o.vbr_ref, VbrRef::Max, "{fs} {ch}");
                    assert_eq!(o.vbr_short_dl, 0, "{fs} {ch}");
                } else {
                    assert_eq!(o.vbr_ref, c.vbr_ref, "{fs} {ch} V{q}");
                    assert_eq!(o.vbr_t155, c.vbr_t155, "{fs} {ch} V{q}");
                }
            }
        }
    }
    for mode in [RateMode::Cbr { kbps: 96 }, RateMode::Abr { kbps: 96 }] {
        let mut c = EncoderConfig::cbr(44_100, 2, 128);
        c.mode = mode;
        assert_eq!(c.validate().unwrap().vbr_kf, None, "{mode:?}");
    }
    // A caller's own C44 knobs (experiments) take the row's place, guard included.
    #[cfg(feature = "experiments")]
    {
        let mut c = vbr(44_100, 2, 5);
        c.overrides.vbr_ref = VbrRef::Loop(5);
        c.overrides.vbr_short_dl = 768;
        assert_eq!(c.validate().unwrap().vbr_kf, None);
    }
}

/// 17 §10.12.2: while the share `S/(B + S)` is at most `ρ` (or within the first 16 frames, or
/// nothing taken off) a long unit's caps are untouched; above `ρ` its coarser move is 0.
#[test]
fn e55_guard_cap_rule() {
    let f = KbpsFloor { rho: 20 };
    let cap = LoopCap::DEFAULT;
    // B = 980 bit, S = 20 bit (320/16): share exactly 2 % — not above.
    assert_eq!(f.cap_long(cap, 320, 980, 16), (cap, false));
    // One sixteenth of a bit more: above.
    let capped = LoopCap {
        coarse: 0,
        fine: cap.fine,
    };
    assert_eq!(f.cap_long(cap, 321, 980, 16), (capped, true));
    // The first 16 frames are never guarded; nothing taken off (or bits given back) neither.
    assert_eq!(f.cap_long(cap, 321, 980, 15), (cap, false));
    assert_eq!(f.cap_long(cap, 0, 0, 100), (cap, false));
    assert_eq!(f.cap_long(cap, -500, 980, 100), (cap, false));
    // The finer cap is kept whatever it is.
    let c1 = LoopCap { coarse: 1, fine: 1 };
    assert_eq!(
        f.cap_long(c1, 10_000, 980, 100).0,
        LoopCap { coarse: 0, fine: 1 }
    );
}
