//! Task E-30 (D-0249·D-0263): the CBR 256 stereo default = T-104 `CMpA` (CM′ + A12):
//! `--rate-table off` + B4 with `--ath-offset -12` in place of B4's −6, + r3
//! (`--short-reservoir-draw rule:4,4,0,1`) + `--ms always`; **no** C29. Filled by
//! [`RateTable::Auto`] for `Preset::Normal` ∧ CBR 256 ∧ two channels ∧ an MPEG-1 44.1/48 kHz
//! stream. 320 stays B4 alone (E-29, `e29_default_b4_hi.rs`, which also keeps the main
//! fingerprints outside the segment: mono 256·320, `Fast`, 32…224, 32 kHz and LSF inputs,
//! explicit output rates, VBR, ABR refused).
//!
//! The MD5 table was taken on main `15766161f` (`--features experiments,resample`, the
//! `CMPA_EXPLICIT` column = T-104 `CMpA` given explicitly, [`t104_cmpa`]) with
//! `e21_signals.rs`/`e22_signals.rs` and the L = R input.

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
use sori_mp3_enc::lab::{NsProfile, NsScale, SfRepr, SfSmooth};
use sori_mp3_enc::{
    lab::{EncoderConfig, InfoTagMode, RateMode, RateTable},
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

/// T-104 `CMpA` given explicitly ([`t104_cmpa`]) on main `15766161f`: the new default.
const CMPA_EXPLICIT: [(u32, Sig, &str); 10] = [
    (44_100, WIDE, "f10d12416c2be4f36f4c04b0618b6c32"),
    (44_100, NEAR, "b5197ea0267264cc1dd2d972a818c3b4"),
    (44_100, LR, "15bbe0ed14edf1cbb63e38a3e5aef423"),
    (44_100, CLICKS, "fc69ef4b81e2bb391d68fa4f642813fd"),
    (44_100, CAST, "f611b3e7d50ef4da1ae169acd75ebc8c"),
    (48_000, WIDE, "00821709cbbd344de8a68a6f2ba3a379"),
    (48_000, NEAR, "a0324e3172666d3cd402ed6556562935"),
    (48_000, LR, "40ea3ca0e9d6821c616d187a2b41f081"),
    (48_000, CLICKS, "4a6a3a9ba8caa2852f58d772325590d1"),
    (48_000, CAST, "c069f285c1cdc70d449a07dea0ad0840"),
];
/// The former 256 default (E-29: B4 alone) on the same inputs, main `fb5b95b` = `15766161f`
/// (`e29_default_b4_hi.rs` `B_EXPLICIT`): E-30 changes every one of these.
const B4_SEG: [(u32, Sig, &str); 10] = [
    (44_100, WIDE, "49fbde0b92a86bdb2120cb27791d1c9e"),
    (44_100, NEAR, "e0a00b9d80d9eb5dcca19058ba801f89"),
    (44_100, LR, "475b4b8abef17a24f41eddebfd916662"),
    (44_100, CLICKS, "593d0e02c4d23ace846185a4a5caede1"),
    (44_100, CAST, "db9a92483a85ddaf451f05f759e319e0"),
    (48_000, WIDE, "5b9c0036c16555d9bacb3cd6cfa0d511"),
    (48_000, NEAR, "dc301f957baebea095927894856120d2"),
    (48_000, LR, "3e3c26449b474c8dc1a42c1397b6fb85"),
    (48_000, CLICKS, "bed05eafcc88ccc89ef409ecadd3963b"),
    (48_000, CAST, "75333054f5e3ff1f9d8fe92df93e9c85"),
];
/// `rate_table = Off` at 256 (the default before E-29), main `fb5b95b` (`e29` `BASE_SEG`).
const OFF_SEG: [(u32, Sig, &str); 10] = [
    (44_100, WIDE, "09b2f0ffa11f1973a29a001eb3412416"),
    (44_100, NEAR, "ff066c4bea8f67810274a97d778b4c51"),
    (44_100, LR, "b77c8c216ce70b781a95119c50170f27"),
    (44_100, CLICKS, "11911a19970871a24f16d16fd27dd9c6"),
    (44_100, CAST, "c92d7e500d74ce66543462939f1b2860"),
    (48_000, WIDE, "f3642206608ab675fda17c5b33e04a56"),
    (48_000, NEAR, "de3c753b9ede07e3576b87df6ce77145"),
    (48_000, LR, "c27591df942ce5231b7ad8a37947200d"),
    (48_000, CLICKS, "9ac3f94c8c20605d8609e3927ad87313"),
    (48_000, CAST, "b62c75d7ca8dbf27c5e2c24f3de23143"),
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

/// Tasks E-89·E-90 (D-0469·D-0470): the bytes compared here are main's before C70 (CBR 256)
/// and C71 (CBR 112·128) became defaults — the off paths (no effect on any other cell).
fn enc(mut c: EncoderConfig, s: Sig) -> Vec<u8> {
    c.overrides.no_hf21 = true;
    c.overrides.no_rescue = true;
    c.overrides.no_v2_all3 = true;
    encode_to_vec(c, &pcm(&c, s)).unwrap()
}

fn md5_of(c: EncoderConfig, s: Sig) -> String {
    md5(&enc(c, s))
}

fn seg(fs: u32) -> EncoderConfig {
    EncoderConfig::cbr(fs, 2, 256)
}

fn off(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.rate_table = RateTable::Off;
    c
}

/// B4 with ATH −12 (explicit B4 values need the `experiments` build).
#[cfg(feature = "experiments")]
fn b4_a12(c: EncoderConfig) -> EncoderConfig {
    let mut c = off(c);
    let o = &mut c.overrides;
    o.sf_smooth = SfSmooth::Scfsi { margin_tenths: 30 };
    o.sf_repr = SfRepr::Bits;
    o.ns_profile = NsProfile::Table(NsScale::Full);
    o.ath_offset_db = -12;
    c
}

/// T-104 `CMpA` (`t104-run.sh` `CMpA`): `--rate-table off` + B4 + r3 + `--ms always` +
/// `--ath-offset -12` (r3 and `MsAlways` given explicitly need the `experiments` build).
#[cfg(feature = "experiments")]
fn t104_cmpa(c: EncoderConfig) -> EncoderConfig {
    use sori_mp3_enc::lab::{MsStereo, ShortDrawRule, ShortReservoirDraw};
    let mut c = b4_a12(c);
    let o = &mut c.overrides;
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

/// `CMpA` + C41 `HfCap(5)`: the 256 default since E-32 (D-0267).
#[cfg(feature = "experiments")]
fn cmpa_hc5(c: EncoderConfig) -> EncoderConfig {
    let mut c = t104_cmpa(c);
    c.overrides.ath_shape = sori_mp3_enc::lab::AthShape::HfCap(5);
    c
}

/// Prints the `CMPA_EXPLICIT` table (run on main before the change).
#[cfg(feature = "experiments")]
#[test]
#[ignore = "table dump"]
fn dump() {
    for fs in [44_100u32, 48_000] {
        for s in SIGS {
            println!("({fs}, {s:?}, \"{}\"),", md5_of(t104_cmpa(seg(fs)), s));
        }
    }
}

/// E-30's default bytes were main + T-104 `CMpA` given explicitly ([`CMPA_EXPLICIT`], kept
/// live by [`segment_default_is_t104_cmpa_live`]); since E-32 the default adds C41
/// `HfCap(5)` (`e32_default_hc5_256.rs` holds those bytes). Both differ from the former (B4)
/// default (both builds). `RateSelect::Input` is the same stream.
#[test]
fn segment_default_is_t104_cmpa_bytes() {
    for ((fs, s, want), (f2, s2, old)) in CMPA_EXPLICIT.iter().zip(&B4_SEG) {
        assert_eq!((fs, s), (f2, s2));
        assert_ne!(&md5_of(seg(*fs), *s), old, "{fs} Hz {s:?}: still B4");
        assert_ne!(want, old, "{fs} Hz {s:?}");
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

/// The same with `CMpA` encoded live (the `experiments` build).
#[cfg(feature = "experiments")]
#[test]
fn segment_default_is_t104_cmpa_live() {
    for (fs, s, want) in CMPA_EXPLICIT {
        assert_eq!(md5_of(t104_cmpa(seg(fs)), s), want, "{fs} Hz {s:?}");
    }
}

/// `RateTable::Off` gives the default before E-29 back; 320 keeps B4 alone (E-29 bytes —
/// `e29_default_b4_hi.rs` checks the table; here, live in the `experiments` build, that the
/// 320 default is B4 with ATH −6, not −12).
#[test]
fn rate_table_off_and_320() {
    for (fs, s, old) in OFF_SEG {
        assert_eq!(md5_of(off(seg(fs)), s), old, "{fs} Hz {s:?}");
    }
    #[cfg(feature = "experiments")]
    {
        let mut c = EncoderConfig::cbr(44_100, 2, 320);
        assert_eq!(enc(c, NEAR), {
            let mut b = off(c);
            b.overrides.sf_smooth = SfSmooth::Scfsi { margin_tenths: 30 };
            b.overrides.sf_repr = SfRepr::Bits;
            b.overrides.ns_profile = NsProfile::Table(NsScale::Full);
            b.overrides.ath_offset_db = -6;
            enc(b, NEAR)
        });
        c.overrides.ath_offset_db = -12;
        assert_ne!(enc(c, NEAR), enc(EncoderConfig::cbr(44_100, 2, 320), NEAR));
    }
}

/// Explicit values keep precedence field by field (ATH, M/S, sf smoothing; E-32's `HfCap(5)`
/// stays filled).
#[cfg(feature = "experiments")]
#[test]
fn explicit_values_take_precedence() {
    use sori_mp3_enc::lab::MsStereo;
    let mut a = seg(44_100);
    a.overrides.ath_offset_db = -6;
    let mut want = cmpa_hc5(seg(44_100));
    want.overrides.ath_offset_db = -6;
    assert_eq!(enc(a, CAST), enc(want, CAST), "ATH −6");
    let mut m = seg(48_000);
    m.overrides.ms_stereo = MsStereo::LrOnly;
    let mut want = cmpa_hc5(seg(48_000));
    want.overrides.ms_stereo = MsStereo::LrOnly;
    assert_eq!(enc(m, NEAR), enc(want, NEAR), "LrOnly");
    let mut s = seg(48_000);
    s.overrides.sf_smooth = SfSmooth::Scfsi { margin_tenths: 5 };
    let mut want = cmpa_hc5(seg(48_000));
    want.overrides.sf_smooth = SfSmooth::Scfsi { margin_tenths: 5 };
    assert_eq!(enc(s, WIDE), enc(want, WIDE), "Scfsi 5");
}

/// The experiment paths: `Hull` and the flat quantiser keep their bytes; the `FastV1` outer
/// layer takes B4 with ATH −12 (B4 is not `Draw`-only, E-29's precedent; and E-32's `HfCap(5)`)
/// but neither r3 nor
/// `MsAlways` (both measured on `Draw` only — as S2's `MsAlways` at 128).
#[cfg(feature = "experiments")]
#[test]
fn experiment_paths() {
    use sori_mp3_enc::lab::{Outer, QuantSearch, Quantiser};
    let mut h = seg(44_100);
    h.overrides.quant_search = QuantSearch::Hull;
    assert_eq!(enc(h, CAST), enc(off(h), CAST), "hull");
    let mut f = seg(48_000);
    f.overrides.quantiser = Quantiser::Flat;
    assert_eq!(enc(f, NEAR), enc(off(f), NEAR), "flat");
    let mut v1 = seg(44_100);
    v1.overrides.outer = Outer::FastV1;
    let mut want = b4_a12(v1);
    want.overrides.ath_shape = sori_mp3_enc::lab::AthShape::HfCap(5);
    want.overrides.outer = Outer::FastV1;
    for s in [CAST, NEAR] {
        assert_eq!(enc(v1, s), enc(want, s), "FastV1 {s:?}");
    }
}

/// No S2 v2 split at 256 (CM′ has no `--gain-ms-split`): the split never runs, and with
/// `MsAlways` the near-mono input codes M/S.
#[test]
fn no_s2_split() {
    let c = seg(44_100);
    let mut e = Encoder::new(c).unwrap();
    e.push(&pcm(&c, WIDE)).unwrap();
    e.flush().unwrap();
    assert_eq!(e.stats().gain_ms.granules, 0);
}

/// ABR 256 codes since E-11c on E-29's row (`CMpA` is the caller's CBR 256 only — no
/// ATH −12, r3 off as in every ABR stream); VBR keys never reach 256 (E-29 table checks the
/// bytes).
#[test]
fn abr_keeps_the_e29_row() {
    let mut c = seg(44_100);
    c.mode = RateMode::Abr { kbps: 256 };
    let abr = encode_to_vec(c, &pcm(&c, NEAR)).unwrap();
    let mut a12 = c;
    a12.overrides.ath_offset_db = -12;
    assert_ne!(abr, encode_to_vec(a12, &pcm(&a12, NEAR)).unwrap());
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
            let mp3 = encode_to_vec(c, &x).unwrap();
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
        for s in [CAST, CLICKS, LR] {
            let mut c = seg(fs);
            c.info_tag = InfoTagMode::None;
            let x = pcm(&c, s);
            let whole = sori_mp3_enc::lab::encode_to_vec(c, &x).unwrap();
            assert_eq!(
                whole,
                sori_mp3_enc::lab::encode_to_vec(c, &x).unwrap(),
                "{fs}: two runs"
            );
            for chunk in [1usize, 577, 8195] {
                let mut e = Encoder::new(c).unwrap();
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
