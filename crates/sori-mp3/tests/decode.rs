//! D-18: the decoder through the façade's names (default build).
#![cfg(feature = "alloc")]

use sori_mp3::{decode_all, Decoder, DecoderOptions, Event, Trim};

/// `frames` silent MPEG-1 Layer III frames, 128 kbit/s, 44.1 kHz, stereo: a header and
/// all-zero side info and main data.
fn silent_stream(frames: usize) -> Vec<u8> {
    let mut frame = vec![0u8; 417];
    frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
    frame.repeat(frames)
}

#[test]
fn decode_all_at_the_root() {
    let out = decode_all(&silent_stream(10), DecoderOptions::default());
    let format = out.format.expect("audio");
    assert_eq!((format.sample_rate, format.channels), (44_100, 2));
    assert_eq!(out.pcm.len(), 10 * 1152 * 2);
    assert!(out.pcm.iter().all(|&x| x.to_bits() == 0));
}

#[test]
fn push_decoder_and_the_dec_module_are_the_same_types() {
    let data = silent_stream(4);
    let mut dec = Decoder::new(DecoderOptions {
        trim: Trim::Raw,
        output_channels: None,
    });
    dec.push(&data).unwrap();
    dec.finish();
    let mut samples = 0;
    while let Some(event) = dec.next_event() {
        if let Event::Pcm(audio) = event {
            samples += audio.pcm.len();
        }
    }
    assert_eq!(samples, 4 * 1152 * 2);
    // `sori_mp3::dec` is sori-mp3-dec itself.
    let same: sori_mp3::dec::DecoderOptions = DecoderOptions::default();
    assert_eq!(same, DecoderOptions::default());
    // Frame information without decoding.
    assert_eq!(sori_mp3::info::FrameIter::new(&data).count(), 4);
    assert!(!sori_mp3::VERSION.is_empty());
}
