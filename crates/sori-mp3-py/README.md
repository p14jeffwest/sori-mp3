# sori-mp3 (Python)

An MP3 encoder and decoder for Python, written in pure Rust (no C, no `unsafe` in the
codec). The encoder is the `sori-mp3-enc` crate — CBR, ABR, VBR, gapless tag, built-in
resampling; the decoder is `sori-mp3-dec` (ISO/IEC 11172-4 full accuracy, gapless).

```python
import numpy as np, sori_mp3

t = np.arange(44_100) / 44_100
pcm = np.stack([0.5 * np.sin(2 * np.pi * 440 * t)] * 2, axis=1).astype(np.float32)

mp3 = sori_mp3.encode(pcm, 44_100, 2, "standard")   # bytes of a complete .mp3
open("tone.mp3", "wb").write(mp3)

out, rate, channels = sori_mp3.decode(mp3)          # float32, shape (frames, channels)
```

- `encode(pcm, sample_rate, channels, quality="standard", output_rate=None, progress=None,
  *, gapless_tag=True, sample_format=None) -> bytes`
  - `pcm`: numpy `float32` (in [-1, 1]) or `int16`, 1-D interleaved or `(frames, channels)`;
    `array.array('f'/'h')`; or bytes with `sample_format="f32"/"s16"`. numpy is optional.
  - `quality`: `"high"` (VBR V1, two passes), `"standard"` (ABR 160), `"small"` (ABR 128),
    `"compatible"` (CBR 192), `"cbr<kbps>"`, `"abr<kbps>"`, `"v<0-9>"`.
  - `output_rate`: `None` (the encoder's choice), `"keep"`, or an MP3 rate in Hz.
  - `progress`: a callable taking a fraction 0..1.
  - The GIL is released while encoding. The bytes equal the Rust `sori_mp3_enc::encode`
    of the same settings — same input, same bytes.
- `decode(mp3) -> (pcm, sample_rate, channels)`: float32, gapless trim; an interleaved
  `array.array('f')` without numpy.
- `EncodeError` (a `ValueError`): `.kind` is `"invalid_input"` (sample rate, channels),
  `"invalid_option"` (quality, bitrate, output rate) or `"internal"`.

## Quality

This version contains `sori-mp3-enc` 0.3.1. The encoder is on par with LAME 3.100 on
objective metrics: at all five settings measured (CBR 128, 192 and 320 kbit/s, ABR 160,
VBR V2) the mean difference on both 2f and ViSQOL is within the measurement error (24
items). **This is not a listening test.** At CBR 320, LAME reaches the 2f ceiling on all 24
items and sori on 21, and with the left and right channels scored separately LAME's ViSQOL
is slightly higher (0.012 and 0.015). Method, full tables and the other pure-Rust encoders:
[COMPARISON.md](https://github.com/p14jeffwest/sori-mp3/blob/main/crates/sori-mp3-enc/COMPARISON.md).

## Changes

- **0.1.1** — encoder 0.3.1 (0.1.0 had 0.3.0): higher ViSQOL at CBR 128 and 320 and at VBR
  V2 on the 24 items. The output bytes change at every setting; the Python API is the same.
- **0.1.0** — first release.

## License

GPL-3.0-only (`LICENSE`): the package contains the encoder, which is GPL-3.0-only. A
**commercial license** for use without the GPL's terms — e.g. in a closed-source product —
is available from the copyright holder: see `COMMERCIAL.md`. (The Rust decoder crates alone
are MIT OR Apache-2.0.)

## 한국어

순수 Rust로 만든 MP3 인코더·디코더의 Python 패키지다. `encode`는 numpy `float32`/`int16`
(또는 `array.array`, 바이트)를 받아 MP3 바이트를 돌려주고, `decode`는 MP3를 `float32` PCM으로
푼다. 인코딩·디코딩 중에는 GIL을 풀고, 같은 설정이면 Rust `encode`와 같은 바이트를 낸다.

이 판에는 `sori-mp3-enc` 0.3.1이 들어 있다. 객관 지표(2f·ViSQOL)로 LAME 3.100과 비슷한
수준이다: 잰 다섯 설정 모두 평균 차이가 측정 오차 범위 안에 있다(24곡). **청취 시험이 아니다.**
CBR 320에서 LAME은 24곡 모두 2f 만점이고 sori는 21곡이 만점이며, 왼쪽·오른쪽 채널을 따로 재면
LAME의 ViSQOL이 조금 높다(0.012·0.015).

라이선스는 GPL-3.0-only다. GPL 조건 없이(예: 소스 비공개 제품) 쓰려면 저작권자에게
상용 라이선스를 받을 수 있다 — `COMMERCIAL.md` 참고.

## Building

```
pip install maturin
maturin build --release            # wheel in target/wheels (abi3: one per platform, CPython >= 3.9)
pip install pytest numpy && maturin develop --release && pytest tests
```
