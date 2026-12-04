//! `sori` — command-line front end: `info` inspects headers, `encode` runs the encoder
//! (16-bit PCM WAV in, MP3 out — task E-01; on the user façade `Settings` + `Quality` since
//! task E-72, API.md §5.1 E-b).

use std::env;
use std::fs;
use std::io::Write as _;
use std::process::ExitCode;

use sori_mp3_core::FrameHeader;
use sori_mp3_enc::{OutputRate, Quality, Settings};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("info") if args.len() == 3 => info(&args[2]),
        Some("encode") => match parse_encode_args(&args[2..]) {
            Some(job) => encode(&job),
            None => usage(),
        },
        _ => usage(),
    }
}

fn usage() -> ExitCode {
    eprintln!("{}", usage_text());
    ExitCode::from(2)
}

fn usage_text() -> String {
    format!(
        "sori {}\nusage: sori info <file.mp3>\n       sori encode <in.wav> <out.mp3> [--preset hq|standard|small] [--no-tag] [--progress]\n\
         \n\
         encode: 16-bit PCM WAV (mono or stereo) in, MP3 out. Quality (pick one; default CBR 128):\n  \
         --preset hq        high quality: VBR V1, two passes (about 5.0 MB for 3 min 30 s)\n  \
         --preset standard  ABR 160 kbit/s (about 4.2 MB)\n  \
         --preset small     ABR 128 kbit/s (about 3.4 MB)\n\
         encode: --no-tag = no Info/LAME tag frame (default: the gapless tag first);\n\
         --progress = progress in percent on stderr\n\
         encode: stream rate: 32/44.1/48 kHz input keeps its rate (stereo <= 64 kbit/s at\n\
         44.1/48 kHz is coded at half the rate, 22.05/24 kHz MPEG-2); any other input rate\n\
         (8-24 kHz, 64-192 kHz, ...) is resampled to 44.1 kHz (11.025 kHz family) or 48 kHz\n\
         \n\
         advanced: [--bitrate N | -V Q | --abr N] instead of --preset; [--resample HZ|auto | --keep-rate]\n\
         encode: --bitrate N (-b N) = CBR N kbit/s (--bitrate 192 = \"compatible\", for players\n\
         without VBR)\n\
         encode: -V Q = VBR quality 0 (best) ..= 9 (task E-11a), instead of CBR --bitrate\n\
         (stereo -V 5..7 = the 96 bundle on a 32 kHz stream, V7 since task E-48)\n\
         encode: --abr N = ABR, mean N kbit/s over the non-silent frames (task E-11c): first\n\
         8 frames CBR, then the VBR noise target follows the rate; stream rate and tools of\n\
         the table bitrate at or below N (--abr 128 = the 128 bundle, --abr 96 = 32 kHz);\n\
         --abr 96..=112 and 177..=224 (default 96 and 192, tasks E-42/E-46) inherit the\n\
         nearest CBR bundle (192 = dhgr below; 96 = 32 kHz stream, without G1a) + w4\n\
         control (K 1/32, first 4 frames CBR, start boost 256 frames x8); --abr below 96\n\
         keeps the plain ABR path\n\
         encode: --keep-rate keeps the input rate (an MP3 rate: 32/44.1/48 or 16/22.05/24 kHz),\n\
         --resample HZ codes at HZ, --resample auto at the recommended rate of the bitrate\n\
         (the rate options cannot be combined)\n\
         encode: default tools per bitrate (CBR, 44.1/48 kHz input): stereo 192 = the 128\n\
         bundle (B4 + C29 + S2 v2) + dhgr (gg_shift 4 + hf-cap 10 + hf-cap attack guard n0\n\
         + short draw rule:6,4,0,1 in r3's place), mono 192 = dhgr,\n\
         stereo 128 = 128 bundle (B4 + r3 + C29 + S2 v2) + d33pg (gg_shift 4 +\n\
         lowpass 17 kHz + pred-mdct with pm-cap tb:0.2 + energy-match 1), mono 128 = d33pg,\n\
         stereo 160 = 128 bundle + gg_shift 4 + hf-cap 10,\n\
         stereo 256 = B4 + r3 + M/S always + ATH -12 + hf-cap 5, stereo 320 = B4 only,\n\
         stereo 96 = 32 kHz stream + G1a (gg_shift 4 + pred-mdct with pm-cap tb:0.2 +\n\
         energy-match 1 + C40 reservoir gate 1), mono 96 (44.1/48 kHz) = G1a,\n\
         stereo 48/64 and mono 32 = half-rate rows (22.05/24 kHz);\n\
         others the plain default",
        sori_mp3_dec::VERSION
    )
}

/// The stream-rate option (design 18 §6 ⑧, task E-18).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rate {
    /// No option: the façade's [`OutputRate::Auto`] (task E-72: other input rates resampled).
    Auto,
    /// `--keep-rate`: [`OutputRate::Keep`].
    Keep,
    /// `--resample HZ`: [`OutputRate::Fixed`].
    Fixed(u32),
    /// `--resample auto`: the encoder's recommended rate for the bitrate
    /// (`RateSelect::Recommended`), passed to the façade as [`OutputRate::Fixed`].
    Recommended,
}

/// A parsed `sori encode` command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EncodeJob<'a> {
    input: &'a str,
    output: &'a str,
    quality: Quality,
    rate: Rate,
    tag: bool,
    progress: bool,
}

/// `--resample` value (design 18 §6 ⑧): `auto` = recommended, else a rate in Hz.
fn parse_rate(v: &str) -> Option<Rate> {
    if v == "auto" {
        Some(Rate::Recommended)
    } else {
        v.parse().ok().map(Rate::Fixed)
    }
}

/// `--preset` value (D-0390 Q1 B).
fn parse_preset(v: &str) -> Option<Quality> {
    match v {
        "hq" => Some(Quality::HighQuality),
        "standard" => Some(Quality::Standard),
        "small" => Some(Quality::Small),
        _ => None,
    }
}

/// `<in.wav> <out.mp3> [--preset P | --bitrate N | -V Q | --abr N] [--resample HZ|auto |
/// --keep-rate] [--no-tag] [--progress]` (N in kbit/s, default CBR 128; `-V Q` / `--vbr Q` =
/// VBR quality Q, task E-11a; `--abr N` = ABR target N, task E-11c; `--preset` task E-72 —
/// the four are exclusive). Stream rate (D-0204, task E-18): neither flag = `Auto`;
/// `--keep-rate` = `Keep`; `--resample` as before. The rate flags are exclusive: two of them
/// (even the same one twice) are a usage error, as is any option given twice.
fn parse_encode_args(args: &[String]) -> Option<EncodeJob<'_>> {
    let mut files = Vec::new();
    let mut quality: Option<Quality> = None;
    let mut rate: Option<Rate> = None;
    let (mut no_tag, mut progress) = (false, false);
    let mut set_q = |q: Quality| quality.replace(q).is_none().then_some(());
    let mut set_rate = |r: Rate| rate.replace(r).is_none().then_some(());
    let set_flag = |f: &mut bool| (!core::mem::replace(f, true)).then_some(());
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let a = a.as_str();
        // `--name value` or `--name=value`.
        let mut value = |names: &[&str]| -> Option<Option<&str>> {
            for n in names {
                if a == *n {
                    return Some(it.next().map(String::as_str));
                }
                if let Some(v) = a.strip_prefix(n).and_then(|r| r.strip_prefix('=')) {
                    if n.starts_with("--") {
                        return Some(Some(v));
                    }
                }
            }
            None
        };
        if let Some(v) = value(&["--bitrate", "-b"]) {
            set_q(Quality::Cbr(v?.parse().ok()?))?;
        } else if let Some(v) = value(&["--vbr", "-V"]) {
            set_q(Quality::Vbr(v?.parse().ok()?))?;
        } else if let Some(v) = value(&["--abr"]) {
            set_q(Quality::Abr(v?.parse().ok()?))?;
        } else if let Some(v) = value(&["--preset"]) {
            set_q(parse_preset(v?)?)?;
        } else if let Some(v) = value(&["--resample"]) {
            set_rate(parse_rate(v?)?)?;
        } else if a == "--keep-rate" {
            set_rate(Rate::Keep)?;
        } else if a == "--no-tag" {
            set_flag(&mut no_tag)?;
        } else if a == "--progress" {
            set_flag(&mut progress)?;
        } else if a.starts_with("--") {
            return None;
        } else {
            files.push(a);
        }
    }
    match files[..] {
        [input, output] => Some(EncodeJob {
            input,
            output,
            quality: quality.unwrap_or(Quality::Cbr(128)),
            rate: rate.unwrap_or(Rate::Auto),
            tag: !no_tag,
            progress,
        }),
        _ => None,
    }
}

/// The façade settings of a job for a WAV at `sample_rate` Hz with `channels`.
///
/// # Errors
/// `--resample auto` for a rate the encoder does not take.
fn settings(
    job: &EncodeJob<'_>,
    sample_rate: u32,
    channels: u8,
) -> Result<Settings, sori_mp3_enc::EncodeError> {
    let rate = match job.rate {
        Rate::Auto => OutputRate::Auto,
        Rate::Keep => OutputRate::Keep,
        Rate::Fixed(hz) => OutputRate::Fixed(hz),
        Rate::Recommended => {
            OutputRate::Fixed(recommended_rate(job.quality, sample_rate, channels)?)
        }
    };
    Ok(Settings::new(sample_rate, channels, job.quality)
        .with_output_rate(rate)
        .with_gapless_tag(job.tag))
}

/// `--resample auto`: `RateSelect::Recommended`'s stream rate. The façade has no such
/// choice; `Recommended` and `Fixed` of the same rate code the same bytes (only
/// `RateSelect::Auto` changes the configuration beyond the stream rate), so the CLI keeps
/// the bytes of before task E-72 (test `resample_auto_bytes`).
fn recommended_rate(
    quality: Quality,
    sample_rate: u32,
    channels: u8,
) -> Result<u32, sori_mp3_enc::EncodeError> {
    use sori_mp3_enc::lab::{EncoderConfig, RateMode, RateSelect};
    let mode = match quality {
        Quality::HighQuality => RateMode::Vbr { quality: 1 },
        Quality::Standard => RateMode::Abr { kbps: 160 },
        Quality::Small => RateMode::Abr { kbps: 128 },
        Quality::Cbr(kbps) => RateMode::Cbr { kbps },
        Quality::Abr(kbps) => RateMode::Abr { kbps },
        Quality::Vbr(quality) => RateMode::Vbr { quality },
        // `Quality` is non_exhaustive; every choice the parser makes is above.
        _ => RateMode::Cbr { kbps: 128 },
    };
    let mut cfg = EncoderConfig::cbr(sample_rate, channels, 128);
    cfg.mode = mode;
    cfg.output_rate = RateSelect::Recommended;
    cfg.stream_sample_rate()
}

/// Encode a 16-bit PCM WAV file (mono or stereo) to MP3 through the façade.
fn encode(job: &EncodeJob<'_>) -> ExitCode {
    let (input, output) = (job.input, job.output);
    let data = match fs::read(input) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{input}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let wav = match read_wav_pcm16(&data) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("{input}: {e}");
            return ExitCode::FAILURE;
        }
    };
    // One-shot façade path: the complete Info/LAME frame (gapless) unless --no-tag
    // (task E-03a); `--preset hq` codes two passes.
    let result = settings(job, wav.sample_rate, wav.channels).and_then(|s| {
        if job.progress {
            let mut shown = None;
            let mut report = |f: f32| {
                // Whole percents, each once (the callback never goes back).
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let pct = (f.clamp(0.0, 1.0) * 100.0) as u8;
                if shown != Some(pct) {
                    shown = Some(pct);
                    eprint!("\r{input}: {pct:3}%");
                    let _ = std::io::stderr().flush();
                }
            };
            let r = sori_mp3_enc::encode_with_progress(&s, &wav.samples, &mut report);
            if shown.is_some() {
                eprintln!();
            }
            r
        } else {
            sori_mp3_enc::encode(&s, &wav.samples)
        }
    });
    let mp3 = match result {
        Ok(m) => m,
        Err(e) => {
            eprintln!("{input}: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(e) = fs::write(output, &mp3) {
        eprintln!("{output}: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// Interleaved samples of a WAV file, scaled to `[-1, 1)`.
struct Wav {
    samples: Vec<f32>,
    channels: u8,
    sample_rate: u32,
}

/// Read a RIFF/WAVE file with 16-bit integer PCM (format 1, or `WAVE_FORMAT_EXTENSIBLE`
/// with the PCM sub-format), 1 or 2 channels.
fn read_wav_pcm16(b: &[u8]) -> Result<Wav, String> {
    let u16_at = |at: usize| b.get(at..at + 2).map(|s| u16::from_le_bytes([s[0], s[1]]));
    let u32_at = |at: usize| {
        b.get(at..at + 4)
            .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    };
    if b.get(0..4) != Some(b"RIFF") || b.get(8..12) != Some(b"WAVE") {
        return Err("not a RIFF/WAVE file".into());
    }
    let mut at = 12;
    let mut fmt: Option<(u16, u16, u32, u16)> = None;
    while let (Some(id), Some(len)) = (b.get(at..at + 4), u32_at(at + 4)) {
        let len = len as usize;
        let body = at + 8;
        if id == b"fmt " {
            let tag = u16_at(body).ok_or("short fmt chunk")?;
            let ch = u16_at(body + 2).ok_or("short fmt chunk")?;
            let rate = u32_at(body + 4).ok_or("short fmt chunk")?;
            let bits = u16_at(body + 14).ok_or("short fmt chunk")?;
            // WAVE_FORMAT_EXTENSIBLE: the sub-format GUID starts with the format tag.
            let tag = if tag == 0xFFFE {
                u16_at(body + 24).ok_or("short fmt chunk")?
            } else {
                tag
            };
            fmt = Some((tag, ch, rate, bits));
        } else if id == b"data" {
            let (tag, ch, rate, bits) = fmt.ok_or("data chunk before fmt chunk")?;
            if tag != 1 || bits != 16 {
                return Err(format!(
                    "only 16-bit integer PCM is supported (format {tag}, {bits} bits)"
                ));
            }
            let channels = u8::try_from(ch).ok().filter(|c| (1..=2).contains(c));
            let Some(channels) = channels else {
                return Err(format!("{ch} channels: only mono or stereo"));
            };
            let end = (body + len).min(b.len());
            let samples = b[body..end]
                .chunks_exact(2)
                .map(|s| f32::from(i16::from_le_bytes([s[0], s[1]])) / 32768.0)
                .collect();
            return Ok(Wav {
                samples,
                channels,
                sample_rate: rate,
            });
        }
        at = body + len + (len & 1);
    }
    Err("no data chunk".into())
}

/// Print the first valid frame header found in the file.
fn info(path: &str) -> ExitCode {
    let data = match fs::read(path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{path}: {e}");
            return ExitCode::FAILURE;
        }
    };
    // Naive scan: first 32-bit word that parses and is followed by a compatible header.
    // Task D-01 replaces this with core::sync::FrameIter.
    for i in 0..data.len().saturating_sub(4) {
        if data[i] != 0xFF {
            continue;
        }
        let Ok(h) = FrameHeader::parse_bytes(&data[i..]) else {
            continue;
        };
        let Some(len) = h.frame_len() else {
            continue;
        };
        if let Ok(next) = FrameHeader::parse_bytes(data.get(i + len..).unwrap_or(&[])) {
            if !h.is_compatible_with(&next) {
                continue;
            }
        }
        println!(
            "offset {i}: {:?}, {} Hz, {} kbps, {:?}, {} B/frame, {} samples/frame{}",
            h.version,
            h.sample_rate_hz(),
            h.bitrate_kbps().unwrap_or(0),
            h.mode,
            len,
            h.samples_per_frame(),
            if h.crc_protected { ", CRC" } else { "" }
        );
        return ExitCode::SUCCESS;
    }
    eprintln!("{path}: no Layer III frame found");
    ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    use super::{parse_encode_args, settings, usage_text, EncodeJob, Rate};
    use sori_mp3_enc::{
        encode,
        lab::{encode_to_vec, EncoderConfig, RateMode, RateSelect},
        Quality,
    };

    fn job(args: &[&str]) -> Option<EncodeJob<'static>> {
        let v: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        // The job borrows the strings; leak them for the test's 'static view.
        let v: &'static [String] = Vec::leak(v);
        parse_encode_args(v)
    }

    fn rate(args: &[&str]) -> Option<Rate> {
        job(args).map(|j| j.rate)
    }

    fn quality(args: &[&str]) -> Option<Quality> {
        job(args).map(|j| j.quality)
    }

    /// Task E-18: default `Auto`, `--keep-rate` = `Keep`, `--resample` unchanged, and the
    /// rate flags exclude each other.
    #[test]
    fn rate_flags() {
        assert_eq!(rate(&["a.wav", "b.mp3"]), Some(Rate::Auto));
        assert_eq!(
            rate(&["a.wav", "b.mp3", "-b", "64", "--keep-rate"]),
            Some(Rate::Keep)
        );
        assert_eq!(rate(&["--keep-rate", "a.wav", "b.mp3"]), Some(Rate::Keep));
        assert_eq!(
            rate(&["a.wav", "b.mp3", "--resample", "auto"]),
            Some(Rate::Recommended)
        );
        assert_eq!(
            rate(&["a.wav", "b.mp3", "--resample=32000"]),
            Some(Rate::Fixed(32_000))
        );
        for bad in [
            &["a.wav", "b.mp3", "--keep-rate", "--resample", "auto"][..],
            &["a.wav", "b.mp3", "--resample=32000", "--keep-rate"],
            &["a.wav", "b.mp3", "--keep-rate", "--keep-rate"],
            &["a.wav", "b.mp3", "--resample", "auto", "--resample=48000"],
            &["a.wav", "b.mp3", "--resample", "x"],
            &["a.wav", "b.mp3", "--resample"],
        ] {
            assert_eq!(rate(bad), None, "{bad:?}");
        }
        assert_eq!(
            job(&["a.wav", "b.mp3", "--bitrate=64"]),
            Some(EncodeJob {
                input: "a.wav",
                output: "b.mp3",
                quality: Quality::Cbr(64),
                rate: Rate::Auto,
                tag: true,
                progress: false,
            })
        );
    }

    /// Task E-11a: `-V Q` / `--vbr Q` / `--vbr=Q` select VBR; not together with a bitrate,
    /// not twice.
    #[test]
    fn vbr_flag() {
        assert_eq!(
            quality(&["a.wav", "b.mp3", "-V", "2"]),
            Some(Quality::Vbr(2))
        );
        assert_eq!(
            quality(&["--vbr=0", "a.wav", "b.mp3"]),
            Some(Quality::Vbr(0))
        );
        assert_eq!(
            quality(&["a.wav", "b.mp3", "--vbr", "9"]),
            Some(Quality::Vbr(9))
        );
        for bad in [
            &["a.wav", "b.mp3", "-V", "2", "-b", "128"][..],
            &["a.wav", "b.mp3", "-V", "2", "--vbr", "3"],
            &["a.wav", "b.mp3", "-b", "128", "--bitrate=64"],
            &["a.wav", "b.mp3", "-V", "x"],
            &["a.wav", "b.mp3", "-V"],
        ] {
            assert_eq!(quality(bad), None, "{bad:?}");
        }
    }

    /// Task E-11c: `--abr N` / `--abr=N` select ABR; exclusive with `-b` and `-V`, not
    /// twice. The default (no option) stays CBR 128.
    #[test]
    fn abr_flag() {
        assert_eq!(
            quality(&["a.wav", "b.mp3", "--abr", "128"]),
            Some(Quality::Abr(128))
        );
        assert_eq!(
            quality(&["--abr=100", "a.wav", "b.mp3"]),
            Some(Quality::Abr(100))
        );
        assert_eq!(quality(&["a.wav", "b.mp3"]), Some(Quality::Cbr(128)));
        for bad in [
            &["a.wav", "b.mp3", "--abr", "128", "-b", "128"][..],
            &["a.wav", "b.mp3", "--abr", "128", "-V", "2"],
            &["a.wav", "b.mp3", "--abr", "128", "--abr=96"],
            &["a.wav", "b.mp3", "--abr", "x"],
            &["a.wav", "b.mp3", "--abr"],
        ] {
            assert_eq!(quality(bad), None, "{bad:?}");
        }
    }

    /// Task E-72: `--preset hq|standard|small` (D-0390 Q1 B), exclusive with the advanced
    /// quality options; `--no-tag`, `--progress`; no `--mono` (D-0390 Q5).
    #[test]
    fn preset_and_flags() {
        assert_eq!(
            quality(&["a.wav", "b.mp3", "--preset", "hq"]),
            Some(Quality::HighQuality)
        );
        assert_eq!(
            quality(&["--preset=standard", "a.wav", "b.mp3"]),
            Some(Quality::Standard)
        );
        assert_eq!(
            quality(&["a.wav", "--preset", "small", "b.mp3"]),
            Some(Quality::Small)
        );
        for bad in [
            &["a.wav", "b.mp3", "--preset", "hq", "-V", "1"][..],
            &["a.wav", "b.mp3", "-b", "192", "--preset", "small"],
            &["a.wav", "b.mp3", "--preset", "small", "--abr", "128"],
            &["a.wav", "b.mp3", "--preset", "hq", "--preset", "hq"],
            &["a.wav", "b.mp3", "--preset", "best"],
            &["a.wav", "b.mp3", "--preset"],
            &["a.wav", "b.mp3", "--no-tag", "--no-tag"],
            &["a.wav", "b.mp3", "--progress", "--progress"],
            &["a.wav", "b.mp3", "--mono"],
            &["a.wav", "b.mp3", "c.mp3"],
        ] {
            assert_eq!(job(bad), None, "{bad:?}");
        }
        let j = job(&["a.wav", "b.mp3", "--no-tag", "--progress", "--preset", "hq"]).unwrap();
        assert!(!j.tag && j.progress);
        let j = job(&["a.wav", "b.mp3"]).unwrap();
        assert!(j.tag && !j.progress);
    }

    /// The help puts the presets first, the advanced options below, and keeps the notes
    /// on the advanced options (tasks E-11c, E-42/E-46).
    #[test]
    fn help_text() {
        let help = usage_text();
        let preset = help.find("--preset hq ").unwrap();
        let advanced = help
            .find("advanced: [--bitrate N | -V Q | --abr N]")
            .unwrap();
        assert!(preset < advanced);
        assert!(help.contains("--no-tag") && help.contains("--progress"));
        assert!(!help.contains("--mono"));
        assert!(help.contains("encode: --abr N = ABR"));
        assert!(help.contains("--abr 96..=112 and 177..=224"));
        assert!(help.contains("--abr below 96\nkeeps the plain ABR path"));
        assert!(help.contains("--resample HZ|auto | --keep-rate"));
    }

    /// One second of two tones + clicks, interleaved.
    #[allow(clippy::cast_precision_loss)]
    fn tone(rate: u32, ch: u8) -> Vec<f32> {
        let tau = core::f32::consts::TAU;
        (0..rate)
            .flat_map(|i| {
                let t = i as f32 / rate as f32;
                let click = if i % (rate / 5) < 30 { 0.3 } else { 0.0 };
                (0..ch).map(move |c| {
                    0.4 * (tau * (440.0 + 110.0 * f32::from(c)) * t).sin()
                        + 0.1 * (tau * 6_000.0 * t).sin()
                        + click
                })
            })
            .collect()
    }

    /// Task E-72 byte freeze at the unit level: every old option (and the presets as their
    /// old spelling) codes through the façade the bytes of the pre-E-72 `EncoderConfig` path.
    #[test]
    fn options_keep_bytes() {
        let cases: &[(&[&str], RateMode, RateSelect)] = &[
            (&[], RateMode::Cbr { kbps: 128 }, RateSelect::Auto),
            (
                &["--bitrate", "192"],
                RateMode::Cbr { kbps: 192 },
                RateSelect::Auto,
            ),
            (&["-b", "64"], RateMode::Cbr { kbps: 64 }, RateSelect::Auto),
            (&["-V", "1"], RateMode::Vbr { quality: 1 }, RateSelect::Auto),
            (&["-V", "5"], RateMode::Vbr { quality: 5 }, RateSelect::Auto),
            (
                &["--abr", "128"],
                RateMode::Abr { kbps: 128 },
                RateSelect::Auto,
            ),
            (
                &["--preset", "hq"],
                RateMode::Vbr { quality: 1 },
                RateSelect::Auto,
            ),
            (
                &["--preset", "standard"],
                RateMode::Abr { kbps: 160 },
                RateSelect::Auto,
            ),
            (
                &["--preset", "small"],
                RateMode::Abr { kbps: 128 },
                RateSelect::Auto,
            ),
            (
                &["-b", "64", "--keep-rate"],
                RateMode::Cbr { kbps: 64 },
                RateSelect::Input,
            ),
            (
                &["-V", "2", "--resample", "32000"],
                RateMode::Vbr { quality: 2 },
                RateSelect::Fixed(32_000),
            ),
            (
                &["-b", "96", "--resample", "auto"],
                RateMode::Cbr { kbps: 96 },
                RateSelect::Recommended,
            ),
            (
                &["--abr", "128", "--resample", "auto"],
                RateMode::Abr { kbps: 128 },
                RateSelect::Recommended,
            ),
            (
                &["-b", "64", "--resample", "auto"],
                RateMode::Cbr { kbps: 64 },
                RateSelect::Recommended,
            ),
        ];
        for (rate, ch) in [(44_100, 2u8), (48_000, 1)] {
            let pcm = tone(rate, ch);
            for (opts, mode, sel) in cases {
                let mut args = vec!["a.wav", "b.mp3"];
                args.extend_from_slice(opts);
                let j = job(&args).unwrap();
                let ours = encode(&settings(&j, rate, ch).unwrap(), &pcm).unwrap();
                let mut cfg = EncoderConfig::cbr(rate, ch, 128);
                cfg.mode = *mode;
                cfg.output_rate = *sel;
                let old = encode_to_vec(cfg, &pcm).unwrap();
                assert_eq!(ours, old, "{rate} {ch} {opts:?}");
            }
        }
    }

    /// `--no-tag` drops the tag frame only.
    #[test]
    fn no_tag_bytes() {
        let pcm = tone(44_100, 2);
        let j = job(&["a.wav", "b.mp3", "--no-tag", "-b", "128"]).unwrap();
        let ours = encode(&settings(&j, 44_100, 2).unwrap(), &pcm).unwrap();
        let mut cfg = EncoderConfig::cbr(44_100, 2, 128);
        cfg.info_tag = sori_mp3_enc::lab::InfoTagMode::None;
        assert_eq!(ours, encode_to_vec(cfg, &pcm).unwrap());
    }
}
