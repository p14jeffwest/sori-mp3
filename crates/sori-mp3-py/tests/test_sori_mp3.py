"""Task E-85: the Python binding — bytes = Rust, round trip, errors, progress, GIL.

Run after `maturin develop --release` (or installing the wheel):
    pytest crates/sori-mp3-py/tests
The Rust reference is the `ref_encode` example (built here with cargo if missing, or
taken from $SORI_REF_ENCODE).
"""

import array
import math
import os
import pathlib
import subprocess
import threading
import time

import numpy as np
import pytest

import sori_mp3

CRATE = pathlib.Path(__file__).resolve().parents[1]
PRESETS = ["high", "standard", "small", "compatible"]


@pytest.fixture(scope="session")
def ref_encode():
    exe = os.environ.get("SORI_REF_ENCODE")
    if exe:
        return exe
    subprocess.run(
        ["cargo", "build", "--quiet", "--release", "--example", "ref_encode"],
        cwd=CRATE,
        check=True,
    )
    exe = CRATE / "target" / "release" / "examples" / ("ref_encode.exe" if os.name == "nt" else "ref_encode")
    assert exe.exists(), exe
    return str(exe)


def rust_encode(ref, tmp_path, pcm, fmt, rate, ch, quality, out_rate="auto", tag=True):
    raw = tmp_path / "in.raw"
    out = tmp_path / "out.mp3"
    raw.write_bytes(pcm.astype("<f4" if fmt == "f32" else "<i2").tobytes())
    r = subprocess.run(
        [ref, str(raw), fmt, str(rate), str(ch), quality, out_rate, "1" if tag else "0", str(out)],
        capture_output=True,
        text=True,
    )
    if r.returncode == 2:
        return None, r.stderr.split("\t", 1)[0]
    assert r.returncode == 0, r.stderr
    return out.read_bytes(), None


def signal(kind, rate, ch, seconds=1.5, seed=1):
    """Deterministic test signals: (frames, ch) float32 in [-1, 1]."""
    n = int(rate * seconds)
    t = np.arange(n, dtype=np.float64) / rate
    rng = np.random.default_rng(seed)
    cols = []
    for c in range(ch):
        if kind == "tones":
            x = 0.4 * np.sin(2 * math.pi * (440 + 220 * c) * t) + 0.2 * np.sin(2 * math.pi * 3150 * t)
        elif kind == "noise":
            x = 0.25 * rng.standard_normal(n)
        elif kind == "sweep":
            x = 0.5 * np.sin(2 * math.pi * (100 * t + 4000 * t * t / seconds) + c)
        else:  # clicks over a quiet tone
            x = 0.05 * np.sin(2 * math.pi * 1000 * t)
            x[:: rate // 4] += 0.9
        cols.append(x)
    return np.clip(np.stack(cols, axis=1), -1.0, 1.0).astype(np.float32)


CASES = [
    ("tones", 44_100, 2),
    ("noise", 44_100, 1),
    ("sweep", 48_000, 2),
    ("clicks", 32_000, 2),
    ("tones", 22_050, 2),  # resampled to the 44.1 kHz family (OutputRate::Auto)
]


@pytest.mark.parametrize("kind,rate,ch", CASES)
@pytest.mark.parametrize("quality", PRESETS)
def test_bytes_equal_rust_f32(ref_encode, tmp_path, kind, rate, ch, quality):
    pcm = signal(kind, rate, ch)
    want, err = rust_encode(ref_encode, tmp_path, pcm, "f32", rate, ch, quality)
    assert err is None
    got = sori_mp3.encode(pcm, rate, ch, quality)
    assert got == want
    # 1-D interleaved, array.array and bytes give the same bytes.
    assert sori_mp3.encode(pcm.reshape(-1), rate, ch, quality) == want
    assert sori_mp3.encode(array.array("f", pcm.reshape(-1).tolist()), rate, ch, quality) == want
    assert sori_mp3.encode(pcm.tobytes(), rate, ch, quality, sample_format="f32") == want


@pytest.mark.parametrize("quality", PRESETS + ["cbr320", "abr192", "v0", "v4", "v9"])
def test_bytes_equal_rust_i16(ref_encode, tmp_path, quality):
    pcm16 = (signal("sweep", 44_100, 2, seed=3) * 30000).astype(np.int16)
    want, err = rust_encode(ref_encode, tmp_path, pcm16, "s16", 44_100, 2, quality)
    assert err is None
    assert sori_mp3.encode(pcm16, 44_100, 2, quality) == want
    assert sori_mp3.encode(array.array("h", pcm16.reshape(-1).tolist()), 44_100, 2, quality) == want


def test_bytes_equal_rust_options(ref_encode, tmp_path):
    pcm = signal("tones", 44_100, 2)
    for out_rate, tag in [("keep", True), ("32000", True), ("auto", False)]:
        want, err = rust_encode(ref_encode, tmp_path, pcm, "f32", 44_100, 2, "cbr128", out_rate, tag)
        assert err is None
        rate = int(out_rate) if out_rate.isdigit() else out_rate
        assert sori_mp3.encode(pcm, 44_100, 2, "cbr128", output_rate=rate, gapless_tag=tag) == want
    # Big-endian numpy input is the same samples.
    assert sori_mp3.encode(pcm.astype(">f4"), 44_100, 2, "small") == sori_mp3.encode(pcm, 44_100, 2, "small")


def test_deterministic():
    pcm = signal("noise", 44_100, 2)
    assert sori_mp3.encode(pcm, 44_100, 2, "high") == sori_mp3.encode(pcm, 44_100, 2, "high")


@pytest.mark.parametrize("rate,ch", [(44_100, 2), (48_000, 1), (22_050, 2)])
def test_round_trip(rate, ch):
    pcm = signal("tones", rate, ch, seconds=2.0)
    mp3 = sori_mp3.encode(pcm, rate, ch, "cbr128", output_rate="keep")
    out, r, c = sori_mp3.decode(mp3)
    assert (r, c) == (rate, ch)
    assert out.dtype == np.float32 and out.shape == pcm.shape  # gapless: same length
    snr = 10 * math.log10(float(np.sum(pcm.astype(np.float64) ** 2)) / float(np.sum((out - pcm).astype(np.float64) ** 2)))
    assert snr > 20, snr


def test_decode_without_numpy(monkeypatch):
    pcm = signal("tones", 44_100, 2)
    mp3 = sori_mp3.encode(pcm, 44_100, 2)
    want, _, _ = sori_mp3.decode(mp3)
    monkeypatch.setattr(sori_mp3, "_np", None)
    out, r, c = sori_mp3.decode(memoryview(mp3))
    assert isinstance(out, array.array) and out.typecode == "f"
    assert (r, c) == (44_100, 2)
    assert np.array_equal(np.frombuffer(out.tobytes(), dtype=np.float32), want.reshape(-1))
    # Encoding without numpy: array.array input.
    assert sori_mp3.encode(array.array("f", pcm.reshape(-1).tolist()), 44_100, 2) == mp3


@pytest.mark.parametrize(
    "rate,ch,quality,out_rate,kind",
    [
        (44_100, 3, "standard", None, "invalid_input"),
        (44_100, 0, "standard", None, "invalid_input"),
        (2_000, 2, "standard", None, "invalid_input"),
        (-1, 2, "standard", None, "invalid_input"),
        (44_100, 2, "cbr7", None, "invalid_option"),
        (44_100, 2, "v12", None, "invalid_option"),
        (44_100, 2, "best", None, "invalid_option"),
        (44_100, 2, "standard", "fast", "invalid_option"),
        (44_100, 2, "standard", 12_345, "invalid_input"),  # the encoder: a rate error
    ],
)
def test_error_kinds(ref_encode, tmp_path, rate, ch, quality, out_rate, kind):
    pcm = np.zeros((4410, max(ch, 1)), dtype=np.float32)
    with pytest.raises(sori_mp3.EncodeError) as e:
        sori_mp3.encode(pcm.reshape(-1), rate, ch, quality, output_rate=out_rate)
    assert e.value.kind == kind, str(e.value)
    assert isinstance(e.value, ValueError)
    if rate > 0:  # the same kind from Rust
        _, rkind = rust_encode(ref_encode, tmp_path, pcm.reshape(-1), "f32", rate, ch, quality,
                               "auto" if out_rate is None else str(out_rate))
        assert rkind == kind


def test_input_errors():
    pcm = signal("tones", 44_100, 2)
    with pytest.raises(TypeError, match="float32 or int16"):
        sori_mp3.encode(pcm.astype(np.float64), 44_100, 2)
    with pytest.raises(ValueError, match="expected"):
        sori_mp3.encode(pcm, 44_100, 1)
    with pytest.raises(TypeError, match="sample_format"):
        sori_mp3.encode(b"\0" * 400, 44_100, 2)
    with pytest.raises(TypeError):
        sori_mp3.encode([0.0] * 100, 44_100, 2)
    with pytest.raises(ValueError, match="multiple"):
        sori_mp3.encode(b"\0" * 401, 44_100, 2, sample_format="f32")
    with pytest.raises(ValueError, match="not an MP3"):
        sori_mp3.decode(b"not an mp3" * 100)


@pytest.mark.parametrize("quality", ["high", "standard"])
def test_progress(quality):
    pcm = signal("noise", 44_100, 2, seconds=3.0)
    seen = []
    mp3 = sori_mp3.encode(pcm, 44_100, 2, quality, progress=seen.append)
    assert mp3 == sori_mp3.encode(pcm, 44_100, 2, quality)
    assert len(seen) > 3 and seen[0] == 0.0 and seen[-1] == 1.0
    assert all(a <= b for a, b in zip(seen, seen[1:]))
    # int16 with progress: the same bytes as without.
    pcm16 = (pcm * 30000).astype(np.int16)
    seen16 = []
    assert sori_mp3.encode(pcm16, 44_100, 2, quality, progress=seen16.append) == sori_mp3.encode(pcm16, 44_100, 2, quality)
    assert seen16[-1] == 1.0


def test_progress_exception_is_raised():
    pcm = signal("tones", 44_100, 2)
    calls = []

    def boom(p):
        calls.append(p)
        raise RuntimeError("stop")

    with pytest.raises(RuntimeError, match="stop"):
        sori_mp3.encode(pcm, 44_100, 2, progress=boom)
    assert calls == [0.0]  # not called again after it raised


def test_gil_released_while_encoding():
    pcm = signal("noise", 44_100, 2, seconds=20.0)
    ticks = []
    done = threading.Event()

    def ticker():
        while not done.is_set():
            ticks.append(time.perf_counter())
            time.sleep(0.005)

    th = threading.Thread(target=ticker)
    th.start()
    t0 = time.perf_counter()
    sori_mp3.encode(pcm, 44_100, 2, "high")
    t1 = time.perf_counter()
    done.set()
    th.join()
    during = [t for t in ticks if t0 < t < t1]
    # With the GIL held the ticker could not run at all during the call.
    assert t1 - t0 > 0.2 and len(during) >= 5, (t1 - t0, len(during))
