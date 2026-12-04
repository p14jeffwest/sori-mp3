//! E-11b (design 17 §10.1–§10.3): the VBR segment key `SEG_V` — every quality step runs the
//! CBR judgement functions of `SEG_V[v]` (stream rate, version, band, tool bundle), except
//! the two values whose meaning changes in VBR (S2's budget split, r3's SHORT draw).

extern crate std;

use crate::bandwidth::cut_hz;
use crate::encoder::Config;
use crate::outer::ShortReservoirDraw;
use crate::stereo::GainMsSplit;
use crate::{EncodeError, EncoderConfig, Feature, MsStereo, RateMode, RateSelect, SEG_V};

fn vbr(fs: u32, nch: u8, v: u8) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, 128);
    c.mode = RateMode::Vbr { quality: v };
    c
}

/// The VBR configuration brought to the CBR one it must equal: the header's bitrate index
/// (VBR: the largest, for buffer sizes), the VBR fields, and the two values 17 §10.3 turns
/// off in VBR (r3's draw, S2's split) set to the VBR values.
fn as_cbr(mut v: Config, cbr: &Config) -> Config {
    v.header.bitrate_index = cbr.header.bitrate_index;
    v.vbr = None;
    // E-47: the C44 default of V4·V6 (VBR fields).
    v.vbr_ref = crate::rate::VbrRef::Max;
    v.vbr_ref_cap = crate::rate::LoopCap::DEFAULT;
    v.vbr_ref_dense = None;
    v.vbr_short_dl = 0;
    v.vbr_c44 = false;
    // E-51: the T-155 row flag (its knobs are the four fields above).
    v.vbr_t155 = false;
    // E-55: V5's kbps floor guard goes with its row's knobs (a VBR field).
    v.vbr_kf = None;
    #[cfg(feature = "experiments")]
    {
        v.vbr_l = None;
    }
    v
}

fn cbr_like_vbr(mut c: Config) -> Config {
    c.short_draw = ShortReservoirDraw::Current;
    c.gain_ms_split = GainMsSplit::Equal;
    c
}

/// 17 §10.2 table (44.1 kHz input, stereo): `SEG_V`, stream rate, LSF, realised band (Hz;
/// `None` = the LSF row, checked against CBR only). V4 and V6 carry the two C43 moves
/// (17 §10.2 (i), R-34 §5.1; task E-35): V4 → 128, V6 → 96; V7 → 96 is C53 (task E-48).
/// Task E-51 (C56·C60): V3·V4 take V2's key 160 (17.9 kHz).
const TABLE: [(u16, u32, bool, Option<u32>); 10] = [
    (224, 44_100, false, Some(19_485)),
    (160, 44_100, false, Some(17_877)),
    (160, 44_100, false, Some(17_877)),
    (160, 44_100, false, Some(17_877)),
    (160, 44_100, false, Some(17_877)),
    (96, 32_000, false, None),
    (96, 32_000, false, None),
    (96, 32_000, false, None),
    (56, 22_050, true, None),
    (48, 22_050, true, None),
];

/// ② VBR step `v` = CBR `SEG_V[v]` in stream rate, version, band and every tool value
/// (44.1/48 kHz stereo), and the §10.2 table's numbers.
// E-56: the default rate table resamples (feature `resample`).
#[cfg(feature = "resample")]
#[test]
fn e11b_steps_follow_the_segment_table() {
    assert_eq!(SEG_V, [224, 160, 160, 160, 160, 96, 96, 96, 56, 48]);
    for fs in [44_100u32, 48_000] {
        for v in 0..=9u8 {
            let (seg, rate44, lsf, band) = TABLE[usize::from(v)];
            assert_eq!(SEG_V[usize::from(v)], seg);
            let cbr = EncoderConfig::cbr(fs, 2, seg).validate().unwrap();
            let got = vbr(fs, 2, v).validate().unwrap();
            // D-0253 ①: step 8 (56, DEFAULT at the LSF half rate) has the flat quantiser in
            // CBR — VBR runs the gain quantiser there (no noise target on the flat one).
            let mut want = cbr_like_vbr(cbr);
            // E-31 (D-0264): C39 + C41 are keyed on the caller's CBR 160 — V1·V2 (key 160)
            // keep the bundle without them.
            if seg == 160 {
                assert_eq!(want.gg_shift, 4, "fs {fs} CBR 160 C39");
                want.gg_shift = 0;
                want.psy_flags.ath_shape = crate::AthShape::Table;
            }
            // E-33 (D-0277): so are C39, Ⓟ+a2, C40 and C33's band on CBR 128 — V3 (key 128)
            // keeps the bundle without them.
            if seg == 128 {
                crate::e33_tests::undo_d33pg(&mut want, &got);
            }
            // E-43 (D-0310): so is T-138 G1a on CBR 96 — V5·V6 (key 96) keep the 32 kHz
            // bundle without it.
            if seg == 96 {
                crate::e43_tests::undo_pdg96(&mut want);
            }
            if v == 8 {
                assert_eq!(cbr.lsf_quant, crate::LsfQuant::Flat, "fs {fs} CBR 56");
                assert_eq!(got.lsf_quant, crate::LsfQuant::Gain, "fs {fs} V8");
                want.lsf_quant = crate::LsfQuant::Gain;
                // …with its α as on the ⑧ rows (L2: the gain quantiser's `Auto` → α ½, the
                // same shape CBR 64/48 run at the half rate).
                let cbr64 = EncoderConfig::cbr(fs, 2, 64).validate().unwrap();
                assert_eq!(cbr64.lsf_quant, crate::LsfQuant::Gain, "fs {fs} CBR 64");
                assert_eq!(got.quant_shape, cbr64.quant_shape, "fs {fs} V8 α");
                want.quant_shape = got.quant_shape;
            }
            let want_rate = if fs == 48_000 {
                match rate44 {
                    44_100 => 48_000,
                    22_050 => 24_000,
                    r => r,
                }
            } else {
                rate44
            };
            // E-51 (C58): V9's T-155 row cuts a stereo stream at 11.25 kHz (its own band).
            if v == 9 {
                let lp = {
                    let mut e = EncoderConfig::cbr(fs, 2, seg);
                    e.lowpass_hz = Some(11_250);
                    e.validate().unwrap()
                };
                assert_eq!(got.cut, lp.cut, "fs {fs} V9 stereo lowpass");
                assert_eq!(got.lowpass_tag, lp.lowpass_tag, "fs {fs} V9 tag");
                want.cut = got.cut;
                want.lowpass_tag = got.lowpass_tag;
            }
            assert_eq!(got.header.sample_rate_hz(), want_rate, "fs {fs} V{v}");
            assert_eq!(got.header.version.is_lsf(), lsf, "fs {fs} V{v}");
            assert_eq!(got.vbr, Some(v));
            assert_eq!(as_cbr(got, &cbr), want, "fs {fs} V{v}: VBR ≠ CBR {seg}");
            if fs == 44_100 {
                if let Some(hz) = band {
                    assert_eq!(cut_hz(want_rate, got.cut.long), hz, "V{v} band");
                }
            }
        }
    }
}

/// ② the bundles named by the §10.2 table (44.1 kHz stereo): V3/V4 = 128 (B4, S2 `MsAlways`,
/// C29, no r3, no split), V5/V6/V7 = 96 on 32 kHz (+ ②b −1, 15.1 kHz), V9 = LSF `Gain` + S2,
/// V0 DEFAULT (`MsRule`, no B4). V4 and V6 are the C43 moves (task E-35), V7 C53 (task
/// E-48; its off path `no_v7_seg96` = the LSF `Gain` + S2 bundle of the 64 key).
// E-56: the default rate table resamples (feature `resample`).
#[cfg(feature = "resample")]
#[test]
fn e11b_named_bundles() {
    let c = |v: u8| vbr(44_100, 2, v).validate().unwrap();
    for v in [3u8, 4, 5, 6, 7] {
        let g = c(v);
        assert_eq!(g.ms, MsStereo::MsAlways, "V{v}");
        assert!(g.sf_repr.is_some(), "V{v} B4 sf_repr");
        assert!(g.attack.pre_gate_hf.is_some(), "V{v} C29");
        assert_eq!(g.short_draw, ShortReservoirDraw::Current, "V{v} r3 off");
        assert_eq!(g.gain_ms_split, GainMsSplit::Equal, "V{v} split off");
    }
    assert_eq!(c(5).sbg_pre_boost, -1);
    assert_eq!(c(6).sbg_pre_boost, -1);
    assert_eq!(c(6).cut, c(5).cut);
    assert_eq!(c(6).header.sample_rate_hz(), 32_000);
    assert_eq!(c(7).sbg_pre_boost, -1);
    assert_eq!(c(7).cut, c(5).cut);
    assert_eq!(c(7).header.sample_rate_hz(), 32_000);
    assert_eq!(
        cut_hz(32_000, c(5).cut.long),
        cut_hz(32_000, {
            let mut k = EncoderConfig::cbr(44_100, 2, 96);
            k.lowpass_hz = Some(15_100);
            k.output_rate = RateSelect::Fixed(32_000);
            k.overrides.rate_table = crate::RateTable::Off;
            k.validate().unwrap().cut.long
        })
    );
    let v7_off = {
        let mut k = vbr(44_100, 2, 7);
        k.overrides.no_v7_seg96 = true;
        k.validate().unwrap()
    };
    for (v, g) in [(7u8, v7_off), (9, c(9))] {
        assert!(g.lsf_gain(), "V{v} LSF gain quantiser");
        assert_eq!(g.ms, MsStereo::MsAlways, "V{v} S2");
    }
    assert_eq!(v7_off.header.sample_rate_hz(), 22_050);
    // V1/V2 (160) are DEFAULT on today's table; C35 (E-28) moves the 128 bundle to 160, and
    // VBR follows it by construction (17 §10.1 — `e11b_steps_follow_the_segment_table`), so
    // they are not named here.
    let g = c(0);
    assert_eq!(g.ms, MsStereo::MsRule, "V0");
    assert!(g.sf_repr.is_none(), "V0");
    assert!(g.attack.pre_gate_hf.is_none(), "V0");
}

/// ② mono: no step has `R_sel` = 32 (`SEG_V` ≥ 48), so mono VBR stays at the input rate
/// with the DEFAULT tools and the mono rows' band (`R_eff` = 2·`R_sel`).
#[test]
fn e11b_mono_stays_default() {
    for v in 0..=9u8 {
        let seg = SEG_V[usize::from(v)];
        let got = vbr(44_100, 1, v).validate().unwrap();
        // E-49: mono CBR 64·80·112 take their key's stereo bundle; VBR does not.
        let mut cc = EncoderConfig::cbr(44_100, 1, seg);
        cc.overrides.no_mono_bundle_key = true;
        let cbr = cc.validate().unwrap();
        assert_eq!(got.header.sample_rate_hz(), 44_100, "V{v}");
        let mut want = cbr_like_vbr(cbr);
        // E-33: mono CBR 128 takes the caller-mode 128 bundle; V3 does not.
        if seg == 128 {
            crate::e33_tests::undo_d33pg(&mut want, &got);
        }
        // E-43: mono CBR 96 takes T-138 G1a; V5·V6 do not.
        if seg == 96 {
            crate::e43_tests::undo_pdg96(&mut want);
        }
        assert_eq!(as_cbr(got, &cbr), want, "mono V{v}");
    }
}

/// §10.3 '뜻이 바뀜': the segment's S2 split and r3 draw (CBR 128 and 96 fill them) are
/// `Equal` and `Current` in VBR; asking for them explicitly in VBR is refused (an explicit
/// r3/split is an experiment value, and the VBR path takes none — E-11a).
// E-56: the default rate table resamples (feature `resample`).
#[cfg(feature = "resample")]
#[test]
fn e11b_split_and_r3_off_in_vbr() {
    for (v, k) in [(3u8, 128u16), (5, 96)] {
        let g = vbr(44_100, 2, v).validate().unwrap();
        assert_eq!(g.short_draw, ShortReservoirDraw::Current, "V{v}");
        assert_eq!(g.gain_ms_split, GainMsSplit::Equal, "V{v}");
        let c = EncoderConfig::cbr(44_100, 2, k).validate().unwrap();
        assert!(
            matches!(c.short_draw, ShortReservoirDraw::Rule(_)),
            "CBR {k}"
        );
        assert_eq!(c.gain_ms_split, GainMsSplit::AudibleCapped, "CBR {k}");
    }
    let mut c = vbr(44_100, 2, 3);
    c.overrides.gain_ms_split = GainMsSplit::AudibleCapped;
    let want = if crate::EXPERIMENTS {
        Feature::VbrPath
    } else {
        Feature::Experiments
    };
    assert_eq!(c.validate().err(), Some(EncodeError::Unsupported(want)));
}

/// The user's explicit choices win over the segment (17 §10.2 last item): `Input` keeps the
/// input rate (and MPEG-1 at 64/56/48 — the rows exist), `Fixed` its rate, `lowpass_hz` its
/// cut, `RateTable::Off` and an explicit field drop the bundle value.
// E-56: the default rate table resamples (feature `resample`).
#[cfg(feature = "resample")]
#[test]
fn e11b_explicit_wins() {
    // RateSelect::Input: V5 and V7 stay at 44.1 kHz (MPEG-1), no 32 kHz/LSF segment.
    for v in [5u8, 7, 8, 9] {
        let mut c = vbr(44_100, 2, v);
        c.output_rate = RateSelect::Input;
        let g = c.validate().unwrap();
        assert_eq!(g.header.sample_rate_hz(), 44_100, "V{v}");
        let mut k = EncoderConfig::cbr(44_100, 2, SEG_V[usize::from(v)]);
        k.output_rate = RateSelect::Input;
        let k = k.validate().unwrap();
        let mut want = cbr_like_vbr(k);
        // E-51: V9's stereo lowpass (11.25 kHz) is its own cut.
        if v == 9 {
            assert_eq!(
                cut_hz(44_100, g.cut.long),
                cut_hz(44_100, {
                    let mut e = EncoderConfig::cbr(44_100, 2, 48);
                    e.output_rate = RateSelect::Input;
                    e.lowpass_hz = Some(11_250);
                    e.validate().unwrap().cut.long
                })
            );
            want.cut = g.cut;
            want.lowpass_tag = g.lowpass_tag;
        }
        assert_eq!(as_cbr(g, &k), want, "Input V{v}");
    }
    // RateSelect::Fixed(48 000) from a 44.1 kHz input.
    let mut c = vbr(44_100, 2, 5);
    c.output_rate = RateSelect::Fixed(48_000);
    assert_eq!(c.validate().unwrap().header.sample_rate_hz(), 48_000);
    // lowpass_hz.
    let mut c = vbr(44_100, 2, 2);
    c.lowpass_hz = Some(12_000);
    let g = c.validate().unwrap();
    let mut k = EncoderConfig::cbr(44_100, 2, 160);
    k.lowpass_hz = Some(12_000);
    assert_eq!(g.cut, k.validate().unwrap().cut);
    // RateTable::Off: V3 without the 128 bundle (and V5 at the input rate).
    let mut c = vbr(44_100, 2, 3);
    c.overrides.rate_table = crate::RateTable::Off;
    let g = c.validate().unwrap();
    assert_eq!(g.ms, MsStereo::MsRule);
    assert!(g.sf_repr.is_none());
    let mut c = vbr(44_100, 2, 5);
    c.overrides.rate_table = crate::RateTable::Off;
    assert_eq!(c.validate().unwrap().header.sample_rate_hz(), 44_100);
    // An explicit field: `ms_stereo = LrOnly` on V3 keeps L/R; `ath_offset_db` −3.
    let mut c = vbr(44_100, 2, 3);
    c.overrides.ms_stereo = MsStereo::LrOnly;
    c.overrides.ath_offset_db = -3;
    let g = c.validate().unwrap();
    assert_eq!(g.ms, MsStereo::LrOnly);
    assert_eq!(g.psy_flags.ath_offset_db, -3);
}

/// CBR at every table rate: the segment key is the identity (the bytes are the fingerprint
/// tests' business; here the validated configuration of `Cbr { k }` reads `k` itself).
#[test]
fn e11b_segment_of_cbr_is_identity() {
    for k in [
        32u16, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ] {
        assert_eq!(
            RateMode::Cbr { kbps: k }.segment(),
            RateMode::Cbr { kbps: k }
        );
        assert_eq!(RateMode::Abr { kbps: k }.segment_kbps(), k);
    }
    for v in 0..=9u8 {
        assert_eq!(
            RateMode::Vbr { quality: v }.segment(),
            RateMode::Cbr {
                kbps: SEG_V[usize::from(v)]
            },
            "{}",
            "V{v}"
        );
    }
}

/// `Overrides::vbr_l` (17 §10.9 calibration knob): `None` = the step's `L_v`; a value
/// replaces it (the mask scale moves), CBR ignores it.
#[cfg(feature = "experiments")]
#[test]
fn e11b_vbr_l_knob() {
    // E-47: V5 — V4·V6 take their C44 row's `L` (`e47_tests`).
    let d = vbr(44_100, 2, 5).validate().unwrap();
    assert_eq!(d.vbr_l, None);
    assert_eq!(d.vbr_scale(), Some(crate::vbr::quality_scale(5)));
    let mut c = vbr(44_100, 2, 5);
    c.overrides.vbr_l = Some(crate::vbr::L_V[5]);
    assert_eq!(c.validate().unwrap().vbr_scale(), d.vbr_scale());
    c.overrides.vbr_l = Some(-300);
    assert_eq!(
        c.validate().unwrap().vbr_scale(),
        Some(crate::vbr::scale_of(-300))
    );
    let mut k = EncoderConfig::cbr(44_100, 2, 128);
    k.overrides.vbr_l = Some(-300);
    assert_eq!(k.validate().unwrap().vbr_scale(), None);
    assert_eq!(
        k.validate().unwrap(),
        EncoderConfig::cbr(44_100, 2, 128).validate().unwrap()
    );
}
