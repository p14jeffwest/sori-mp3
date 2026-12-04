//! Task E-06c: the `MsHull + Hull` L = R `vocal-solo-vocalise` loss (T-49, blocks on +
//! G 15) — the enc side of the diagnosis. The loss is in the 2f ADB term, not in the coding
//! (see the task's `## 결과`); these tests pin the coding facts the diagnosis rests on and
//! print the frame-coder numbers (λ*, budget, reservoir) the bitstream does not carry.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    clippy::uninlined_format_args,
    clippy::many_single_char_names
)]

extern crate std;
use std::println;
use std::vec::Vec;

use sori_mp3_core::{FrameIter, InfoTag, SideInfo};

use crate::e05i_tests::{snr_db, voice_with_click};
use crate::hull::{HullGg1, HullWiden, QuantSearch};
use crate::stereo::{MsMaskMono, MsStereo};
use crate::stream::{Encoder, EncoderConfig, FrameRec, InfoTagMode};

/// The X7 branches of T-49 at the current default blocks (on + G 15 = the encoder
/// default): (a′) `LrOnly + Hull`, (c) `MsHull + Hull`, and (c) with `hull_widen =
/// FineAtZero` (09 §6.3.1, the existing slack-frame rule).
#[derive(Clone, Copy, Debug)]
enum Branch {
    LrHull,
    MsHull,
    MsHullFine,
    /// (d) of T-52: `MsHullFine` + `ms_mask_mono = Reassign` (12 §2.3.1, E-06d).
    MsHullFineReassign,
    /// (d′) `MsHullFine` + `ReassignGated { tau_db }` (12 §2.3.1.1, E-06e).
    #[cfg(feature = "experiments")]
    MsHullFineGated(u8),
}

fn cfg(fs: u32, kbps: u16, b: Branch) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, 2, kbps).with_output_rate(crate::RateSelect::Input);
    c.overrides.quant_search = QuantSearch::Hull;
    c.overrides.hull_gg1 = HullGg1::Search;
    c.overrides.ms_stereo = match b {
        Branch::LrHull => MsStereo::LrOnly,
        _ => MsStereo::MsHull,
    };
    if !matches!(b, Branch::LrHull | Branch::MsHull) {
        c.overrides.hull_widen = HullWiden::FineAtZero;
    }
    #[cfg(feature = "experiments")]
    if let Branch::MsHullFineGated(tau_db) = b {
        c.overrides.ms_mask_mono = MsMaskMono::ReassignGated { tau_db };
    }
    if let Branch::MsHullFineReassign = b {
        c.overrides.ms_mask_mono = MsMaskMono::Reassign;
    }
    c
}

/// Encode (tag placeholder overwritten); returns the stream and the frame records.
fn run(c: EncoderConfig, pcm: &[f32]) -> (Vec<u8>, Vec<FrameRec>) {
    let mut c = c;
    c.info_tag = InfoTagMode::Placeholder;
    let mut e = Encoder::new(c).unwrap();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    let mut out = Vec::new();
    e.drain_into(&mut out);
    if let Some(t) = e.info_frame() {
        out[..t.len()].copy_from_slice(t);
    }
    let log = core::mem::take(&mut e.frame_log);
    (out, log)
}

/// `part2_3_length` per audio granule and channel.
fn p23(mp3: &[u8]) -> Vec<[u16; 2]> {
    let mut v = Vec::new();
    for (k, f) in FrameIter::new(mp3).enumerate() {
        if k == 0 && InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
            continue;
        }
        let si = SideInfo::parse_frame(&f.header, f.bytes).expect("side info");
        for gr in 0..usize::from(si.granules()) {
            v.push([si.gr[gr][0].part2_3_length, si.gr[gr][1].part2_3_length]);
        }
    }
    v
}

/// E-06c hypotheses ③ and ⑤ on the synthetic vocalise-with-click (`e05i` signal, L = R,
/// 1.2 s): (c) codes S with 0 bits in every granule, the decode is exactly L = R, and its
/// decode SNR is not below (a′) — "more bits, worse" does not happen in the coding. (c)
/// does not spend the frame budget (slack frames, λ* = 0), which `FineAtZero` takes up.
#[test]
fn e06c_lr_equal_ms_hull_not_worse() {
    let fs = 44_100u32;
    let x = voice_with_click(fs, 1.2);
    let lr: Vec<f32> = x.iter().flat_map(|&v| [v, v]).collect();
    for kbps in [96u16, 128] {
        let (a, la) = run(cfg(fs, kbps, Branch::LrHull), &lr);
        let (c, lc) = run(cfg(fs, kbps, Branch::MsHull), &lr);
        let (ya, yc) = (crate::e06a_tests::decode(&a), crate::e06a_tests::decode(&c));
        assert!(p23(&c).iter().all(|g| g[1] == 0), "{kbps}: S coded");
        assert!(
            yc.chunks_exact(2).all(|s| s[0].to_bits() == s[1].to_bits()),
            "{kbps}: decoded L ≠ R"
        );
        let (sa, sc) = (snr_db(&lr, &ya), snr_db(&lr, &yc));
        let util = |l: &[FrameRec]| {
            let (u, b): (u64, u64) = l.iter().fold((0, 0), |(u, b), r| {
                (u + u64::from(8 * r.used), b + u64::from(r.budget))
            });
            100.0 * u as f64 / b as f64
        };
        println!(
            "{kbps}: SNR (a′) {sa:.2} (c) {sc:.2} dB; bits used/B_f (a′) {:.1} (c) {:.1} %",
            util(&la),
            util(&lc)
        );
        assert!(sc >= sa, "{kbps}: (c) SNR {sc:.2} < (a′) {sa:.2}");
    }
}

/// E-06c report: `vocal-solo-vocalise` L = R as T-49 made it (`ffmpeg -i <mono> -ac 2 -c:a
/// pcm_s16le refs/extra/lr/vocal-solo-vocalise.wav` — note ffmpeg's mono → stereo matrix is
/// −3 dB, so this is not the mono samples copied) at 96/128, the three
/// branches — bits used / `B_f`, λ* = 0 frames, mean reservoir `q`, frames with `q ≥ 500`,
/// and λ*, `B_f`, used, `q` at the frames of the top-loss granules of the task table.
#[test]
#[ignore = "corpus report: cargo test -p sori-mp3-enc --features experiments --release e06c_report -- --ignored --nocapture"]
fn e06c_report() {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../refs/extra/lr/vocal-solo-vocalise.wav");
    let Some((fs, 2, lr)) = crate::e04b_tests::read_wav(&p) else {
        println!("refs/extra/lr/vocal-solo-vocalise.wav (2 ch): missing");
        return;
    };
    // Audio frames of the coded granules in the task's top-10 table (granule / 2).
    let frames = [1usize, 2, 3, 4, 5, 127, 450, 793, 811];
    for kbps in [96u16, 128] {
        for b in [
            Branch::LrHull,
            Branch::MsHull,
            Branch::MsHullFine,
            Branch::MsHullFineReassign,
            #[cfg(feature = "experiments")]
            Branch::MsHullFineGated(20),
            #[cfg(feature = "experiments")]
            Branch::MsHullFineGated(30),
            #[cfg(feature = "experiments")]
            Branch::MsHullFineGated(40),
        ] {
            crate::e06d_tests::GATE.with(|g| g.set((0, 0)));
            let (mp3, log) = run(cfg(fs, kbps, b), &lr);
            let (gp, gn) = crate::e06d_tests::GATE.with(core::cell::Cell::get);
            if gn > 0 {
                println!("{kbps} {b:?}: gate passed {gp}/{gn} granules");
            }
            if let Ok(d) = std::env::var("E06C_DUMP") {
                std::fs::write(std::format!("{d}/{kbps}-{b:?}.mp3"), &mp3).unwrap();
            }
            let y = crate::e06a_tests::decode(&mp3);
            let n = log.len() as f64;
            let used: u64 = log.iter().map(|r| u64::from(8 * r.used)).sum();
            let bud: u64 = log.iter().map(|r| u64::from(r.budget)).sum();
            let zero = log.iter().filter(|r| r.lambda == 0.0).count() as f64;
            let qm = log.iter().map(|r| f64::from(r.q)).sum::<f64>() / n;
            let full = log.iter().filter(|r| r.q >= 500).count();
            let s0 = p23(&mp3).iter().filter(|g| g[1] == 0).count();
            let lr_frames = FrameIter::new(&mp3)
                .filter(|f| InfoTag::parse_with_header(f.bytes, &f.header).is_err())
                .filter(|f| f.header.mode_extension & 2 == 0)
                .count();
            println!(
                "{kbps} {b:?}: SNR {:.2} dB, used/B_f {:.1} %, λ*=0 {:.1} %, q mean {qm:.0} B, q≥500 {full}/{}, ch1 p23 = 0 {s0}, L/R frames {:.1} %",
                snr_db(&lr, &y),
                100.0 * used as f64 / bud as f64,
                100.0 * zero / n,
                log.len(),
                100.0 * lr_frames as f64 / n
            );
            let row: Vec<std::string::String> = frames
                .iter()
                .filter_map(|&f| log.get(f))
                .zip(frames)
                .map(|(r, f)| {
                    std::format!(
                        "f{f}: λ {:.3e} B {} u {} q {}",
                        r.lambda,
                        r.budget,
                        8 * r.used,
                        r.q
                    )
                })
                .collect();
            println!("  {}", row.join(" | "));
        }
    }
}
