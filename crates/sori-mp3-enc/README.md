# sori-mp3-enc

**MP3 encoder in pure Rust — no C, no `unsafe`, `no_std`, wasm.** On the 2f quality metric
it is level with LAME 3.100 at CBR 128–320 kbit/s and ABR 160 (ViSQOL slightly lower at 128
and 320 kbit/s) — see [Quality](#quality).

MPEG-1 and MPEG-2 Audio Layer III; no FFI, no dependencies, `no_std` + `alloc`.
*sori* (소리) is Korean for "sound".

```toml
[dependencies]
sori-mp3-enc = "0.3"
```

## WAV → MP3

```rust,ignore
use sori_mp3_enc::{encode, Quality, Settings};
let mut wav = hound::WavReader::open("in.wav")?; // any WAV reader; this one is the `hound` crate
let pcm: Vec<f32> = wav.samples::<i16>().map(|s| s.map(|v| f32::from(v) / 32768.0)).collect::<Result<_, _>>()?;
let settings = Settings::new(wav.spec().sample_rate, wav.spec().channels as u8, Quality::Standard);
std::fs::write("out.mp3", encode(&settings, &pcm).map_err(|e| e.to_string())?)?;
```

`pcm` is interleaved `f32` in `[-1, 1]` (`encode_i16` takes 16-bit samples directly). The
output is a complete MP3 file with a gapless Info/LAME tag. From the command line:

```sh
cargo install sori-mp3-cli && sori encode in.wav out.mp3 --preset standard
```

Other ways in: the umbrella crate [`sori-mp3`](https://crates.io/crates/sori-mp3) with
`features = ["encoder"]` (decoder by default), and the Python package `sori-mp3`
(`pip install sori-mp3`, coming to PyPI).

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

Objective metrics — 2f (0–100) and ViSQOL v3 (1–5) — on 24 public, freely licensed music
and voice excerpts, every encoder given the same 16-bit WAV. **Not a listening test.**
d = sori − LAME 3.100 per item, mean [95 % interval]; **bold** = the interval excludes 0.

| Setting | sori 2f / ViSQOL | LAME 2f / ViSQOL | d 2f | d ViSQOL |
|---|---|---|---|---|
| CBR 128 | 91.3 / 4.31 | 91.5 / 4.40 | −0.3 [−2.6, +2.1] | **−0.09** [−0.16, −0.02] |
| CBR 192 | 99.2 / 4.55 | 100.0 / 4.57 | −0.8 [−2.0, +0.4] | −0.02 [−0.06, +0.02] |
| CBR 320 | 99.8 / 4.61 | 100.0 / 4.69 | −0.2 [−0.5, +0.2] | **−0.08** [−0.11, −0.04] |
| ABR 160 | 98.3 / 4.48 | 97.9 / 4.47 | +0.5 [−1.2, +2.1] | +0.01 [−0.04, +0.06] |
| VBR `-V 2` | 98.4 / 4.42 (162.8 kbit/s) | 100.0 / 4.52 (162.5 kbit/s) | **−1.6** [−3.0, −0.2] | **−0.11** [−0.17, −0.04] |

- At CBR 128–320 and ABR 160, sori and LAME are level on 2f (every interval includes 0);
  ViSQOL puts sori slightly lower at 128 and 320 kbit/s. At VBR V2 sori is lower on both.
- The other pure-Rust encoders, same items and settings: on 2f sori is higher than
  rusty_mp3 1.2.2 at CBR 128 and 192 (+10.8, +6.0; +3.3 at 320 with the interval including
  0) and than shine-rs 0.1.6 at every bitrate (+37 to +40). On ViSQOL rusty_mp3 is level at
  128–192 and higher at 320 (+0.09).
- Speed (2 vCPU, a 242 s file, CBR 128): sori 56× real time, LAME 54×.
- Full tables — every setting, ViSQOL against the other crates, speed, memory and other
  properties: [COMPARISON.md](COMPARISON.md) (measurement T-178, 2026-12-04, scores from
  [sori-metrics](https://doi.org/10.5281/zenodo.24372315)).

<details>
<summary>한국어</summary>

객관 지표(2f 0–100, ViSQOL v3 1–5)로 공개 24항목(자유 라이선스 음악·목소리)을 잰 결과이며
**청취 시험이 아니다**. 모든 인코더에 같은 16비트 WAV를 줬다. CBR 128–320·ABR 160에서 sori와
LAME 3.100은 2f가 같은 수준(차이 구간이 모두 0을 포함)이고, ViSQOL은 128·320 kbit/s에서 sori가
조금 낮다(−0.09·−0.08). VBR V2는 두 지표 모두 sori가 낮다(2f −1.6, ViSQOL −0.11). 다른 순수 Rust
인코더와는 2f로 rusty_mp3 1.2.2보다 CBR 128·192에서 높고(+10.8·+6.0, 320은 +3.3이지만 구간이 0
포함) shine-rs 0.1.6보다 모든 비트레이트에서 높다(+37~+40). ViSQOL은 rusty_mp3가 128–192에서 같은
수준, 320에서 높다(+0.09). 표 전체는
[COMPARISON.md](COMPARISON.md).

</details>

## Features

| feature | default | what |
|---|---|---|
| `resample` | yes | built-in resampler for input rates that are not MP3 rates |
| `std` | no | `std::error::Error` for the error types |
| `reference` | no | slow `f64` reference of the psychoacoustic model (tests) |
| `experiments` | no | measurement branches no measurement has adopted; not for products |

The `lab` module and the `#[doc(hidden)]` items are measurement tools outside semver.
Errors say whose fault they are (`EncodeError::kind`: invalid input or invalid option).

## License

GPL-3.0-only (see `LICENSE`), or a commercial license from the copyright holder.

- **Why GPL:** the encoder stays free software, and improvements to it stay open.
- **When you need the commercial license:** to ship it in a program whose source you do not
  release under the GPL — closed-source apps, firmware, app-store or WebAssembly products.

Commercial license: sori@gopang.app (details in `COMMERCIAL.md`). The decoder crates
`sori-mp3-core` and `sori-mp3-dec` are MIT OR Apache-2.0.

## Contributing

The copyright holder alone owns this code, which keeps the commercial license possible, so
pull requests are not accepted. Bug reports and test cases are welcome as issues.
