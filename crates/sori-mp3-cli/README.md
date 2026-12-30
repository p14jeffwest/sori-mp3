# sori-mp3-cli

**`sori` — a command-line MP3 encoder in pure Rust: no C, no `unsafe`.** Built on
[`sori-mp3-enc`](../sori-mp3-enc), which is on par with LAME 3.100 on the 2f and ViSQOL
metrics at CBR 128–320 kbit/s, ABR 160 and VBR V2 (mean differences within the measurement
error; objective metrics, not a listening test — [comparison](../sori-mp3-enc/COMPARISON.md)).

```sh
cargo install sori-mp3-cli
sori encode in.wav out.mp3                     # CBR 128 kbit/s
sori encode in.wav out.mp3 --preset standard   # ABR 160 kbit/s
sori encode in.wav out.mp3 --preset hq         # VBR V1, two passes
sori encode in.wav out.mp3 -V 2                # VBR quality 0 (best) ..= 9
sori encode in.wav out.mp3 --abr 192           # average bitrate
sori encode in.wav out.mp3 -b 320 --progress   # CBR, progress on stderr
sori info out.mp3                              # first frame header
```

Input is 16-bit PCM WAV, mono or stereo, at any sample rate (rates that are not MP3 rates
are resampled; `--keep-rate` and `--resample HZ|auto` choose otherwise). The output starts
with a gapless Info/LAME tag frame unless `--no-tag` is given. `sori` with no arguments
prints every option.

## License

* Licensed under the **GNU General Public License v3.0 only (GPL-3.0-only)** — see `LICENSE` —
  because the program contains the encoder.
  * *Commercial licensing:* If you wish to embed the encoder in a proprietary or closed-source
    product without GPL obligations, a commercial license is available. Please contact
    `contact@rustysoft.dev` for details (see `COMMERCIAL.md`).

## Contributing

Pull requests are not accepted (the copyright holder alone owns the code); bug reports are
welcome as issues.
