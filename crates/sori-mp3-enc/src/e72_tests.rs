//! Task E-72 (D-0394 ④, API.md §5.1 E-b): [`OutputRate::Auto`] takes input rates that are not
//! MPEG-1 rates by resampling to the family's MPEG-1 stream rate — the Gopang example policy
//! of task E-69 (`examples/gopang_encode.rs` `stream_rate_for`), written out here by hand on
//! [`EncoderConfig`] — while 32 / 44.1 / 48 kHz input keeps the bytes of `RateSelect::Auto`.

use crate::e71_tests::signal;
use crate::{encode, encode_to_vec, EncodeError, Encoder, EncoderConfig, ErrorKind};
#[cfg(feature = "resample")]
use crate::{OutputRate, RateSelect};
use crate::{Quality, RateMode, Settings};

/// The façade quality's configuration with the default (`Auto`) stream rate (API.md §2.1).
fn by_hand(rate: u32, ch: u8, q: Quality) -> EncoderConfig {
    let mode = match q {
        Quality::HighQuality => RateMode::Vbr { quality: 1 },
        Quality::Standard => RateMode::Abr { kbps: 160 },
        Quality::Small => RateMode::Abr { kbps: 128 },
        Quality::Cbr(kbps) => RateMode::Cbr { kbps },
        Quality::Abr(kbps) => RateMode::Abr { kbps },
        Quality::Vbr(quality) => RateMode::Vbr { quality },
    };
    EncoderConfig {
        mode,
        ..EncoderConfig::cbr(rate, ch, 128)
    }
}

/// `gopang_encode.rs` `config` (task E-69): for a rate outside 32 / 44.1 / 48 kHz, the
/// stream rate `Auto` picks at the family's MPEG-1 rate, as `Fixed`.
#[cfg(feature = "resample")]
fn gopang_policy(rate: u32, ch: u8, q: Quality) -> EncoderConfig {
    let mut cfg = by_hand(rate, ch, q);
    let family = match rate {
        32_000 | 44_100 | 48_000 => return cfg,
        hz if hz % 11_025 == 0 => 44_100,
        _ => 48_000,
    };
    let mut at_family = cfg;
    at_family.sample_rate = family;
    let hz = at_family.stream_sample_rate().unwrap_or(family);
    cfg.output_rate = RateSelect::Fixed(hz);
    cfg
}

const PRESETS: [Quality; 4] = [
    Quality::HighQuality,
    Quality::Standard,
    Quality::Small,
    Quality::COMPATIBLE,
];

/// The rates of the task's byte table ②.
#[cfg(feature = "resample")]
const OTHER_RATES: [u32; 9] = [
    8_000, 11_025, 16_000, 22_050, 24_000, 64_000, 88_200, 96_000, 192_000,
];

/// MPEG-1 input rates: `Auto` = `RateSelect::Auto`, as in E-71 (32 kHz added here).
#[test]
fn e72_mpeg1_rates_unchanged() {
    for rate in [32_000, 44_100, 48_000] {
        for ch in [2u8, 1] {
            let pcm = signal(u8::from(ch == 1) + 1, rate, ch, 300);
            for q in PRESETS {
                let ours = encode(&Settings::new(rate, ch, q), &pcm).unwrap();
                let want = encode_to_vec(by_hand(rate, ch, q), &pcm).unwrap();
                assert_eq!(ours, want, "{rate} {ch} {q:?}");
            }
        }
    }
}

/// Byte table ② by hand: the nine other rates × the three presets + CBR 192 × stereo /
/// mono — façade `Auto` bytes = the Gopang policy's `EncoderConfig` bytes, at an MPEG-1 rate.
#[cfg(feature = "resample")]
#[test]
fn e72_other_rates_follow_gopang_policy() {
    let mut cells = 0;
    for (i, rate) in OTHER_RATES.into_iter().enumerate() {
        for ch in [2u8, 1] {
            #[allow(clippy::cast_possible_truncation)]
            let pcm = signal((i % 5) as u8, rate, ch, 300);
            for q in PRESETS {
                let s = Settings::new(rate, ch, q);
                let want_cfg = gopang_policy(rate, ch, q);
                let RateSelect::Fixed(hz) = want_cfg.output_rate else {
                    unreachable!()
                };
                assert_eq!(s.stream_sample_rate(), Ok(hz), "{rate} {ch} {q:?}");
                assert!(
                    matches!(hz, 32_000 | 44_100 | 48_000),
                    "{rate} {ch} {q:?} → {hz}"
                );
                let family = if rate % 11_025 == 0 { 44_100 } else { 48_000 };
                assert!(hz == family || hz == 32_000, "{rate} {q:?} → {hz}");
                let ours = encode(&s, &pcm).unwrap();
                assert_eq!(
                    ours,
                    encode_to_vec(want_cfg, &pcm).unwrap(),
                    "{rate} {ch} {q:?}"
                );
                // `Fixed` by hand on the façade gives the same bytes too.
                let fixed = s.with_output_rate(OutputRate::Fixed(hz));
                assert_eq!(ours, encode(&fixed, &pcm).unwrap(), "{rate} {ch} {q:?}");
                cells += 1;
            }
        }
    }
    assert_eq!(cells, 9 * 2 * 4);
}

/// Where the presets land: the family's MPEG-1 rate (VBR and 192 kbit/s keep 44.1 / 48 kHz).
#[cfg(feature = "resample")]
#[test]
fn e72_stream_rates() {
    for (rate, want) in [
        (96_000, 48_000),
        (192_000, 48_000),
        (64_000, 48_000),
        (88_200, 44_100),
        (22_050, 44_100),
        (11_025, 44_100),
        (24_000, 48_000),
        (16_000, 48_000),
        (8_000, 48_000),
    ] {
        for q in [Quality::HighQuality, Quality::Standard, Quality::COMPATIBLE] {
            assert_eq!(
                Settings::new(rate, 2, q).stream_sample_rate(),
                Ok(want),
                "{rate} {q:?}"
            );
        }
    }
    // `Keep` still keeps an MPEG-2 rate.
    assert_eq!(
        Settings::new(22_050, 2, Quality::Cbr(64))
            .with_output_rate(OutputRate::Keep)
            .stream_sample_rate(),
        Ok(22_050)
    );
}

/// Rates the resampler cannot take are the input's fault, under `Auto` too.
#[test]
fn e72_refused_rates() {
    let pcm = alloc::vec![0.0f32; 4_608];
    for rate in [0, 2_000, 3_999, 400_000, 1_000_000] {
        for q in PRESETS {
            let s = Settings::new(rate, 2, q);
            let e = encode(&s, &pcm).unwrap_err();
            assert_eq!(e, EncodeError::InvalidSampleRate(rate), "{rate} {q:?}");
            assert_eq!(e.kind(), ErrorKind::InvalidInput);
            assert_eq!(s.stream_sample_rate(), Err(e));
            assert_eq!(Encoder::from_settings(&s).unwrap_err(), e);
        }
    }
    // In range, but more than 12 × the stream rate: 352.8 kHz stereo CBR 64 → 22.05 kHz.
    #[cfg(feature = "resample")]
    {
        let e = encode(&Settings::new(352_800, 2, Quality::Cbr(64)), &pcm).unwrap_err();
        assert_eq!(e, EncodeError::InvalidSampleRate(352_800));
        assert_eq!(e.kind(), ErrorKind::InvalidInput);
    }
}

/// Without `resample`: the MPEG-2 rates code as before, other rates are `InvalidInput`
/// (not the build-problem `Internal` of `Unsupported(Resample)`).
#[cfg(not(feature = "resample"))]
#[test]
fn e72_without_resample() {
    let pcm = signal(0, 22_050, 2, 300);
    for q in PRESETS {
        let s = Settings::new(22_050, 2, q);
        let want = encode_to_vec(by_hand(22_050, 2, q), &pcm);
        assert_eq!(encode(&s, &pcm), want, "{q:?}");
    }
    for rate in [8_000, 11_025, 64_000, 88_200, 96_000, 192_000] {
        let e = encode(&Settings::new(rate, 2, Quality::Standard), &pcm).unwrap_err();
        assert_eq!(e, EncodeError::InvalidSampleRate(rate));
        assert_eq!(e.kind(), ErrorKind::InvalidInput);
    }
}

/// The streaming encoder takes the same stream rate (one pass, no tag).
#[cfg(feature = "resample")]
#[test]
fn e72_streaming_auto() {
    let pcm = signal(0, 96_000, 2, 300);
    let s = Settings::new(96_000, 2, Quality::Small);
    assert_eq!(s.stream_sample_rate(), Ok(48_000));
    let mut enc = Encoder::from_settings(&s).unwrap();
    let mut out = alloc::vec::Vec::new();
    enc.push(&pcm).unwrap();
    enc.finish(&mut out).unwrap();
    let mut want_enc = Encoder::new(gopang_policy(96_000, 2, Quality::Small)).unwrap();
    let mut want = alloc::vec::Vec::new();
    want_enc.push(&pcm).unwrap();
    want_enc.finish(&mut want).unwrap();
    assert_eq!(out, want);
}
