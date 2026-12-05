//! D-17: the ISO/IEC 11172-4 and 13818-4 Layer III conformance streams through the
//! adapter, full-accuracy judgement as in `sori-mp3-dec`'s own `conformance_vectors` test
//! (DECISIONS D-0017): in the reference's 16-bit format, RMS(Δ) < 2⁻¹⁵/√12 and
//! max |Δ| ≤ 2⁻¹⁴.
//!
//! Vectors: `SORI_VECTOR_DIR`, else `<repo>/refs/mp3_vectors`
//! (`crates/conformance/scripts/fetch-vectors.sh`; never committed). Without the directory
//! the test only reports that it was skipped.
//!
//! Each stream is decoded twice with [`SoriMp3Decoder`]:
//! - packet by packet, the frames cut by `sori-mp3-core` — all 16 streams, judged;
//! - through Symphonia's MPEG audio reader — it must give the same samples. The reader
//!   does not open the free-format stream (`l3-he_free`); that one is reported.

mod common;

use std::path::Path;

use common::{decode, sori_registry, vector_dir};
use sori_mp3_core::{FrameIter, InfoTag};
use sori_mp3_dec::decode::FrameDecoder;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CodecParameters, Decoder, DecoderOptions, CODEC_TYPE_MP3};
use symphonia::core::formats::Packet;
use symphonia_sori_mp3::SoriMp3Decoder;

/// `(name, leading frames without main data are absent from the reference, the reference
/// lacks the last frame)` — the length rules of the D-0043 set.
const STANDARD: &[(&str, bool, bool)] = &[
    ("l3-compl", false, false),
    ("l3-he_32khz", false, true),
    ("l3-he_44khz", false, true),
    ("l3-he_48khz", false, true),
    ("l3-he_free", false, true),
    ("l3-he_mode", false, false),
    ("l3-hecommon", false, false),
    ("l3-si", false, true),
    ("l3-si_block", false, true),
    ("l3-si_huff", false, true),
    ("l3-sin1k0db", true, false),
    ("M2L3_bitrate_16_all", false, false),
    ("M2L3_bitrate_22_all", false, false),
    ("M2L3_bitrate_24_all", false, false),
    ("M2L3_compl24", false, false),
    ("M2L3_noise", false, false),
];

struct Frames {
    /// Interleaved, each frame in its own channel count.
    pcm: Vec<f32>,
    /// `(start in pcm, samples, main data decoded)` per audio frame.
    frames: Vec<(usize, usize, bool)>,
}

/// Packet by packet through the adapter. Whether a frame's main data was available comes
/// from a `FrameDecoder` run alongside (the Symphonia interface has no place for it); its
/// samples must be the adapter's.
fn decode_packets(data: &[u8]) -> Frames {
    let mut params = CodecParameters::new();
    params.for_codec(CODEC_TYPE_MP3);
    let mut dec = SoriMp3Decoder::try_new(&params, &DecoderOptions::default()).unwrap();
    let mut plain = FrameDecoder::new();
    let mut plain_pcm = Vec::new();
    let mut out = Frames {
        pcm: Vec::new(),
        frames: Vec::new(),
    };
    let mut ts = 0u64;
    for (n, frame) in FrameIter::new(data).enumerate() {
        if n == 0
            && frame.is_info_tag()
            && InfoTag::parse_with_header(frame.bytes, &frame.header).is_ok()
        {
            continue;
        }
        let dur = u64::from(frame.header.samples_per_frame());
        let packet = Packet::new_from_slice(0, ts, dur, frame.bytes);
        ts += dur;
        let buf = dec.decode(&packet).expect("a frame of the stream");
        let spec = *buf.spec();
        let mut sb = SampleBuffer::<f32>::new(1152, spec);
        sb.copy_interleaved_ref(buf);
        let start = out.pcm.len();
        out.pcm.extend_from_slice(sb.samples());
        let (_, _, decoded) = plain.decode_frame_native(&frame.header, frame.bytes, &mut plain_pcm);
        out.frames.push((start, out.pcm.len() - start, decoded));
    }
    assert!(
        out.pcm.len() == plain_pcm.len()
            && out
                .pcm
                .iter()
                .zip(&plain_pcm)
                .all(|(a, b)| a.to_bits() == b.to_bits()),
        "adapter output differs from sori-mp3-dec"
    );
    out
}

fn judge(
    dir: &Path,
    name: &str,
    lead_undecoded: bool,
    ref_short_last: bool,
) -> Result<String, String> {
    let data =
        std::fs::read(dir.join(format!("{name}.bit"))).map_err(|e| format!("{name}: {e}"))?;
    let reference: Vec<i16> = std::fs::read(dir.join(format!("{name}.pcm")))
        .map_err(|e| format!("{name}: {e}"))?
        .chunks_exact(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]))
        .collect();
    let d = decode_packets(&data);
    let lead = if lead_undecoded {
        d.frames.iter().take_while(|f| !f.2).count()
    } else {
        0
    };
    let start = d.frames.get(lead).map_or(d.pcm.len(), |f| f.0);
    let ours = &d.pcm[start..];
    let last = d.frames.last().map_or(0, |f| f.1);
    let expect = if ref_short_last {
        ours.len() - last
    } else {
        ours.len()
    };
    if d.frames.is_empty() || (lead_undecoded && lead == 0) || reference.len() != expect {
        return Err(format!(
            "{name}: length — reference {}, ours {} (rule expects {expect})",
            reference.len(),
            ours.len()
        ));
    }
    let (mut e2, mut max) = (0.0f64, 0.0f64);
    for (&x, &r) in ours.iter().zip(&reference) {
        let delta = (f64::from(sori_mp3_core::pcm::f32_to_i16(x)) - f64::from(r)) / 32768.0;
        e2 += delta * delta;
        max = max.max(delta.abs());
    }
    #[allow(clippy::cast_precision_loss)]
    let rms = (e2 / reference.len().max(1) as f64).sqrt();
    let (rms_limit, max_limit) = (2f64.powi(-15) / 12f64.sqrt(), 2f64.powi(-14));

    // The same stream through Symphonia's reader.
    let via_reader = match decode(&data, &sori_registry(), false, None) {
        Some(r) => {
            let same = r.pcm.len() == d.pcm.len()
                && r.pcm
                    .iter()
                    .zip(&d.pcm)
                    .all(|(a, b)| a.to_bits() == b.to_bits());
            if !same {
                return Err(format!(
                    "{name}: through the reader {} samples, packet by packet {}",
                    r.pcm.len(),
                    d.pcm.len()
                ));
            }
            "reader: same samples"
        }
        None => "reader: does not open this stream",
    };
    let line = format!(
        "{name}: RMS {rms:.3e} (limit {rms_limit:.3e}), max {max:.3e} (limit {max_limit:.3e}), \
         {} samples; {via_reader}",
        reference.len()
    );
    if rms < rms_limit && max <= max_limit {
        Ok(line)
    } else {
        Err(line)
    }
}

#[test]
fn iso_layer3_vectors_full_accuracy() {
    let Some(dir) = vector_dir() else {
        println!("no vector directory (SORI_VECTOR_DIR or refs/mp3_vectors) — skipped");
        return;
    };
    let mut failed = Vec::new();
    for &(name, lead, short_last) in STANDARD {
        match judge(&dir, name, lead, short_last) {
            Ok(line) => println!("PASS {line}"),
            Err(line) => {
                println!("FAIL {line}");
                failed.push(name);
            }
        }
    }
    println!("{}/{} pass", STANDARD.len() - failed.len(), STANDARD.len());
    assert!(failed.is_empty(), "failed: {failed:?}");
}
