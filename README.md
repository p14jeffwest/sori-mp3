# sori-mp3

**MP3 in pure Rust — an encoder and a decoder. No C, no `unsafe`, `no_std`, wasm.** The
encoder is on par with LAME 3.100 on the objective metrics 2f and ViSQOL at CBR 128–320 kbit/s,
ABR 160 and VBR V2 (mean differences within the measurement error —
[Encoder quality](#encoder-quality)); the decoder passes the ISO/IEC 11172-4 conformance streams at full accuracy. No FFI, no
dependencies.

*sori* (소리) is Korean for "sound".

```toml
[dependencies]
sori-mp3 = "0.1"                                        # the decoder (MIT OR Apache-2.0)
# sori-mp3 = { version = "0.1", features = ["encoder"] }  # + the encoder (GPL-3.0-only or commercial)
```

```sh
cargo install sori-mp3-cli && sori encode in.wav out.mp3 --preset standard   # the encoder CLI
pip install sori-mp3                                                          # Python (PyPI)
```

| crate | what | license |
|---|---|---|
| [`sori-mp3`](crates/sori-mp3) | the one to depend on: the decoder, and the encoder behind the `encoder` feature (re-exports only) | MIT OR Apache-2.0; with `encoder`: GPL-3.0-only or commercial |
| [`sori-mp3-enc`](crates/sori-mp3-enc) | the encoder: CBR, ABR, VBR, presets, gapless tag, resampling, streaming | GPL-3.0-only or commercial |
| [`sori-mp3-cli`](crates/sori-mp3-cli) | `sori`, the command-line encoder | GPL-3.0-only or commercial |
| [`sori-mp3-dec`](crates/sori-mp3-dec) | the decoder: ISO/IEC 11172-4 full accuracy, gapless, seeking, streaming | MIT OR Apache-2.0 |
| [`sori-mp3-core`](crates/sori-mp3-core) | frame sync, tags, tables and the other shared building blocks | MIT OR Apache-2.0 |
| [`symphonia-sori-mp3`](crates/symphonia-sori-mp3) | the decoder as an MP3 codec for [Symphonia](https://crates.io/crates/symphonia) (the only crate here with a dependency outside this repository) | MIT OR Apache-2.0 |
| [`sori-mp3-py`](crates/sori-mp3-py) | the Python package `sori-mp3` (`import sori_mp3`): encode and decode, PyO3 | GPL-3.0-only or commercial |

## Encoder quality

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
  properties: [COMPARISON.md](crates/sori-mp3-enc/COMPARISON.md) (measurement T-208, 2026-12-30, scores from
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
차이 구간이 모두 0을 포함한다. 표 전체는 [COMPARISON.md](crates/sori-mp3-enc/COMPARISON.md).

</details>

## License

This project uses a split license model to balance ecosystem adoption and sustainable development:

* **Decoder** (`sori-mp3-dec`, `sori-mp3-core`, `symphonia-sori-mp3`): licensed under either of
  **Apache License, Version 2.0** (`LICENSE-APACHE`) or **MIT license** (`LICENSE-MIT`) at your
  option.
* **Encoder** (`sori-mp3-enc`, `sori-mp3-cli`, the Python package `sori-mp3-py`): licensed under
  the **GNU General Public License v3.0 only (GPL-3.0-only)** — the `LICENSE` file of each crate.
  * *Commercial licensing:* If you wish to embed the encoder in a proprietary or closed-source
    product without GPL obligations, a commercial license is available. Please contact
    `contact@rustysoft.dev` for details
    ([`COMMERCIAL.md`](crates/sori-mp3-enc/COMMERCIAL.md)).
* **`sori-mp3`** (the umbrella crate): MIT or Apache-2.0 by default. Turning on its `encoder`
  feature links the encoder, and the GPL then applies to what you build.

## Contributing

This repository is exported from a private development repository; changes arrive here as
whole snapshots (`SOURCE_REV` names the source commit). The copyright holder alone owns the
code, which keeps the commercial license possible, so **pull requests are not accepted**.
Bug reports and test cases are welcome as issues.

## Tests

`cargo test --workspace --release` (add `--all-features` for the measurement branches). The
ISO conformance streams are not kept here: `crates/conformance/scripts/fetch-vectors.sh`
downloads them into `refs/` and checks their SHA-256 sums; tests that need them, or ffmpeg,
skip themselves otherwise.

The Python package has its own Cargo workspace: `cd crates/sori-mp3-py && maturin develop
--release && pytest tests` (needs `pip install maturin pytest numpy`).
