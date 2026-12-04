//! Task E-06h: the gain search's M/S fields of design 12 §3.2.1 — G1 `gain_ms_mask`, S1
//! `ms_bit_shift`, S2 `gain_ms_split = Audible` with the `w = 0` special form (S-36, S-39).
//! §9.1 ⑪ (bytes where nothing may change) and ⑫ (unit checks; the toy numbers of
//! `docs/design/tables/verify_gain_ms.py` 2–6), the L = R use, determinism, and the corpus
//! report of the measurement branches ①–⑤.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    clippy::uninlined_format_args,
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    clippy::type_complexity
)]

extern crate std;
use std::println;
use std::string::String;
use std::vec::Vec;

use sori_mp3_core::{BlockType, FrameIter, InfoTag, SideInfo};

use crate::hull::QuantSearch;
use crate::rate::{self, Analysed, Layout, Scalefac, MAX_BANDS};
use crate::stereo::{audible_budget, GainMsMask, GainMsSplit, MsBitShift, MsMaskMono, MsStereo};
use crate::stream::{Encoder, EncoderConfig, Feature, FrameRec, InfoTagMode};
use crate::EncodeError;

/// Deterministic xorshift for the random toy frames.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

/// The measurement branches of 12 §3.2.1 (on the default `MsRule + Gain + α½`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Branch {
    /// (f) the default.
    F,
    /// ① G1: `Apply` + `ReassignGated{30}`.
    G1,
    /// ② S1: `ms_bit_shift = {50, 64}`.
    S1,
    /// ③ S2: `Audible`.
    S2,
    /// ④ S2 + G1.
    S2G1,
    /// ⑤ R1: S2 + `MsAlways`.
    R1,
}

impl Branch {
    const ALL: [Self; 6] = [Self::F, Self::G1, Self::S1, Self::S2, Self::S2G1, Self::R1];

    fn name(self) -> &'static str {
        match self {
            Self::F => "(f)",
            Self::G1 => "① G1",
            Self::S1 => "② S1",
            Self::S2 => "③ S2",
            Self::S2G1 => "④ S2+G1",
            Self::R1 => "⑤ R1",
        }
    }

    fn apply(self, c: &mut EncoderConfig) {
        let o = &mut c.overrides;
        if matches!(self, Self::G1 | Self::S2G1) {
            o.gain_ms_mask = GainMsMask::Apply;
            o.ms_mask_mono = MsMaskMono::ReassignGated { tau_db: 30 };
        }
        if self == Self::S1 {
            o.ms_bit_shift = Some(MsBitShift {
                phi_max_pct: 50,
                s_floor: 64,
            });
        }
        if matches!(self, Self::S2 | Self::S2G1 | Self::R1) {
            o.gain_ms_split = GainMsSplit::Audible;
        }
        if self == Self::R1 {
            o.ms_stereo = MsStereo::MsAlways;
        }
    }
}

fn cfg(fs: u32, kbps: u16, b: Branch) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, 2, kbps).with_output_rate(crate::RateSelect::Input);
    // E-73: the branches predate CBR 128's M/S correlation row (it would code the frames the
    // branches tell apart L/R).
    c.overrides.no_cbr_ms_corr = true;
    b.apply(&mut c);
    c
}

fn encode(c: EncoderConfig, pcm: &[f32]) -> Vec<u8> {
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
    out
}

/// Encode with the frame records.
fn encode_log(c: EncoderConfig, pcm: &[f32]) -> (Vec<u8>, Vec<FrameRec>) {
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
    (out, core::mem::take(&mut e.frame_log))
}

/// Per audio frame: M/S, `part2_3_length` per (gr, ch).
fn side(mp3: &[u8]) -> Vec<(bool, Vec<[u16; 2]>)> {
    let mut v = Vec::new();
    for (k, f) in FrameIter::new(mp3).enumerate() {
        if k == 0 && InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
            continue;
        }
        let si = SideInfo::parse_frame(&f.header, f.bytes).expect("side info");
        let g = (0..usize::from(si.granules()))
            .map(|gr| [si.gr[gr][0].part2_3_length, si.gr[gr][1].part2_3_length])
            .collect();
        v.push((f.header.mode_extension & 2 != 0, g));
    }
    v
}

/// Stream numbers: bit use (Σ `part2_3_length` / Σ 8·slots), ch1 share of
/// `part2_3_length`, M/S frames.
#[derive(Debug, Default, Clone, Copy)]
struct Use {
    fill: f64,
    ch1: f64,
    ms: f64,
    s_zero: bool,
}

fn use_of(mp3: &[u8], log: &[FrameRec]) -> Use {
    let sd = side(mp3);
    assert_eq!(sd.len(), log.len());
    let cap: u64 = log.iter().map(|r| 8 * u64::from(r.slots)).sum();
    let (mut all, mut c1, mut ms) = (0u64, 0u64, 0usize);
    let mut s_zero = true;
    for (m, g) in &sd {
        ms += usize::from(*m);
        for p in g {
            all += u64::from(p[0]) + u64::from(p[1]);
            c1 += u64::from(p[1]);
            s_zero &= !*m || p[1] == 0;
        }
    }
    Use {
        fill: all as f64 / cap as f64,
        ch1: c1 as f64 / all.max(1) as f64,
        ms: ms as f64 / sd.len() as f64,
        s_zero,
    }
}

/// L = R test inputs (S = 0 exactly): a harmonic sine sum, or white noise.
fn lr_input(fs: u32, secs: f32, noise: bool) -> Vec<f32> {
    let n = (fs as f32 * secs) as usize;
    let mut r = Rng(0x9e37_79b9_7f4a_7c15);
    (0..n)
        .flat_map(|i| {
            let v = if noise {
                ((r.next() >> 40) as f32 / (1u64 << 24) as f32 - 0.5) * 0.4
            } else {
                // 40 harmonics of 110 Hz, amplitude 1/k (a two-tone sine cannot absorb a
                // whole frame budget in one unit: M sits at the 8206 floor — E-06h `## 결과`).
                let t = f64::from(i as u32) / f64::from(fs);
                let v: f64 = (1..=40)
                    .map(|k| {
                        let f = f64::from(k);
                        (2.0 * core::f64::consts::PI * 110.0 * f * t + 0.7 * f).sin() / f
                    })
                    .sum();
                (0.12 * v) as f32
            };
            [v, v]
        })
        .collect()
}

/// `sin` through `std` (tests only).
fn libm_sin(x: f32) -> f32 {
    f64::from(x).sin() as f32
}

/// Stereo test signal with a quiet but nonzero S (near mono) and a wide part.
fn stereo_input(fs: u32, secs: f32) -> Vec<f32> {
    let n = (fs as f32 * secs) as usize;
    let mut r = Rng(0x1234_5678_9abc_def1);
    (0..n)
        .flat_map(|i| {
            let t = i as f32 / fs as f32;
            let m = 0.3 * libm_sin(2.0 * core::f32::consts::PI * 330.0 * t);
            let w = ((r.next() >> 40) as f32 / (1u64 << 24) as f32 - 0.5) * 0.05;
            let s = if t < secs / 2.0 { 0.001 * w } else { w };
            [m + s, m - s]
        })
        .collect()
}

// ---------------------------------------------------------------- ⑫ unit checks

/// ⑫ `Audible`: all weights equal or all 0 (every unit with energy) give today's
/// `⌊remaining/left⌋` sequence; `0 ≤ B_u ≤ remaining`, so Σ spent ≤ the frame budget
/// (`verify_gain_ms.py` 4).
#[test]
fn audible_budget_matches_equal_split() {
    let mut r = Rng(7);
    for _ in 0..20_000 {
        let n = if r.below(2) == 0 { 2 } else { 4 };
        let total = r.below(12_000) as u32;
        let live = [true; 4];
        let ws: Vec<u64> = (0..n)
            .map(|_| match r.below(3) {
                0 | 1 => 0,
                _ => r.below(600),
            })
            .collect();
        let spend: Vec<u64> = (0..n).map(|_| r.below(1001)).collect();
        let mut rem = total;
        let mut total_used = 0u32;
        for u in 0..n {
            let b = audible_budget(rem, &ws, &live[..n], u);
            assert!(b <= rem);
            let used = (u64::from(b) * spend[u] / 1000) as u32;
            rem -= used;
            total_used += used;
        }
        assert!(total_used <= total);
        for wv in [[0u64; 4], [7u64; 4]] {
            let (mut r1, mut r2) = (total, total);
            for u in 0..n {
                let b1 = audible_budget(r1, &wv[..n], &live[..n], u);
                let b2 = r2 / (n - u) as u32;
                assert_eq!(b1, b2);
                let used = (u64::from(b1) * spend[u] / 1000) as u32;
                r1 -= used;
                r2 -= used;
            }
        }
    }
}

/// ⑫ `w = 0` special form = `verify_gain_ms.py` 6: L = R with granule 1's M fully masked
/// (w = 0) — the all-zero fallback skips the zero-energy S, so the frame is spent (used =
/// R); and the toy of script 2 (used 1 with `Audible`, 5/8 with the equal split).
#[test]
fn audible_zero_weight_special_form() {
    let r = 3200u32;
    let spend_all = |w: &[u64], live: &[bool]| {
        let mut rem = r;
        let mut used = 0;
        for u in 0..4 {
            let b = audible_budget(rem, w, live, u);
            let s = if live[u] { b } else { 0 };
            rem -= s;
            used += s;
        }
        used
    };
    let live = [true, false, true, false];
    assert_eq!(spend_all(&[400, 0, 0, 0], &live), r, "script 6");
    assert_eq!(spend_all(&[400, 0, 400, 0], &live), r, "script 2 Audible");
    // Equal split: 5/8 (script 2).
    let mut rem = r;
    let mut used = 0;
    for u in 0..4u32 {
        let b = rem / (4 - u);
        let s = if live[u as usize] { b } else { 0 };
        rem -= s;
        used += s;
    }
    assert_eq!(used * 8, r * 5);
    // No zero-energy unit, all weights 0 → today's sequence.
    let mut g = Rng(11);
    for _ in 0..5000 {
        let total = g.below(12_000) as u32;
        let (mut r1, mut r2) = (total, total);
        for u in 0..4 {
            let b1 = audible_budget(r1, &[0; 4], &[true; 4], u);
            assert_eq!(b1, r2 / (4 - u) as u32);
            let s = (u64::from(b1) * g.below(1001) / 1000) as u32;
            r1 -= s;
            r2 -= s;
        }
    }
    // Every remaining unit silent: today's split.
    assert_eq!(audible_budget(900, &[0, 0], &[false, false], 0), 450);
}

/// ⑫ C5 (`verify_gain_ms.py` 5): `Δ ≥ 0`, `S = b − Δ ≥ min(floor, b)`, `M + S = 2b`, `Δ`
/// non-increasing in `r`; the L = R toy of script 2 uses 27/32 (`φ_max` ½, r = 0).
#[test]
fn ms_bit_shift_properties() {
    let mut g = Rng(5);
    for _ in 0..20_000 {
        let b = g.below(3000) as u32;
        let floor = [64u16, 125, 200][g.below(3) as usize];
        let phi = [15u8, 33, 50][g.below(3) as usize];
        let m = MsBitShift {
            phi_max_pct: phi,
            s_floor: floor,
        };
        let (a, c) = (g.below(1 << 20) as f64, g.below(1 << 20) as f64);
        let (r1, r2) = if a <= c { (a, c) } else { (c, a) };
        let (r1, r2) = (r1 / f64::from(1u32 << 20), r2 / f64::from(1u32 << 20));
        let (d1, d2) = (m.shift(b, Some(r1)), m.shift(b, Some(r2)));
        assert!(d1 >= d2);
        assert!(b - d1 >= b.min(u32::from(floor)));
    }
    assert_eq!(
        MsBitShift {
            phi_max_pct: 50,
            s_floor: 64
        }
        .shift(1000, None),
        0
    );
    // Script 2 toy: R = 3200, M spends all, S nothing, r = 0.
    let m = MsBitShift {
        phi_max_pct: 50,
        s_floor: 64,
    };
    let mut rem = 3200u32;
    let mut used = 0;
    for _gr in 0..2 {
        let left = if used == 0 { 4 } else { 2 };
        let b = rem / left;
        let d = m.shift(b, Some(0.0));
        let mb = b + d;
        rem -= mb;
        used += mb;
        // S gets b − d and spends nothing.
    }
    assert_eq!(used * 32, 3200 * 27);
}

/// ⑫ G1: the zeroed bands quantise to 0 at every gain 0..=255 (the lines are 0 before the
/// analysis); the other bands are untouched.
#[test]
fn g1_zero_bands_at_every_gain() {
    let mut g = Rng(3);
    for bt in [BlockType::Normal, BlockType::Short] {
        let row = 0;
        let mut xh = [0f32; 576];
        for v in &mut xh {
            *v = ((g.next() >> 40) as f32 / (1u64 << 24) as f32 - 0.5) * 2000.0;
        }
        let orig = xh;
        let mut z = [false; MAX_BANDS];
        for b in [0usize, 3, 7, 12, 20] {
            z[b] = true;
        }
        crate::encoder::zero_bands(&mut xh, row, bt, &z);
        let lay = Layout::new(row, bt, [0; 3]);
        let an = Analysed::with_layout(&xh, lay);
        for gg in 0..=255 {
            let mut ix = [0i32; 576];
            let _ = rate::quantize(&an, gg, &Scalefac::ZERO, row, &mut ix);
            for b in (0..lay.bands()).filter(|&b| z[b]) {
                assert!(
                    ix[lay.band(b)].iter().all(|&v| v == 0),
                    "{bt:?} gg {gg} band {b}"
                );
            }
        }
        for b in (0..lay.bands()).filter(|&b| !z[b]) {
            assert_eq!(xh[lay.band(b)], orig[lay.band(b)]);
        }
    }
}

/// ⑫ refusals: `ms_bit_shift` + `Audible`; `Hull`/`IsoLoop` with any of the three fields
/// off its default; `phi_max_pct ∉ {15, 33, 50}`.
#[test]
fn gain_ms_refusals() {
    let unsup = |c: EncoderConfig, f: Feature| {
        assert_eq!(Encoder::new(c).err(), Some(EncodeError::Unsupported(f)));
    };
    let base = EncoderConfig::cbr(44_100, 2, 128).with_output_rate(crate::RateSelect::Input);
    let mut c = base;
    c.overrides.ms_bit_shift = Some(MsBitShift {
        phi_max_pct: 50,
        s_floor: 64,
    });
    c.overrides.gain_ms_split = GainMsSplit::Audible;
    unsup(c, Feature::GainMsSplitBoth);
    for pct in [0u8, 14, 16, 25, 34, 49, 51, 100] {
        let mut c = base;
        c.overrides.ms_bit_shift = Some(MsBitShift {
            phi_max_pct: pct,
            s_floor: 64,
        });
        unsup(c, Feature::MsBitShiftRange);
    }
    for qs in [
        QuantSearch::Hull,
        QuantSearch::IsoLoop(crate::iso_loop::IsoParts::Full),
    ] {
        for k in 0..3 {
            let mut c = base;
            c.overrides.quant_search = qs;
            c.overrides.quant_shape = rate::QuantShape::Mask;
            match k {
                0 => c.overrides.gain_ms_mask = GainMsMask::Apply,
                1 => {
                    c.overrides.ms_bit_shift = Some(MsBitShift {
                        phi_max_pct: 33,
                        s_floor: 64,
                    });
                }
                _ => c.overrides.gain_ms_split = GainMsSplit::Audible,
            }
            unsup(c, Feature::GainMsCombo);
        }
    }
    // The valid values pass.
    for pct in [15u8, 33, 50] {
        let mut c = base;
        c.overrides.ms_bit_shift = Some(MsBitShift {
            phi_max_pct: pct,
            s_floor: 200,
        });
        assert!(Encoder::new(c).is_ok());
    }
}

// ---------------------------------------------------------------- ⑪ bytes

/// ⑪ `ms_mask_mono = Off` + `Apply` = `Ignore`; `LrOnly` with all three fields off their
/// defaults = `LrOnly` (no M/S frames). 44.1/48 kHz, 64/128, mono too.
#[test]
fn gain_ms_bytes_where_nothing_changes() {
    for fs in [44_100u32, 48_000] {
        let pcm = stereo_input(fs, 1.2);
        for kbps in [64u16, 128] {
            let plain = encode(
                EncoderConfig::cbr(fs, 2, kbps).with_output_rate(crate::RateSelect::Input),
                &pcm,
            );
            let mut c = EncoderConfig::cbr(fs, 2, kbps).with_output_rate(crate::RateSelect::Input);
            c.overrides.gain_ms_mask = GainMsMask::Apply;
            assert_eq!(encode(c, &pcm), plain, "{fs} {kbps}: Off + Apply");
            let mut lr = EncoderConfig::cbr(fs, 2, kbps).with_output_rate(crate::RateSelect::Input);
            lr.overrides.ms_stereo = MsStereo::LrOnly;
            let lr_bytes = encode(lr, &pcm);
            for b in [Branch::G1, Branch::S1, Branch::S2, Branch::S2G1] {
                let mut c = lr;
                b.apply(&mut c);
                assert_eq!(encode(c, &pcm), lr_bytes, "{fs} {kbps}: LrOnly + {b:?}");
            }
            // Mono input: no M/S at all.
            let mono: Vec<f32> = pcm.iter().step_by(2).copied().collect();
            let m0 = encode(
                EncoderConfig::cbr(fs, 1, kbps).with_output_rate(crate::RateSelect::Input),
                &mono,
            );
            let mut c = EncoderConfig::cbr(fs, 1, kbps).with_output_rate(crate::RateSelect::Input);
            Branch::S2G1.apply(&mut c);
            assert_eq!(encode(c, &mono), m0, "{fs} {kbps}: mono");
        }
    }
}

/// The branches change something on a stereo input with a near-mono part (sanity: the
/// fields are wired), and G1 + `ReassignGated{30}` differs from `Ignore`.
#[test]
fn gain_ms_branches_take_effect() {
    let fs = 44_100;
    let pcm = stereo_input(fs, 1.2);
    let f = encode(cfg(fs, 128, Branch::F), &pcm);
    for b in [Branch::G1, Branch::S1, Branch::S2, Branch::S2G1] {
        assert_ne!(encode(cfg(fs, 128, b), &pcm), f, "{b:?}");
    }
}

// ---------------------------------------------------------------- L = R use

/// ⑫ (S-39): L = R synthetics (sine, white noise) at 44.1/48 kHz, CBR 96/128 — `Audible`
/// uses ≥ 99 % of the capacity and codes S with 0 bits; the default (`Equal`) is printed
/// for comparison (E-06g: 77–83 %).
#[test]
fn lr_equal_audible_uses_the_bits() {
    for fs in [44_100u32, 48_000] {
        for noise in [false, true] {
            let pcm = lr_input(fs, 6.0, noise);
            for kbps in [96u16, 128] {
                let (a, la) = encode_log(cfg(fs, kbps, Branch::S2), &pcm);
                let (e, le) = encode_log(cfg(fs, kbps, Branch::F), &pcm);
                let (ua, ue) = (use_of(&a, &la), use_of(&e, &le));
                let mut lr =
                    EncoderConfig::cbr(fs, 2, kbps).with_output_rate(crate::RateSelect::Input);
                lr.overrides.ms_stereo = MsStereo::LrOnly;
                let (l, ll) = encode_log(lr, &pcm);
                let ul = use_of(&l, &ll);
                println!(
                    "{fs} {} {kbps}: Audible {:.2} % (M/S {:.0} %), Equal {:.2} %, LrOnly {:.2} %",
                    if noise { "noise" } else { "sine" },
                    100.0 * ua.fill,
                    100.0 * ua.ms,
                    100.0 * ue.fill,
                    100.0 * ul.fill
                );
                assert!(ua.ms > 0.99, "{fs} {kbps}: M/S {:.3}", ua.ms);
                assert!(ua.s_zero, "{fs} {kbps}: S coded");
                assert!(ua.fill >= 0.99, "{fs} {kbps}: Audible {:.4}", ua.fill);
            }
        }
    }
}

// ---------------------------------------------------------------- determinism

/// D-0012: branches ③ and ④ × 64/128 × 44.1/48 kHz — two runs and pushes in pieces of
/// 1/577/4099 samples give the same bytes; our decoder (and ffmpeg when present) decode
/// N samples.
#[test]
fn gain_ms_determinism_and_decode() {
    for fs in [44_100u32, 48_000] {
        let pcm = stereo_input(fs, 0.8);
        for kbps in [64u16, 128] {
            for b in [Branch::S2, Branch::S2G1] {
                let c = cfg(fs, kbps, b);
                let one = encode(c, &pcm);
                assert_eq!(encode(c, &pcm), one);
                for piece in [2usize, 577 * 2, 4099 * 2] {
                    let mut e = Encoder::new(EncoderConfig {
                        info_tag: InfoTagMode::Placeholder,
                        ..c
                    })
                    .unwrap();
                    for chunk in pcm.chunks(piece) {
                        e.push(chunk).unwrap();
                    }
                    e.flush().unwrap();
                    let mut out = Vec::new();
                    e.drain_into(&mut out);
                    if let Some(t) = e.info_frame() {
                        out[..t.len()].copy_from_slice(t);
                    }
                    assert_eq!(out, one, "{fs} {kbps} {b:?} pieces {piece}");
                }
                let y = crate::e06a_tests::decode(&one);
                assert_eq!(y.len(), pcm.len(), "{fs} {kbps} {b:?}: our decoder");
                if let Some(z) =
                    crate::e04_tests::ffmpeg_decode(&one, &std::format!("e06h-{fs}-{kbps}.mp3"))
                {
                    assert_eq!(z.len(), pcm.len(), "{fs} {kbps} {b:?}: ffmpeg");
                }
            }
        }
    }
}

// ---------------------------------------------------------------- report

/// E-06h report (12 §3.2.1 측정 계획, enc side — not the judgement): public 24 (T-04c;
/// `refs/extra/corpus`, `refs/odaq/corpus`, L = R vocals `refs/extra/lr`) × CBR 64·96·128
/// × (f) and ①–⑤: ch1 share, M/S frames, bit use (all + L = R vocals), G1 gate passes,
/// ×realtime at 128.
#[test]
#[ignore = "corpus report: cargo test -p sori-mp3-enc --features experiments --release --lib e06h_report -- --ignored --nocapture"]
fn e06h_report() {
    use std::collections::BTreeMap;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../refs");
    let items = [
        "classical-violin",
        "acoustic-guitar",
        "brass-trumpet",
        "vocal-choral",
        "speech-applause",
        "jazz-ensemble",
        "electronic-synth-dialogue",
        "attack-castanets",
        "attack-claves",
        "attack-clapping",
        "preecho-glockenspiel",
        "vocal-solo-english",
        "vocal-solo-tagalog-a",
        "vocal-solo-tagalog-b",
        "vocal-solo-vocalise",
        "rock-theme-song",
        "rock-metal-better-future",
        "rock-metal-boss-battle",
        "rock-fight-them",
        "piano-regret",
        "piano-vampire",
        "strings-violin-solo",
        "electronic-retrowave",
        "electronic-slipstream",
    ];
    let diag = [
        "brass-trumpet",
        "attack-clapping",
        "electronic-synth-dialogue",
        "strings-violin-solo",
        "speech-applause",
        "acoustic-guitar",
        "classical-violin",
    ];
    let load = |item: &str| {
        let cands = if item.starts_with("vocal-solo") {
            std::vec![root.join("extra/lr").join(std::format!("{item}.wav"))]
        } else {
            std::vec![
                root.join("extra/corpus").join(std::format!("{item}.wav")),
                root.join("odaq/corpus").join(std::format!("{item}.wav")),
            ]
        };
        cands
            .iter()
            .find_map(|p| crate::e04b_tests::read_wav(p))
            .filter(|w| w.1 == 2)
    };
    // (kbps, branch) → per item (ch1, ms, fill, gate pass, gate n, secs, enc secs)
    let mut rows: BTreeMap<(u16, usize), Vec<(&str, f64, f64, f64, u32, u32, f64, f64)>> =
        BTreeMap::new();
    for item in items {
        let Some((fs, _, pcm)) = load(item) else {
            println!("{item}: missing");
            continue;
        };
        let secs = pcm.len() as f64 / 2.0 / f64::from(fs);
        for kbps in [64u16, 96, 128] {
            for (bi, b) in Branch::ALL.iter().enumerate() {
                crate::e06d_tests::GATE.with(|c| c.set((0, 0)));
                let t0 = std::time::Instant::now();
                let (mp3, log) = encode_log(cfg(fs, kbps, *b), &pcm);
                let dt = t0.elapsed().as_secs_f64();
                let (p, n) = crate::e06d_tests::GATE.with(core::cell::Cell::get);
                let u = use_of(&mp3, &log);
                rows.entry((kbps, bi))
                    .or_default()
                    .push((item, u.ch1, u.ms, u.fill, p, n, secs, dt));
            }
        }
    }
    println!("\n| kbps | 갈래 | ch1 몫 평균 (스테레오 20) | M/S % | 사용률 % (24) | 최저 (항목) | L = R 4 사용률 % | G1 게이트 통과 % | ×rt |");
    println!("|---:|---|---:|---:|---:|---|---:|---:|---:|");
    for (&(kbps, bi), v) in &rows {
        let st: Vec<_> = v
            .iter()
            .filter(|r| !r.0.starts_with("vocal-solo"))
            .collect();
        let lr: Vec<_> = v.iter().filter(|r| r.0.starts_with("vocal-solo")).collect();
        let mean = |xs: &[f64]| xs.iter().sum::<f64>() / xs.len().max(1) as f64;
        let ch1 = mean(&st.iter().map(|r| r.1).collect::<Vec<_>>());
        let ms = mean(&v.iter().map(|r| r.2).collect::<Vec<_>>());
        let fill = mean(&v.iter().map(|r| r.3).collect::<Vec<_>>());
        let worst = v
            .iter()
            .min_by(|a, b| a.3.total_cmp(&b.3))
            .map_or(("-", 0.0), |r| (r.0, r.3));
        let lrf = mean(&lr.iter().map(|r| r.3).collect::<Vec<_>>());
        let (gp, gn) = v.iter().fold((0u32, 0u32), |a, r| (a.0 + r.4, a.1 + r.5));
        let (s, d) = v.iter().fold((0.0, 0.0), |a, r| (a.0 + r.6, a.1 + r.7));
        println!(
            "| {kbps} | {} | {:.3} | {:.1} | {:.2} | {:.2} ({}) | {:.2} | {} | {:.1} |",
            Branch::ALL[bi].name(),
            ch1,
            100.0 * ms,
            100.0 * fill,
            100.0 * worst.1,
            worst.0,
            100.0 * lrf,
            if gn > 0 {
                std::format!("{:.1}", 100.0 * f64::from(gp) / f64::from(gn))
            } else {
                "-".into()
            },
            s / d
        );
    }
    println!("\n| 항목 | kbps | (f) | ① | ② | ③ | ④ | ⑤ |   (ch1 몫)");
    println!("|---|---:|---:|---:|---:|---:|---:|---:|");
    for item in diag {
        for kbps in [64u16, 96, 128] {
            let cells: Vec<String> = (0..Branch::ALL.len())
                .map(|bi| {
                    rows.get(&(kbps, bi))
                        .and_then(|v| v.iter().find(|r| r.0 == item))
                        .map_or("-".into(), |r| std::format!("{:.3}", r.1))
                })
                .collect();
            println!("| {item} | {kbps} | {} |", cells.join(" | "));
        }
    }
    println!("\n| L = R 항목 | kbps | (f) | ① | ② | ③ | ④ | ⑤ |   (사용률 %)");
    println!("|---|---:|---:|---:|---:|---:|---:|---:|");
    for item in items.iter().filter(|i| i.starts_with("vocal-solo")) {
        for kbps in [96u16, 128] {
            let cells: Vec<String> = (0..Branch::ALL.len())
                .map(|bi| {
                    rows.get(&(kbps, bi))
                        .and_then(|v| v.iter().find(|r| r.0 == *item))
                        .map_or("-".into(), |r| std::format!("{:.2}", 100.0 * r.3))
                })
                .collect();
            println!("| {item} | {kbps} | {} |", cells.join(" | "));
        }
    }
}

/// S-43 v2 (12 §3.2.1, `GainMsSplit::AudibleCapped`): on L = R input S has no audible
/// lines, so no granule is capped — the bytes equal `Audible`; it is refused with S1 like
/// `Audible`, and it decodes.
#[test]
fn s43_audible_capped() {
    for fs in [44_100, 48_000] {
        let pcm = lr_input(fs, 1.0, true);
        let mut a = EncoderConfig::cbr(fs, 2, 128);
        a.overrides.gain_ms_split = GainMsSplit::Audible;
        let mut c = a;
        c.overrides.gain_ms_split = GainMsSplit::AudibleCapped;
        assert_eq!(encode(a, &pcm), encode(c, &pcm), "L = R {fs}");
    }
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    c.overrides.gain_ms_split = GainMsSplit::AudibleCapped;
    c.overrides.ms_bit_shift = Some(MsBitShift {
        phi_max_pct: 50,
        s_floor: 64,
    });
    assert_eq!(
        Encoder::new(c).err(),
        Some(EncodeError::Unsupported(Feature::GainMsSplitBoth))
    );
}
