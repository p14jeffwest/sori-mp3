//! E-03a crate-internal tests (design 10 §9 ⑥, task E-03a `## 결과`): the reservoir places
//! main data without changing the decoded PCM when the quantisation is the same, and the
//! reservoir does not make the round-trip SNR worse than the E-02 placement.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::format_push_string
)]

extern crate std;

use alloc::string::String;
use alloc::vec::Vec;
use std::println;

use sori_mp3_core::{FrameIter, SideInfo};
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};

use crate::e02_tests::{signals, snr};
use crate::stream::{Encoder, EncoderConfig, EncoderStats, InfoTagMode};

/// Encode `pcm` through the stream API without a tag frame, after `tweak`.
fn run(cfg: EncoderConfig, pcm: &[f32], tweak: fn(&mut Encoder)) -> (Vec<u8>, EncoderStats) {
    let mut cfg = cfg;
    cfg.info_tag = InfoTagMode::None;
    let mut enc = Encoder::new(cfg).unwrap();
    tweak(&mut enc);
    enc.push(pcm).unwrap();
    enc.flush().unwrap();
    let mut out = Vec::new();
    enc.drain_into(&mut out);
    (out, enc.stats())
}

fn stereo(a: &[f32], b: &[f32]) -> Vec<f32> {
    a.iter()
        .zip(b)
        .flat_map(|(&x, &y)| [x, 0.6 * y + 0.3 * x])
        .collect()
}

fn raw(mp3: &[u8]) -> Vec<f32> {
    let d = decode_all(
        mp3,
        DecoderOptions {
            trim: Trim::Raw,
            output_channels: None,
        },
    );
    assert!(
        d.flags
            .iter()
            .all(|(_, f)| !f.concealed && !f.main_data_missing),
        "decoder concealed a frame"
    );
    d.pcm
}

/// Design 10 §9 ⑥: with the draw switched off the budgets are those of the E-02 placement,
/// so the quantisation is the same; the reservoir only moves main data. Then every side-info
/// field but `main_data_begin` is equal, the decoder never misses main data, and the decoded
/// PCM is identical sample for sample. Covers MPEG-1/LSF, mono/stereo, CRC.
#[test]
fn reservoir_moves_main_data_only() {
    let cases: [(u32, u8, u16, bool); 7] = [
        (44_100, 2, 128, false),
        (44_100, 1, 64, false),
        (48_000, 2, 320, true),
        (32_000, 2, 32, false),
        (22_050, 2, 32, false),
        (16_000, 1, 8, true),
        (24_000, 2, 160, false),
    ];
    for (fs, nch, kbps, crc) in cases {
        let n = fs as usize * 3 / 2;
        let sig = signals(n, fs as f32);
        let pcm = if nch == 1 {
            sig[1].1.clone()
        } else {
            stereo(&sig[1].1, &sig[2].1)
        };
        let mut cfg = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
        cfg.crc = crc;
        let (a, sa) = run(cfg, &pcm, |e| e.use_draw = false);
        let (b, sb) = run(cfg, &pcm, |e| e.use_reservoir = false);
        assert_eq!(sb.reservoir_max, 0);
        let fa: Vec<_> = FrameIter::new(&a).collect();
        let fb: Vec<_> = FrameIter::new(&b).collect();
        assert_eq!(fa.len(), fb.len());
        let mut nonzero = 0;
        for (x, y) in fa.iter().zip(&fb) {
            assert_eq!(x.bytes.len(), y.bytes.len());
            let mut sx = SideInfo::parse_frame(&x.header, x.bytes).unwrap();
            let sy = SideInfo::parse_frame(&y.header, y.bytes).unwrap();
            assert_eq!(sy.main_data_begin, 0);
            nonzero += usize::from(sx.main_data_begin > 0);
            sx.main_data_begin = 0;
            assert_eq!(sx, sy, "{fs} {nch} {kbps}: side info");
        }
        assert!(nonzero > 0, "{fs} {nch} {kbps}: reservoir never used");
        assert_eq!(raw(&a), raw(&b), "{fs} {nch} {kbps}: decoded PCM");
        println!(
            "reservoir placement {fs} Hz {nch} ch {kbps} kbps crc {crc}: \
             {nonzero}/{} frames with main_data_begin > 0, max {}, pending max {} B",
            fa.len(),
            sa.reservoir_max,
            sa.pending_bytes_max
        );
    }
}

/// Task E-03a: at the same bitrate the reservoir (draw on) does not make the decode
/// round-trip SNR worse than the E-02 placement (`main_data_begin = 0`); the table goes to
/// `## 결과`. Per configuration the mean over the music-like signals may not drop (by more
/// than 0.01 dB of rounding noise).
#[test]
fn reservoir_snr_not_worse_than_e02() {
    let fs = 44_100u32;
    let n = fs as usize * 2;
    let sig = signals(n, fs as f32);
    let mut table = String::from("| ch | kbps | E-02 dB | E-03a dB | Δ | R max |\n");
    for nch in [1u8, 2] {
        for kbps in [64u16, 96, 128, 192, 320] {
            let cfg = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
            let (mut s_off, mut s_on, mut rmax) = (0.0, 0.0, 0u16);
            for (k, (_, x)) in sig.iter().enumerate() {
                let pcm = if nch == 1 {
                    x.clone()
                } else {
                    stereo(x, &sig[(k + 1) % sig.len()].1)
                };
                let (off, _) = run(cfg, &pcm, |e| e.use_reservoir = false);
                let (on, st) = run(cfg, &pcm, |_| {});
                s_off += snr(&pcm, &off, usize::from(nch));
                s_on += snr(&pcm, &on, usize::from(nch));
                rmax = rmax.max(st.reservoir_max);
            }
            let m = sig.len() as f64;
            let (off, on) = (s_off / m, s_on / m);
            table += &alloc::format!(
                "| {nch} | {kbps} | {off:.2} | {on:.2} | {:+.2} | {rmax} |\n",
                on - off
            );
            // The draw only adds bits, but under the temporary flat mask (not an MSE target,
            // D-0071) a granule given more bits can end a few hundredths of a millidecibel
            // lower; 0.01 dB is far below any audible or measurable change.
            assert!(on >= off - 0.01, "{nch} ch {kbps} kbps: {on:.3} < {off:.3}");
        }
    }
    println!("{table}");
}
