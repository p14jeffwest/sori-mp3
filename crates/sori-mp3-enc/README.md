# sori-mp3-enc

**MP3 encoder in pure Rust — no C, no `unsafe`, `no_std`, wasm.** On par with
LAME 3.100 on objective quality metrics — see [Quality](#quality):

- at all five settings measured (CBR 128, 192 and 320 kbit/s, ABR 160, VBR V2) the mean
  difference from LAME on both 2f and ViSQOL is within the measurement error (24 items);
- at CBR 320 it is equivalent to LAME within set margins — 0.012 on ViSQOL, 0.5 points on
  2f — on 110 items and on 27 more kept out of development (mono mix).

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
(`pip install sori-mp3`, on [PyPI](https://pypi.org/project/sori-mp3/)).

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
| CBR 128 | 91.9 / 4.39 | 91.5 / 4.40 | +0.4 [−2.1, +2.9] | −0.02 [−0.06, +0.02] |
| CBR 192 | 98.9 / 4.57 | 100.0 / 4.57 | −1.1 [−2.5, +0.3] | +0.00 [−0.04, +0.05] |
| CBR 320 | 99.4 / 4.68 | 100.0 / 4.69 | −0.6 [−1.5, +0.2] | −0.00 [−0.01, +0.01] |
| ABR 160 | 98.5 / 4.49 | 97.9 / 4.47 | +0.6 [−1.1, +2.3] | +0.01 [−0.04, +0.06] |
| VBR `-V 2` | 99.9 / 4.51 (167.6 kbit/s) | 100.0 / 4.52 (162.5 kbit/s) | −0.1 [−0.4, +0.1] | −0.01 [−0.05, +0.02] |

- At all five settings the interval of sori − LAME includes 0 on both metrics. At VBR V2 the
  sori files are 3 % larger.
- At CBR 320 LAME reaches the 2f ceiling (100) on all 24 items, sori on 21; the other three
  score 92.6 to 98.4.
- Equivalence at CBR 320, sori − LAME on the mono mix: on 110 items ViSQOL +0.001
  [−0.003, +0.005] and 2f −0.13 [−0.29, +0.04]; on 27 excerpts kept out of development
  −0.003 [−0.009, +0.004] and −0.01 [−0.03, +0.01]. The encoder was tuned on the 110 items,
  and the 24 items of the table were also used during development. On the 24 items alone
  the 2f interval is wider than the 0.5 margin.
- The equivalence does not cover the channels scored separately: on the 27 excerpts LAME's
  ViSQOL is higher on the left (0.012) and right (0.015), and both intervals exclude 0.
- The other pure-Rust encoders, same items and settings: on 2f sori is higher than
  rusty_mp3 1.2.2 at CBR 128 and 192 (+11.5, +5.7; +2.8 at 320 with the interval including
  0) and than shine-rs 0.1.6 at every bitrate (+36 to +40). On ViSQOL every interval against
  rusty_mp3 includes 0.
- Speed (2 vCPU, a 242 s file): CBR 128 sori 84× real time, LAME 80×; CBR 320 98× and 76×.
- Full tables — every setting, ViSQOL against the other crates, speed, memory and other
  properties: [COMPARISON.md](COMPARISON.md) (measurement T-208, 2026-12-30, scores from
  [sori-metrics](https://doi.org/10.5281/zenodo.24372315)).

<details>
<summary>한국어</summary>

객관 지표(2f 0–100, ViSQOL v3 1–5)로 공개 24항목(자유 라이선스 음악·목소리)을 잰 결과이며
**청취 시험이 아니다**. 모든 인코더에 같은 16비트 WAV를 줬다. LAME과 비슷한 수준이다: 다섯 설정 모두
2f와 ViSQOL에서 LAME 3.100과의 평균 차이가 측정 오차 범위 안에 있다(구간이 0을 포함). VBR V2는 sori 파일이 3 % 크다. CBR 320에서 LAME은
24곡 모두 2f 만점(100)이고 sori는 21곡이 만점이며, 나머지 세 곡은 92.6~98.4점이다.
CBR 320은 정해 둔 한계(ViSQOL 0.012, 2f 0.5점) 안에서 LAME과 동등하다(모노로 섞은 신호, sori − LAME):
110곡에서 ViSQOL +0.001 [−0.003, +0.005]·2f −0.13 [−0.29, +0.04], 개발에 쓰지 않은 27곡에서
−0.003 [−0.009, +0.004]·−0.01 [−0.03, +0.01]. 110곡은 인코더를 조정할 때 쓴 곡이고, 표의 24곡도 개발
중에 썼다. 표의 24곡만 보면 2f 구간이 0.5점 한계보다 넓다. 채널을 따로 재면 동등하다고 할 수 없다 —
27곡에서 왼쪽(0.012)과 오른쪽(0.015) 모두 LAME의 ViSQOL이 높고 두 구간 모두 0을 뺀다. 다른 순수 Rust 인코더와는 2f로 rusty_mp3 1.2.2보다 CBR 128·192에서 높고(+11.5·+5.7, 320은
+2.8이지만 구간이 0 포함) shine-rs 0.1.6보다 모든 비트레이트에서 높다(+36~+40). ViSQOL은 rusty_mp3와의
차이 구간이 모두 0을 포함한다. 표 전체는 [COMPARISON.md](COMPARISON.md).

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

* **Encoder** (this crate): licensed under the **GNU General Public License v3.0 only
  (GPL-3.0-only)** — see `LICENSE`.
  * *Commercial licensing:* If you wish to embed the encoder in a proprietary or closed-source
    product without GPL obligations, a commercial license is available. Please contact
    `contact@rustysoft.dev` for details (see `COMMERCIAL.md`).
* **Decoder** (`sori-mp3-dec`, `sori-mp3-core`): licensed under either of **Apache License,
  Version 2.0** or **MIT license** at your option.

## Contributing

The copyright holder alone owns this code, which keeps the commercial license possible, so
pull requests are not accepted. Bug reports and test cases are welcome as issues.
