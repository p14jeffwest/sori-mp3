//! D-18: encode with `sori_mp3::enc`, decode with the crate root (feature `encoder`).
#![cfg(feature = "encoder")]
#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]

use sori_mp3::enc::{
    encode, encode_i16, encode_with_progress, EncodeError, ErrorKind, OutputRate, Quality, Settings,
};
use sori_mp3::{decode_all, DecoderOptions};

/// One second of a 440 Hz / 660 Hz pair, stereo, 44.1 kHz, interleaved.
fn tone() -> Vec<f32> {
    (0..44_100)
        .flat_map(|n| {
            let t = n as f32 / 44_100.0;
            [
                0.5 * (core::f32::consts::TAU * 440.0 * t).sin(),
                0.5 * (core::f32::consts::TAU * 660.0 * t).sin(),
            ]
        })
        .collect()
}

#[test]
fn encode_then_decode_gives_the_input_back() {
    let pcm = tone();
    let mp3 = encode(&Settings::new(44_100, 2, Quality::Standard), &pcm).unwrap();
    let out = decode_all(&mp3, DecoderOptions::default());
    let format = out.format.expect("audio");
    assert_eq!((format.sample_rate, format.channels), (44_100, 2));
    // Gapless: the tag's delay and padding give exactly the input length back.
    assert_eq!(out.pcm.len(), pcm.len());
    let (mut signal, mut noise) = (0.0f64, 0.0f64);
    for (&x, &y) in pcm.iter().zip(&out.pcm) {
        signal += f64::from(x) * f64::from(x);
        noise += f64::from(x - y) * f64::from(x - y);
    }
    let snr_db = 10.0 * (signal / noise.max(1e-30)).log10();
    assert!(snr_db > 30.0, "SNR {snr_db:.1} dB");
}

#[test]
fn the_other_entry_points_agree() {
    let pcm = tone();
    let settings = Settings::new(44_100, 2, Quality::Cbr(128));
    let plain = encode(&settings, &pcm).unwrap();
    let mut last = -1.0f32;
    let watched = encode_with_progress(&settings, &pcm, &mut |f| last = f).unwrap();
    assert_eq!(plain, watched);
    assert!((last - 1.0).abs() < f32::EPSILON);

    let ints: Vec<i16> = pcm.iter().map(|&x| (x * 32768.0) as i16).collect();
    let floats: Vec<f32> = ints.iter().map(|&v| f32::from(v) / 32768.0).collect();
    assert_eq!(
        encode_i16(&settings, &ints).unwrap(),
        encode(&settings, &floats).unwrap()
    );

    // The settings and error types are reachable by name.
    let _: OutputRate = OutputRate::Auto;
    let refused: EncodeError =
        encode(&Settings::new(44_100, 3, Quality::Standard), &pcm).expect_err("three channels");
    assert_eq!(refused.kind(), ErrorKind::InvalidInput);
}
