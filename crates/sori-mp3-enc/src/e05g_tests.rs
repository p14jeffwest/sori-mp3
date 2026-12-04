//! E-05g crate-internal tests: T-40 finding G (`QuantSearch::Hull` + `HullGg1::Log` codes
//! loud onset granules as all zero while the reservoir is nearly full).

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::too_many_lines,
    clippy::doc_markdown,
    clippy::uninlined_format_args,
    clippy::many_single_char_names,
    clippy::format_push_string,
    clippy::type_complexity
)]

extern crate std;

use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use std::println;

use sori_mp3_core::{FrameIter, InfoTag, SideInfo};

use crate::hull::{HullGg1, QuantSearch, LOG_TRUST_JUMP};
use crate::stream::{encode_to_vec, EncoderConfig};

/// One hull unit start: `(gg0 of init, gg1, unit budget, model (gg0 after floor, R0, R4))`.
pub(crate) type Start = (i32, i32, u32, Option<(i32, u32, u32)>);

std::thread_local! {
    static LOG: RefCell<Vec<Start>> = const { RefCell::new(Vec::new()) };
    static MODEL: Cell<Option<(i32, u32, u32)>> = const { Cell::new(None) };
    static ON: Cell<bool> = const { Cell::new(false) };
}

/// Hook of `Unit::new`, model branch (tests).
pub(crate) fn start(_gg0: i32, g0: i32, r0: u32, r4: u32, _budget: u32, _gg1: i32) {
    MODEL.with(|m| m.set(Some((g0, r0, r4))));
}

/// Hook of `Unit::new`, every unit (tests).
pub(crate) fn unit(gg0: i32, gg1: i32, budget: u32) {
    UNITS.with(|u| u.set(u.get() + 1));
    let m = MODEL.with(Cell::take);
    if ON.with(Cell::get) {
        LOG.with(|l| l.borrow_mut().push((gg0, gg1, budget, m)));
    }
}

/// Per granule-channel `(part2_3_length, global_gain)` in stream order (Info frame skipped).
pub(crate) fn p23(mp3: &[u8]) -> Vec<(u32, u32)> {
    let mut v = Vec::new();
    for (k, f) in FrameIter::new(mp3).enumerate() {
        if k == 0 && InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
            continue;
        }
        let si = SideInfo::parse_frame(&f.header, f.bytes).expect("side info");
        for gr in 0..usize::from(si.granules()) {
            for c in 0..usize::from(f.header.channels()) {
                let g = &si.gr[gr][c];
                v.push((u32::from(g.part2_3_length), u32::from(g.global_gain)));
            }
        }
    }
    v
}

fn cfg(fs: u32, ch: u8, kbps: u16, q: QuantSearch, gg1: HullGg1) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, kbps).with_output_rate(crate::RateSelect::Input);
    c.overrides.block_switching = false;
    c.overrides.quant_search = q;
    c.overrides.hull_gg1 = gg1;
    c
}

fn corpus(name: &str) -> Option<(u32, usize, Vec<f32>)> {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../refs/odaq/corpus")
        .join(name);
    crate::e04b_tests::read_wav(&p)
}

/// Finding G cause probe: the starts of the loud zero granule-channels.
#[cfg(feature = "experiments")] // D-0138 ①: Hull path
#[test]
#[ignore = "E-05g probe (prints, refs/ corpus)"]
fn e05g_probe_cause() {
    let item = std::env::var("E05G_ITEM").unwrap_or_else(|_| "attack-clapping".into());
    let kbps: u16 = std::env::var("E05G_KBPS").map_or(96, |v| v.parse().unwrap());
    let old = std::env::var("E05G_BEFORE").is_ok();
    let Some((fs, ch, pcm)) = corpus(&std::format!("{item}.wav")) else {
        println!("skip: corpus missing");
        return;
    };
    let s = p23(&encode_to_vec(
        cfg(fs, ch as u8, kbps, QuantSearch::Hull, HullGg1::Search),
        &pcm,
    )
    .unwrap());
    ON.with(|c| c.set(true));
    if old {
        before();
    }
    LOG.with(|l| l.borrow_mut().clear());
    let h = p23(&encode_to_vec(
        cfg(fs, ch as u8, kbps, QuantSearch::Hull, HullGg1::Log),
        &pcm,
    )
    .unwrap());
    ON.with(|c| c.set(false));
    as_built();
    let log = LOG.with(|l| core::mem::take(&mut *l.borrow_mut()));
    println!("granule-channels {} starts {}", h.len(), log.len());
    for i in 0..h.len() {
        if s[i].0 > 500 && h[i].0 == 0 {
            let st = log.get(i).copied();
            println!(
                "  #{i}: Search {:?} Log {:?} start {:?}  prev {:?}",
                s[i],
                h[i],
                st,
                i.checked_sub(2).and_then(|j| log.get(j))
            );
        }
    }
}

std::thread_local! {
    /// Test override of the D-0141 ① jump threshold (`i32::MAX` = before E-05g).
    static JUMP: Cell<i32> = const { Cell::new(LOG_TRUST_JUMP) };
    /// D-0141 ② prototype (withdrawn by D-0143 ①): 0 = none (as built, the E-05f rule),
    /// 1 = `q = Q_max` (D-0141 ② as written), 2 = `q + S > Q_max` (a frame coded empty
    /// would overflow the reservoir).
    static RESV: Cell<u8> = const { Cell::new(0) };
    /// `(far triggers, floor searches)` of the `Log` start rules.
    static TRIG: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
    /// Hull units built (every `Unit::new`, M/S decision candidates included).
    static UNITS: Cell<u64> = const { Cell::new(0) };
}

/// Hook of `Unit::new` (tests): the D-0141 ① jump threshold in use.
pub(crate) fn jump() -> i32 {
    JUMP.with(Cell::get)
}

/// Hook of `FrameEncoder::code_frame_outer` (tests): the D-0141 ② prototype condition.
pub(crate) fn resv_full(q: u32, slots: u32, max_begin: u32) -> bool {
    match RESV.with(Cell::get) {
        1 => q >= max_begin,
        2 => q + slots > max_begin,
        _ => true,
    }
}

/// Hook of `Unit::new` (tests): count the start rule branches taken.
pub(crate) fn count(far: bool, floor: bool) {
    TRIG.with(|t| {
        let (a, b) = t.get();
        t.set((a + u64::from(far), b + u64::from(floor)));
    });
}

fn set_rules(jump: i32, resv: u8) {
    JUMP.with(|c| c.set(jump));
    RESV.with(|c| c.set(resv));
}

/// Before E-05g (E-05f state): no jump rule.
fn before() {
    set_rules(i32::MAX, 0);
}

fn as_built() {
    set_rules(LOG_TRUST_JUMP, 0);
}

/// Granule-channels `x` codes as zero where `reference` spends more than 500 bits.
pub(crate) fn loud_zeros(reference: &[(u32, u32)], x: &[(u32, u32)]) -> usize {
    reference
        .iter()
        .zip(x)
        .filter(|(&(rb, _), &(xb, _))| rb > 500 && xb == 0)
        .count()
}

/// One measured run: totals over the corpus at one bitrate.
#[derive(Default, Clone, Copy)]
struct Run {
    loud_zeros: usize,
    fill: f64,
    /// Band NMR under the model mask (count, Σ dB), attack 5 items.
    nmr_att: (u64, f64),
    /// Loud frames (top 20 % input energy per item): Σ signal, Σ error.
    loud: (f64, f64),
    far: u64,
    floor: u64,
    units: u64,
    secs: f64,
    audio: f64,
}

/// Σ signal / Σ error energy over the loudest 20 % frames (1152 samples per channel).
fn loud_snr(pcm: &[f32], dec: &[f32], ch: usize) -> (f64, f64) {
    let n = 1152 * ch;
    let mut fr: Vec<(f64, f64)> = pcm
        .chunks(n)
        .zip(dec.chunks(n))
        .map(|(a, b)| {
            let s: f64 = a.iter().map(|&v| f64::from(v).powi(2)).sum();
            let e: f64 = a
                .iter()
                .zip(b)
                .map(|(&v, &w)| f64::from(v - w).powi(2))
                .sum();
            (s, e)
        })
        .collect();
    fr.sort_by(|x, y| y.0.total_cmp(&x.0));
    let k = fr.len().div_ceil(5);
    fr[..k]
        .iter()
        .fold((0.0, 0.0), |acc, r| (acc.0 + r.0, acc.1 + r.1))
}

/// E-05g measurement (T-04c corpus × CBR 64/96/128, blocks off): `Log` before E-05g,
/// after (and the D-0075 ② threshold sweep 12 / 48), `Search`.
/// `cargo test --release -p sori-mp3-enc --lib e05g_report -- --ignored --nocapture`
#[cfg(feature = "experiments")] // D-0138 ①: Hull path
#[test]
#[ignore = "needs the T-04c corpus under refs/"]
fn e05g_report() {
    use crate::stream::Encoder;
    let items = crate::e04b_tests::corpus();
    assert!(!items.is_empty(), "no corpus");
    let runs: [(&str, Option<(i32, u8)>); 5] = [
        ("Log before", Some((i32::MAX, 0))),
        ("Log after (24)", Some((LOG_TRUST_JUMP, 0))),
        ("Log jump 12", Some((12, 0))),
        ("Log jump 48", Some((48, 0))),
        ("Search", None),
    ];
    println!("E-05g corpus: {} items", items.len());
    for kbps in [64u16, 96, 128] {
        let mut sums = [Run::default(); 5];
        for (name, fs, nch, x) in &items {
            let att = crate::e04b_tests::ATTACK5.contains(&name.as_str());
            let mut s_ref: Vec<(u32, u32)> = Vec::new();
            for (k, (_, r)) in runs.iter().enumerate().rev() {
                let g = if r.is_some() {
                    HullGg1::Log
                } else {
                    HullGg1::Search
                };
                let mut c = cfg(*fs, *nch as u8, kbps, QuantSearch::Hull, g);
                c.info_tag = crate::stream::InfoTagMode::Placeholder;
                if let Some((j, i)) = r {
                    set_rules(*j, *i);
                }
                TRIG.with(|t| t.set((0, 0)));
                UNITS.with(|u| u.set(0));
                let t = std::time::Instant::now();
                let mut enc = Encoder::new(c).unwrap();
                enc.push(x).unwrap();
                enc.flush().unwrap();
                let mut mp3 = Vec::new();
                enc.drain_into(&mut mp3);
                let secs = t.elapsed().as_secs_f64();
                // The final Info tag (gapless trim of the decode below).
                if let Some(tag) = enc.info_frame() {
                    mp3[..tag.len()].copy_from_slice(tag);
                }
                as_built();
                let (far, floor) = TRIG.with(Cell::get);
                let log = core::mem::take(&mut enc.coder_mut().log);
                let p = p23(&mp3);
                let s = &mut sums[k];
                if r.is_none() {
                    s_ref.clone_from(&p);
                }
                s.loud_zeros += loud_zeros(&s_ref, &p);
                s.fill += crate::e05f_tests::zeros_and_fill(&mp3).2;
                s.far += far;
                s.floor += floor;
                s.units += UNITS.with(Cell::get);
                s.secs += secs;
                s.audio += x.len() as f64 / (*nch as f64 * f64::from(*fs));
                if att {
                    for g in &log {
                        s.nmr_att.0 += u64::from(g.nmr_mask.0);
                        s.nmr_att.1 += g.nmr_mask.1;
                    }
                }
                let d = crate::e06a_tests::decode(&mp3);
                let (a, b) = loud_snr(x, &d, *nch);
                s.loud.0 += a;
                s.loud.1 += b;
            }
        }
        let n = items.len() as f64;
        println!("\n== CBR {kbps} (blocks off)");
        println!("| run | loud zeros | fill % | NMR dB attack 5 | loud-frame SNR dB | far / floor search % of hull units | ×realtime |");
        println!("|---|---|---|---|---|---|---|");
        for ((name, _), s) in runs.iter().zip(&sums) {
            println!(
                "| {name} | {} | {:.2} | {:.3} | {:.2} | {:.2} / {:.2} | {:.1} |",
                s.loud_zeros,
                100.0 * s.fill / n,
                s.nmr_att.1 / s.nmr_att.0.max(1) as f64,
                10.0 * (s.loud.0 / s.loud.1.max(1e-30)).log10(),
                100.0 * s.far as f64 / s.units.max(1) as f64,
                100.0 * s.floor as f64 / s.units.max(1) as f64,
                s.audio / s.secs
            );
        }
    }
}

/// D-0139 ④ / D-0141 ② probe: `vocal-solo-vocalise` (L = R) `MsHull`/`LrOnly` + `Hull` at
/// 96/128 — per-second SNR of the `Log` start: pre-E-05f (`legacy`), as built (E-05f floor
/// rule + D-0141 ①) and the two reservoir conditions of the decision request.
#[cfg(feature = "experiments")] // D-0138 ①: Hull path
#[test]
#[ignore = "E-05g probe (prints, refs/extra/corpus)"]
fn e05g_probe_vocalise() {
    use crate::stereo::MsStereo;
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../refs/extra/corpus/vocal-solo-vocalise.wav");
    let Some((fs, _, x)) = crate::e04b_tests::read_wav(&p) else {
        println!("skip");
        return;
    };
    let pcm: Vec<f32> = x.iter().flat_map(|&v| [v, v]).collect();
    for kbps in [96u16, 128] {
        let mut rows = Vec::new();
        for (name, legacy, resv, ms) in [
            ("MS-pre05f", true, 0u8, MsStereo::MsHull),
            ("MS-now", false, 0, MsStereo::MsHull),
            ("MS-q=Qmax", false, 1, MsStereo::MsHull),
            ("MS-q+S>Qmax", false, 2, MsStereo::MsHull),
            ("LR-pre05f", true, 0, MsStereo::LrOnly),
            ("LR-now", false, 0, MsStereo::LrOnly),
            ("LR-q=Qmax", false, 1, MsStereo::LrOnly),
            ("LR-q+S>Qmax", false, 2, MsStereo::LrOnly),
        ] {
            let mut c = cfg(fs, 2, kbps, QuantSearch::Hull, HullGg1::Log);
            c.overrides.ms_stereo = ms;
            crate::e05f_tests::set_legacy(legacy);
            // `E05G_JUMP` = jump threshold of every row (i32::MAX: before D-0141 ①).
            let j = std::env::var("E05G_JUMP").map_or(LOG_TRUST_JUMP, |v| v.parse().unwrap());
            set_rules(j, resv);
            TRIG.with(|t| t.set((0, 0)));
            let mp3 = encode_to_vec(c, &pcm).unwrap();
            let trig = TRIG.with(Cell::get);
            as_built();
            crate::e05f_tests::set_legacy(false);
            let d = crate::e06a_tests::decode(&mp3);
            let sec = fs as usize * 2;
            let mut per = Vec::new();
            for s in (0..pcm.len().min(d.len())).step_by(sec) {
                let e = (s + sec).min(pcm.len()).min(d.len());
                let (mut a, mut b) = (0.0f64, 0.0f64);
                for i in s..e {
                    a += f64::from(pcm[i]).powi(2);
                    b += f64::from(pcm[i] - d[i]).powi(2);
                }
                per.push(10.0 * (a / b.max(1e-20)).log10());
            }
            let all = loud_snr(&pcm, &d, 2);
            println!(
                "{kbps} {name}: far/floor searches {trig:?}, first 1 s {:.2} dB, loud-frame SNR {:.2} dB",
                per[0],
                10.0 * (all.0 / all.1.max(1e-30)).log10()
            );
            rows.push((name, per));
        }
        for k in 0..rows[0].1.len() {
            let mut line = std::format!("  {kbps} s{k:02}");
            for r in &rows {
                line += &std::format!(" {}={:6.2}", r.0, r.1[k]);
            }
            println!("{line}");
        }
    }
}

/// Synthetic loud-onset signal: every `period` s a noise burst (decay `tau` s, peak
/// `amp`) plus a decaying 3-partial tone, over a uniform floor (≈ −85 dBFS); channel 2
/// 3 ms later. Interleaved, `ch` channels. (Same signal as `tests/e05g_onset.rs`.)
pub(crate) fn onset_signal(
    seconds: f32,
    fs: u32,
    ch: usize,
    period: f32,
    tau: f32,
    amp: f32,
) -> Vec<f32> {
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
    let n = (seconds * fs as f32) as usize;
    let mut r = Lcg(0xe059);
    let mut out = Vec::with_capacity(ch * n);
    for i in 0..n {
        let t = i as f32 / fs as f32;
        for off in [0.0f32, 0.003].iter().take(ch) {
            let ph = (t + off) % period;
            let env = (-ph / tau).exp();
            let tone = (1..=3)
                .map(|k| (2.0 * core::f32::consts::PI * 440.0 * k as f32 * ph).sin() / k as f32)
                .sum::<f32>();
            out.push(amp * env * (0.7 * r.uni() + 0.15 * tone) + 1e-4 * r.uni());
        }
    }
    out
}

/// Granule-channels coded as zero by `x` where `reference` spends more than 500 bits and
/// the input under that granule is loud (RMS > −40 dBFS over the input samples the granule
/// decodes to: output `[576g, 576g + 576)` lags the input by `CODEC_DELAY`). Excludes the
/// D-0141 ② floor units (`R0 = 0`, every band under its mask) that `Search` codes from a
/// non-full reservoir and `Log` leaves at zero by decision.
pub(crate) fn loud_input_zeros(
    pcm: &[f32],
    ch: usize,
    reference: &[(u32, u32)],
    x: &[(u32, u32)],
) -> usize {
    let d = crate::encoder::CODEC_DELAY as i64;
    let n = (pcm.len() / ch) as i64;
    reference
        .iter()
        .zip(x)
        .enumerate()
        .filter(|&(i, (&(rb, _), &(xb, _)))| {
            if rb <= 500 || xb != 0 {
                return false;
            }
            let (g, c) = ((i / ch) as i64, i % ch);
            let (a, b) = ((576 * g - d).clamp(0, n), (576 * g + 576 - d).clamp(0, n));
            let e: f64 = (a..b)
                .map(|t| f64::from(pcm[t as usize * ch + c]).powi(2))
                .sum();
            b > a && e / (b - a) as f64 > 1e-4
        })
        .count()
}

/// Loud zeros of `Log` (before E-05g / as built) vs `Search` on the synthetic signal.
fn synth_zeros(seconds: f32, fs: u32, ch: usize, kbps: u16) -> (usize, usize) {
    let pcm = onset_signal(seconds, fs, ch, 0.35, 0.03, 0.8);
    let c = |g| cfg(fs, ch as u8, kbps, QuantSearch::Hull, g);
    let s = p23(&encode_to_vec(c(HullGg1::Search), &pcm).unwrap());
    before();
    let old = p23(&encode_to_vec(c(HullGg1::Log), &pcm).unwrap());
    as_built();
    let new = p23(&encode_to_vec(c(HullGg1::Log), &pcm).unwrap());
    (
        loud_input_zeros(&pcm, ch, &s, &old),
        loud_input_zeros(&pcm, ch, &s, &new),
    )
}

/// Synthetic grid (prints): loud zeros before / after at a few signal shapes.
#[cfg(feature = "experiments")] // D-0138 ①: Hull path
#[test]
#[ignore = "E-05g probe (prints)"]
fn e05g_probe_synth() {
    for (period, tau, amp) in [
        (0.5f32, 0.0167f32, 0.6f32),
        (0.7, 0.05, 0.5),
        (0.35, 0.03, 0.8),
        (1.0, 0.1, 0.9),
        (0.25, 0.02, 0.9),
    ] {
        for fs in [44_100u32, 48_000] {
            for ch in [1usize, 2] {
                let pcm = onset_signal(4.0, fs, ch, period, tau, amp);
                let mut line = std::format!("p{period} tau{tau} a{amp} {fs} ch{ch}:");
                for kbps in [64u16, 96, 128] {
                    let c = |g| cfg(fs, ch as u8, kbps, QuantSearch::Hull, g);
                    let s = p23(&encode_to_vec(c(HullGg1::Search), &pcm).unwrap());
                    before();
                    let old = p23(&encode_to_vec(c(HullGg1::Log), &pcm).unwrap());
                    as_built();
                    let new = p23(&encode_to_vec(c(HullGg1::Log), &pcm).unwrap());
                    line += &std::format!(
                        " {kbps}: before {}/{} after {}/{} (loud input / any)",
                        loud_input_zeros(&pcm, ch, &s, &old),
                        loud_zeros(&s, &old),
                        loud_input_zeros(&pcm, ch, &s, &new),
                        loud_zeros(&s, &new)
                    );
                }
                println!("{line}");
            }
        }
    }
}

/// The synthetic signal of the public test reproduces finding G before E-05g (so that test
/// would catch a regression): some configurations code loud granules as zero.
#[cfg(feature = "experiments")] // D-0138 ①: Hull path
#[test]
fn e05g_synth_reproduces_before_fix() {
    let mut old_total = 0;
    for (fs, ch, kbps) in [(48_000u32, 2usize, 96u16), (44_100, 1, 64)] {
        let (old, new) = synth_zeros(1.5, fs, ch, kbps);
        assert_eq!(new, 0, "{fs} ch{ch} {kbps}: after");
        old_total += old;
    }
    assert!(old_total > 0, "signal no longer reproduces finding G");
}

/// D-0141 ① triggers only where the `Log` model extrapolates far: on a steady signal (noise
/// and tone at a constant level) the E-05f `Log` start never jumps more than
/// [`LOG_TRUST_JUMP`] above the model point except at the stream edges (the first frame,
/// whose `init` has no masking history, and the flush padding at the end).
#[cfg(feature = "experiments")] // D-0138 ①: Hull path
#[test]
fn e05g_steady_signal_jumps_only_at_edges() {
    let pcm = onset_signal(1.0, 44_100, 2, 10.0, 1e6, 0.3);
    let c = cfg(44_100, 2, 128, QuantSearch::Hull, HullGg1::Log);
    before();
    ON.with(|o| o.set(true));
    LOG.with(|l| l.borrow_mut().clear());
    let _ = encode_to_vec(c, &pcm).unwrap();
    ON.with(|o| o.set(false));
    as_built();
    let log = LOG.with(|l| core::mem::take(&mut *l.borrow_mut()));
    let n = log.len();
    let far: Vec<usize> = log
        .iter()
        .enumerate()
        .filter(|(_, r)| r.3.is_some_and(|m| m.1 > 0 && r.1 - m.0 > LOG_TRUST_JUMP))
        .map(|(i, _)| i)
        .collect();
    assert!(
        far.iter().all(|&i| i < 8 || i + 4 >= n),
        "jumps at {far:?} of {n}"
    );
}

/// D-0141 ② probe (prints): the E-05f acceptance signal (zero granule-channels vs `Gain`,
/// fill) and the synthetic loud zeros under the reservoir conditions — E-05f (none),
/// `q = Q_max` (D-0141 ② as written), `q + S > Q_max` (prototype).
#[cfg(feature = "experiments")] // D-0138 ①: Hull path
#[test]
#[ignore = "E-05g probe (prints)"]
fn e05g_probe_resv_rule() {
    use crate::e05f_tests::clap_signal;
    for fs in [44_100u32, 48_000] {
        for ch in [1usize, 2] {
            let pcm = clap_signal(3.0, fs, ch, 1e-4);
            for kbps in [64u16, 96, 128] {
                let c = |q| cfg(fs, ch as u8, kbps, q, HullGg1::Log);
                let zf = |mp3: &[u8]| {
                    let (z, n, f) = crate::e05f_tests::zeros_and_fill(mp3);
                    (100.0 * z as f64 / n.max(1) as f64, f)
                };
                let g = zf(&encode_to_vec(c(QuantSearch::Gain), &pcm).unwrap());
                let mut line = std::format!("{fs} ch{ch} {kbps}: Gain zero {:.1} %", g.0);
                for (name, resv) in [("E-05f", 0u8), ("q=Qmax", 1), ("q+S>Qmax", 2)] {
                    set_rules(LOG_TRUST_JUMP, resv);
                    let r = zf(&encode_to_vec(c(QuantSearch::Hull), &pcm).unwrap());
                    as_built();
                    line += &std::format!(" | {name} zero {:.1} % fill {:.3}", r.0, r.1);
                }
                println!("{line}");
            }
        }
    }
}

/// Fixed `Log` streams on the synthetic onset signal (44.1/48/32 kHz stereo, 48 kHz mono ×
/// CBR 64/128): two encodes and push sizes 1/577/4099 give the same bytes, every
/// `part2_3_length` ≤ 4095 and `main_data_begin` ≤ 511, our decoder (and ffmpeg when
/// installed) decodes exactly N samples.
#[cfg(feature = "experiments")] // D-0138 ①: Hull path
#[test]
fn e05g_streams_are_valid() {
    use crate::stream::Encoder;
    for (fs, ch) in [(44_100u32, 2usize), (48_000, 2), (32_000, 2), (48_000, 1)] {
        let pcm = onset_signal(1.5, fs, ch, 0.35, 0.03, 0.8);
        for kbps in [64u16, 128] {
            let c = || cfg(fs, ch as u8, kbps, QuantSearch::Hull, HullGg1::Log);
            TRIG.with(|t| t.set((0, 0)));
            let a = encode_to_vec(c(), &pcm).unwrap();
            assert!(TRIG.with(Cell::get).0 > 0, "{fs} {ch} {kbps}: no far start");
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
                crate::e04_tests::ffmpeg_decode(&a, &std::format!("e05g_{fs}_{ch}_{kbps}.mp3"))
            {
                assert_eq!(z.len(), pcm.len(), "{fs} {ch} {kbps}: ffmpeg");
            }
        }
    }
}
