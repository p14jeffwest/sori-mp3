//! Gopang (모두의 변환기) integration example on the user façade — task E-71 (D-0390).
//!
//! The same job as `gopang_encode.rs` (task E-69, kept until API step E-b), written against
//! [`Settings`] + [`Quality`] + [`encode_with_progress`]:
//!
//! * three screen choices = [`Quality::HighQuality`] (V1, two passes) / [`Quality::Standard`]
//!   (ABR 160 since 0.2.0, D-0417) / [`Quality::Small`] (ABR 128), plus "compatible" [`Quality::COMPATIBLE`] (CBR 192);
//! * one-shot with a progress bar (0..1 over both V1 passes) and the complete gapless tag;
//! * errors split by [`EncodeError::kind`] into Gopang's `InvalidInput` / `InvalidOption` /
//!   `Internal`, with Korean messages;
//! * input rates that are not MPEG-1 rates (96 kHz, 22.05 kHz, …) resampled by the default
//!   [`OutputRate::Auto`](sori_mp3_enc::OutputRate::Auto) to the rate it picks for the same family's MPEG-1 rate (task E-72);
//! * task E-77 (D-0408): **a file read by ranges** ([`PcmReader`] over `seek` + `read` — the
//!   form of Gopang's `InputKind::Ranged` / `File.slice`) through [`encode_source_to`]: two
//!   passes and the complete tag with neither the input nor the output in memory, the tag
//!   written over the file's first bytes at the end (`--ranged`); and **the streaming
//!   encoder with the tag** ([`Encoder::from_settings_with_tag`] + `finish_with_tag`).
//!
//! ```text
//! cargo run --release -p sori-mp3-enc --example gopang_facade -- in.wav out.mp3 [high|standard|small|compatible] [--ranged|--stream]
//! ```

use std::io::{Read, Seek, SeekFrom, Write};

use sori_mp3_enc::{
    encode_source_to, encode_with_progress, EncodeError, Encoder, ErrorKind, PcmReader, Quality,
    Settings, SourceError,
};

/// Gopang's error split (`conv_core`: what the user can fix carries a Korean message).
#[derive(Debug, Clone, PartialEq, Eq)]
enum ConvError {
    InvalidInput(String),
    InvalidOption(String),
    Internal(String),
}

/// [`EncodeError::kind`] decides the class; the message is Gopang's.
fn classify(e: EncodeError) -> ConvError {
    let msg = match e {
        EncodeError::InvalidSampleRate(hz) => {
            format!("표본율 {hz} Hz는 MP3로 바꿀 수 없습니다(4 000–384 000 Hz만 받습니다).")
        }
        EncodeError::InvalidChannels(n) => {
            format!("채널이 {n}개입니다. 모노(1)나 스테레오(2)만 MP3로 바꿀 수 있습니다.")
        }
        EncodeError::InvalidBitrate { kbps, .. } => {
            format!("비트레이트 {kbps} kbit/s는 이 표본율에서 쓸 수 없습니다.")
        }
        EncodeError::InvalidQuality(q) => format!("VBR 품질 {q}는 쓸 수 없습니다(0–9)."),
        _ if e.kind() == ErrorKind::InvalidOption => "이 설정 조합은 지원하지 않습니다.".to_owned(),
        _ => format!("{e}"),
    };
    match e.kind() {
        ErrorKind::InvalidInput => ConvError::InvalidInput(msg),
        ErrorKind::InvalidOption => ConvError::InvalidOption(msg),
        _ => ConvError::Internal(msg),
    }
}

/// The settings for a decoded file. Since task E-72 (D-0394 ④) the default
/// [`OutputRate::Auto`](sori_mp3_enc::OutputRate::Auto) itself resamples rates that are not MPEG-1 rates (96 kHz, 22.05 kHz,
/// …) to what `Auto` would code their family's MPEG-1 rate at — the policy this example
/// spelled out with [`OutputRate::Fixed`](sori_mp3_enc::OutputRate::Fixed) in E-71 (`gopang_encode.rs` `stream_rate_for`);
/// the test `e71_facade_example_equals_e69_config` keeps the bytes of that policy.
fn settings(sample_rate: u32, channels: u8, quality: Quality) -> Settings {
    Settings::new(sample_rate, channels, quality)
}

/// One-shot with progress.
fn convert(
    pcm: &[f32],
    sample_rate: u32,
    channels: u8,
    quality: Quality,
    progress: &mut dyn FnMut(f32),
) -> Result<Vec<u8>, ConvError> {
    encode_with_progress(&settings(sample_rate, channels, quality), pcm, progress).map_err(classify)
}

/// Task E-77: a 16-bit WAV file read by ranges — what Gopang's `InputKind::Ranged` read
/// function (`FileReaderSync` + `File.slice`) gives. Only the header is parsed up front.
struct WavRanges<F> {
    file: F,
    data: u64,
    frames: u64,
    channels: u8,
    rate: u32,
    bytes: Vec<u8>,
}

impl<F: Read + Seek> WavRanges<F> {
    fn open(mut file: F) -> Result<Self, String> {
        let mut head = vec![0u8; 4096];
        let n = file.read(&mut head).map_err(|e| e.to_string())?;
        head.truncate(n);
        let u16_at = |at: usize| {
            head.get(at..at + 2)
                .map(|s| u16::from_le_bytes([s[0], s[1]]))
        };
        let u32_at = |at: usize| {
            head.get(at..at + 4)
                .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        };
        let (mut at, mut fmt) = (12, None);
        while let (Some(id), Some(len)) = (head.get(at..at + 4), u32_at(at + 4)) {
            let (len, body) = (len as usize, at + 8);
            if id == b"fmt " {
                fmt = u16_at(body + 2)
                    .zip(u32_at(body + 4))
                    .zip(u16_at(body + 14));
            } else if id == b"data" {
                let ((ch, rate), bits) = fmt.ok_or("data before fmt")?;
                if bits != 16 || ch == 0 {
                    return Err("only 16-bit PCM in this demo".into());
                }
                let size = file.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
                let len = (len as u64).min(size.saturating_sub(body as u64));
                return Ok(Self {
                    file,
                    data: body as u64,
                    frames: len / (2 * u64::from(ch)),
                    channels: u8::try_from(ch).map_err(|_| "channels")?,
                    rate,
                    bytes: Vec::new(),
                });
            }
            at = body + len + (len & 1);
        }
        Err("not a 16-bit RIFF/WAVE file (or its header is past 4 KiB)".into())
    }
}

impl<F: Read + Seek> PcmReader for WavRanges<F> {
    type Sample = i16;
    type Error = std::io::Error;

    fn frames(&self) -> u64 {
        self.frames
    }

    fn read(&mut self, at: u64, out: &mut [i16]) -> Result<(), std::io::Error> {
        let start = self.data + at * 2 * u64::from(self.channels);
        self.file.seek(SeekFrom::Start(start))?;
        self.bytes.resize(out.len() * 2, 0);
        self.file.read_exact(&mut self.bytes)?;
        for (o, b) in out.iter_mut().zip(self.bytes.chunks_exact(2)) {
            *o = i16::from_le_bytes([b[0], b[1]]);
        }
        Ok(())
    }
}

/// Task E-77: the reader's error is Gopang's `Internal` (the file vanished or a range read
/// failed); the settings' errors are split as [`classify`].
fn classify_source(e: SourceError<std::io::Error>) -> ConvError {
    match e {
        SourceError::Encode(e) => classify(e),
        SourceError::Read(e) => ConvError::Internal(format!("파일을 읽지 못했습니다: {e}")),
        other => ConvError::Internal(format!("{other:?}")),
    }
}

/// Task E-77: encode a ranged input into `out` piece by piece, then write the tag over its
/// first bytes — the bytes of [`convert`] on the same samples, with neither the input nor the
/// output held in memory.
fn convert_ranged<F: Read + Seek, W: Write + Seek>(
    input: &mut WavRanges<F>,
    out: &mut W,
    quality: Quality,
    progress: &mut dyn FnMut(f32),
) -> Result<u64, ConvError> {
    let s = settings(input.rate, input.channels, quality);
    let mut werr = None;
    let fin = encode_source_to(&s, input, progress, &mut |b| {
        if werr.is_none() {
            if let Err(e) = out.write_all(b) {
                werr = Some(e);
            }
        }
    })
    .map_err(classify_source)?;
    let io = |e: std::io::Error| ConvError::Internal(e.to_string());
    if let Some(e) = werr {
        return Err(io(e));
    }
    if let Some(tag) = fin.tag {
        out.seek(SeekFrom::Start(0)).map_err(io)?;
        out.write_all(&tag).map_err(io)?;
    }
    Ok(fin.written)
}

/// Task E-77: the streaming encoder with the gapless tag — pieces in, pieces out, the tag
/// written over the first bytes at the end (no encoder delay or padding to know). For
/// one-pass choices the bytes of [`convert`]; [`Quality::HighQuality`] streams its one-pass
/// V1.
fn convert_streaming(
    pieces: &mut dyn Iterator<Item = &[f32]>,
    sample_rate: u32,
    channels: u8,
    quality: Quality,
) -> Result<Vec<u8>, ConvError> {
    let mut e = Encoder::from_settings_with_tag(&settings(sample_rate, channels, quality))
        .map_err(classify)?;
    let mut out = Vec::new();
    for p in pieces {
        e.push(p).map_err(classify)?;
        e.drain_into(&mut out);
    }
    let fin = e.finish_with_tag(&mut out).map_err(classify)?;
    if let Some(tag) = fin.tag {
        out[..tag.len()].copy_from_slice(&tag);
    }
    Ok(out)
}

fn read_wav_pcm16(b: &[u8]) -> Result<(Vec<f32>, u32, u8), String> {
    let u16_at = |at: usize| b.get(at..at + 2).map(|s| u16::from_le_bytes([s[0], s[1]]));
    let u32_at = |at: usize| {
        b.get(at..at + 4)
            .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    };
    let (mut at, mut fmt) = (12, None);
    while let (Some(id), Some(len)) = (b.get(at..at + 4), u32_at(at + 4)) {
        let (len, body) = (len as usize, at + 8);
        if id == b"fmt " {
            fmt = u16_at(body + 2)
                .zip(u32_at(body + 4))
                .zip(u16_at(body + 14))
                .map(|((c, r), b)| (c, r, b));
        } else if id == b"data" {
            let (ch, rate, bits) = fmt.ok_or("data before fmt")?;
            if bits != 16 {
                return Err("only 16-bit PCM in this demo".into());
            }
            let end = (body + len).min(b.len());
            let pcm = b[body..end]
                .chunks_exact(2)
                .map(|s| f32::from(i16::from_le_bytes([s[0], s[1]])) / 32768.0)
                .collect();
            return Ok((pcm, rate, u8::try_from(ch).map_err(|_| "channels")?));
        }
        at = body + len + (len & 1);
    }
    Err("not a 16-bit RIFF/WAVE file".into())
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(input), Some(output)) = (args.first(), args.get(1)) else {
        eprintln!(
            "usage: gopang_facade <in.wav> <out.mp3> [high|standard|small|compatible] [--ranged|--stream]"
        );
        return std::process::ExitCode::FAILURE;
    };
    let quality = match args
        .get(2)
        .filter(|a| !a.starts_with("--"))
        .map_or("high", String::as_str)
    {
        "high" => Quality::HighQuality,
        "standard" => Quality::Standard,
        "small" => Quality::Small,
        "compatible" => Quality::COMPATIBLE,
        other => {
            eprintln!("{other}: high | standard | small | compatible");
            return std::process::ExitCode::FAILURE;
        }
    };
    let mut shown = -1i32;
    let mut show = |f: f32| {
        #[allow(clippy::cast_possible_truncation)]
        let pct = (f * 100.0) as i32;
        if pct != shown {
            shown = pct;
            eprint!("\r{pct:3} %");
        }
    };
    if args.iter().any(|a| a == "--ranged") {
        let r = std::fs::File::open(input)
            .map_err(|e| ConvError::InvalidInput(e.to_string()))
            .and_then(|f| WavRanges::open(f).map_err(ConvError::InvalidInput))
            .and_then(|mut wav| {
                let mut out = std::fs::File::create(output)
                    .map_err(|e| ConvError::Internal(e.to_string()))?;
                convert_ranged(&mut wav, &mut out, quality, &mut show)
            });
        eprintln!();
        return match r {
            Ok(_) => std::process::ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{input}: {e:?}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    let streaming = args.iter().any(|a| a == "--stream");
    let result = std::fs::read(input)
        .map_err(|e| ConvError::InvalidInput(e.to_string()))
        .and_then(|b| read_wav_pcm16(&b).map_err(ConvError::InvalidInput))
        .and_then(|(pcm, rate, ch)| {
            if streaming {
                // Pieces of ~0.1 s, as a decoder would hand them over.
                convert_streaming(&mut pcm.chunks(8_820), rate, ch, quality)
            } else {
                convert(&pcm, rate, ch, quality, &mut show)
            }
        });
    eprintln!();
    match result.map(|mp3| std::fs::write(output, mp3)) {
        Ok(Ok(())) => std::process::ExitCode::SUCCESS,
        Ok(Err(e)) => {
            eprintln!("{output}: {e}");
            std::process::ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("{input}: {e:?}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sori_mp3_enc::{
        encode,
        lab::{encode_to_vec, EncoderConfig, RateMode, RateSelect},
        Encoder,
    };

    #[allow(clippy::cast_precision_loss)]
    fn signal(rate: u32, channels: u8, ms: u32) -> Vec<f32> {
        let n = usize::try_from(u64::from(rate) * u64::from(ms) / 1000).unwrap();
        (0..n)
            .flat_map(|i| {
                let t = i as f32 / rate as f32;
                (0..channels).map(move |c| {
                    0.4 * (core::f32::consts::TAU * (440.0 + 220.0 * f32::from(c)) * t).sin()
                        + if i % (rate as usize / 4) < 40 {
                            0.3
                        } else {
                            0.0
                        }
                })
            })
            .collect()
    }

    /// The façade example gives the E-69 example's bytes (its configurations, by hand) for
    /// the shared choices — V1 and CBR 192 — at an MP3 rate and at 96 / 22.05 kHz.
    #[test]
    fn e71_facade_example_equals_e69_config() {
        for (rate, stream) in [
            (44_100, None),
            (96_000, Some(48_000)),
            (22_050, Some(44_100)),
        ] {
            let pcm = signal(rate, 2, 800);
            for (q, mode) in [
                (Quality::HighQuality, RateMode::Vbr { quality: 1 }),
                (Quality::COMPATIBLE, RateMode::Cbr { kbps: 192 }),
            ] {
                let ours = convert(&pcm, rate, 2, q, &mut |_| {}).unwrap();
                let mut cfg = EncoderConfig::cbr(rate, 2, 128);
                cfg.mode = mode;
                if let Some(hz) = stream {
                    cfg.output_rate = RateSelect::Fixed(hz);
                }
                assert_eq!(ours, encode_to_vec(cfg, &pcm).unwrap(), "{rate} {q:?}");
            }
        }
    }

    /// Progress reaches 1 and the bytes are `encode`'s.
    #[test]
    fn e71_facade_example_progress() {
        let pcm = signal(48_000, 2, 1_000);
        let mut last = 0.0;
        let got = convert(&pcm, 48_000, 2, Quality::Small, &mut |f| last = f).unwrap();
        assert!((last - 1.0).abs() < f32::EPSILON);
        assert_eq!(
            got,
            encode(&Settings::new(48_000, 2, Quality::Small), &pcm).unwrap()
        );
    }

    /// The error split through `kind`.
    #[test]
    fn e71_facade_example_errors() {
        let pcm = vec![0.0f32; 4_608];
        assert!(matches!(
            convert(&pcm, 2_000, 2, Quality::Small, &mut |_| {}),
            Err(ConvError::InvalidInput(_))
        ));
        assert!(matches!(
            convert(&pcm, 44_100, 3, Quality::Small, &mut |_| {}),
            Err(ConvError::InvalidInput(_))
        ));
        assert!(matches!(
            convert(&pcm, 44_100, 2, Quality::Cbr(100), &mut |_| {}),
            Err(ConvError::InvalidOption(_))
        ));
        let mut enc = Encoder::from_settings(&Settings::new(44_100, 2, Quality::Small)).unwrap();
        enc.finish(&mut Vec::new()).unwrap();
        assert!(matches!(
            enc.push(&pcm).map_err(classify),
            Err(ConvError::Internal(_))
        ));
    }

    /// A 16-bit WAV in memory.
    #[allow(clippy::cast_possible_truncation)]
    fn wav16(pcm: &[f32], rate: u32, ch: u16) -> Vec<u8> {
        let data: Vec<u8> = pcm
            .iter()
            .flat_map(|&x| {
                #[allow(clippy::cast_possible_truncation)]
                let v = (x.clamp(-1.0, 1.0) * 32_767.0) as i16;
                v.to_le_bytes()
            })
            .collect();
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&ch.to_le_bytes());
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * 2 * u32::from(ch)).to_le_bytes());
        b.extend_from_slice(&(2 * ch).to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(data.len() as u32).to_le_bytes());
        b.extend_from_slice(&data);
        b
    }

    /// Task E-77: the ranged file path = the one-shot path on the same samples (all four
    /// choices), written to a seekable output with the tag put back.
    #[test]
    fn e77_facade_example_ranged_equals_one_shot() {
        let wav = wav16(&signal(44_100, 2, 1_500), 44_100, 2);
        let (pcm, rate, ch) = read_wav_pcm16(&wav).unwrap();
        for q in [
            Quality::HighQuality,
            Quality::Standard,
            Quality::Small,
            Quality::COMPATIBLE,
        ] {
            let want = convert(&pcm, rate, ch, q, &mut |_| {}).unwrap();
            let mut input = WavRanges::open(std::io::Cursor::new(&wav)).unwrap();
            let mut out = std::io::Cursor::new(Vec::new());
            let n = convert_ranged(&mut input, &mut out, q, &mut |_| {}).unwrap();
            assert_eq!(n, want.len() as u64);
            assert_eq!(out.into_inner(), want, "{q:?}");
        }
    }

    /// Task E-77: the streaming encoder with the tag = one-shot for a one-pass choice.
    #[test]
    fn e77_facade_example_streaming_tag() {
        let pcm = signal(48_000, 2, 1_000);
        let want = convert(&pcm, 48_000, 2, Quality::Standard, &mut |_| {}).unwrap();
        let got = convert_streaming(&mut pcm.chunks(1_000), 48_000, 2, Quality::Standard).unwrap();
        assert_eq!(got, want);
    }
}
