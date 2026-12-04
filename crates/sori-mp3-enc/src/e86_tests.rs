//! Task E-86 (D-0440): ABR after a silent lead-in. A stream whose first frames are digital
//! silence (or noise far under the threshold) used to fix `L_0` from the onset frame alone —
//! its first granule's mask, remembered from the silence, sits at `gg0 = 0`, so the one or
//! two samples `L_eq = 384·(gg − 0)` were tens of thousands of `L` too high; every later
//! frame then fitted the smallest slot even at `L_min` (inactive), the integral never moved,
//! and the stream stayed near 32 kbit/s. The λ₀ window now counts the CBR frames that gave a
//! sample (design 17 §3.4's `W` frames *of content*).
//!
//! The grid: rate × channels × ABR target × lead length (frame boundaries ±1 sample included)
//! × lead kind → mean bitrate over the non-silent frames ≥ 85 % of the target, decoded
//! energy within ±1 dB of the input. Release runs the whole grid (`cargo test --release -p
//! sori-mp3-enc --lib e86_`, about 25 s on two cores); debug a part of it.

// Test arithmetic on sample counts and rates (all small and positive).
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]

use alloc::vec::Vec;

use sori_mp3_core::{FrameIter, InfoTag, SideInfo};
use sori_mp3_dec::decode::decode_stream;

use crate::encoder::CODEC_DELAY;
use crate::{encode, encode_with_progress, Encoder, Quality, Settings};

/// The ABR targets of the grid (kbit/s).
const TARGETS: [u16; 7] = [96, 112, 128, 160, 192, 224, 256];
/// Seconds of programme after the lead.
const BODY_SECS: f32 = 3.0;

/// LCG noise in `[-0.5, 0.5)` (deterministic, no `rand`).
struct Lcg(u32);

impl Lcg {
    #[allow(clippy::cast_precision_loss)]
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) as f32 / 16_777_216.0 - 0.5
    }
}

/// How the lead-in is filled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lead {
    /// Digital zero.
    Zero,
    /// White noise at about −100 dBFS RMS.
    Floor,
}

/// The coordinator's signal (task E-86): 220 Hz + 1.5 kHz sines plus noise, 16-bit
/// values, `lead` samples per channel of `kind` first, `body` samples of programme, then
/// `tail` samples of digital zero.
#[allow(clippy::cast_precision_loss)]
fn signal(fs: u32, ch: u8, lead: usize, kind: Lead, body: usize, tail: usize) -> Vec<f32> {
    let ch = usize::from(ch);
    let mut rng = Lcg(0x5EED_0086);
    let mut v = Vec::with_capacity((lead + body + tail) * ch);
    // −100 dBFS RMS: a uniform `[-0.5, 0.5)` has RMS 1/√12.
    let floor = 1e-5_f32 * 12.0_f32.sqrt();
    for _ in 0..lead * ch {
        v.push(match kind {
            Lead::Zero => 0.0,
            Lead::Floor => floor * rng.next(),
        });
    }
    let w = core::f32::consts::TAU / fs as f32;
    for i in 0..body {
        let t = i as f32;
        let x = 0.3 * (220.0 * w * t).sin() + 0.15 * (1500.0 * w * t).sin();
        for _ in 0..ch {
            let y = x + 0.17 * rng.next();
            v.push((y * 32_767.0).round() / 32_768.0);
        }
    }
    v.resize(v.len() + tail * ch, 0.0);
    v
}

/// What one stream measured.
#[derive(Debug, Clone, Copy)]
struct Measured {
    /// Mean kbit/s over the frames that code something.
    kbps: f64,
    /// Non-silent frames.
    frames: usize,
    /// Decoded energy / input energy, dB.
    gain_db: f64,
}

/// Bitrate over the audio frames with some coded unit (a frame whose units all have
/// `part2_3_length = 0` is silent; the first `skip` audio frames left out) and the energy
/// ratio of the decoded stream.
#[allow(clippy::cast_precision_loss)]
fn measure(mp3: &[u8], pcm: &[f32], in_fs: u32, skip: usize) -> Measured {
    let (mut bytes, mut frames, mut fs, mut spf) = (0u64, 0usize, 0u32, 0u32);
    let mut audio = 0usize;
    for (k, f) in FrameIter::new(mp3).enumerate() {
        if k == 0 && InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
            continue;
        }
        audio += 1;
        let si = SideInfo::parse_frame(&f.header, f.bytes).expect("side info");
        let mut p = 0u32;
        for gr in 0..usize::from(si.granules()) {
            for c in 0..usize::from(f.header.channels()) {
                p += u32::from(si.gr[gr][c].part2_3_length);
            }
        }
        fs = f.header.sample_rate_hz();
        spf = u32::from(f.header.samples_per_frame());
        if p > 0 && audio > skip {
            bytes += f.bytes.len() as u64;
            frames += 1;
        }
    }
    let kbps = if frames == 0 {
        0.0
    } else {
        bytes as f64 * 8.0 * f64::from(fs) / (frames as f64 * f64::from(spf) * 1000.0)
    };
    let d = decode_stream(mp3);
    let e = |x: &[f32]| x.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>();
    // Mean power per second of input and output (an ABR 96 stereo stream is resampled to
    // 32 kHz; the decoded stream also holds the codec delay and padding, all near zero).
    let gain_db = 10.0
        * ((e(&d.pcm) / f64::from(d.sample_rate)) / (e(pcm) / f64::from(in_fs)).max(1e-300))
            .log10();
    Measured {
        kbps,
        frames,
        gain_db,
    }
}

/// Lead lengths (samples per channel) at `fs` for frame length `spf`: fixed times, plus
/// one sample either side of the coded frame boundaries that end the λ₀ windows (4 and 8
/// frames, the codec delay counted).
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn leads(fs: u32, spf: usize) -> Vec<usize> {
    let mut v: Vec<usize> = [0.0f32, 0.05, 0.1, 0.25, 0.4, 0.7, 1.0, 1.5, 2.5, 3.0]
        .iter()
        .map(|&s| (s * fs as f32) as usize)
        .collect();
    for k in [4usize, 8] {
        let b = k * spf - CODEC_DELAY;
        v.extend([b - 1, b, b + 1]);
    }
    v
}

/// Check one stream; returns a failure line or `None`.
fn check(
    what: &str,
    s: &Settings,
    kbps: u16,
    pcm: &[f32],
    mp3: &[u8],
) -> Option<alloc::string::String> {
    let m = measure(mp3, pcm, s.sample_rate, 0);
    let ok_rate = m.kbps >= 0.85 * f64::from(kbps);
    let ok_gain = m.gain_db.abs() <= 1.0;
    (!ok_rate || !ok_gain).then(|| {
        alloc::format!(
            "{what} {} Hz {} ch abr{kbps}: {:.1} kbit/s over {} frames, {:+.2} dB",
            s.sample_rate,
            s.channels,
            m.kbps,
            m.frames,
            m.gain_db
        )
    })
}

/// The grid of one rate and channel count, both lead kinds (every target is taken —
/// none skipped). With `--nocapture`, one line per target: the lowest rate/target and the
/// largest energy error over the leads.
#[allow(clippy::cast_precision_loss)]
fn grid(fs: u32, ch: u8) {
    extern crate std;
    let body = (BODY_SECS * fs as f32) as usize;
    let mut fails = Vec::new();
    // The whole grid in release (about 25 s on two cores); a debug build (the workspace
    // `cargo test`, ~10× slower) takes ABR 128·160 and four leads of it.
    let targets: &[u16] = if cfg!(debug_assertions) {
        &[128, 160]
    } else {
        &TARGETS
    };
    for &kbps in targets {
        let s = Settings::new(fs, ch, Quality::Abr(kbps)).with_gapless_tag(false);
        let rate = s.stream_sample_rate().expect("ABR target taken");
        let spf = if rate >= 32_000 { 1152 } else { 576 };
        let (mut lo, mut worst_g, mut n) = (f64::INFINITY, 0.0f64, 0usize);
        let all = leads(fs, spf);
        let some = if cfg!(debug_assertions) {
            // 0, 0.25 s, 1.0 s, the 8-frame boundary + 1.
            alloc::vec![all[0], all[3], all[6], all[15]]
        } else {
            all
        };
        for lead in some {
            for kind in [Lead::Zero, Lead::Floor] {
                if lead == 0 && kind == Lead::Floor {
                    continue;
                }
                let pcm = signal(fs, ch, lead, kind, body, 0);
                let mp3 = encode(&s, &pcm).expect("encode");
                let m = measure(&mp3, &pcm, fs, 0);
                lo = lo.min(m.kbps / f64::from(kbps));
                if m.gain_db.abs() > worst_g.abs() {
                    worst_g = m.gain_db;
                }
                n += 1;
                if let Some(f) = check(
                    &alloc::format!("lead {lead} {kind:?}"),
                    &s,
                    kbps,
                    &pcm,
                    &mp3,
                ) {
                    fails.push(f);
                }
            }
        }
        std::println!(
            "| {fs} | {ch} | {kbps} | {:.1} % | {worst_g:+.2} | {n} |",
            100.0 * lo
        );
    }
    assert!(
        fails.is_empty(),
        "{} failures:\n{}",
        fails.len(),
        fails.join("\n")
    );
}

#[test]
fn e86_lead_silence_32k_mono() {
    grid(32_000, 1);
}

#[test]
fn e86_lead_silence_32k_stereo() {
    grid(32_000, 2);
}

#[test]
fn e86_lead_silence_44k_mono() {
    grid(44_100, 1);
}

#[test]
fn e86_lead_silence_44k_stereo() {
    grid(44_100, 2);
}

#[test]
fn e86_lead_silence_48k_mono() {
    grid(48_000, 1);
}

#[test]
fn e86_lead_silence_48k_stereo() {
    grid(48_000, 2);
}

/// Silence in the middle and at the end, all-silent input (no error, a small stream), and
/// the other ways in: `Quality::Standard`/`Small`, `encode_with_progress`, the streaming
/// encoder fed in pieces (task E-77) — all the bytes of `encode`.
#[test]
fn e86_other_shapes_and_paths() {
    let fs = 44_100;
    let sec = fs as usize;
    for ch in [1u8, 2] {
        // Middle and end silence: the target holds over the non-silent frames.
        for (lead, tail) in [(0usize, 2 * sec), (sec / 2, sec)] {
            let mut pcm = signal(fs, ch, lead, Lead::Zero, 2 * sec, 0);
            pcm.extend(signal(fs, ch, sec / 2, Lead::Zero, 2 * sec, tail));
            for q in [Quality::Standard, Quality::Small] {
                let s = Settings::new(fs, ch, q).with_gapless_tag(false);
                let kbps = if q == Quality::Standard { 160 } else { 128 };
                let mp3 = encode(&s, &pcm).unwrap();
                if let Some(f) = check("middle/end", &s, kbps, &pcm, &mp3) {
                    panic!("{f}");
                }
            }
        }
        // All silent: encodes, and stays small.
        let zero = alloc::vec![0.0f32; 3 * sec * usize::from(ch)];
        for q in [Quality::Standard, Quality::Small, Quality::Abr(256)] {
            let mp3 = encode(&Settings::new(fs, ch, q), &zero).unwrap();
            let bytes_per_sec = mp3.len() / 3;
            assert!(bytes_per_sec < 64_000 / 8, "{ch} {q:?} {bytes_per_sec}");
        }
        // The other ways in, with a silent lead (one frame boundary + 1).
        let pcm = signal(fs, ch, 8 * 1152 - CODEC_DELAY + 1, Lead::Zero, 3 * sec, 0);
        for q in [Quality::Standard, Quality::Small] {
            let s = Settings::new(fs, ch, q);
            let want = encode(&s, &pcm).unwrap();
            let kbps = if q == Quality::Standard { 160 } else { 128 };
            if let Some(f) = check("encode", &s, kbps, &pcm, &want) {
                panic!("{f}");
            }
            let mut calls = 0;
            let got = encode_with_progress(&s, &pcm, &mut |_| calls += 1).unwrap();
            assert_eq!(got, want, "{ch} {q:?} progress");
            assert!(calls >= 2);
            let i16s: Vec<i16> = pcm
                .iter()
                .map(|&v| {
                    #[allow(clippy::cast_possible_truncation)]
                    let q = (v * 32_768.0) as i16;
                    q
                })
                .collect();
            assert_eq!(
                crate::encode_i16(&s, &i16s).unwrap(),
                want,
                "{ch} {q:?} i16"
            );
            // Streaming in pieces, tag written back (E-77).
            for piece in [577 * usize::from(ch), 4_096] {
                let mut e = Encoder::from_settings_with_tag(&s).unwrap();
                let mut out = Vec::new();
                for p in pcm.chunks(piece) {
                    e.push(p).unwrap();
                    e.drain_into(&mut out);
                }
                let fin = e.finish_with_tag(&mut out).unwrap();
                let tag = fin.tag.expect("tag on");
                out[..tag.len()].copy_from_slice(&tag);
                assert_eq!(out, want, "{ch} {q:?} piece {piece}");
            }
        }
    }
}

/// The same grid on VBR (V0–V9, the two-pass `HighQuality`) and CBR, once (task E-86 '넓게
/// 확인'; `cargo test --release -p sori-mp3-enc --lib e86_wide -- --ignored --nocapture`):
/// per mode, the lowest bitrate over the non-silent frames relative to the same settings
/// without a lead, and the largest decoded energy error. Asserts ≥ 85 % and ±1 dB.
#[test]
#[ignore = "one-off table (about 3 min in release)"]
fn e86_wide_vbr_cbr() {
    extern crate std;
    let mut modes: Vec<Quality> = (0..=9).map(Quality::Vbr).collect();
    modes.push(Quality::HighQuality);
    modes.extend([96, 128, 160, 192, 256, 320].map(Quality::Cbr));
    let mut bad = Vec::new();
    std::println!("| mode | worst rate vs no lead | worst gain dB | streams |");
    std::println!("|---|---|---|---|");
    for q in modes {
        let (mut worst_r, mut worst_g, mut n) = (f64::INFINITY, 0.0f64, 0usize);
        for (fs, ch) in [
            (32_000u32, 1u8),
            (32_000, 2),
            (44_100, 1),
            (44_100, 2),
            (48_000, 1),
            (48_000, 2),
        ] {
            let s = Settings::new(fs, ch, q).with_gapless_tag(false);
            let Ok(rate) = s.stream_sample_rate() else {
                continue;
            };
            let spf = if rate >= 32_000 { 1152 } else { 576 };
            let body = (BODY_SECS * fs as f32) as usize;
            let mut base = None;
            for lead in leads(fs, spf) {
                for kind in [Lead::Zero, Lead::Floor] {
                    if lead == 0 && kind == Lead::Floor {
                        continue;
                    }
                    let pcm = signal(fs, ch, lead, kind, body, 0);
                    let Ok(mp3) = encode(&s, &pcm) else {
                        continue;
                    };
                    // Rate over the frames after the lead (a −100 dBFS lead codes a little on VBR —
                    // not the programme): skip the frames the lead and the codec delay cover.
                    let lead_out = lead * rate as usize / fs as usize + CODEC_DELAY;
                    let m = measure(&mp3, &pcm, fs, lead_out.div_ceil(spf));
                    let b = *base.get_or_insert(m.kbps);
                    let r = m.kbps / b;
                    worst_r = worst_r.min(r);
                    worst_g = if m.gain_db.abs() > worst_g.abs() {
                        m.gain_db
                    } else {
                        worst_g
                    };
                    n += 1;
                    if r < 0.85 || m.gain_db.abs() > 1.0 {
                        bad.push(alloc::format!(
                            "{q:?} {fs} {ch} lead {lead} {kind:?}: {r:.3} {:+.2} dB",
                            m.gain_db
                        ));
                    }
                }
            }
        }
        std::println!("| {q:?} | {:.1} % | {worst_g:+.2} | {n} |", 100.0 * worst_r);
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
