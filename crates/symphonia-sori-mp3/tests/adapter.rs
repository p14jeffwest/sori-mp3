//! D-17: the adapter inside Symphonia, on a stream built here (always runs): registration,
//! frame-by-frame decoding, errors, format changes, seeking.

mod common;

use common::{decode, silent_stream, sori_registry, symphonia_registry};
use symphonia::core::codecs::{
    CodecParameters, Decoder, DecoderOptions, CODEC_TYPE_MP2, CODEC_TYPE_MP3,
};
use symphonia::core::errors::Error;
use symphonia::core::formats::Packet;
use symphonia_sori_mp3::SoriMp3Decoder;

fn mp3_params() -> CodecParameters {
    let mut p = CodecParameters::new();
    p.for_codec(CODEC_TYPE_MP3);
    p
}

#[test]
fn registering_replaces_the_mp3_decoder_only() {
    let before = symphonia_registry();
    let after = sori_registry();
    let name = |r: &symphonia::core::codecs::CodecRegistry| {
        r.get_codec(CODEC_TYPE_MP3).map(|d| d.long_name)
    };
    assert!(!name(&before).unwrap().contains("sori"));
    assert!(name(&after).unwrap().contains("sori"));
    // Layer II stays with Symphonia.
    assert_eq!(
        before.get_codec(CODEC_TYPE_MP2).map(|d| d.long_name),
        after.get_codec(CODEC_TYPE_MP2).map(|d| d.long_name)
    );
    // The registry of this crate alone knows MP3 and nothing else.
    let own = symphonia_sori_mp3::registry();
    assert!(own.get_codec(CODEC_TYPE_MP3).is_some());
    assert!(own.get_codec(CODEC_TYPE_MP2).is_none());
}

#[test]
fn other_layers_are_refused() {
    let mut p = CodecParameters::new();
    p.for_codec(CODEC_TYPE_MP2);
    assert!(matches!(
        SoriMp3Decoder::try_new(&p, &DecoderOptions::default()),
        Err(Error::Unsupported(_))
    ));
}

#[test]
fn silent_stream_through_the_reader() {
    for mono in [false, true] {
        let data = silent_stream(20, mono);
        let ours = decode(&data, &sori_registry(), false, None).expect("reader opens it");
        let theirs = decode(&data, &symphonia_registry(), false, None).expect("reader opens it");
        assert_eq!(ours.rate, 44_100);
        assert_eq!(ours.channels, if mono { 1 } else { 2 });
        assert_eq!(ours.packets, 20);
        assert_eq!(ours.decode_errors, 0);
        assert_eq!(ours.pcm.len(), 20 * 1152 * ours.channels);
        assert!(ours.pcm.iter().all(|&x| x.to_bits() == 0));
        assert_eq!(ours.pcm.len(), theirs.pcm.len());
    }
}

#[test]
fn a_packet_without_a_frame_header_is_a_decode_error() {
    let mut dec = SoriMp3Decoder::try_new(&mp3_params(), &DecoderOptions::default()).unwrap();
    for bad in [&[][..], &[0u8; 3][..], &[0x12u8; 417][..]] {
        let packet = Packet::new_from_slice(0, 0, 1152, bad);
        assert!(matches!(dec.decode(&packet), Err(Error::DecodeError(_))));
        // Nothing is left over from the failed packet.
        assert_eq!(dec.last_decoded().frames(), 0);
    }
    // … and the decoder goes on with the next good frame.
    let frame = silent_stream(1, false);
    let packet = Packet::new_from_slice(0, 0, 1152, &frame);
    assert_eq!(dec.decode(&packet).unwrap().frames(), 1152);
    assert_eq!(dec.last_decoded().frames(), 1152);
}

#[test]
fn the_buffer_follows_a_change_of_channel_count() {
    let mut dec = SoriMp3Decoder::try_new(&mp3_params(), &DecoderOptions::default()).unwrap();
    for (n, mono) in [false, true, true, false].into_iter().enumerate() {
        let frame = silent_stream(1, mono);
        let packet = Packet::new_from_slice(0, n as u64 * 1152, 1152, &frame);
        let buf = dec.decode(&packet).unwrap();
        assert_eq!(buf.spec().channels.count(), if mono { 1 } else { 2 });
        assert_eq!(buf.spec().rate, 44_100);
        assert_eq!(buf.frames(), 1152);
    }
}

#[test]
fn packet_trim_is_applied() {
    let mut dec = SoriMp3Decoder::try_new(&mp3_params(), &DecoderOptions::default()).unwrap();
    let frame = silent_stream(1, false);
    let mut packet = Packet::new_from_slice(0, 0, 1152, &frame);
    packet.trim_start = 100;
    packet.trim_end = 52;
    assert_eq!(dec.decode(&packet).unwrap().frames(), 1000);
    // Trimming more than there is leaves nothing, not a panic.
    packet.trim_start = 1000;
    packet.trim_end = 1000;
    assert_eq!(dec.decode(&packet).unwrap().frames(), 0);
}

#[test]
fn seeking_keeps_the_timeline() {
    let data = silent_stream(40, false);
    for ts in [0u64, 1, 1152, 5000, 40 * 1152 - 1] {
        let ours = decode(&data, &sori_registry(), false, Some(ts)).expect("seek");
        let theirs = decode(&data, &symphonia_registry(), false, Some(ts)).expect("seek");
        let want = (40 * 1152 - usize::try_from(ts).unwrap()) * 2;
        assert_eq!(ours.pcm.len(), want, "ts {ts}");
        assert_eq!(theirs.pcm.len(), want, "ts {ts}");
        assert!(ours.pcm.iter().all(|&x| x.to_bits() == 0));
    }
}
