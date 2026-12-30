//! S-129 (design 09 §2.3.1): the midpoint rounding kernel through the whole encoder — the
//! one kernel counts and writes (the stream decodes, its side info lengths hold), the
//! default bytes come back with the ISO kernel. One test in this file: the kernel switch is
//! process-wide, so nothing else may encode in this process meanwhile.
#![cfg(feature = "experiments")]
#![allow(clippy::cast_precision_loss)]

use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};
use sori_mp3_enc::lab::{EncoderConfig, InfoTagMode};
use sori_mp3_enc::Encoder;

fn pcm() -> Vec<f32> {
    (0..44_100 * 2)
        .flat_map(|n| {
            let t = n as f32 / 44_100.0;
            let x = 0.2 * (2.0 * std::f32::consts::PI * 440.0 * t).sin()
                + 0.05 * (2.0 * std::f32::consts::PI * 6_300.0 * t).sin()
                + 0.01 * (2.0 * std::f32::consts::PI * 11_000.0 * t).sin();
            [x, 0.8 * x]
        })
        .collect()
}

fn enc(mode: Option<u8>) -> Vec<u8> {
    let mut c = EncoderConfig::cbr(44_100, 2, 320);
    c.info_tag = InfoTagMode::None;
    let mut e = Encoder::new(c).unwrap();
    if let Some(m) = mode {
        e.set_round_kernel(m).unwrap();
    }
    let mut out = Vec::new();
    e.push(&pcm()).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    out
}

fn decode(mp3: &[u8]) -> Vec<f32> {
    let d = decode_all(
        mp3,
        DecoderOptions {
            trim: Trim::Raw,
            output_channels: None,
        },
    );
    assert!(
        d.flags.iter().all(|(_, fl)| !fl.concealed),
        "concealed frame"
    );
    assert_eq!(d.junk_bytes, 0);
    d.pcm
}

#[test]
fn s129_count_equals_write() {
    let iso = enc(None);
    let rn = enc(Some(1));
    let rh = enc(Some(2));
    let back = enc(Some(0));
    assert_eq!(iso, back, "ISO kernel = default bytes");
    assert_ne!(iso, rn);
    assert_ne!(rn, rh);
    assert_eq!(iso.len(), rn.len(), "CBR: same frames");
    let (a, b) = (decode(&iso), decode(&rn));
    assert_eq!(a.len(), b.len());
    // Both decode to the signal (no torn granule): the difference stays small.
    let err: f64 = a
        .iter()
        .zip(&b)
        .map(|(x, y)| f64::from(x - y).powi(2))
        .sum::<f64>()
        / a.len() as f64;
    assert!(err < 1e-6, "{err}");
}
