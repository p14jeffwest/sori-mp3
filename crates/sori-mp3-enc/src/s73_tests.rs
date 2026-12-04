//! S-73 (design 12 §3.2.4.2, C65): the attack guard of the M/S correlation rule —
//! engineering-sample tests.

use alloc::vec::Vec;

use crate::s71_tests::sig;
use crate::stereo::ms_guard::{self, classes};
use crate::{
    CorrMeasure, EncodeError, Encoder, EncoderConfig, Feature, GranuleCorr, InfoTagMode, MsCorr,
};
use sori_mp3_core::BlockType;

const X20: MsCorr = MsCorr {
    measure: CorrMeasure::Joint,
    t: 20,
    h: 10,
    k: 1,
};

fn cfg() -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    c.info_tag = InfoTagMode::Placeholder;
    // E-73: CBR 128's default rule and guards off — the ES ran on main without them.
    c.overrides.no_cbr_ms_corr = true;
    c
}

/// The spaced signal of S-71 with a click every half second (short blocks).
fn clicks(secs: usize, seed: u64) -> Vec<f32> {
    let mut s = sig(secs, true, seed);
    for t in (0..s.len() / 2).step_by(22_050) {
        for j in 0..32.min(s.len() / 2 - t) {
            let v = if j % 2 == 0 { 0.9 } else { -0.9 };
            s[2 * (t + j)] = v;
            s[2 * (t + j) + 1] = -v;
        }
    }
    s
}

/// CBR 128 with the rule, an optional guard and the class trace: bytes, rule frames, trace.
fn run(pcm: &[f32], guard: Option<u8>) -> (Vec<u8>, (u64, u64), Vec<u8>) {
    let mut enc = Encoder::new(cfg()).unwrap();
    enc.set_ms_corr(X20).unwrap();
    if let Some(g) = guard {
        enc.set_ms_guard(g).unwrap();
    }
    enc.set_ms_guard_trace().unwrap();
    let mut out = Vec::new();
    enc.push(pcm).unwrap();
    enc.flush().unwrap();
    enc.drain_into(&mut out);
    if let Some(tag) = enc.info_frame() {
        out[..tag.len()].copy_from_slice(tag);
    }
    let n = enc.ms_corr_frames();
    (out, n, enc.take_ms_guard_trace())
}

/// The classes: block types, the frame after a switch, ±6 dB energy steps, no rise after
/// silence.
#[test]
fn s73_classes() {
    let g = |e: f32| GranuleCorr {
        e_lr: e,
        ..GranuleCorr::default()
    };
    let n = BlockType::Normal;
    assert_eq!(
        classes(&[g(1.0), g(1.0)], &[n, n], (1.0, false)),
        (0, (1.0, false))
    );
    let (c, p) = classes(
        &[g(1.0), g(1.0)],
        &[BlockType::Start, BlockType::Short],
        (1.0, false),
    );
    assert_eq!((c, p), (ms_guard::TRANS | ms_guard::SHORT, (1.0, true)));
    assert_eq!(
        classes(&[g(1.0), g(1.0)], &[n, n], (1.0, true)).0,
        ms_guard::NEAR
    );
    assert_eq!(
        classes(&[g(4.1), g(1.0)], &[n, n], (1.0, false)).0,
        ms_guard::RISE | ms_guard::FALL
    );
    assert_eq!(classes(&[g(3.9), g(3.9)], &[n, n], (1.0, false)).0, 0);
    assert_eq!(classes(&[g(5.0), g(5.0)], &[n, n], (0.0, false)).0, 0);
}

/// The trace alone does not change the bytes; its L/R bits count the rule's L/R frames. A
/// guard on every class codes no classed frame L/R and changes the clicked signal's bytes;
/// the setters refuse a guard without the rule, unknown bits, and after the first push.
#[test]
fn s73_guard_trace_and_force() {
    let pcm = clicks(4, 0x7301);
    let mut plain = Encoder::new(cfg()).unwrap();
    plain.set_ms_corr(X20).unwrap();
    let mut want = Vec::new();
    plain.push(&pcm).unwrap();
    plain.flush().unwrap();
    plain.drain_into(&mut want);
    if let Some(tag) = plain.info_frame() {
        want[..tag.len()].copy_from_slice(tag);
    }
    let (b0, n0, t0) = run(&pcm, None);
    assert_eq!(b0, want, "trace only");
    let lr0 = t0.iter().filter(|&&b| b & ms_guard::LR != 0).count() as u64;
    assert_eq!(lr0, n0.1);
    assert!(
        t0.iter().any(|&b| b & ms_guard::LR != 0 && b & 0x1F != 0),
        "a classed L/R frame"
    );
    let (b1, _, t1) = run(&pcm, Some(0x1F));
    assert!(t1
        .iter()
        .all(|&b| !(b & ms_guard::LR != 0 && b & 0x1F != 0)));
    assert!(t1.iter().any(|&b| b & ms_guard::GUARDED != 0));
    assert_ne!(b1, b0);
    let mut e = Encoder::new(cfg()).unwrap();
    assert_eq!(
        e.set_ms_guard(1),
        Err(EncodeError::Unsupported(Feature::MsCorr))
    );
    e.set_ms_corr(X20).unwrap();
    assert_eq!(
        e.set_ms_guard(0x20),
        Err(EncodeError::Unsupported(Feature::MsCorr))
    );
    e.push(&pcm[..2 * 4410]).unwrap();
    assert_eq!(
        e.set_ms_guard(1),
        Err(EncodeError::Unsupported(Feature::MsCorr))
    );
    assert_eq!(
        e.set_ms_guard_trace(),
        Err(EncodeError::Unsupported(Feature::MsCorr))
    );
}
