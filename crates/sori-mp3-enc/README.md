# sori-mp3-enc

A pure-Rust MP3 encoder: MPEG-1 and MPEG-2 Audio Layer III.
No C, no FFI, no `unsafe`, no dependencies, `no_std` + `alloc`.

*sori* (소리) is Korean for "sound".

```toml
[dependencies]
sori-mp3-enc = "0.3"
```

## What it does

- **Rate control.** CBR (every table bitrate), ABR (a mean bitrate) and VBR quality 0–9,
  plus three presets — `Quality::HighQuality` (VBR V1, two passes), `Quality::Standard`
  (ABR 160 kbit/s) and `Quality::Small` (ABR 128 kbit/s).
- **Gapless.** A complete Info/LAME tag frame with encoder delay and padding, so decoders
  that honour it give back exactly the input length.
- **Any input rate.** 32 / 44.1 / 48 kHz input keeps its rate; other rates (8–384 kHz) are
  resampled by a built-in resampler (feature `resample`, on by default).
- **Streaming.** One call for a whole buffer (`encode`, `encode_i16`,
  `encode_with_progress`), a push encoder for pieces of any size (`Encoder`), and a pull
  path that reads the input by ranges and writes the output as it goes (`encode_source`,
  `encode_source_to`) — the output does not depend on how the input was split.
- **Deterministic.** The same input and settings give the same bytes, on every platform:
  no randomness, clocks or threads.

## Quality

Measured with objective metrics (the 2f model and ViSQOL), not by listening tests:

> CBR·ABR(같은 크기)에서 객관 지표(2f·ViSQOL) 기준 LAME 3.100과 동급(일부 칸 앞섬). VBR은 같은
> 품질 번호라도 곡마다 크기가 LAME과 달라질 수 있으며, 크기를 맞추면 V0–V4 평균 동급(2f 차
> 0.5점 이내), 곡에 따라 조금 낮은 경우 있음.

In English: at CBR and ABR (the same file size), level with LAME 3.100 by the objective
metrics (2f, ViSQOL), ahead in some settings. In VBR the size of an item at a given
quality number can differ from LAME's; with the sizes matched, V0–V4 are level on average
(2f within 0.5 points), and some items come out slightly lower.

## Encode a buffer

```rust
use sori_mp3_enc::{encode, EncodeError, Quality, Settings};

/// Interleaved f32 PCM in [-1, 1], stereo, 44.1 kHz → a complete MP3 file.
fn to_mp3(pcm: &[f32]) -> Result<Vec<u8>, EncodeError> {
    encode(&Settings::new(44_100, 2, Quality::Standard), pcm)
}
```

`encode_i16` takes 16-bit PCM, `encode_with_progress` reports a fraction in `0..=1`.
Errors say whose fault they are (`EncodeError::kind`: invalid input or invalid option).

## Features

| feature | default | what |
|---|---|---|
| `resample` | yes | built-in resampler for input rates that are not MP3 rates |
| `std` | no | `std::error::Error` for the error types |
| `reference` | no | slow `f64` reference of the psychoacoustic model (tests) |
| `experiments` | no | measurement branches no measurement has adopted; not for products |

The `lab` module and the `#[doc(hidden)]` items are measurement tools outside semver.

## Command line

[`sori-mp3-cli`](../sori-mp3-cli) wraps this crate: `sori encode in.wav out.mp3 --preset standard`.

## License

GPL-3.0-only (see `LICENSE`), or a commercial license from the copyright holder for use
without the GPL's terms — see `COMMERCIAL.md`. The decoder crates `sori-mp3-core` and
`sori-mp3-dec` are MIT OR Apache-2.0.

## Contributing

The copyright holder alone owns this code, which keeps the commercial license possible, so
pull requests are not accepted. Bug reports and test cases are welcome as issues.
