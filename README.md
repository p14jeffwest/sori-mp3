# sori-mp3

MP3 (MPEG Audio Layer III) in pure Rust — an encoder and a decoder. No C, no FFI, no
`unsafe`, no dependencies, `no_std`.

*sori* (소리) is Korean for "sound".

```toml
[dependencies]
sori-mp3 = "0.1"                                        # the decoder (MIT OR Apache-2.0)
# sori-mp3 = { version = "0.1", features = ["encoder"] }  # + the encoder (GPL-3.0-only or commercial)
```

| crate | what | license |
|---|---|---|
| [`sori-mp3`](crates/sori-mp3) | the one to depend on: the decoder, and the encoder behind the `encoder` feature (re-exports only) | MIT OR Apache-2.0; with `encoder`: GPL-3.0-only or commercial |
| [`sori-mp3-enc`](crates/sori-mp3-enc) | the encoder: CBR, ABR, VBR, presets, gapless tag, resampling, streaming | GPL-3.0-only or commercial |
| [`sori-mp3-cli`](crates/sori-mp3-cli) | `sori`, the command-line encoder | GPL-3.0-only or commercial |
| [`sori-mp3-dec`](crates/sori-mp3-dec) | the decoder: ISO/IEC 11172-4 full accuracy, gapless, seeking, streaming | MIT OR Apache-2.0 |
| [`sori-mp3-core`](crates/sori-mp3-core) | frame sync, tags, tables and the other shared building blocks | MIT OR Apache-2.0 |
| [`symphonia-sori-mp3`](crates/symphonia-sori-mp3) | the decoder as an MP3 codec for [Symphonia](https://crates.io/crates/symphonia) (the only crate here with a dependency outside this repository) | MIT OR Apache-2.0 |

## Encoder quality

Measured with objective metrics (the 2f model and ViSQOL), not by listening tests:

> CBR·ABR(같은 크기)에서 객관 지표(2f·ViSQOL) 기준 LAME 3.100과 동급(일부 칸 앞섬). VBR은 같은
> 품질 번호라도 곡마다 크기가 LAME과 달라질 수 있으며, 크기를 맞추면 V0–V4 평균 동급(2f 차
> 0.5점 이내), 곡에 따라 조금 낮은 경우 있음.

In English: at CBR and ABR (the same file size), level with LAME 3.100 by the objective
metrics (2f, ViSQOL), ahead in some settings. In VBR the size of an item at a given
quality number can differ from LAME's; with the sizes matched, V0–V4 are level on average
(2f within 0.5 points), and some items come out slightly lower.

## Licenses

The decoder crates, the Symphonia adapter and `sori-mp3` itself are MIT OR Apache-2.0
(`LICENSE-MIT`, `LICENSE-APACHE`). The encoder and the CLI are GPL-3.0-only (their `LICENSE`
files); a commercial license for use without the GPL's terms is available from the
copyright holder — see
[`crates/sori-mp3-enc/COMMERCIAL.md`](crates/sori-mp3-enc/COMMERCIAL.md). `sori-mp3` links
the encoder only when its `encoder` feature is turned on; the GPL then applies to what you
build.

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
