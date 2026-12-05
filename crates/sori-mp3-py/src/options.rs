//! The Python-facing option strings, parsed into the encoder façade's types (task E-85).
//!
//! Kept free of `PyO3` so the reference example (`examples/ref_encode.rs`) and the Rust tests
//! read the same strings the Python module does.

use sori_mp3_enc::{OutputRate, Quality};

/// The quality names the module takes (`quality=`), besides the `cbr…`/`abr…`/`v…` forms.
pub const PRESETS: [&str; 4] = ["high", "standard", "small", "compatible"];

/// Parse a quality string: `"high"` (VBR V1, two passes), `"standard"` (ABR 160), `"small"`
/// (ABR 128), `"compatible"` (CBR 192), `"cbr<kbps>"`, `"abr<kbps>"`, `"v<0-9>"` (a `:` or
/// `-` may separate the number; `"vbr"` may stand for `"v"`; case is ignored).
///
/// # Errors
/// A message naming the accepted forms. Whether a bitrate is valid for the stream rate is
/// the encoder's check.
pub fn quality(s: &str) -> Result<Quality, String> {
    let t = s.trim().to_ascii_lowercase();
    let bad = || {
        format!(
            "unknown quality {s:?}: use \"high\", \"standard\", \"small\", \"compatible\", \
             \"cbr<kbps>\", \"abr<kbps>\" or \"v<0-9>\""
        )
    };
    match t.as_str() {
        "high" | "high_quality" | "highquality" => return Ok(Quality::HighQuality),
        "standard" => return Ok(Quality::Standard),
        "small" => return Ok(Quality::Small),
        "compatible" => return Ok(Quality::COMPATIBLE),
        _ => {}
    }
    let (kind, rest) = if let Some(r) = t.strip_prefix("cbr") {
        ('c', r)
    } else if let Some(r) = t.strip_prefix("abr") {
        ('a', r)
    } else if let Some(r) = t.strip_prefix("vbr") {
        ('v', r)
    } else if let Some(r) = t.strip_prefix('v') {
        ('v', r)
    } else {
        return Err(bad());
    };
    let rest = rest
        .strip_prefix(':')
        .or_else(|| rest.strip_prefix('-'))
        .unwrap_or(rest);
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) || rest.len() > 4 {
        return Err(bad());
    }
    let n: u16 = rest.parse().map_err(|_| bad())?;
    Ok(match kind {
        'c' => Quality::Cbr(n),
        'a' => Quality::Abr(n),
        _ => Quality::Vbr(u8::try_from(n).map_err(|_| bad())?),
    })
}

/// Parse an output-rate string: `"auto"` (default), `"keep"`, or a rate in Hz.
///
/// # Errors
/// A message naming the accepted forms. Whether the rate is an MP3 rate is the encoder's
/// check.
pub fn output_rate(s: &str) -> Result<OutputRate, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(OutputRate::Auto),
        "keep" => Ok(OutputRate::Keep),
        t => t.parse::<u32>().map(OutputRate::Fixed).map_err(|_| {
            format!("unknown output_rate {s:?}: use None/\"auto\", \"keep\" or a rate in Hz")
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_strings() {
        assert_eq!(quality("high"), Ok(Quality::HighQuality));
        assert_eq!(quality(" Standard "), Ok(Quality::Standard));
        assert_eq!(quality("small"), Ok(Quality::Small));
        assert_eq!(quality("compatible"), Ok(Quality::Cbr(192)));
        assert_eq!(quality("cbr320"), Ok(Quality::Cbr(320)));
        assert_eq!(quality("CBR:128"), Ok(Quality::Cbr(128)));
        assert_eq!(quality("abr-160"), Ok(Quality::Abr(160)));
        assert_eq!(quality("v4"), Ok(Quality::Vbr(4)));
        assert_eq!(quality("vbr0"), Ok(Quality::Vbr(0)));
        // Out-of-range numbers are the encoder's to refuse (InvalidOption there).
        assert_eq!(quality("v12"), Ok(Quality::Vbr(12)));
        for s in [
            "", "best", "cbr", "cbr:x", "v", "v-x", "abr99999", "v300", "cbr 128",
        ] {
            assert!(quality(s).is_err(), "{s}");
        }
    }

    #[test]
    fn output_rate_strings() {
        assert_eq!(output_rate("auto"), Ok(OutputRate::Auto));
        assert_eq!(output_rate("KEEP"), Ok(OutputRate::Keep));
        assert_eq!(output_rate("44100"), Ok(OutputRate::Fixed(44_100)));
        assert!(output_rate("44.1k").is_err());
    }
}
