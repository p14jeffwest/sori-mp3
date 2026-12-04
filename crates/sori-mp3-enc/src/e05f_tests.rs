//! E-05f crate-internal tests: T-34 finding F (`QuantSearch::Hull` + `HullGg1::Log` codes
//! granules over a very quiet floor as all zero while the CBR reservoir is full).

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    clippy::doc_markdown,
    clippy::uninlined_format_args,
    clippy::many_single_char_names,
    clippy::format_push_string
)]

extern crate std;

use alloc::vec::Vec;
use core::cell::RefCell;
use std::println;

use sori_mp3_core::{FrameIter, InfoTag, SideInfo};

use crate::hull::{HullGg1, QuantSearch};
use crate::stream::{encode_to_vec, EncoderConfig};

/// One model start of a hull unit: `(gg0 after the floor, R0, R4, unit budget, gg1, rule)`.
pub(crate) type StartRec = (i32, u32, u32, u32, i32, HullGg1);

std::thread_local! {
    /// Model starts of [`crate::hull::Unit::new`] (only while [`LOG_ON`] is set).
    static START_LOG: RefCell<Vec<StartRec>> = const { RefCell::new(Vec::new()) };
    static LOG_ON: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

/// Hook of `Unit::new` (tests).
pub(crate) fn log_start(g0: i32, r0: u32, r4: u32, budget: u32, gg1: i32, rule: HullGg1) {
    if LOG_ON.with(core::cell::Cell::get) {
        START_LOG.with(|l| l.borrow_mut().push((g0, r0, r4, budget, gg1, rule)));
    }
}

struct Lcg(u64);

impl Lcg {
    fn uni(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
    }
}

/// The finding F signal of `conformance/tests/t34_hull_log_quiet_floor.rs`: noise claps
/// every 0.5 s (80 ms, exponential decay; the second channel 3 ms later) over a uniform
/// floor of amplitude `floor` (1e-4 ≈ −85 dBFS rms). Interleaved, `ch` channels.
pub(crate) fn clap_signal(seconds: f32, fs: u32, ch: usize, floor: f32) -> Vec<f32> {
    let n = (seconds * fs as f32) as usize;
    let mut r = Lcg(0x7_34f0);
    let mut out = Vec::with_capacity(ch * n);
    for i in 0..n {
        let t = i as f32 / fs as f32;
        for off in [0.0f32, 0.003].iter().take(ch) {
            let ph = (t + off) % 0.5;
            let clap = if ph < 0.08 {
                0.6 * (-60.0 * ph).exp() * r.uni()
            } else {
                0.0
            };
            out.push(clap + floor * r.uni());
        }
    }
    out
}

/// `(zero granule-channels, all granule-channels, Σ part2_3 / main-data capacity)`.
pub(crate) fn zeros_and_fill(mp3: &[u8]) -> (usize, usize, f64) {
    let (mut zero, mut all, mut used, mut cap) = (0, 0, 0u64, 0u64);
    for (k, f) in FrameIter::new(mp3).enumerate() {
        let h = &f.header;
        if k == 0 && InfoTag::parse_with_header(f.bytes, h).is_ok() {
            continue;
        }
        let si = SideInfo::parse_frame(h, f.bytes).expect("side info");
        for gr in 0..usize::from(si.granules()) {
            for c in 0..usize::from(h.channels()) {
                let p = si.gr[gr][c].part2_3_length;
                all += 1;
                zero += usize::from(p == 0);
                used += u64::from(p);
            }
        }
        cap += 8 * (f.bytes.len() - h.main_data_offset()) as u64;
    }
    (zero, all, used as f64 / cap.max(1) as f64)
}

fn cfg(fs: u32, ch: u8, kbps: u16, q: QuantSearch, gg1: HullGg1) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, kbps).with_output_rate(crate::RateSelect::Input);
    c.overrides.block_switching = false; // D-0126 ④: measurements pin blocks off
    c.overrides.long_blocks_only = true;
    c.overrides.quant_search = q;
    c.overrides.hull_gg1 = gg1;
    c
}

/// Finding F cause probe: the model starts of the zero granules.
#[test]
#[ignore = "E-05f probe (prints)"]
fn e05f_probe_cause() {
    let pcm = clap_signal(6.0, 48_000, 2, 1e-4);
    for (q, g) in [
        (QuantSearch::Gain, HullGg1::Log),
        (QuantSearch::Hull, HullGg1::Linear),
        (QuantSearch::Hull, HullGg1::Log),
        (QuantSearch::Hull, HullGg1::Search),
    ] {
        LOG_ON.with(|c| c.set(true));
        START_LOG.with(|l| l.borrow_mut().clear());
        let mp3 = encode_to_vec(cfg(48_000, 2, 96, q, g), &pcm).unwrap();
        LOG_ON.with(|c| c.set(false));
        let (z, a, f) = zeros_and_fill(&mp3);
        let log = START_LOG.with(|l| core::mem::take(&mut *l.borrow_mut()));
        println!(
            "{q:?}/{g:?}: zero {z}/{a}, fill {f:.3}, starts {}",
            log.len()
        );
        let mut hist: std::collections::BTreeMap<(i32, u32, i32), usize> =
            std::collections::BTreeMap::new();
        for &(g0, r0, _r4, _b, gg1, _) in &log {
            *hist.entry((g0, r0.min(9999), gg1)).or_default() += 1;
        }
        let mut v: Vec<_> = hist.into_iter().collect();
        v.sort_by_key(|e| core::cmp::Reverse(e.1));
        for ((g0, r0, gg1), n) in v.iter().take(8) {
            println!("   g0 {g0} R0 {r0} -> gg1 {gg1}: {n}");
        }
        for &(g0, r0, r4, b, gg1, _) in log.iter().filter(|r| r.1 > 0 && r.4 >= 250).take(4) {
            println!("   loud gg1 ≥ 250: g0 {g0} R0 {r0} R4 {r4} B {b} gg1 {gg1}");
        }
        if let Some(&(g0, _r0, r4, b, gg1, _)) = log.iter().find(|r| r.1 == 0) {
            println!("   first R0 = 0: g0 {g0} R4 {r4} B {b} gg1 {gg1}");
        }
    }
}

std::thread_local! {
    /// Measurement switch (tests): `true` = the `Log` start before the D-0131 ① fix
    /// (`R0 = 0` units keep the log model's `gg1`).
    static LEGACY: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

/// Hook of `Unit::new` (tests): use the pre-fix `Log` start.
pub(crate) fn legacy_log() -> bool {
    LEGACY.with(core::cell::Cell::get)
}

pub(crate) fn set_legacy(on: bool) {
    LEGACY.with(|c| c.set(on));
}

/// Zero granule-channel % and fill of one encode.
fn zf(c: EncoderConfig, pcm: &[f32], legacy: bool) -> (f64, f64) {
    set_legacy(legacy);
    let mp3 = encode_to_vec(c, pcm).unwrap();
    set_legacy(false);
    let (z, a, f) = zeros_and_fill(&mp3);
    (100.0 * z as f64 / a as f64, f)
}

/// Finding F matrix: zero granule-channels and fill for `Log` before/after D-0131 ①,
/// against `Gain`, `Linear` and `Search`.
#[test]
#[ignore = "E-05f probe (prints)"]
fn e05f_probe_fix_matrix() {
    for fs in [44_100u32, 48_000] {
        for ch in [1usize, 2] {
            let pcm = clap_signal(6.0, fs, ch, 1e-4);
            for kbps in [64u16, 96, 128] {
                let c = |q, g| cfg(fs, ch as u8, kbps, q, g);
                let mut line = std::format!("{fs} ch{ch} {kbps}:");
                for (name, q, g, old) in [
                    ("Gain", QuantSearch::Gain, HullGg1::Log, false),
                    ("Lin", QuantSearch::Hull, HullGg1::Linear, false),
                    ("Srch", QuantSearch::Hull, HullGg1::Search, false),
                    ("LogOld", QuantSearch::Hull, HullGg1::Log, true),
                    ("Log", QuantSearch::Hull, HullGg1::Log, false),
                ] {
                    let (z, f) = zf(c(q, g), &pcm, old);
                    line += &std::format!(" {name} {z:.1}%/{f:.3}");
                }
                println!("{line}");
            }
        }
    }
}

/// E-05f acceptance (public API, finding F signal): `Hull` + `Log` codes the quiet floor —
/// zero granule-channels ≤ `Gain` + 5 %p and fill ≥ 95 %, 44.1/48 kHz × mono/stereo × CBR
/// 64/96/128 (blocks off, D-0126 ④).
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn e05f_log_codes_quiet_floor() {
    for fs in [44_100u32, 48_000] {
        for ch in [1usize, 2] {
            let pcm = clap_signal(3.0, fs, ch, 1e-4);
            for kbps in [64u16, 96, 128] {
                let c = |q, g| cfg(fs, ch as u8, kbps, q, g);
                let (zg, _) = zf(c(QuantSearch::Gain, HullGg1::Log), &pcm, false);
                let (z, f) = zf(c(QuantSearch::Hull, HullGg1::Log), &pcm, false);
                assert!(
                    z <= zg + 5.0 && f >= 0.95,
                    "{fs} ch{ch} {kbps}: Log zero {z:.1} % (Gain {zg:.1} %), fill {f:.3}"
                );
            }
        }
    }
}

/// The fix only touches `R0 = 0` units: on a signal without a quiet floor (every unit has
/// `R0 > 0`) `Log` is byte-identical before and after D-0131 ①.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn e05f_loud_units_unchanged() {
    let pcm = clap_signal(1.0, 44_100, 2, 0.05);
    let c = || cfg(44_100, 2, 128, QuantSearch::Hull, HullGg1::Log);
    LOG_ON.with(|l| l.set(true));
    START_LOG.with(|l| l.borrow_mut().clear());
    let new = encode_to_vec(c(), &pcm).unwrap();
    LOG_ON.with(|l| l.set(false));
    let log = START_LOG.with(|l| core::mem::take(&mut *l.borrow_mut()));
    set_legacy(true);
    let old = encode_to_vec(c(), &pcm).unwrap();
    set_legacy(false);
    assert!(log.iter().all(|r| r.1 > 0), "a unit with R0 = 0");
    assert_eq!(new, old);
}

/// D-0129 ③ probe: `vocal-solo-vocalise` (L = R) at 96/128, `MsHull` + `Hull`,
/// `ms_mask_mono` `Off` vs `Reassign` × start rule. Needs `refs/extra/corpus`.
#[test]
#[ignore = "E-05f probe (prints, needs refs/extra/corpus/vocal-solo-vocalise.wav)"]
fn e05f_probe_reassign_vocalise() {
    use crate::stereo::{MsMaskMono, MsStereo};
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../refs/extra/corpus");
    let Some((fs, nch, x)) = crate::e04b_tests::read_wav(&root.join("vocal-solo-vocalise.wav"))
    else {
        println!("no vocalise item");
        return;
    };
    assert_eq!(nch, 1);
    let pcm: Vec<f32> = x.iter().flat_map(|&v| [v, v]).collect();
    for kbps in [96u16, 128] {
        for mask in [MsMaskMono::Off, MsMaskMono::Reassign] {
            // fix: 0 = Log (D-0131 ①), 1 = the pre-fix Log, 9 = Log + FineAtZero.
            for (g, fix) in [
                (HullGg1::Log, 0u8),
                (HullGg1::Log, 1),
                (HullGg1::Log, 9),
                (HullGg1::Linear, 0),
                (HullGg1::Search, 0),
            ] {
                let mut c = cfg(fs, 2, kbps, QuantSearch::Hull, g);
                // 9: `hull_widen = FineAtZero` (09 §6.3.1) on the main start.
                if fix == 9 {
                    c.overrides.hull_widen = crate::hull::HullWiden::FineAtZero;
                }
                let fix = if fix == 9 { 0 } else { fix };
                c.overrides.ms_stereo = MsStereo::MsHull;
                c.overrides.ms_mask_mono = mask;
                let c_w = c.overrides.hull_widen == crate::hull::HullWiden::FineAtZero;
                set_legacy(fix == 1);
                LOG_ON.with(|c| c.set(true));
                START_LOG.with(|l| l.borrow_mut().clear());
                let mp3 = encode_to_vec(c, &pcm).unwrap();
                LOG_ON.with(|c| c.set(false));
                set_legacy(false);
                let log = START_LOG.with(|l| core::mem::take(&mut *l.borrow_mut()));
                let r0z = log.iter().filter(|r| r.1 == 0).count();
                let (z, a, f) = zeros_and_fill(&mp3);
                let (mut ms, mut fr, mut z0) = (0, 0, 0);
                for (k, fm) in FrameIter::new(&mp3).enumerate() {
                    if k == 0 && InfoTag::parse_with_header(fm.bytes, &fm.header).is_ok() {
                        continue;
                    }
                    fr += 1;
                    ms += usize::from(fm.header.ms_stereo());
                    let si = SideInfo::parse_frame(&fm.header, fm.bytes).unwrap();
                    for gr in 0..2 {
                        z0 += usize::from(si.gr[gr][0].part2_3_length == 0);
                    }
                }
                let d = crate::e06a_tests::decode(&mp3);
                let n = d.len().min(pcm.len());
                let (mut se, mut sn) = (0.0f64, 0.0f64);
                for i in 0..n {
                    se += f64::from(pcm[i]).powi(2);
                    sn += f64::from(pcm[i] - d[i]).powi(2);
                }
                println!(
                    "{kbps} {mask:?} {g:?}{fix}{}: ch0(M/L) zero {z0}/{} all-zero {z}/{a} fill {f:.3} M/S {ms}/{fr} R0=0 starts {r0z}/{} SNR {:.2} dB",
                    if c_w { "+Fine" } else { "" },
                    2 * fr,
                    log.len(),
                    10.0 * (se / sn.max(1e-30)).log10()
                );
            }
        }
    }
}

/// One `Hull` + `Log` run of the E-05f report.
#[derive(Default, Clone, Copy)]
struct Run {
    used: u64,
    cap: u64,
    zero_frames: usize,
    frames: usize,
    /// Band NMR under the model mask (count, Σ dB): all, attack 5.
    nmr: (u64, f64),
    nmr_att: (u64, f64),
    /// Granule-channels the pre-fix run coded with bits ("loud") / as zero ("quiet"):
    /// count, Σ used bits, band NMR (count, Σ dB).
    loud: (usize, u64, u64, f64),
    quiet: (usize, u64, u64, f64),
    /// Loud granule-channels with the same `used` as the pre-fix run.
    loud_same: usize,
    secs: f64,
    audio: f64,
}

/// `(zero frames, frames, Σ part2_3, main-data capacity)` of a stream.
fn frame_zeros(mp3: &[u8]) -> (usize, usize, u64, u64) {
    let (mut zf, mut fr, mut used, mut cap) = (0, 0, 0u64, 0u64);
    for (k, f) in FrameIter::new(mp3).enumerate() {
        let h = &f.header;
        if k == 0 && InfoTag::parse_with_header(f.bytes, h).is_ok() {
            continue;
        }
        let si = SideInfo::parse_frame(h, f.bytes).expect("side info");
        let mut s = 0u64;
        for gr in 0..usize::from(si.granules()) {
            for c in 0..usize::from(h.channels()) {
                s += u64::from(si.gr[gr][c].part2_3_length);
            }
        }
        fr += 1;
        zf += usize::from(s == 0);
        used += s;
        cap += 8 * (f.bytes.len() - h.main_data_offset()) as u64;
    }
    (zf, fr, used, cap)
}

/// E-05f measurement (enc side): T-04c corpus × CBR 64/96/128, `Hull` + `Log` before
/// (pre-D-0131 start) and after the fix, blocks off (D-0126 ④) — bit use, zero-bit frames,
/// band NMR (all, attack 5), loud/quiet granule split, encode speed (test build).
/// `cargo test --release -p sori-mp3-enc --lib e05f_report -- --ignored --nocapture`
#[test]
#[ignore = "needs the T-04c corpus under refs/"]
fn e05f_report() {
    use crate::stream::Encoder;
    let items = crate::e04b_tests::corpus();
    assert!(!items.is_empty(), "no corpus");
    println!("E-05f corpus: {} items", items.len());
    for kbps in [64u16, 96, 128] {
        let mut sums = [Run::default(); 2];
        let mut per_item = std::string::String::new();
        for (name, fs, nch, x) in &items {
            let att = crate::e04b_tests::ATTACK5.contains(&name.as_str());
            let mut logs: Vec<Vec<crate::encoder::GranuleLog>> = Vec::new();
            per_item += &std::format!("| {name} |");
            for (k, legacy) in [true, false].into_iter().enumerate() {
                let c = cfg(*fs, *nch as u8, kbps, QuantSearch::Hull, HullGg1::Log);
                set_legacy(legacy);
                let t = std::time::Instant::now();
                let mut enc = Encoder::new(c).unwrap();
                enc.push(x).unwrap();
                enc.flush().unwrap();
                let mut mp3 = Vec::new();
                enc.drain_into(&mut mp3);
                let secs = t.elapsed().as_secs_f64();
                set_legacy(false);
                let log = core::mem::take(&mut enc.coder_mut().log);
                let (zf, fr, used, cap) = frame_zeros(&mp3);
                let s = &mut sums[k];
                s.secs += secs;
                s.audio += x.len() as f64 / (*nch as f64 * f64::from(*fs));
                s.used += used;
                s.cap += cap;
                s.zero_frames += zf;
                s.frames += fr;
                for g in &log {
                    s.nmr.0 += u64::from(g.nmr_mask.0);
                    s.nmr.1 += g.nmr_mask.1;
                    if att {
                        s.nmr_att.0 += u64::from(g.nmr_mask.0);
                        s.nmr_att.1 += g.nmr_mask.1;
                    }
                }
                per_item += &std::format!(" {:.3} / {zf} |", used as f64 / cap.max(1) as f64);
                logs.push(log);
            }
            per_item += "\n";
            // loud / quiet split by the pre-fix run (same granule order, same frames)
            let (old, new) = (&logs[0], &logs[1]);
            assert_eq!(old.len(), new.len(), "{name}");
            for (o, n) in old.iter().zip(new) {
                for (k, g) in [o, n].into_iter().enumerate() {
                    let t = if o.used > 0 {
                        &mut sums[k].loud
                    } else {
                        &mut sums[k].quiet
                    };
                    t.0 += 1;
                    t.1 += u64::from(g.used);
                    t.2 += u64::from(g.nmr_mask.0);
                    t.3 += g.nmr_mask.1;
                }
                if o.used > 0 {
                    sums[1].loud_same += usize::from(o.used == n.used);
                }
            }
        }
        println!("\n== CBR {kbps}: per item fill / zero frames (before | after)");
        println!("{per_item}");
        println!("| run | fill % | zero frames | NMR dB (all) | NMR dB (attack 5) | loud b/gc | loud NMR | loud same used % | quiet gc | quiet b/gc | quiet NMR | ×realtime |");
        for (name, s) in ["before", "after"].iter().zip(&sums) {
            println!(
                "| {name} | {:.1} | {}/{} | {:.3} | {:.3} | {:.1} | {:.3} | {:.1} | {} | {:.1} | {:.3} | {:.1} |",
                100.0 * s.used as f64 / s.cap.max(1) as f64,
                s.zero_frames,
                s.frames,
                s.nmr.1 / s.nmr.0.max(1) as f64,
                s.nmr_att.1 / s.nmr_att.0.max(1) as f64,
                s.loud.1 as f64 / s.loud.0.max(1) as f64,
                s.loud.3 / s.loud.2.max(1) as f64,
                100.0 * sums[1].loud_same as f64 / s.loud.0.max(1) as f64,
                s.quiet.0,
                s.quiet.1 as f64 / s.quiet.0.max(1) as f64,
                s.quiet.3 / s.quiet.2.max(1) as f64,
                s.audio / s.secs
            );
        }
    }
}

/// Fixed `Log` streams on the finding F signal (44.1/48/32 kHz stereo, 48 kHz mono × CBR
/// 64/128): two encodes and push sizes 1/577/4099 give the same bytes, every
/// `part2_3_length` ≤ 4095 and `main_data_begin` ≤ 511, our decoder (and ffmpeg when
/// installed) decodes exactly N samples.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn e05f_streams_are_valid() {
    use crate::stream::Encoder;
    for (fs, ch) in [(44_100u32, 2usize), (48_000, 2), (32_000, 2), (48_000, 1)] {
        let pcm = clap_signal(1.5, fs, ch, 1e-4);
        for kbps in [64u16, 128] {
            let c = || cfg(fs, ch as u8, kbps, QuantSearch::Hull, HullGg1::Log);
            let a = encode_to_vec(c(), &pcm).unwrap();
            assert_eq!(
                a,
                encode_to_vec(c(), &pcm).unwrap(),
                "{fs} {ch} {kbps}: twice"
            );
            for step in [1usize, 577, 4099] {
                let mut cc = c();
                cc.info_tag = crate::stream::InfoTagMode::Placeholder;
                let mut e = Encoder::new(cc).unwrap();
                let mut out = Vec::new();
                for part in pcm.chunks(step * ch) {
                    e.push(part).unwrap();
                    e.drain_into(&mut out);
                }
                e.flush().unwrap();
                e.drain_into(&mut out);
                let tag = e.info_frame().unwrap();
                out[..tag.len()].copy_from_slice(tag);
                assert_eq!(out, a, "{fs} {ch} {kbps}: push {step}");
            }
            for (k, f) in FrameIter::new(&a).enumerate() {
                if k == 0 && InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
                    continue;
                }
                let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
                assert!(si.main_data_begin <= 511, "{fs} {ch} {kbps}: mdb");
                for gr in 0..usize::from(si.granules()) {
                    for c in 0..ch {
                        assert!(si.gr[gr][c].part2_3_length <= 4095);
                    }
                }
            }
            let d = crate::e06a_tests::decode(&a);
            assert_eq!(d.len(), pcm.len(), "{fs} {ch} {kbps}: our decoder");
            if let Some(z) =
                crate::e04_tests::ffmpeg_decode(&a, &std::format!("e05f_{fs}_{ch}_{kbps}.mp3"))
            {
                assert_eq!(z.len(), pcm.len(), "{fs} {ch} {kbps}: ffmpeg");
            }
        }
    }
}
