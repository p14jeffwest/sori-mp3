"""sori-mp3: an MP3 encoder (LAME-level, pure Rust) and decoder.

    >>> import sori_mp3
    >>> mp3 = sori_mp3.encode(pcm, 44100, 2)            # float32 or int16, interleaved
    >>> pcm, rate, channels = sori_mp3.decode(mp3)       # float32

The encoder is GPL-3.0-only, or commercial (see COMMERCIAL.md); the decoder is
MIT OR Apache-2.0 in Rust and ships here under the package license.
"""

from __future__ import annotations

import array as _array
from typing import Any, Callable, Optional, Tuple, Union

from . import _sori_mp3
from ._sori_mp3 import EncodeError, PRESETS

__all__ = ["encode", "decode", "EncodeError", "PRESETS", "__version__"]
__version__ = _sori_mp3.__version__

try:  # numpy is optional
    import numpy as _np
except ImportError:  # pragma: no cover - exercised only without numpy
    _np = None

_FORMATS = {"f32": "f32", "float32": "f32", "s16": "s16", "int16": "s16"}


def _pcm_bytes(pcm: Any, channels: int, sample_format: Optional[str]) -> Tuple[bytes, str]:
    """Native-endian interleaved PCM bytes and their format ("f32" or "s16")."""
    if _np is not None and isinstance(pcm, _np.ndarray):
        kind = {_np.dtype(_np.float32): "f32", _np.dtype(_np.int16): "s16"}.get(pcm.dtype.newbyteorder("="))
        if kind is None:
            raise TypeError(
                f"pcm dtype {pcm.dtype} is not float32 or int16 "
                "(convert with pcm.astype(numpy.float32))"
            )
        if pcm.ndim == 2:
            if pcm.shape[1] != channels:
                raise ValueError(
                    f"pcm has shape {pcm.shape}: expected (frames, {channels}) for channels={channels}"
                )
        elif pcm.ndim != 1:
            raise ValueError(f"pcm must be 1-D (interleaved) or 2-D (frames, channels), not {pcm.ndim}-D")
        native = _np.ascontiguousarray(pcm, dtype=pcm.dtype.newbyteorder("="))
        return native.tobytes(), kind
    if isinstance(pcm, _array.array):
        kind = {"f": "f32", "h": "s16"}.get(pcm.typecode)
        if kind is None:
            raise TypeError(f"array typecode {pcm.typecode!r} is not 'f' (float32) or 'h' (int16)")
        return pcm.tobytes(), kind
    if isinstance(pcm, (bytes, bytearray, memoryview)):
        mv = memoryview(pcm)
        fmt = {"f": "f32", "h": "s16"}.get(mv.format.lstrip("@=<"))
        if sample_format is not None:
            fmt = _FORMATS.get(sample_format)
            if fmt is None:
                raise ValueError(f"sample_format {sample_format!r}: use 'f32' or 's16'")
        if fmt is None:
            raise TypeError("raw bytes need sample_format='f32' or 's16' (native byte order)")
        return mv.tobytes(), fmt
    raise TypeError(
        f"pcm of type {type(pcm).__name__}: use a numpy float32/int16 array, "
        "array.array('f'/'h'), or bytes with sample_format"
    )


def encode(
    pcm: Any,
    sample_rate: int,
    channels: int,
    quality: str = "standard",
    output_rate: Union[None, str, int] = None,
    progress: Optional[Callable[[float], Any]] = None,
    *,
    gapless_tag: bool = True,
    sample_format: Optional[str] = None,
) -> bytes:
    """Encode PCM to a complete MP3 file (bytes).

    pcm: interleaved samples — a numpy ``float32`` (in [-1, 1]) or ``int16`` array, 1-D
        interleaved or 2-D ``(frames, channels)``; an ``array.array('f')``/``('h')``; or
        bytes-like with ``sample_format='f32'``/``'s16'`` (native byte order).
    sample_rate: input rate in Hz (any 4-384 kHz rate; non-MP3 rates are resampled).
    channels: 1 or 2.
    quality: ``"high"`` (VBR V1, two passes), ``"standard"`` (ABR 160, default),
        ``"small"`` (ABR 128), ``"compatible"`` (CBR 192), ``"cbr<kbps>"``,
        ``"abr<kbps>"`` or ``"v<0-9>"`` (VBR quality, 0 best).
    output_rate: None/``"auto"`` (encoder's choice), ``"keep"``, or an MP3 rate in Hz.
    progress: optional callable taking a fraction 0..1, called while encoding.
    gapless_tag: write the Info/LAME tag with the gapless delay and padding.

    The GIL is released while encoding. The bytes equal the Rust ``sori_mp3_enc::encode``
    (``encode_i16`` for int16) of the same settings: same input, same bytes.

    Raises EncodeError (``.kind`` = "invalid_input", "invalid_option" or "internal") when
    the encoder refuses the input or the settings, TypeError/ValueError for a pcm it cannot
    read.
    """
    if not isinstance(quality, str):
        raise TypeError("quality must be a string, e.g. 'standard', 'cbr192', 'v2'")
    if output_rate is None:
        rate = "auto"
    elif isinstance(output_rate, bool):
        raise TypeError("output_rate: None, 'auto', 'keep' or an int in Hz")
    elif isinstance(output_rate, int):
        rate = str(output_rate)
    elif isinstance(output_rate, str):
        rate = output_rate
    else:
        raise TypeError("output_rate: None, 'auto', 'keep' or an int in Hz")
    if not 0 < int(sample_rate) < 2**32:
        raise _input_error(f"invalid sample rate {sample_rate} Hz")
    if not 0 < int(channels) < 256:
        raise _input_error(f"invalid channel count {channels} (1 or 2)")
    if progress is not None and not callable(progress):
        raise TypeError("progress must be callable")
    data, fmt = _pcm_bytes(pcm, int(channels), sample_format)
    fn = _sori_mp3.encode_f32 if fmt == "f32" else _sori_mp3.encode_s16
    return fn(data, int(sample_rate), int(channels), quality, rate, bool(gapless_tag), progress)


def decode(mp3: Union[bytes, bytearray, memoryview]) -> Tuple[Any, int, int]:
    """Decode a whole MP3 (gapless trim, as browsers and ffmpeg) to float32 PCM.

    Returns ``(pcm, sample_rate, channels)``: with numpy, ``pcm`` is a float32 array of
    shape ``(frames, channels)``; without, an interleaved ``array.array('f')``. The GIL is
    released while decoding. Raises ValueError when no MPEG audio frame is found.
    """
    raw, rate, channels = _sori_mp3.decode_f32(bytes(mp3))
    if _np is not None:
        return _np.frombuffer(raw, dtype=_np.float32).reshape(-1, channels).copy(), rate, channels
    out = _array.array("f")
    out.frombytes(raw)
    return out, rate, channels


def _input_error(msg: str) -> EncodeError:
    """An EncodeError of kind "invalid_input" for values the Rust side cannot even take."""
    e = EncodeError(msg)
    e.kind = "invalid_input"
    return e
