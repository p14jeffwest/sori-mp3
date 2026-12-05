//! Rust reference of the Python byte-identity tests (task E-85): encode raw PCM with the
//! encoder façade directly — `encode` for `f32`, `encode_i16` for `s16` — with the option
//! strings the Python module takes.
//!
//! ```text
//! cargo run --release --example ref_encode -- <in.raw> <f32|s16> <rate> <channels> \
//!     <quality> <auto|keep|HZ> <tag 1|0> <out.mp3>
//! ```
//! Exit 2 with `kind\tmessage` on stderr when the encoder refuses the settings.

#[path = "../src/options.rs"]
#[allow(dead_code)] // PRESETS: the Python module's list
mod options;

use std::process::ExitCode;

use sori_mp3_enc::{encode, encode_i16, Settings};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [input, fmt, rate, ch, quality, out_rate, tag, out] = &args[..] else {
        eprintln!("usage: ref_encode <in.raw> <f32|s16> <rate> <channels> <quality> <auto|keep|HZ> <tag 1|0> <out.mp3>");
        return ExitCode::FAILURE;
    };
    let raw = std::fs::read(input).expect("read input");
    let (Ok(rate), Ok(ch)) = (rate.parse::<u32>(), ch.parse::<u8>()) else {
        eprintln!("rate/channels");
        return ExitCode::FAILURE;
    };
    let (quality, out_rate) = match (options::quality(quality), options::output_rate(out_rate)) {
        (Ok(q), Ok(o)) => (q, o),
        (Err(m), _) | (_, Err(m)) => {
            eprintln!("invalid_option\t{m}");
            return ExitCode::from(2);
        }
    };
    let settings = Settings::new(rate, ch, quality)
        .with_output_rate(out_rate)
        .with_gapless_tag(tag == "1");
    let res = if fmt == "s16" {
        let pcm: Vec<i16> = raw
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        encode_i16(&settings, &pcm)
    } else {
        let pcm: Vec<f32> = raw
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        encode(&settings, &pcm)
    };
    match res {
        Ok(mp3) => {
            std::fs::write(out, mp3).expect("write output");
            ExitCode::SUCCESS
        }
        Err(e) => {
            let kind = match e.kind() {
                sori_mp3_enc::ErrorKind::InvalidInput => "invalid_input",
                sori_mp3_enc::ErrorKind::InvalidOption => "invalid_option",
                _ => "internal",
            };
            eprintln!("{kind}\t{e}");
            ExitCode::from(2)
        }
    }
}
