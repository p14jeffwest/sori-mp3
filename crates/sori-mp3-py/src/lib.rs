//! Python binding of the sori MP3 encoder and decoder (task E-85, DECISIONS D-0438).
//!
//! The extension module `sori_mp3._sori_mp3`; the package `sori_mp3` (`python/sori_mp3`)
//! wraps it and is what users import. The surface is the encoder's user façade only —
//! [`sori_mp3_enc::Settings`], [`sori_mp3_enc::Quality`], [`sori_mp3_enc::OutputRate`],
//! [`sori_mp3_enc::encode_with_progress`], [`sori_mp3_enc::encode_i16`],
//! [`sori_mp3_enc::EncodeError::kind`] — and the decoder's whole-buffer decode with the
//! gapless trim. No experimental setting is reachable.
//!
//! Encoding and decoding run with the GIL released; a progress callback takes it back for
//! each call. The output bytes are those of the Rust functions for the same settings.

use pyo3::create_exception;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyBytes;
use sori_mp3_enc::{EncodeError as RsEncodeError, ErrorKind, Settings};

pub mod options;

create_exception!(
    _sori_mp3,
    EncodeError,
    PyValueError,
    "The encoder refused the input or the settings. `kind` says whose to fix: \
     \"invalid_input\" (sample rate, channels), \"invalid_option\" (quality, bitrate, \
     output rate) or \"internal\"."
);

/// `kind` of an [`EncodeError`] as the Python attribute value.
fn kind_name(k: ErrorKind) -> &'static str {
    match k {
        ErrorKind::InvalidInput => "invalid_input",
        ErrorKind::InvalidOption => "invalid_option",
        _ => "internal",
    }
}

fn encode_error(py: Python<'_>, msg: String, kind: &str) -> PyErr {
    let e = EncodeError::new_err(msg);
    // Setting an attribute on a fresh exception instance cannot fail in practice; if it
    // did, the exception without `kind` is still the right one to raise.
    let _ = e.value(py).setattr("kind", kind);
    e
}

fn settings(
    py: Python<'_>,
    sample_rate: u32,
    channels: u8,
    quality: &str,
    output_rate: &str,
    gapless_tag: bool,
) -> PyResult<Settings> {
    let q = options::quality(quality).map_err(|m| encode_error(py, m, "invalid_option"))?;
    let r = options::output_rate(output_rate).map_err(|m| encode_error(py, m, "invalid_option"))?;
    Ok(Settings::new(sample_rate, channels, q)
        .with_output_rate(r)
        .with_gapless_tag(gapless_tag))
}

/// Native-endian samples of a byte string (the wrapper hands over C-contiguous native data).
fn samples<T, const N: usize>(data: &[u8], from: fn([u8; N]) -> T) -> PyResult<Vec<T>> {
    if data.len() % N != 0 {
        return Err(PyValueError::new_err(format!(
            "PCM byte length {} is not a multiple of the sample size {N}",
            data.len()
        )));
    }
    Ok(data
        .chunks_exact(N)
        .map(|c| from(c.try_into().unwrap_or([0; N])))
        .collect())
}

/// Run `f` (an encode) without the GIL, calling `progress` (with the GIL) as it goes. A
/// Python exception raised by the callback is kept and raised after the encode; the callback
/// is not called again after it.
fn run_encode(
    py: Python<'_>,
    progress: Option<&Py<PyAny>>,
    f: impl FnOnce(&mut dyn FnMut(f32)) -> Result<Vec<u8>, RsEncodeError> + Send,
) -> PyResult<Py<PyBytes>> {
    let mut cb_err: Option<PyErr> = None;
    let out = py.detach(|| {
        let mut report = |p: f32| {
            if let (Some(cb), None) = (progress, cb_err.as_ref()) {
                Python::attach(|py| {
                    if let Err(e) = cb.call1(py, (p,)) {
                        cb_err = Some(e);
                    }
                });
            }
        };
        f(&mut report)
    });
    if let Some(e) = cb_err {
        return Err(e);
    }
    match out {
        Ok(mp3) => Ok(PyBytes::new(py, &mp3).unbind()),
        Err(e) => Err(encode_error(py, e.to_string(), kind_name(e.kind()))),
    }
}

/// Encode interleaved native-endian `float32` PCM bytes. Use `sori_mp3.encode`.
#[pyfunction]
#[allow(clippy::too_many_arguments)] // the Python call's arguments
#[pyo3(signature = (data, sample_rate, channels, quality, output_rate, gapless_tag, progress=None))]
fn encode_f32(
    py: Python<'_>,
    data: &[u8],
    sample_rate: u32,
    channels: u8,
    quality: &str,
    output_rate: &str,
    gapless_tag: bool,
    progress: Option<&Bound<'_, PyAny>>,
) -> PyResult<Py<PyBytes>> {
    let s = settings(py, sample_rate, channels, quality, output_rate, gapless_tag)?;
    let pcm = samples(data, f32::from_ne_bytes)?;
    let cb = progress.map(|b| b.clone().unbind());
    run_encode(py, cb.as_ref(), move |p| {
        sori_mp3_enc::encode_with_progress(&s, &pcm, p)
    })
}

/// Encode interleaved native-endian `int16` PCM bytes (= `encode_f32` of `x / 32768`, as
/// `sori_mp3_enc::encode_i16`). Use `sori_mp3.encode`.
#[pyfunction]
#[allow(clippy::too_many_arguments)] // the Python call's arguments
#[pyo3(signature = (data, sample_rate, channels, quality, output_rate, gapless_tag, progress=None))]
fn encode_s16(
    py: Python<'_>,
    data: &[u8],
    sample_rate: u32,
    channels: u8,
    quality: &str,
    output_rate: &str,
    gapless_tag: bool,
    progress: Option<&Bound<'_, PyAny>>,
) -> PyResult<Py<PyBytes>> {
    let s = settings(py, sample_rate, channels, quality, output_rate, gapless_tag)?;
    let pcm = samples(data, i16::from_ne_bytes)?;
    let cb = progress.map(|b| b.clone().unbind());
    run_encode(py, cb.as_ref(), move |p| {
        // Exactly `sori_mp3_enc::encode_i16` (`encode` of x / 32768), with progress.
        let f: Vec<f32> = pcm.iter().map(|&v| f32::from(v) / 32768.0).collect();
        sori_mp3_enc::encode_with_progress(&s, &f, p)
    })
}

/// Decode a whole MP3 (gapless trim) → (native-endian `float32` interleaved PCM bytes, sample
/// rate, channels). Use `sori_mp3.decode`.
#[pyfunction]
fn decode_f32(py: Python<'_>, data: &[u8]) -> PyResult<(Py<PyBytes>, u32, u8)> {
    use sori_mp3_dec::stream::{decode_all, DecoderOptions};
    let d = py.detach(|| decode_all(data, DecoderOptions::default()));
    let f = d
        .format
        .ok_or_else(|| PyValueError::new_err("no MPEG audio frame found: not an MP3"))?;
    let mut bytes = Vec::with_capacity(d.pcm.len() * 4);
    for v in &d.pcm {
        bytes.extend_from_slice(&v.to_ne_bytes());
    }
    Ok((PyBytes::new(py, &bytes).unbind(), f.sample_rate, f.channels))
}

/// Check a quality string without encoding (raises `EncodeError`, kind `invalid_option`).
#[pyfunction]
fn check_quality(py: Python<'_>, quality: &str) -> PyResult<()> {
    options::quality(quality)
        .map(|_| ())
        .map_err(|m| encode_error(py, m, "invalid_option"))
}

#[pymodule]
fn _sori_mp3(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(encode_f32, m)?)?;
    m.add_function(wrap_pyfunction!(encode_s16, m)?)?;
    m.add_function(wrap_pyfunction!(decode_f32, m)?)?;
    m.add_function(wrap_pyfunction!(check_quality, m)?)?;
    m.add("EncodeError", m.py().get_type::<EncodeError>())?;
    m.add("PRESETS", options::PRESETS.to_vec())?;
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    Ok(())
}
