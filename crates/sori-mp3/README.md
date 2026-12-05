# sori-mp3

A pure-Rust MP3 decoder and encoder. No C, no FFI, no `unsafe`, `no_std`.

> **License.** This crate and its default build — the decoder — are **MIT OR Apache-2.0**.
> The `encoder` feature is off by default. Turning it on links
> [`sori-mp3-enc`](https://crates.io/crates/sori-mp3-enc), which is **GPL-3.0-only** (or
> under a commercial license from the copyright holder, see its
> [COMMERCIAL.md](https://github.com/p14jeffwest/sori-mp3/blob/main/crates/sori-mp3-enc/COMMERCIAL.md)),
> so the GPL then applies to what you build. License checkers such as `cargo deny` see the
> GPL dependency only when the feature is on.

*sori* (소리) is Korean for "sound". This crate has no code of its own: it gives the
sori-mp3 crates one name.

## Decode

```toml
[dependencies]
sori-mp3 = "0.1"
```

```rust
let bytes: Vec<u8> = Vec::new(); // std::fs::read("song.mp3")?
let out = sori_mp3::decode_all(&bytes, sori_mp3::DecoderOptions::default());
println!("{} samples, {:?}", out.pcm.len(), out.format); // interleaved f32 in [-1, 1]
```

MPEG-1, MPEG-2 and MPEG-2.5 Layer III. The 16 standard Layer III streams of the ISO/IEC
11172-4 and 13818-4 conformance suites decode at full accuracy. Gapless by default (the
encoder delay and padding of the LAME tag are trimmed), sample-accurate seeking, input in
pieces of any size (`Decoder`) or pulled from a source (`PullDecoder`), never panics on
damaged input, and the same input gives the same `f32` bits on every target. With
`default-features = false` the decoder needs no heap at all. Details:
[`sori-mp3-dec`](https://crates.io/crates/sori-mp3-dec).

## Encode

```toml
[dependencies]
sori-mp3 = { version = "0.1", features = ["encoder"] }   # GPL-3.0-only or commercial
```

```rust
use sori_mp3::enc::{encode, Quality, Settings};
let pcm = vec![0.0f32; 2 * 44_100]; // interleaved f32 in [-1, 1], stereo, 44.1 kHz
let mp3 = encode(&Settings::new(44_100, 2, Quality::Standard), &pcm).unwrap(); // an MP3 file
```

CBR, ABR and VBR, a gapless Info/LAME tag, built-in resampling for input rates that are not
MP3 rates, deterministic output. `encode_i16` takes 16-bit PCM and `encode_with_progress`
reports progress. The streaming encoder and the rest are in
[`sori-mp3-enc`](https://crates.io/crates/sori-mp3-enc) itself.

Quality, measured with objective metrics (the 2f model and ViSQOL), not by listening
tests: at CBR and ABR (the same file size), level with LAME 3.100 by the objective
metrics (2f, ViSQOL), ahead in some settings. In VBR the size of an item at a given
quality number can differ from LAME's; with the sizes matched, V0–V4 are level on average
(2f within 0.5 points), and some items come out slightly lower.

## Features

| feature | default | what |
|---|---|---|
| `alloc` | yes | the heap-using decoder API (`Decoder::push`, `decode_all`). Off: a decoder that needs no heap |
| `huffman-lut` | yes | faster Huffman decoding through lookup tables (about 14 KB of constants) |
| `std` | no | `StdRead` (a byte source over `std::io::Read`), `std::error::Error` impls |
| `encoder` | no | the encoder as `sori_mp3::enc` — **GPL-3.0-only or commercial** |

## The crates

| crate | what | license |
|---|---|---|
| **`sori-mp3`** | this crate: the decoder, and the encoder behind a feature | MIT OR Apache-2.0 (`encoder`: GPL-3.0-only or commercial) |
| [`sori-mp3-dec`](https://crates.io/crates/sori-mp3-dec) | the decoder | MIT OR Apache-2.0 |
| [`sori-mp3-enc`](https://crates.io/crates/sori-mp3-enc) | the encoder | GPL-3.0-only or commercial |
| [`sori-mp3-core`](https://crates.io/crates/sori-mp3-core) | what the two share: headers, side info, tables, bit I/O | MIT OR Apache-2.0 |
| [`sori-mp3-cli`](https://crates.io/crates/sori-mp3-cli) | the command-line tool | GPL-3.0-only or commercial |

The command-line encoder and decoder: `cargo install sori-mp3-cli`.

## License

MIT OR Apache-2.0, at your option, for this crate and for a build without the `encoder`
feature. A build with the `encoder` feature contains `sori-mp3-enc` and is under
GPL-3.0-only unless you hold a commercial license for the encoder.
