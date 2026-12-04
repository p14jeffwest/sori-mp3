//! Task E-71 (D-0390, API.md §5.1 E-a): the user façade gives the bytes of the
//! [`EncoderConfig`] of the same meaning (API.md §2.1 — written out here by hand, not through
//! `Settings::config`), `encode_with_progress` = `encode`, and the error split.

use alloc::vec::Vec;

use crate::{
    encode, encode_i16, encode_to_vec, encode_with_progress, EncodeError, Encoder, EncoderConfig,
    ErrorKind, Feature, InfoTagMode, OutputRate, Quality, RateMode, RateSelect, Settings,
};

/// Deterministic test signals, interleaved, `ms` milliseconds: 0 two tones + click train,
/// 1 white noise (LCG), 2 log sweep 100 Hz – 15 kHz, 3 silence then a decaying burst,
/// 4 castanet-like clicks over a low tone.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
pub(super) fn signal(kind: u8, rate: u32, channels: u8, ms: u32) -> Vec<f32> {
    let n = (u64::from(rate) * u64::from(ms) / 1000) as usize;
    let fs = rate as f32;
    let tau = core::f32::consts::TAU;
    let mut seed = 0x1234_5678u32;
    let mut out = Vec::with_capacity(n * usize::from(channels));
    for i in 0..n {
        let t = i as f32 / fs;
        for ch in 0..channels {
            let c = f32::from(ch);
            let x = match kind {
                0 => {
                    let click = if i % (rate as usize / 4) < 40 {
                        0.3
                    } else {
                        0.0
                    };
                    0.4 * (tau * (440.0 + 220.0 * c) * t).sin()
                        + 0.1 * (tau * 5_000.0 * t).sin()
                        + click
                }
                1 => {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    ((seed >> 8) as f32 / 8_388_608.0 - 1.0) * 0.3
                }
                2 => {
                    let dur = ms as f32 / 1000.0;
                    let k = (15_000.0f32 / 100.0).ln() / dur;
                    let phase = tau * 100.0 * ((k * t).exp() - 1.0) / k;
                    0.5 * (phase + c).sin()
                }
                3 => {
                    if t < 0.3 {
                        0.0
                    } else {
                        let e = (-(t - 0.3) * 6.0).exp();
                        0.6 * e * (tau * (1_000.0 + 300.0 * c) * t).sin()
                    }
                }
                _ => {
                    let click = if i % (rate as usize / 9) < 12 {
                        0.7
                    } else {
                        0.0
                    };
                    0.2 * (tau * 110.0 * t).sin() + click * if i % 2 == 0 { 1.0 } else { -1.0 }
                }
            };
            out.push(x);
        }
    }
    out
}

/// API.md §2.1 by hand: the configuration a façade setting means.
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

const QUALITIES: [Quality; 8] = [
    Quality::HighQuality,
    Quality::Standard,
    Quality::Small,
    Quality::COMPATIBLE,
    Quality::Cbr(128),
    Quality::Abr(160),
    Quality::Vbr(0),
    Quality::Vbr(5),
];

/// Every quality × the five signals × 44.1 / 48 kHz × stereo / mono: façade bytes = the
/// configuration's bytes (the presets on every cell, the advanced values on a slice).
#[test]
fn e71_facade_bytes_equal_config() {
    let mut cells = 0;
    for kind in 0..5u8 {
        for rate in [44_100, 48_000] {
            for ch in [2u8, 1] {
                let pcm = signal(kind, rate, ch, 400);
                for (i, &q) in QUALITIES.iter().enumerate() {
                    // The three presets everywhere; the advanced ones on alternating cells.
                    if i >= 3 && (usize::from(kind) + i) % 2 == 1 {
                        continue;
                    }
                    let s = Settings::new(rate, ch, q);
                    let ours = encode(&s, &pcm).unwrap();
                    let want = encode_to_vec(by_hand(rate, ch, q), &pcm).unwrap();
                    assert_eq!(ours, want, "{kind} {rate} {ch} {q:?}");
                    cells += 1;
                }
            }
        }
    }
    assert!(cells >= 5 * 2 * 2 * 3);
}

/// `OutputRate` and `gapless_tag` map onto `RateSelect` and `InfoTagMode::None`.
#[test]
fn e71_output_rate_and_tag_map() {
    let pcm = signal(0, 44_100, 2, 400);
    let s = Settings::new(44_100, 2, Quality::Cbr(64));
    for (o, r) in [
        (OutputRate::Auto, RateSelect::Auto),
        (OutputRate::Keep, RateSelect::Input),
        (OutputRate::Fixed(32_000), RateSelect::Fixed(32_000)),
    ] {
        let want = encode_to_vec(
            by_hand(44_100, 2, Quality::Cbr(64)).with_output_rate(r),
            &pcm,
        );
        assert_eq!(encode(&s.with_output_rate(o), &pcm), want, "{o:?}");
    }
    let mut cfg = by_hand(44_100, 2, Quality::Standard);
    cfg.info_tag = InfoTagMode::None;
    let ours = encode(
        &Settings::new(44_100, 2, Quality::Standard).with_gapless_tag(false),
        &pcm,
    );
    assert_eq!(ours, encode_to_vec(cfg, &pcm));
    // Without the tag the stream is shorter by exactly one frame or more.
    let tagged = encode(&Settings::new(44_100, 2, Quality::Standard), &pcm).unwrap();
    assert!(tagged.len() > ours.unwrap().len());
    assert_eq!(
        Settings::new(1, 1, Quality::Small).output_rate,
        OutputRate::default()
    );
}

/// `encode_with_progress` = `encode` (both passes of V1 included), the fraction starts at 0,
/// never falls, stays in `0..=1` and ends at 1; V1 reports more steps (two passes).
#[test]
fn e71_progress_same_bytes() {
    let mut steps = Vec::new();
    for (rate, ch) in [(44_100, 2u8), (48_000, 1)] {
        let pcm = signal(2, rate, ch, 1_200);
        for q in [
            Quality::HighQuality,
            Quality::Standard,
            Quality::Small,
            Quality::COMPATIBLE,
        ] {
            let s = Settings::new(rate, ch, q);
            let mut seen: Vec<f32> = Vec::new();
            let got = encode_with_progress(&s, &pcm, &mut |f| seen.push(f)).unwrap();
            assert_eq!(got, encode(&s, &pcm).unwrap(), "{rate} {ch} {q:?}");
            assert_eq!(seen.first(), Some(&0.0), "{q:?}");
            assert_eq!(seen.last(), Some(&1.0), "{q:?}");
            assert!(seen.windows(2).all(|w| w[0] <= w[1]), "{q:?} monotone");
            assert!(seen.iter().all(|f| (0.0..=1.0).contains(f)), "{q:?}");
            steps.push((q, seen.len()));
        }
    }
    let hq = steps
        .iter()
        .find(|(q, _)| *q == Quality::HighQuality)
        .unwrap()
        .1;
    let std = steps
        .iter()
        .find(|(q, _)| *q == Quality::Standard)
        .unwrap()
        .1;
    assert!(
        hq > std,
        "V1's light first pass reports too ({hq} vs {std})"
    );
}

/// A refused setting reports nothing but the error.
#[test]
fn e71_progress_error() {
    let mut seen = 0;
    let r = encode_with_progress(
        &Settings::new(44_100, 3, Quality::Small),
        &[0.0; 64],
        &mut |_| {
            seen += 1;
        },
    );
    assert_eq!(r, Err(EncodeError::InvalidChannels(3)));
    assert_eq!(seen, 0);
}

/// `encode_i16` = `encode` of `x / 32768` = the streaming `push_i16` path's scale.
#[test]
fn e71_encode_i16() {
    #[allow(clippy::cast_possible_truncation)]
    let pcm16: Vec<i16> = signal(0, 48_000, 2, 400)
        .iter()
        .map(|&x| (x * 32_767.0) as i16)
        .collect();
    let pcm: Vec<f32> = pcm16.iter().map(|&v| f32::from(v) / 32768.0).collect();
    for q in [Quality::HighQuality, Quality::Small] {
        let s = Settings::new(48_000, 2, q);
        assert_eq!(encode_i16(&s, &pcm16), encode(&s, &pcm), "{q:?}");
    }
}

/// Streaming from settings = `Encoder::new` of the same configuration (no tag, D-0390 Q4);
/// for every choice but V1 it is `encode` without its tag frame; `finish` ends the stream.
#[test]
fn e71_streaming_facade() {
    let pcm = signal(4, 44_100, 2, 600);
    for q in [
        Quality::HighQuality,
        Quality::Standard,
        Quality::Small,
        Quality::COMPATIBLE,
    ] {
        let s = Settings::new(44_100, 2, q);
        let mut ours = Vec::new();
        let mut enc = Encoder::from_settings(&s).unwrap();
        for piece in pcm.chunks(3_001) {
            enc.push(piece).unwrap();
            enc.drain_into(&mut ours);
        }
        let tail = enc.finish(&mut ours).unwrap();
        assert!(tail > 0);
        assert_eq!(
            enc.finish(&mut ours).unwrap(),
            0,
            "a second finish adds nothing"
        );
        assert!(enc.info_frame().is_none(), "{q:?}: no tag when streaming");
        let mut want = Vec::new();
        let mut e = Encoder::new(by_hand(44_100, 2, q)).unwrap();
        e.push(&pcm).unwrap();
        e.flush().unwrap();
        e.drain_into(&mut want);
        assert_eq!(ours, want, "{q:?}");
        let untagged = encode(&s.with_gapless_tag(false), &pcm).unwrap();
        if q == Quality::HighQuality {
            assert_ne!(ours, untagged, "streaming V1 is one pass");
        } else {
            assert_eq!(ours, untagged, "{q:?}");
        }
    }
}

/// `EncodeError::kind`: input, option, internal.
#[test]
fn e71_error_kind() {
    let pcm = alloc::vec![0.0f32; 4_608];
    let kind = |s: Settings| encode(&s, &pcm).unwrap_err().kind();
    assert_eq!(
        kind(Settings::new(2_000, 2, Quality::Small)),
        ErrorKind::InvalidInput
    );
    assert_eq!(
        kind(Settings::new(44_100, 3, Quality::Small)),
        ErrorKind::InvalidInput
    );
    assert_eq!(
        kind(Settings::new(44_100, 2, Quality::Cbr(100))),
        ErrorKind::InvalidOption
    );
    assert_eq!(
        kind(Settings::new(44_100, 2, Quality::Vbr(10))),
        ErrorKind::InvalidOption
    );
    // Task E-72: `Auto` resamples other rates; without `resample` they are the input's fault.
    #[cfg(not(feature = "resample"))]
    assert_eq!(
        kind(Settings::new(96_000, 2, Quality::Standard)),
        ErrorKind::InvalidInput,
        "Auto without a resampler takes MP3 rates only"
    );
    #[cfg(feature = "resample")]
    assert!(encode(
        &Settings::new(96_000, 2, Quality::Standard).with_output_rate(OutputRate::Fixed(48_000)),
        &pcm
    )
    .is_ok());
    assert_eq!(EncodeError::PushAfterFlush.kind(), ErrorKind::Internal);
    assert_eq!(
        EncodeError::Unsupported(Feature::Resample).kind(),
        ErrorKind::Internal
    );
    assert_eq!(
        EncodeError::Unsupported(Feature::Vbr).kind(),
        ErrorKind::InvalidOption
    );
    let mut enc = Encoder::from_settings(&Settings::new(44_100, 2, Quality::Small)).unwrap();
    enc.finish(&mut Vec::new()).unwrap();
    assert_eq!(enc.push(&pcm).unwrap_err().kind(), ErrorKind::Internal);
}

/// `Settings::stream_sample_rate` = the configuration's stream rate.
#[test]
fn e71_stream_rate() {
    let s = Settings::new(44_100, 2, Quality::Cbr(64));
    // Without `resample` the default does not halve (E-72 found this E-71 line ran only with it).
    let half = if cfg!(feature = "resample") {
        22_050
    } else {
        44_100
    };
    assert_eq!(s.stream_sample_rate(), Ok(half), "Auto halves stereo 64");
    assert_eq!(
        s.with_output_rate(OutputRate::Keep).stream_sample_rate(),
        Ok(44_100)
    );
    assert_eq!(
        Settings::new(48_000, 2, Quality::HighQuality).stream_sample_rate(),
        Ok(48_000)
    );
    // Task E-72: `Auto` codes 96 kHz as its 48 kHz version (refused without `resample`).
    assert_eq!(
        Settings::new(96_000, 2, Quality::Standard).stream_sample_rate(),
        if cfg!(feature = "resample") {
            Ok(48_000)
        } else {
            Err(EncodeError::InvalidSampleRate(96_000))
        }
    );
}
