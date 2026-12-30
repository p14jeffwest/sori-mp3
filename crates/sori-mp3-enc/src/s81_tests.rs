//! S-81 (design 17 §10.23, C72): the VBR reservoir hold — engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use sori_mp3_dec::decode::decode_stream;

use crate::e04_tests::Rng;
use crate::vbr::{frame_len_at, pick_index, ReservoirHold};
use crate::{EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode, RateMode};

/// Stereo, 44.1 kHz: a quiet tonal bed with occasional loud noise bursts.
fn sig(secs: usize, seed: u64) -> Vec<f32> {
    let fs = 44_100;
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * fs * secs);
    for t in 0..fs * secs {
        let x = 2.0 * core::f32::consts::PI * 330.0 * t as f32 / fs as f32;
        let burst = if t % 22_050 < 2_000 {
            0.5 * rng.gauss()
        } else {
            0.0
        };
        let v = 0.05 * x.sin() + burst;
        out.push(v);
        out.push(0.7 * v + 0.01 * rng.gauss());
    }
    out
}

fn run(pcm: &[f32], q: u8, h: Option<ReservoirHold>) -> (Vec<u8>, u64, u64) {
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    c.mode = RateMode::Vbr { quality: q };
    c.info_tag = InfoTagMode::None;
    let mut e = Encoder::new(c).unwrap();
    if let Some(h) = h {
        e.set_vbr_hold(h).unwrap();
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    let st = e.stats();
    (out, st.vbr_capped, st.vbr_mdb_sum)
}

/// The index rule: the smallest index leaving `min(level, q + fill, max_begin)` bytes, else
/// the plain smallest feasible index.
#[test]
fn s81_hold_pick() {
    let t = sori_mp3_core::FrameHeader {
        version: sori_mp3_core::Version::Mpeg1,
        crc_protected: false,
        bitrate_index: 9,
        sample_rate_index: 0,
        padding: false,
        private: false,
        mode: sori_mp3_core::ChannelMode::JointStereo,
        mode_extension: 0,
        copyright: false,
        original: true,
        emphasis: sori_mp3_core::Emphasis::None,
    };
    let ov = 4 + 32;
    let h = ReservoirHold {
        level: 300,
        fill: 64,
    };
    let slots = |i: u8| frame_len_at(&t, i) - ov;
    for (q, used) in [(0usize, 200usize), (100, 300), (400, 50), (0, 1000)] {
        let target = 300usize.min(q + 64).min(511);
        let got = h.pick(&t, ov, q, used, 511).unwrap();
        match (1..=14u8).find(|&i| q + slots(i) >= used + target) {
            Some(i) => assert_eq!(got, i, "q {q} used {used}"),
            None => assert_eq!(
                Some(got),
                pick_index(&t, ov, q, used),
                "draw: q {q} used {used}"
            ),
        }
    }
    assert!(!ReservoirHold { level: 0, fill: 1 }.is_valid());
    assert!(!ReservoirHold {
        level: 512,
        fill: 1
    }
    .is_valid());
    assert!(!ReservoirHold { level: 1, fill: 0 }.is_valid());
    assert!(ReservoirHold {
        level: 511,
        fill: 511
    }
    .is_valid());
}

/// Bytes: the hold keeps a level (larger mean `main_data_begin`) and, with no capped frame, the
/// same coded frames — the decoded PCM is identical; deterministic.
#[test]
fn s81_hold_bytes() {
    let pcm = sig(3, 0x8101);
    let (plain, cap0, mdb0) = run(&pcm, 4, None);
    let h = ReservoirHold {
        level: 400,
        fill: 64,
    };
    let (held, cap1, mdb1) = run(&pcm, 4, Some(h));
    assert_ne!(held, plain);
    assert!(mdb1 > mdb0, "{mdb1} vs {mdb0}");
    assert!(held.len() >= plain.len(), "the level costs bytes once");
    assert!(
        held.len() <= plain.len() + 2 * 511,
        "{} vs {}",
        held.len(),
        plain.len()
    );
    if cap0 == 0 && cap1 == 0 {
        assert_eq!(
            decode_stream(&held).pcm,
            decode_stream(&plain).pcm,
            "same coded frames"
        );
    }
    assert_eq!(run(&pcm, 4, Some(h)).0, held);
}

/// The setter's refusals: CBR, invalid, after `push`.
#[test]
fn s81_hold_ranges() {
    let refused =
        |r: Result<(), EncodeError>| matches!(r, Err(EncodeError::Unsupported(Feature::VbrRef)));
    let h = ReservoirHold {
        level: 400,
        fill: 64,
    };
    let mut e = Encoder::new(EncoderConfig::cbr(44_100, 2, 128)).unwrap();
    assert!(refused(e.set_vbr_hold(h)), "CBR");
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    c.mode = RateMode::Vbr { quality: 2 };
    let mut e = Encoder::new(c).unwrap();
    assert!(refused(e.set_vbr_hold(ReservoirHold { level: 0, fill: 1 })));
    assert!(e.set_vbr_hold(h).is_ok());
    e.push(&[0.0; 2304]).unwrap();
    assert!(refused(e.set_vbr_hold(h)), "after push");
}
