# symphonia-sori-mp3

An MP3 decoder for [Symphonia](https://crates.io/crates/symphonia), backed by
[`sori-mp3-dec`](https://crates.io/crates/sori-mp3-dec).

Symphonia keeps doing what it does — opening the file, ID3 tags, the Xing/LAME header,
seeking, gapless trim information. This crate takes over one step: turning each MPEG
Layer III frame into samples. Pure Rust, no `unsafe`.

```toml
[dependencies]
symphonia = "0.5"
symphonia-sori-mp3 = "0.1"
```

## Use

Where you build the codec registry, register this decoder after Symphonia's own. It
replaces the entry for MP3 and nothing else:

```rust
use symphonia::core::codecs::CodecRegistry;

let mut codecs = CodecRegistry::new();
symphonia::default::register_enabled_codecs(&mut codecs);
symphonia_sori_mp3::register(&mut codecs);          // ← the one line
```

Then use `codecs` wherever you used `symphonia::default::get_codecs()`:

```rust
let mut decoder = codecs.make(&track.codec_params, &Default::default())?;
```

Nothing else changes: the same `FormatReader`, the same `decoder.decode(&packet)`, the same
`AudioBufferRef` (planar `f32`). A complete program is in
[`examples/decode.rs`](examples/decode.rs):

```sh
cargo run --release --example decode -- in.mp3 out.f32
```

If MP3 is all you decode, `symphonia_sori_mp3::registry()` gives a registry with just this
decoder. Symphonia's `mp3` feature is still needed: it provides the MPEG audio reader.

## What is different

- **Conformance.** `sori-mp3-dec` decodes the 16 standard Layer III streams of the ISO/IEC
  11172-4 and 13818-4 conformance suites at *full accuracy* (against the reference output:
  RMS error below 2⁻¹⁵/√12, no sample off by more than 2⁻¹⁴). The test suite of this crate
  runs the same 16 streams through the adapter: 16 of 16 pass.
- **Bit-reproducible.** `sori-mp3-dec` is written so that the same input gives the same
  `f32` bits wherever it runs: no platform-specific code, no FMA, a fixed order of
  operations. Through this adapter the samples are exactly those of `sori-mp3-dec` itself.
- **Gapless.** With `FormatOptions::enable_gapless` the reader's trim (encoder delay and
  padding from the LAME header) is applied here, as Symphonia's decoder does. The result is
  the same samples `sori-mp3-dec` gives on its own with its default gapless trimming — the
  same length as ffmpeg's output.
- **Damaged frames keep the timeline.** A frame that cannot be decoded — broken side info,
  or main data that reaches back before the point decoding started — comes out as silence
  of the frame's length instead of an error, so positions after it stay where they belong.
  Only a packet that does not start with a Layer III frame header is a `DecodeError`.
- **Speed.** About the same as Symphonia's decoder (measured 5–15 % slower on x86-64 inside
  the same Symphonia pipeline; no hand-written SIMD on either side of this crate).

## Limits

- Layer III only. Layers I and II stay with Symphonia's decoder if you registered it.
- Seeking is Symphonia's: after a seek it calls `reset()`, and the first frames warm up
  again (the bit reservoir can reach back up to 511 bytes, and the filterbank has memory).
  In our tests the output was identical to an uninterrupted decode at most 18 frames after
  the seek point; lengths are exact from the first sample.
- Free-format streams: `sori-mp3-dec` decodes them, but Symphonia's MPEG audio reader does
  not open them, so they do not arrive here.
- Symphonia 0.5. A later major version of Symphonia will need a new version of this crate.

## License

MIT OR Apache-2.0, at your option. Symphonia itself is licensed under MPL-2.0; this crate
depends on `symphonia-core` and does not contain or modify its code.
