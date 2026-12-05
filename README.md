# sori-mp3

**MP3 in pure Rust — an encoder and a decoder. No C, no `unsafe`, `no_std`, wasm.** The
encoder is level with LAME 3.100 on the 2f quality metric at CBR 128–320 kbit/s and ABR 160
(ViSQOL slightly lower at 128 and 320 kbit/s — [Encoder quality](#encoder-quality)); the
decoder passes the ISO/IEC 11172-4 conformance streams at full accuracy. No FFI, no
dependencies.

*sori* (소리) is Korean for "sound".

```toml
[dependencies]
sori-mp3 = "0.1"                                        # the decoder (MIT OR Apache-2.0)
# sori-mp3 = { version = "0.1", features = ["encoder"] }  # + the encoder (GPL-3.0-only or commercial)
```

```sh
cargo install sori-mp3-cli && sori encode in.wav out.mp3 --preset standard   # the encoder CLI
pip install sori-mp3                                                          # Python (coming to PyPI)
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
  properties: [COMPARISON.md](crates/sori-mp3-enc/COMPARISON.md) (measurement T-178, 2026-12-04, scores from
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
[COMPARISON.md](crates/sori-mp3-enc/COMPARISON.md).

</details>

## Licenses

The decoder crates, the Symphonia adapter and `sori-mp3` itself are MIT OR Apache-2.0
(`LICENSE-MIT`, `LICENSE-APACHE`). The encoder, the CLI and the Python package are
GPL-3.0-only (their `LICENSE` files), or under a commercial license from the copyright
holder. `sori-mp3` links the encoder only when its `encoder` feature is turned on; the GPL
then applies to what you build.

- **Why GPL:** the encoder stays free software, and improvements to it stay open.
- **When you need the commercial license:** to ship the encoder in a program whose source
  you do not release under the GPL — closed-source apps, firmware, app-store or WebAssembly
  products.

Commercial license: sori@gopang.app (details in
[`crates/sori-mp3-enc/COMMERCIAL.md`](crates/sori-mp3-enc/COMMERCIAL.md)).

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
