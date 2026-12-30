//! Task E-32 (D-0249·D-0267): the CBR 256 stereo default = E-30's T-104 `CMpA` + C41
//! `ath_shape = HfCap(5)` (T-110 `h5` = main + `--ath-shape hf-cap:5`). Filled by
//! [`RateTable::Auto`] for `Preset::Normal` ∧ CBR 256 (the caller's mode) ∧ two channels ∧ an
//! MPEG-1 44.1/48 kHz stream, any outer layer (E-31's precedent: `FastV1` takes C41 too).
//! C29, C39 (`gg_shift`) and C40 (`energy_match`) stay off; 320 keeps B4 alone.
//!
//! The MD5 tables were taken on main `55658b0` (`--features experiments,resample`, [`dump`]):
//! `HC5_EXPLICIT` = the 256 default with `ath_shape = HfCap(5)` given explicitly, `BASE_OUT` /
//! `BASE_VBR` / `BASE_RATE` = the main default outside the segment (E-32 leaves them alone;
//! `BASE_VBR` = after E-11c's `L_V`, same as `e31`).
//! Inputs: `e21_signals.rs`/`e22_signals.rs` and the L = R input.

#![allow(clippy::cast_possible_truncation)]

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;
#[path = "e21_signals.rs"]
mod sig;
#[path = "e22_signals.rs"]
mod sig22;

use e09a::md5;
use sig::{signal, Kind};
use sig22::{attack, Attack};
use sori_mp3_core::{FrameIter, InfoTag};
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};
#[cfg(feature = "resample")]
use sori_mp3_enc::lab::RateSelect;
#[cfg(feature = "experiments")]
use sori_mp3_enc::lab::RateTable;
use sori_mp3_enc::{
    lab::{EncoderConfig, InfoTagMode, Preset, RateMode},
    Encoder,
};

/// Task E-94b (D-0487): the bytes pinned here predate the Huffman region search (on by
/// default since E-94b) and V2's SHORT-granule `ΔL` (E-95) — every encode of this file takes
/// their off paths (`no_region_search`, `no_short_dl`; `e94b_tests`·`e95_tests` pin the new bytes).
fn encode_to_vec(
    mut c: sori_mp3_enc::lab::EncoderConfig,
    pcm: &[f32],
) -> Result<Vec<u8>, sori_mp3_enc::EncodeError> {
    c.overrides.no_region_search = true;
    c.overrides.no_short_dl = true;
    c.overrides.no_c320_qc = true;
    sori_mp3_enc::lab::encode_to_vec(c, pcm)
}

/// Tasks E-89·E-90·E-91 (D-0469·D-0470·D-0471): the bytes pinned here are main's before C70
/// became the CBR 256 / VBR V2 default, C71 the CBR 112 / 128 default and all3 the VBR V2
/// default — the off paths (`no_hf21`, `no_rescue`, `no_v2_all3`; task E-93 (D-0475): and
/// `no_hf_keep` for C74's V0·V2·V4 hold; task E-94b (D-0487): and `no_region_search`, the
/// Huffman region search of every stream; task E-95 (D-0513): and `no_short_dl`, V2's
/// SHORT-granule `ΔL`; task E-96 (D-0560): and `no_c320_qc`, CBR 320's QC bundle).
fn pre89(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.no_hf21 = true;
    c.overrides.no_rescue = true;
    c.overrides.no_v2_all3 = true;
    c.overrides.no_hf_keep = true;
    c.overrides.no_region_search = true;
    c.overrides.no_short_dl = true;
    c.overrides.no_c320_qc = true;
    c
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sig {
    T75(Kind),
    SameLr,
    Att(Attack),
}

const WIDE: Sig = Sig::T75(Kind::Wide);
const NEAR: Sig = Sig::T75(Kind::NearMono);
const LR: Sig = Sig::SameLr;
const CLICKS: Sig = Sig::T75(Kind::Clicks);
const CAST: Sig = Sig::Att(Attack::Castanets);
#[cfg(feature = "experiments")]
const SIGS: [Sig; 5] = [WIDE, NEAR, LR, CLICKS, CAST];

/// main `55658b0` 256 default + `ath_shape = HfCap(5)` given explicitly: the new default.
const HC5_EXPLICIT: [(u32, Sig, &str); 10] = [
    (44_100, WIDE, "f10d12416c2be4f36f4c04b0618b6c32"),
    (44_100, NEAR, "ad00602ccf937d8539cea9c79a5fedb6"),
    (44_100, LR, "e92bc5c1be3bc31472f0ada3931dcdc8"),
    (44_100, CLICKS, "f56605be995ccd3bd4289fc38f414e92"),
    (44_100, CAST, "d6fe8e2add1ef2090c7127b89651ced0"),
    (48_000, WIDE, "00821709cbbd344de8a68a6f2ba3a379"),
    (48_000, NEAR, "8715062d0a92fb706ce3b7528c9a314b"),
    (48_000, LR, "87eeccd93334e004faa41c2a9d43290f"),
    (48_000, CLICKS, "9db2c431415d921e46e17eb0a2f26258"),
    (48_000, CAST, "14aa368d35453ecea83ecba05bcb9458"),
];

/// Outside the segment, main `55658b0`: (preset, rate, channels, kbps, [near-mono, castanets]).
const OUT: [(Preset, u32, u8, u16); 9] = [
    (Preset::Normal, 44_100, 2, 320),
    (Preset::Normal, 48_000, 2, 320),
    (Preset::Normal, 44_100, 1, 256),
    (Preset::Normal, 48_000, 1, 320),
    (Preset::Fast, 44_100, 2, 256),
    (Preset::Fast, 48_000, 2, 256),
    (Preset::Normal, 48_000, 2, 224),
    (Preset::Normal, 44_100, 2, 160),
    (Preset::Normal, 32_000, 2, 256),
];
const BASE_OUT: [[&str; 2]; 9] = [
    [
        "d51b57c807ca9fe05cb763cd4c196b44",
        "46f2dac1da4fdf1b5256e109106edb88",
    ],
    [
        "103a9f86aba900890cbaa79811410ad1",
        "cd3faedd270bc6b9e1b3219822ceb6db",
    ],
    [
        "c2a88af52abbdf4b4fa3d3df99111a34",
        "38d23a19f4a855c92c9a312e9c69f8c6",
    ],
    [
        "7e8a48ef734716a70520d652b2a5365d",
        "83f3cc8d9d2419f9b606008e7c03c2b0",
    ],
    [
        "ff066c4bea8f67810274a97d778b4c51",
        "c92d7e500d74ce66543462939f1b2860",
    ],
    [
        "de3c753b9ede07e3576b87df6ce77145",
        "b62c75d7ca8dbf27c5e2c24f3de23143",
    ],
    [
        "bd333742c662a218505de8837c3f67fc",
        "3414225e0a2491f7b040ddd71619d370",
    ],
    [
        "28021b7c6e8cc72ef6ce2eb37d1ffdf4",
        "11dc5a2fd04a5681a6653e0c60064890",
    ],
    [
        "0d5d654f1db5d7203fda40bf9cccce86",
        "599fe6e80473800a8eaa60531a977c82",
    ],
];
/// VBR V0–V3 (44.1 kHz stereo, near-mono), main `55658b0`.
const BASE_VBR: [&str; 4] = [
    "1b67473be964dc3862bd546ec5b1657d",
    "7e4321cf1fcd0ebf3fac8e3ca9b92257",
    "169a2f31aa03455a07fdb4e8d6ed9619",
    "7bc26eb7a946aef888b15ac3eb51ae0b",
];
/// LSF 24 kHz stereo 128 and an explicit 32 kHz output from a 44.1 kHz 256 input (castanets),
/// main `55658b0`.
#[cfg(feature = "resample")]
const BASE_RATE: [&str; 2] = [
    "c32b918b8f09a5da47169ca6fef23873",
    "5f5f1573ca6a8b3ea99d6bee83d9d799",
];

fn pcm(c: &EncoderConfig, s: Sig) -> Vec<f32> {
    let nch = usize::from(c.channels);
    match s {
        Sig::T75(k) => signal(k, c.sample_rate, nch, 1.0),
        Sig::Att(a) => attack(a, c.sample_rate, nch, 1.5),
        Sig::SameLr => {
            let m = signal(Kind::NearMono, c.sample_rate, 1, 1.0);
            if nch == 1 {
                m
            } else {
                m.iter().flat_map(|&v| [v, v]).collect()
            }
        }
    }
}

fn enc(c: EncoderConfig, s: Sig) -> Vec<u8> {
    encode_to_vec(pre89(c), &pcm(&c, s)).unwrap()
}

fn md5_of(c: EncoderConfig, s: Sig) -> String {
    md5(&enc(c, s))
}

fn seg(fs: u32) -> EncoderConfig {
    EncoderConfig::cbr(fs, 2, 256)
}

fn out_cfg((p, fs, ch, kbps): (Preset, u32, u8, u16)) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, kbps);
    c.preset = p;
    c
}

fn vbr(quality: u8) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, 320);
    c.mode = RateMode::Vbr { quality };
    // E-52 (C52): V1's fingerprints predate the two-pass G10 default; pin its off path.
    c.overrides.no_vbr_v1_gk = true;
    // E-51 (D-0341): fingerprints predate the T-155 rows of V3·V4·V7·V8·V9; pin the off
    // path (`e51_vbr_t155` pins the new bytes).
    c.overrides.no_vbr_t155 = true;
    c.overrides.no_v5_t158 = true;
    c
}

#[cfg(feature = "resample")]
fn rate_cfgs() -> [(EncoderConfig, Sig); 2] {
    [
        (EncoderConfig::cbr(24_000, 2, 128), CAST),
        (
            seg(44_100).with_output_rate(RateSelect::Fixed(32_000)),
            CAST,
        ),
    ]
}

/// The 256 default with `HfCap(5)` given explicitly (the `experiments` build: an explicit
/// `ath_shape` is an experiment value).
#[cfg(feature = "experiments")]
fn hc5(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.ath_shape = sori_mp3_enc::lab::AthShape::HfCap(5);
    c
}

#[cfg(feature = "experiments")]
fn off(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.rate_table = RateTable::Off;
    c
}

/// T-104 `CMpA` given explicitly with `--rate-table off` (as `e30_default_cm256.rs`).
#[cfg(feature = "experiments")]
fn t104_cmpa(c: EncoderConfig) -> EncoderConfig {
    use sori_mp3_enc::lab::{
        MsStereo, NsProfile, NsScale, SfRepr, SfSmooth, ShortDrawRule, ShortReservoirDraw,
    };
    let mut c = off(c);
    let o = &mut c.overrides;
    o.sf_smooth = SfSmooth::Scfsi { margin_tenths: 30 };
    o.sf_repr = SfRepr::Bits;
    o.ns_profile = NsProfile::Table(NsScale::Full);
    o.ath_offset_db = -12;
    o.short_reservoir_draw = ShortReservoirDraw::Rule(ShortDrawRule {
        rho: 4,
        cap: 4,
        stop: 0,
        repay: 1,
        keep: 0,
        target: true,
    });
    o.ms_stereo = MsStereo::MsAlways;
    c
}

/// Prints the tables (run on main before the change).
#[cfg(feature = "experiments")]
#[test]
#[ignore = "table dump"]
fn dump() {
    for fs in [44_100u32, 48_000] {
        for s in SIGS {
            println!("({fs}, {s:?}, \"{}\"),", md5_of(hc5(seg(fs)), s));
        }
    }
    for k in OUT {
        let c = out_cfg(k);
        println!("[\"{}\", \"{}\"],", md5_of(c, NEAR), md5_of(c, CAST));
    }
    for q in 0..=3 {
        println!("\"{}\",", md5_of(vbr(q), NEAR));
    }
    #[cfg(feature = "resample")]
    for (c, s) in rate_cfgs() {
        println!("\"{}\",", md5_of(c, s));
    }
}

/// The new default bytes = main + `--ath-shape hf-cap:5` (both builds).
#[test]
fn segment_default_is_main_plus_hc5_bytes() {
    for (fs, s, want) in HC5_EXPLICIT {
        assert_eq!(
            md5_of(seg(fs), s),
            want,
            "{fs} Hz {s:?}: default ≠ main + hf-cap 5"
        );
    }
    #[cfg(feature = "resample")]
    {
        let c = seg(48_000);
        assert_eq!(
            enc(c, CAST),
            enc(c.with_output_rate(RateSelect::Input), CAST)
        );
    }
}

/// The same, live: `CMpA` with `--rate-table off` + `HfCap(5)` = the new default.
#[cfg(feature = "experiments")]
#[test]
fn segment_default_is_cmpa_plus_hc5_live() {
    for (fs, s, want) in HC5_EXPLICIT {
        assert_eq!(md5_of(hc5(t104_cmpa(seg(fs))), s), want, "{fs} Hz {s:?}");
    }
}

/// Outside the segment the default bytes do not change: stereo 320, mono 256·320, `Fast` 256,
/// 224, 160, 32 kHz input, LSF input, an explicit 32 kHz output, VBR V0–V3 (after E-11c); ABR 320 refused.
#[test]
fn out_of_segment_defaults_unchanged() {
    for (k, [near, cast]) in OUT.iter().zip(BASE_OUT) {
        let c = out_cfg(*k);
        assert_eq!(md5_of(c, NEAR), near, "{k:?} near-mono");
        assert_eq!(md5_of(c, CAST), cast, "{k:?} castanets");
    }
    for (q, want) in BASE_VBR.iter().enumerate() {
        assert_eq!(&md5_of(vbr(q as u8), NEAR), want, "V{q}");
    }
    #[cfg(feature = "resample")]
    for ((c, s), want) in rate_cfgs().into_iter().zip(BASE_RATE) {
        assert_eq!(md5_of(c, s), want, "{}", c.sample_rate);
    }
    let mut c = seg(44_100);
    // E-11c: ABR 256 now encodes; ABR 320 @ 44.1 kHz is still refused.
    c.mode = RateMode::Abr { kbps: 256 };
    assert!(encode_to_vec(pre89(c), &pcm(&c, NEAR)).is_ok());
    c.mode = RateMode::Abr { kbps: 320 };
    assert!(encode_to_vec(pre89(c), &pcm(&c, NEAR)).is_err());
}

/// Explicit values win: an explicit `HfCap(3)` replaces the filled 5; `RateTable::Off` keeps
/// the default before E-29 (`e30_default_cm256.rs`); `FastV1` takes C41 too (B4 + ATH −12 + `HfCap(5)`, no r3
/// or `MsAlways` — E-30/E-31 precedent).
#[cfg(feature = "experiments")]
#[test]
fn explicit_values_and_outer_layers() {
    use sori_mp3_enc::lab::{AthShape, Outer, ShortReservoirDraw};
    let mut a = seg(44_100);
    a.overrides.ath_shape = AthShape::HfCap(3);
    let mut want = t104_cmpa(seg(44_100));
    want.overrides.ath_shape = AthShape::HfCap(3);
    assert_eq!(enc(a, CAST), enc(want, CAST), "hf-cap 3");
    let mut v1 = seg(48_000);
    v1.overrides.outer = Outer::FastV1;
    let mut want = hc5(t104_cmpa(seg(48_000)));
    want.overrides.outer = Outer::FastV1;
    want.overrides.short_reservoir_draw = ShortReservoirDraw::Current;
    want.overrides.ms_stereo = sori_mp3_enc::lab::MsStereo::MsRule;
    for s in [CAST, NEAR] {
        assert_eq!(enc(v1, s), enc(want, s), "FastV1 {s:?}");
    }
}

/// Gapless (D-0012 ⑤): the decoded gapless length is the input length, and the LAME tag's
/// delay + length + padding = the frame count × 1152.
#[test]
fn gapless_length() {
    for fs in [44_100u32, 48_000] {
        for s in [CAST, CLICKS] {
            let c = seg(fs);
            let x = pcm(&c, s);
            let n = (x.len() / 2) as u64;
            let mp3 = encode_to_vec(pre89(c), &x).unwrap();
            let d = decode_all(
                &mp3,
                DecoderOptions {
                    trim: Trim::Gapless,
                    output_channels: None,
                },
            );
            assert_eq!(d.pcm.len() as u64, n * 2, "{fs} {s:?}: gapless length");
            let tag = InfoTag::parse(FrameIter::new(&mp3).next().unwrap().bytes).unwrap();
            let lame = tag.lame.unwrap();
            assert_eq!(
                u64::from(lame.enc_delay) + n + u64::from(lame.enc_padding),
                u64::from(tag.frames.unwrap()) * 1152,
                "{fs} {s:?}: delay + N + padding"
            );
        }
    }
}

/// Determinism (D-0012): two runs and push chunks of 1, 577 and 8195 samples give the same
/// bytes.
#[test]
fn deterministic_across_push_chunks() {
    for fs in [44_100u32, 48_000] {
        for s in [CAST, LR] {
            let mut c = seg(fs);
            c.info_tag = InfoTagMode::None;
            let x = pcm(&c, s);
            let whole = encode_to_vec(pre89(c), &x).unwrap();
            assert_eq!(
                whole,
                encode_to_vec(pre89(c), &x).unwrap(),
                "{fs}: two runs"
            );
            for chunk in [1usize, 577, 8195] {
                let mut e = Encoder::new(pre89(c)).unwrap();
                let mut out = Vec::new();
                for part in x.chunks(2 * chunk) {
                    e.push(part).unwrap();
                    e.drain_into(&mut out);
                }
                e.flush().unwrap();
                e.drain_into(&mut out);
                assert_eq!(out, whole, "{fs} {s:?} push chunk {chunk}");
            }
        }
    }
}
