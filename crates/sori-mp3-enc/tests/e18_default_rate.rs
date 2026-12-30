//! Task E-18 (D-0204): the default stream rate `RateSelect::Auto` — half the rate only on
//! the measured rows (stereo 44.1 / 48 kHz at ≤ 64 kbit/s), the input rate everywhere else;
//! `Input` without the `resample` feature; gapless length and Info tag on the default path;
//! `recommended_sample_rate` unchanged (D-0049).
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names
)]

use std::f64::consts::TAU;

use sori_mp3_core::{FrameIter, InfoTag};
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};
use sori_mp3_enc::{
    lab::{EncoderConfig, InfoTagMode, RateMode, RateReason, RateSelect, RateTable},
    EncodeError, Encoder,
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

/// `c` with the former default (no measured-segment values, D-0217 ② (가)).
fn rate_table_off(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.rate_table = RateTable::Off;
    c
}

fn music(fs: u32, nch: usize, n: usize) -> Vec<f32> {
    let mut x = Vec::with_capacity(n * nch);
    let mut s: u64 = 0x0E18_5EED;
    for i in 0..n {
        let t = i as f64 / f64::from(fs);
        let env = 0.5 + 0.5 * (TAU * 1.7 * t).sin();
        for c in 0..nch {
            s = s
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let noise = ((s >> 40) as f64 / f64::from(1u32 << 24) - 0.5) * 0.05;
            let f = if c == 0 { 330.0 } else { 550.0 };
            let v = 0.3 * env * (TAU * f * t).sin() + 0.1 * (TAU * 4300.0 * t).sin() + noise;
            x.push(v as f32);
        }
    }
    x
}

fn with_rate(mut c: EncoderConfig, r: RateSelect) -> EncoderConfig {
    c.output_rate = r;
    c
}

fn header_rate(mp3: &[u8]) -> u32 {
    FrameIter::new(mp3).nth(1).unwrap().header.sample_rate_hz()
}

/// Mono CBR 32 from 44.1/48 kHz: T-87 ⓗL's half rate (E-27, D-0238) — a rate-table segment.
fn m32(fs: u32, nch: u8, kbps: u16) -> bool {
    nch == 1 && kbps == 32 && matches!(fs, 44_100 | 48_000)
}

/// The stream rate `Auto` should pick: the half rate on the measured rows (built with the
/// `resample` feature), 32 kHz for stereo CBR 96 (E-25, D-0229), the half rate for mono 32
/// (E-27, D-0238), otherwise the input rate.
fn want_rate(fs: u32, nch: u8, kbps: u16) -> u32 {
    let measured = (nch == 2 && kbps <= 64 && matches!(fs, 44_100 | 48_000)) || m32(fs, nch, kbps);
    let s32 = nch == 2 && kbps == 96 && matches!(fs, 44_100 | 48_000);
    if measured && cfg!(feature = "resample") {
        fs / 2
    } else if s32 && cfg!(feature = "resample") {
        32_000
    } else {
        fs
    }
}

/// D-0204 table: `cbr` defaults to `Auto`; only stereo 44.1/48 kHz ≤ 64 kbit/s (and, E-25,
/// stereo 96; E-27, mono 32) leaves the input rate. Every other row (other mono bitrates,
/// stereo > 64, 32 kHz, LSF input, non-MP3 input) keeps the bytes and errors of `Input`; the
/// stereo half rows give the bytes of `Fixed(fs / 2)` without the rate table.
#[test]
fn auto_table() {
    assert_eq!(
        EncoderConfig::cbr(44_100, 2, 64).output_rate,
        RateSelect::Auto
    );
    let rows: [(u32, u8, u16); 22] = [
        // measured: half
        (44_100, 2, 64),
        (48_000, 2, 64),
        (44_100, 2, 56),
        (48_000, 2, 48),
        (44_100, 2, 40),
        (48_000, 2, 32),
        // stereo above 64
        (44_100, 2, 80),
        (44_100, 2, 96), // E-25: the 96 segment, 32 kHz
        (48_000, 2, 128),
        (44_100, 2, 320),
        // mono, every bitrate (E-27: 32 from 44.1/48 kHz is the half rate)
        (44_100, 1, 32),
        (44_100, 1, 48),
        (48_000, 1, 64),
        (44_100, 1, 96),
        (48_000, 1, 128),
        // 32 kHz (→ 16 kHz not measured)
        (32_000, 2, 64),
        (32_000, 2, 48),
        (32_000, 1, 32),
        // already LSF
        (24_000, 2, 64),
        (22_050, 2, 32),
        (16_000, 2, 48),
        (22_050, 1, 64),
    ];
    for (fs, nch, kbps) in rows {
        let tag = format!("{fs} {nch} {kbps}");
        let auto = EncoderConfig::cbr(fs, nch, kbps);
        let input = with_rate(auto, RateSelect::Input);
        let want = want_rate(fs, nch, kbps);
        assert_eq!(auto.stream_sample_rate(), Ok(want), "{tag}");
        assert_eq!(
            Encoder::limits(&auto).unwrap().stream_sample_rate,
            want,
            "{tag} limits"
        );
        let pcm = music(fs, usize::from(nch), 12_000);
        let a = encode_to_vec(auto, &pcm).unwrap();
        assert_eq!(header_rate(&a), want, "{tag} header");
        if want == fs {
            assert_eq!(a, encode_to_vec(input, &pcm).unwrap(), "{tag}: = Input");
        } else if want == 32_000 || m32(fs, nch, kbps) {
            // E-25 (D-0229): the 96 segment's 32 kHz belongs to the rate table (bytes in
            // `e25_default_s32.rs`); `Off` gives the former default, the input rate. E-27
            // (D-0238): so does mono 32's half rate (bytes in `e27_default_m32.rs`).
            let a = encode_to_vec(rate_table_off(auto), &pcm).unwrap();
            assert_eq!(header_rate(&a), fs, "{tag}: Off");
            assert_eq!(a, encode_to_vec(input, &pcm).unwrap(), "{tag}: Off = Input");
        } else {
            // E-24 (D-0226): stereo 64 on `Auto`'s half rate is the S2 segment, which the
            // explicit rates are not — compare the stream without the rate table.
            let a = encode_to_vec(rate_table_off(auto), &pcm).unwrap();
            let f = with_rate(auto, RateSelect::Fixed(want));
            assert_eq!(a, encode_to_vec(f, &pcm).unwrap(), "{tag}: = Fixed(half)");
            // Where `Recommended` also halves (R_eff ≥ 48), it is the same stream.
            if kbps >= 48 {
                let r = with_rate(auto, RateSelect::Recommended);
                assert_eq!(a, encode_to_vec(r, &pcm).unwrap(), "{tag}: = Recommended");
            }
        }
    }
    // Non-MP3 input rates: `Auto` is `Input` there, the same `InvalidSampleRate` as before.
    for fs in [96_000u32, 88_200, 8000, 11_025, 37_800] {
        for (nch, kbps) in [(2u8, 64u16), (2, 128), (1, 64)] {
            assert_eq!(
                Encoder::new(EncoderConfig::cbr(fs, nch, kbps)).unwrap_err(),
                EncodeError::InvalidSampleRate(fs),
                "{fs} {nch} {kbps}"
            );
        }
    }
    // A bitrate that is not an MPEG-1 bitrate stays the same error at the input rate.
    assert_eq!(
        EncoderConfig::cbr(44_100, 2, 50).stream_sample_rate(),
        Ok(44_100)
    );
    assert!(matches!(
        Encoder::new(EncoderConfig::cbr(44_100, 2, 50)).unwrap_err(),
        EncodeError::InvalidBitrate { kbps: 50, .. }
    ));
}

/// The same rule for ABR (the target bitrate) and, since E-11b (17 §10.2), for VBR on its
/// segment key `SEG_V[v]`; ABR 96 / VBR V5 take the 96 segment's 32 kHz (E-25).
#[test]
fn auto_abr_vbr_rates() {
    let mut c = EncoderConfig::cbr(48_000, 2, 64);
    c.mode = RateMode::Abr { kbps: 64 };
    assert_eq!(c.stream_sample_rate(), Ok(want_rate(48_000, 2, 64)));
    c.mode = RateMode::Abr { kbps: 96 };
    assert_eq!(c.stream_sample_rate(), Ok(want_rate(48_000, 2, 96)));
    c.mode = RateMode::Abr { kbps: 112 };
    assert_eq!(c.stream_sample_rate(), Ok(48_000));
    c.mode = RateMode::Vbr { quality: 9 };
    assert_eq!(c.stream_sample_rate(), Ok(want_rate(48_000, 2, 48)));
    c.mode = RateMode::Vbr { quality: 5 };
    assert_eq!(c.stream_sample_rate(), Ok(want_rate(48_000, 2, 96)));
    c.mode = RateMode::Vbr { quality: 4 };
    assert_eq!(c.stream_sample_rate(), Ok(48_000));
}

/// Without the `resample` feature the default never fails for the missing feature: `Auto`
/// is `Input` (stereo 64 at 44.1 kHz stays MPEG-1, the bytes of `Input`).
#[test]
fn auto_without_feature_is_input() {
    let pcm = music(44_100, 2, 8000);
    let auto = EncoderConfig::cbr(44_100, 2, 64);
    let mp3 = encode_to_vec(auto, &pcm).unwrap();
    if cfg!(feature = "resample") {
        assert_eq!(header_rate(&mp3), 22_050);
    } else {
        assert_eq!(header_rate(&mp3), 44_100);
        let input = with_rate(auto, RateSelect::Input);
        assert_eq!(mp3, encode_to_vec(input, &pcm).unwrap());
    }
}

/// Gapless on the default path (E-15 ⑩ form): 44.1 kHz stereo N = 100 000 at 64 kbit/s →
/// our decoder's trimmed length `⌈N·22050/44100⌉`, LAME tag delay + `N_out` + padding = the
/// frame count, `Exact { total_samples: N }` (input samples) passes and gives the same audio.
#[test]
fn default_gapless_and_info_tag() {
    let n = 100_000usize;
    let pcm = music(44_100, 2, n);
    let c = EncoderConfig::cbr(44_100, 2, 64);
    let rate = want_rate(44_100, 2, 64);
    let want = (n as u64 * u64::from(rate)).div_ceil(44_100);
    let mp3 = sori_mp3_enc::lab::encode_to_vec(c, &pcm).unwrap();
    assert_eq!(header_rate(&mp3), rate);
    let d = decode_all(
        &mp3,
        DecoderOptions {
            trim: Trim::Gapless,
            output_channels: None,
        },
    );
    assert_eq!(d.pcm.len() as u64, want * 2, "gapless length");
    let tag = InfoTag::parse(FrameIter::new(&mp3).next().unwrap().bytes).unwrap();
    let lame = tag.lame.unwrap();
    let spf = if rate >= 32_000 { 1152 } else { 576 };
    assert_eq!(
        u64::from(lame.enc_delay) + want + u64::from(lame.enc_padding),
        u64::from(tag.frames.unwrap()) * spf,
        "delay + N_out + padding"
    );
    let mut e = c;
    e.info_tag = InfoTagMode::Exact {
        total_samples: n as u64,
    };
    let mut enc = Encoder::new(e).unwrap();
    let mut s = Vec::new();
    enc.push(&pcm).unwrap();
    enc.flush().unwrap();
    enc.drain_into(&mut s);
    let tl = FrameIter::new(&s).next().unwrap().bytes.len();
    assert_eq!(s[tl..], mp3[tl..], "Exact audio");
    let te = InfoTag::parse(&s[..tl]).unwrap().lame.unwrap();
    assert_eq!(
        (te.enc_delay, te.enc_padding),
        (lame.enc_delay, lame.enc_padding)
    );
}

/// D-0049: `recommended_sample_rate` (the public advice) is unchanged by the new default —
/// stereo ≤ 40 still advises 16 kHz, mono 64 still halves, which `Auto` does not follow.
#[test]
fn recommended_sample_rate_unchanged() {
    let r = |fs, kbps, ch| Encoder::recommended_sample_rate(fs, kbps, ch);
    let a = r(44_100, 64, 2);
    assert_eq!((a.sample_rate, a.reason), (22_050, RateReason::Half));
    assert_eq!(a.alternative, Some(44_100));
    let a = r(44_100, 32, 2);
    assert_eq!((a.sample_rate, a.reason), (16_000, RateReason::To16k));
    let a = r(48_000, 32, 1);
    assert_eq!((a.sample_rate, a.reason), (24_000, RateReason::Half));
    let a = r(44_100, 80, 2);
    assert_eq!(
        (a.sample_rate, a.reason),
        (44_100, RateReason::KeepBorderline)
    );
    assert_eq!(a.alternative, Some(32_000));
    let a = r(32_000, 64, 2);
    assert_eq!((a.sample_rate, a.reason), (16_000, RateReason::Half));
    let a = r(96_000, 64, 2);
    assert_eq!(a.reason, RateReason::UnsupportedInput);
    // A fingerprint over the whole grid (rates × bitrates × channels): any change of the
    // function shows here.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for fs in [
        8000u32, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 96_000,
    ] {
        for kbps in [
            8u16, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 320,
        ] {
            for ch in 0u8..=3 {
                let a = r(fs, kbps, ch);
                let v = format!(
                    "{} {:?} {:?} {}",
                    a.sample_rate, a.reason, a.alternative, a.cutoff_hz
                );
                for b in v.bytes() {
                    h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
                }
            }
        }
    }
    assert_eq!(h, ADVICE_GRID, "recommended_sample_rate grid {h:#018x}");
}

/// FNV-1a of the advice grid, taken on main `5af4360` (before E-18).
const ADVICE_GRID: u64 = 0xc4ed_e5bd_dc7e_45f1;

#[cfg(feature = "resample")]
fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325, |h, &x| {
        (h ^ u64::from(x)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// New default bytes (the rows whose stream rate changed): FNV-1a of `encode_to_vec` of the
/// default configuration on `music(fs, 2, 30 000)`. Taken on `enc/E-18` (first run). The 64
/// rows are encoded with `RateTable::Off` since E-24 (D-0226: S2 v2 + `MsAlways` there —
/// `e24_default_s2_lsf.rs` fixes those bytes), the 48 rows since E-20 (D-0227: ⑧ there —
/// `e20_lsf_v2_default.rs`).
#[cfg(feature = "resample")]
const HALF_ROWS: [(u32, u16, u64); 6] = [
    (44_100, 64, 0x37b0_198d_65d2_b6f2),
    (48_000, 64, 0xa4e1_6ec4_0917_d545),
    (44_100, 48, 0x988a_893b_3134_274c),
    (48_000, 56, 0x8818_f49f_d1f8_c800),
    (44_100, 32, 0x97fb_fa0b_69f8_226c),
    (48_000, 40, 0x5736_9b72_f28b_d099),
];

/// The default bytes of the changed rows are fixed (with the `resample` feature).
#[cfg(feature = "resample")]
#[test]
fn default_half_fingerprints() {
    let got: Vec<(u32, u16, u64)> = HALF_ROWS
        .iter()
        .map(|&(fs, kbps, _)| {
            let mut c = EncoderConfig::cbr(fs, 2, kbps);
            if kbps == 64 || kbps == 48 {
                c = rate_table_off(c);
            }
            let mp3 = encode_to_vec(c, &music(fs, 2, 30_000)).unwrap();
            assert_eq!(header_rate(&mp3), fs / 2, "{fs} {kbps}");
            (fs, kbps, fnv(&mp3))
        })
        .collect();
    for g in &got {
        println!("    ({}, {}, {:#018x}),", g.0, g.1, g.2);
    }
    assert_eq!(got, HALF_ROWS);
}
