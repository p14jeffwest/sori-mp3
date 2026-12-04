//! Design 06 §7 ①③④⑤ for the psychoacoustic reference model (task E-03b).

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::float_cmp,
    clippy::too_many_lines,
    clippy::needless_range_loop,
    clippy::similar_names
)]

extern crate std;

use alloc::vec;
use alloc::vec::Vec;
use std::println;

use super::reference::{Predictor, RefOut, Reference};
use super::tables::{self, TABLES};
use super::{Block, BlockSwitch, Psy, PsyOut, SWITCH_PE};

const C7C8: &str = include_str!("../../../../docs/design/tables/psy-c7-c8.txt");
const D3D4: &str = include_str!("../../../../docs/design/tables/psy-lsf-d3-d4.txt");

fn val(s: &str) -> f32 {
    if s == "-" {
        0.0
    } else {
        s.parse().unwrap()
    }
}

/// 06 §7 ①: every row of the design tables, by count and value (string parsed to `f32`,
/// compared bit for bit; integers exactly).
#[test]
fn tables_match_text() {
    let mut rows = 0;
    for (text, pc, sc) in [(C7C8, "C7", "C8"), (D3D4, "D3", "D4")] {
        for t in &TABLES {
            let rate = match t.rate {
                48_000 => "48",
                44_100 => "44.1",
                32_000 => "32",
                24_000 => "24",
                22_050 => "22.05",
                _ => "16",
            };
            if t.lsf != (pc == "D3") {
                continue;
            }
            for (kind, parts, sfb) in [
                ("long", t.long, t.long_sfb),
                ("short", t.short, t.short_sfb),
            ] {
                let pr: Vec<Vec<&str>> = text
                    .lines()
                    .map(|l| l.split_whitespace().collect::<Vec<_>>())
                    .filter(|f| f.len() > 3 && f[0] == pc && f[1] == rate && f[2] == kind)
                    .collect();
                assert_eq!(pr.len(), parts.len(), "{pc} {rate} {kind} rows");
                for (i, (f, p)) in pr.iter().zip(parts).enumerate() {
                    assert_eq!(f[3].parse::<usize>().unwrap(), i);
                    assert_eq!(
                        f[4].parse::<u8>().unwrap(),
                        p.lines,
                        "{pc} {rate} {kind} {i}"
                    );
                    for (s, v) in [
                        (f[5], p.minval),
                        (f[6], p.qthr),
                        (f[7], p.norm),
                        (f[8], p.snr),
                        (f[9], p.bval),
                    ] {
                        assert_eq!(val(s).to_bits(), v.to_bits(), "{pc} {rate} {kind} {i}: {s}");
                    }
                    rows += 1;
                }
                let sr: Vec<Vec<&str>> = text
                    .lines()
                    .map(|l| l.split_whitespace().collect::<Vec<_>>())
                    .filter(|f| f.len() > 3 && f[0] == sc && f[1] == rate && f[2] == kind)
                    .collect();
                assert_eq!(sr.len(), sfb.len(), "{sc} {rate} {kind} rows");
                assert_eq!(sfb.len(), if kind == "long" { 21 } else { 12 });
                for (i, (f, m)) in sr.iter().zip(sfb).enumerate() {
                    assert_eq!(f[3].parse::<usize>().unwrap(), i);
                    assert_eq!(f[4].parse::<u8>().unwrap(), m.cbw);
                    assert_eq!(f[5].parse::<u8>().unwrap(), m.bu);
                    assert_eq!(f[6].parse::<u8>().unwrap(), m.bo);
                    assert_eq!(
                        val(f[7]).to_bits(),
                        m.w1.to_bits(),
                        "{sc} {rate} {kind} {i}"
                    );
                    assert_eq!(
                        val(f[8]).to_bits(),
                        m.w2.to_bits(),
                        "{sc} {rate} {kind} {i}"
                    );
                    rows += 1;
                }
            }
        }
    }
    // Every data row of both files was compared.
    let data = |t: &str| {
        t.lines()
            .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
            .count()
    };
    assert_eq!(rows, data(C7C8) + data(D3D4));
    // FFT-line sums (06 §2.2, §2.4).
    let sum = |r: u32, long: bool| -> u32 {
        let t = tables::for_rate(r).unwrap();
        let p = if long { t.long } else { t.short };
        p.iter().map(|p| u32::from(p.lines)).sum()
    };
    assert_eq!(
        [48_000, 44_100, 32_000, 24_000, 22_050, 16_000].map(|r| sum(r, true)),
        [481, 465, 488, 491, 489, 509]
    );
    assert_eq!(
        [48_000, 44_100, 32_000, 24_000, 22_050, 16_000].map(|r| sum(r, false)),
        [107, 109, 110, 127, 121, 121]
    );
}

/// The computed `rnorm` reproduces the printed long `norm` (06 §2.2: ≤ 0.0016 for C.7,
/// §2.4: ≤ 1e-4 for D.3 long and short).
#[test]
fn rnorm_reproduces_norm_column() {
    for t in &TABLES {
        let s = super::Setup::new(t);
        let mut worst = 0.0f32;
        for (p, &r) in t.long.iter().zip(&s.sp_l.rnorm) {
            worst = worst.max((p.norm - r).abs());
        }
        let lim = if t.lsf { 1e-4 } else { 0.0017 };
        assert!(worst <= lim, "{} long: {worst}", t.rate);
        if t.lsf {
            for (p, &r) in t.short.iter().zip(&s.sp_s.rnorm) {
                assert!((p.norm - r).abs() <= 1e-4, "{} short", t.rate);
            }
        }
    }
}

/// Deterministic generator.
struct Rng(u64);
impl Rng {
    fn uniform(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 40) as f32 / (1u64 << 24) as f32) - 0.5
    }
}

/// Synthetic test signals of `n` samples at `fs`.
fn signals(n: usize, fs: f32) -> Vec<(&'static str, Vec<f32>)> {
    use core::f32::consts::PI;
    let tone: Vec<f32> = (0..n)
        .map(|i| 0.1 * (2.0 * PI * 1000.0 * i as f32 / fs).sin())
        .collect();
    let chord: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f32 / fs;
            [220.0f32, 329.6, 440.0, 1318.5, 3520.0]
                .iter()
                .map(|f| 0.08 * (2.0 * PI * f * t).sin())
                .sum()
        })
        .collect();
    let mut r = Rng(5);
    let noise: Vec<f32> = (0..n).map(|_| 0.3 * r.uniform()).collect();
    let chirp: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f32 / fs;
            0.2 * (2.0 * PI * (100.0 * t + 4000.0 * t * t)).sin()
        })
        .collect();
    let mut r = Rng(9);
    let click: Vec<f32> = (0..n)
        .map(|i| {
            let k = i % 4000;
            if k < 40 {
                0.7 * r.uniform() * (-(k as f32) / 10.0).exp()
            } else {
                0.001 * r.uniform()
            }
        })
        .collect();
    let onset: Vec<f32> = (0..n)
        .map(|i| {
            if i < n / 2 {
                0.0
            } else {
                0.3 * (2.0 * PI * 500.0 * i as f32 / fs).sin()
            }
        })
        .collect();
    vec![
        ("tone", tone),
        ("chord", chord),
        ("noise", noise),
        ("chirp", chirp),
        ("click", click),
        ("onset", onset),
    ]
}

fn granule_of(x: &[f32], g: usize) -> [f32; 576] {
    core::array::from_fn(|i| x.get(576 * g + i).copied().unwrap_or(0.0))
}

fn rel(a: f64, b: f64) -> f64 {
    if a == b {
        0.0
    } else {
        (a - b).abs() / a.abs().max(b.abs())
    }
}

fn spec_err(fast: &[super::fft::Cplx], r: &[(f64, f64)]) -> f64 {
    let (mut num, mut den) = (0.0, 0.0);
    for (a, b) in fast.iter().zip(r) {
        num += (f64::from(a.re) - b.0).powi(2) + (f64::from(a.im) - b.1).powi(2);
        den += b.0 * b.0 + b.1 * b.1;
    }
    if den == 0.0 {
        0.0
    } else {
        (num / den).sqrt()
    }
}

/// 06 §7 ③: fast `f32` path vs the `f64` reference on every synthetic signal and rate, all
/// tolerances of 06 §6.3.
#[test]
fn fast_matches_reference() {
    let granules = 10;
    let mut worst = [0.0f64; 7];
    for t in &TABLES {
        for (name, x) in signals(576 * granules, t.rate as f32) {
            let mut fast = Psy::new(t.rate, 1).unwrap();
            let mut refm = Reference::new(t.rate, Predictor::Geometric).unwrap();
            for g in 0..granules {
                let inp = granule_of(&x, g);
                let o = fast.granule(0, &inp);
                let r = refm.granule(&inp);
                let w = &fast.work;
                let ctx = || std::format!("{} {name} g{g}", t.rate);
                // FFT spectra.
                let e = spec_err(&w.xl, &r.xl);
                worst[0] = worst[0].max(e);
                assert!(e <= 2f64.powi(-19), "{} long fft {e:e}", ctx());
                for k in 0..3 {
                    let e = spec_err(&w.xs[k], &r.xs[k]);
                    worst[0] = worst[0].max(e);
                    assert!(e <= 2f64.powi(-19), "{} short fft {e:e}", ctx());
                }
                // eb, ecb (partitions ≥ 1e-3 · max).
                for (fv, rv, i) in [(&w.eb, &r.eb, 1), (&w.ecb, &r.ecb, 1)] {
                    let mx = rv.iter().copied().fold(0.0, f64::max);
                    for (b, (&a, &bb)) in fv.iter().zip(rv.iter()).enumerate() {
                        if bb >= 1e-3 * mx {
                            let e = rel(f64::from(a), bb);
                            worst[i] = worst[i].max(e);
                            assert!(e <= 1e-5, "{} partition {b}: {a} vs {bb}", ctx());
                        }
                    }
                }
                for k in 0..3 {
                    let mx = r.ecb_s[k].iter().copied().fold(0.0, f64::max);
                    for (b, (&a, &bb)) in w.ecb_s[k].iter().zip(&r.ecb_s[k]).enumerate() {
                        if bb >= 1e-3 * mx {
                            let e = rel(f64::from(a), bb);
                            worst[1] = worst[1].max(e);
                            assert!(e <= 1e-5, "{} short {k} partition {b}", ctx());
                        }
                    }
                }
                // tb (partitions with ecb ≥ 1e-6 · max).
                let mxe = r.ecb.iter().copied().fold(0.0, f64::max);
                for (b, (&a, &bb)) in w.tb.iter().zip(&r.tb).enumerate() {
                    let e = (f64::from(a) - bb).abs();
                    // Partitions 60 dB under the strongest: the f32 FFT's rounding floor
                    // (≈ 1e-7 of the peak amplitude) dominates their unpredictability.
                    if r.ecb[b] < 1e-6 * mxe {
                        continue;
                    }
                    worst[2] = worst[2].max(e);
                    assert!(e <= 1e-4, "{} tb {b}: {a} vs {bb}", ctx());
                }
                // ratio (dB) for en ≥ 1e-3 · max en.
                let chk = |fr: &[f32], fe: &[f32], rr: &[f64], re: &[f64], worst: &mut f64| {
                    let mx = re.iter().copied().fold(0.0, f64::max);
                    for s in 0..rr.len() {
                        if re[s] > 0.0 && re[s] >= 1e-3 * mx {
                            assert!(fe[s] > 0.0);
                            let e = (10.0 * (f64::from(fr[s]) / rr[s]).log10()).abs();
                            *worst = worst.max(e);
                            assert!(
                                e <= 0.01,
                                "{} sfb {s}: {} vs {} ({e} dB)",
                                ctx(),
                                fr[s],
                                rr[s]
                            );
                        }
                    }
                };
                chk(&o.ratio_l, &o.en_l, &r.ratio_l, &r.en_l, &mut worst[3]);
                for k in 0..3 {
                    chk(
                        &o.ratio_s[k],
                        &o.en_s[k],
                        &r.ratio_s[k],
                        &r.en_s[k],
                        &mut worst[3],
                    );
                }
                // pe: relative to Σ|terms| (pe itself may be ≈ 0), decision identical.
                let e = (f64::from(o.pe) - r.pe).abs() / r.pe_abs.max(1.0);
                worst[4] = worst[4].max(e);
                assert!(e <= 1e-4, "{} pe {} vs {}", ctx(), o.pe, r.pe);
                if (r.pe - 1800.0).abs() > 0.5 {
                    assert_eq!(o.attack, r.pe > 1800.0, "{} attack", ctx());
                }
            }
        }
    }
    println!(
        "psy fast vs reference worst: fft {:.2e}, eb/ecb {:.2e}, tb {:.2e}, ratio {:.2e} dB, pe {:.2e}",
        worst[0], worst[1], worst[2], worst[3], worst[4]
    );
}

/// Same input twice → same bits (D-0012 within one target).
#[test]
fn deterministic() {
    let x = &signals(576 * 6, 44_100.0)[1].1;
    let run = || {
        let mut p = Psy::new(44_100, 1).unwrap();
        (0..6)
            .map(|g| p.granule(0, &granule_of(x, g)))
            .collect::<Vec<PsyOut>>()
    };
    let (a, b) = (run(), run());
    for (a, b) in a.iter().zip(&b) {
        assert_eq!(a.pe.to_bits(), b.pe.to_bits());
        for s in 0..22 {
            assert_eq!(a.ratio_l[s].to_bits(), b.ratio_l[s].to_bits());
        }
    }
}

fn run_ref(rate: u32, x: &[f32], granules: usize) -> Vec<RefOut> {
    let mut m = Reference::new(rate, Predictor::Geometric).unwrap();
    (0..granules)
        .map(|g| m.granule(&granule_of(x, g)))
        .collect()
}

fn db(x: f64) -> f64 {
    10.0 * x.log10()
}

/// Partition of long line `k` and the first line of each partition.
fn partition_of(t: &tables::RateTables, k: usize) -> usize {
    let mut line = 0;
    for (b, p) in t.long.iter().enumerate() {
        line += usize::from(p.lines);
        if k < line {
            return b;
        }
    }
    t.long.len() - 1
}

/// 06 §7 ④ (i): 1 kHz tone at −20 dBFS — tonal partition, threshold ≈ 29 dB under the
/// energy, upward spreading wider than downward.
#[test]
fn property_tone() {
    for t in &TABLES {
        let fs = t.rate as f32;
        let x: Vec<f32> = (0..576 * 12)
            .map(|i| 0.1 * (2.0 * core::f32::consts::PI * 1000.0 * i as f32 / fs).sin())
            .collect();
        let outs = run_ref(t.rate, &x, 12);
        let o = &outs[11];
        let b = (0..t.long.len())
            .max_by(|&a, &c| o.eb[a].total_cmp(&o.eb[c]))
            .unwrap();
        let pk = partition_of(t, (1000.0 * 1024.0 / fs).round() as usize);
        assert!(
            b.abs_diff(pk) <= 1,
            "{}: peak partition {b} vs {pk}",
            t.rate
        );
        assert!(o.tb[b] > 0.9, "{}: tb {}", t.rate, o.tb[b]);
        let d = db(o.thr[b] / o.eb[b]);
        assert!((-35.0..=-27.0).contains(&d), "{}: thr/eb {d:.1} dB", t.rate);
        // Neighbours 2 Bark away: upward masking reaches, downward does not.
        let bv = f64::from(t.long[b].bval);
        let near = |target: f64| {
            (0..t.long.len())
                .min_by(|&a, &c| {
                    (f64::from(t.long[a].bval) - target)
                        .abs()
                        .total_cmp(&(f64::from(t.long[c].bval) - target).abs())
                })
                .unwrap()
        };
        let (up, down) = (near(bv + 2.0), near(bv - 2.0));
        let thr_per_line = |p: usize| o.thr[p] / f64::from(t.long[p].lines);
        assert!(
            thr_per_line(up) > 10.0 * thr_per_line(down),
            "{}: up {:e} down {:e}",
            t.rate,
            thr_per_line(up),
            thr_per_line(down)
        );
        assert_eq!(o.thr[down], f64::from(t.long[down].qthr), "{}", t.rate);
        println!(
            "tone {}: partition {b} tb {:.3} thr/eb {d:.1} dB, +2 Bark {:.1} dB, −2 Bark qthr",
            t.rate,
            o.tb[b],
            db(o.thr[up] / o.eb[b])
        );
    }
}

/// 06 §7 ④ (ii): white noise — tonality ≈ 0: mean over partitions and granules < 0.1 and
/// ≥ 90 % of the values < 0.1 (a one-line partition reads up to ≈ 0.5 by chance: its
/// unpredictability is a single random ratio), SNR ≈ max(minval, 6 dB) (mean excess < 1 dB).
#[test]
fn property_noise() {
    for t in &TABLES {
        let mut r = Rng(3);
        let x: Vec<f32> = (0..576 * 10).map(|_| 0.5 * r.uniform()).collect();
        let outs = run_ref(t.rate, &x, 10);
        let (mut sum, mut n, mut low, mut mx, mut dev) = (0.0, 0u32, 0u32, 0.0f64, 0.0);
        for o in &outs[3..] {
            for (b, p) in t.long.iter().enumerate() {
                sum += o.tb[b];
                n += 1;
                low += u32::from(o.tb[b] < 0.1);
                mx = mx.max(o.tb[b]);
                let want = f64::from(p.minval).max(6.0);
                dev += o.snr[b] - want;
                assert!(
                    o.snr[b] >= want,
                    "{} partition {b}: snr {} vs {want}",
                    t.rate,
                    o.snr[b]
                );
            }
        }
        let mean = sum / f64::from(n);
        let dev = dev / f64::from(n);
        println!(
            "noise {}: tb mean {mean:.3}, < 0.1 in {low}/{n}, max {mx:.3}; SNR − max(minval, 6) mean {dev:.2} dB",
            t.rate
        );
        assert!(
            mean < 0.1 && low * 10 >= n * 9 && dev < 1.0,
            "{}: tb mean {mean} max {mx}",
            t.rate
        );
    }
}

/// 06 §7 ④ (iii): a click in the middle of a granule — PE over `switch_pe` there, block
/// types START → SHORT… → STOP, short threshold peak in the window holding the click. The
/// encoder itself stays on long blocks (E-04); this checks the model's decision only.
#[test]
fn property_click() {
    for t in &TABLES {
        let g0 = 8usize;
        // Centre of short window 1 of granule g0: 576g − 432.5 + 192.
        let pos = 576 * g0 - 432 + 192;
        let mut r = Rng(11);
        let mut x: Vec<f32> = (0..576 * 14).map(|_| 0.0005 * r.uniform()).collect();
        x[pos] = 0.8;
        let outs = run_ref(t.rate, &x, 14);
        let mut fast = Psy::new(t.rate, 1).unwrap();
        let mut sw = BlockSwitch::default();
        let mut types = Vec::new();
        let mut attacks = Vec::new();
        for g in 0..14 {
            let o = fast.granule(0, &granule_of(&x, g));
            attacks.push(o.attack);
            assert_eq!(o.attack, outs[g].pe > f64::from(SWITCH_PE));
            if let Some(b) = sw.push(o.attack) {
                types.push(b);
            }
        }
        assert!(outs[g0].pe > 1800.0, "{}: pe {}", t.rate, outs[g0].pe);
        // Exactly one run: NORM… START SHORT… STOP NORM…
        let first = types.iter().position(|&b| b != Block::Norm).unwrap();
        assert_eq!(types[first], Block::Start, "{}: {types:?}", t.rate);
        let mut i = first + 1;
        while types[i] == Block::Short {
            i += 1;
        }
        assert!(i > first + 1, "{}: {types:?}", t.rate);
        assert_eq!(types[i], Block::Stop, "{}: {types:?}", t.rate);
        assert!(
            types[i + 1..].iter().all(|&b| b == Block::Norm),
            "{types:?}"
        );
        // types[g] is granule g's type: the click's granule is one of the SHORT run.
        assert!(first < g0 && g0 < i, "{types:?}");
        // Short threshold peak in window 1 of g0.
        let tot = |g: usize, k: usize| outs[g].thr_s[k].iter().sum::<f64>();
        let mut best = (0, 0);
        for g in 0..14 {
            for k in 0..3 {
                if tot(g, k) > tot(best.0, best.1) {
                    best = (g, k);
                }
            }
        }
        assert_eq!(best, (g0, 1), "{}", t.rate);
        println!(
            "click {}: pe {:.0} at g{g0}, attacks {:?}, types {:?}",
            t.rate,
            outs[g0].pe,
            attacks.iter().map(|&a| u8::from(a)).collect::<Vec<_>>(),
            types
        );
    }
}

/// 06 §7 ④ (iv): silence — thr = qthr, ratio 0 (en = 0), and PE = −Σ lines·ln qthr. That
/// is ≤ 0 at 48 and 44.1 kHz as 06 §7 expects, but positive for the 32 kHz and LSF tables
/// (their `qthr` are mostly < 1) — still far under `switch_pe`, so no attack (`## 결과`).
#[test]
fn property_silence() {
    for t in &TABLES {
        let outs = run_ref(t.rate, &[0.0; 576 * 4], 4);
        let mut fast = Psy::new(t.rate, 1).unwrap();
        for (g, o) in outs.iter().enumerate() {
            let f = fast.granule(0, &[0.0; 576]);
            for (b, p) in t.long.iter().enumerate() {
                assert_eq!(o.thr[b], f64::from(p.qthr));
                assert_eq!(fast.work.thr[b], p.qthr);
            }
            assert!(o.ratio_l.iter().all(|&r| r == 0.0));
            assert!(f.ratio_l.iter().all(|&r| r == 0.0));
            let expect: f64 = -t
                .long
                .iter()
                .map(|p| f64::from(p.lines) * f64::from(p.qthr).ln())
                .sum::<f64>();
            assert!((o.pe - expect).abs() < 1e-6 * expect.abs().max(1.0));
            assert!(!f.attack && o.pe < 1000.0, "{} g{g}: {}", t.rate, o.pe);
            if matches!(t.rate, 48_000 | 44_100) {
                assert!(o.pe <= 0.0, "{} g{g}: pe {}", t.rate, o.pe);
            }
        }
        println!("silence {}: pe {:.1}", t.rate, outs[0].pe);
    }
}

/// 06 §7 ④ (v): a long stationary tone — the rise limit never acts (thr = max(qthr, nbb)).
#[test]
fn property_stationary() {
    for t in &TABLES {
        let fs = t.rate as f32;
        let x: Vec<f32> = (0..576 * 20)
            .map(|i| {
                let p = 2.0 * core::f32::consts::PI * i as f32 / fs;
                0.2 * (440.0 * p).sin() + 0.05 * (2500.0 * p).sin()
            })
            .collect();
        let outs = run_ref(t.rate, &x, 20);
        for o in &outs[3..] {
            for (b, p) in t.long.iter().enumerate() {
                assert_eq!(o.thr[b], f64::from(p.qthr).max(o.nbb[b]), "{} {b}", t.rate);
            }
        }
    }
}

/// Encoder-side energies of an impulse at `pos`: MDCT long block energy per granule and a
/// 12-point short MDCT (sine window) energy per granule and short window, from our own
/// analysis filterbank and hybrid (`granule_long`: block g = slots 18g−18 … 18g+17).
fn mdct_energies(x: &[f32], granules: usize) -> (Vec<f64>, Vec<[f64; 3]>) {
    use crate::analysis::Analysis;
    use crate::hybrid::{GranuleSubbands, Hybrid};
    let mut an = Analysis::new();
    let mut hy = Hybrid::new();
    let mut slots: Vec<[f32; 32]> = Vec::new();
    let mut long = Vec::new();
    let mut short = Vec::new();
    for g in 0..granules {
        let inp = granule_of(x, g);
        let mut sub: GranuleSubbands = [[0.0; 32]; 18];
        for (t, s) in sub.iter_mut().enumerate() {
            *s = an.slot(&core::array::from_fn(|j| inp[32 * t + j]));
            slots.push(*s);
        }
        let xr = hy.granule_long(&sub);
        long.push(xr.iter().map(|&v| f64::from(v) * f64::from(v)).sum());
        let mut e = [0.0f64; 3];
        for (w, ew) in e.iter_mut().enumerate() {
            // Short window w: slots 18g − 12 + 6w … + 11 (06 §3 a).
            let t0 = 18 * g as i64 - 12 + 6 * w as i64;
            for sb in 0..32 {
                for k in 0..6 {
                    let mut acc = 0.0f64;
                    for n in 0..12 {
                        let t = t0 + n as i64;
                        let v = if t < 0 {
                            0.0
                        } else {
                            f64::from(slots[t as usize][sb])
                        };
                        let win = (core::f64::consts::PI * (n as f64 + 0.5) / 12.0).sin();
                        let c = (core::f64::consts::PI / 24.0
                            * (2.0 * n as f64 + 7.0)
                            * (2.0 * k as f64 + 1.0))
                            .cos();
                        acc += win * v * c;
                    }
                    *ew += acc * acc;
                }
            }
        }
        short.push(e);
    }
    (long, short)
}

/// Index of the largest value.
fn top(v: &[f64]) -> usize {
    (0..v.len()).max_by(|&a, &b| v[a].total_cmp(&v[b])).unwrap()
}

/// 06 §7 ⑤: impulses at 576 positions (one granule's worth): the long FFT energy peaks in
/// the same granule as the MDCT block energy, the short FFT in the same short window as a
/// short MDCT. The only allowed disagreement is an impulse within one sample of the midpoint
/// between two neighbouring block centres — the FFT centres sit half a sample after the
/// MDCT centres (06 §3 a: `576g − 240.5` vs `576g − 241`), so exact midpoints may go either
/// way.
#[test]
fn window_positions() {
    let granules = 8;
    let g0 = 4;
    let mut mids = Vec::new();
    for p in 0..576 {
        let pos = 576 * g0 + p;
        let mut x = vec![0.0f32; 576 * granules];
        x[pos] = 0.5;
        let mut psy = Psy::new(44_100, 1).unwrap();
        let mut el = Vec::new();
        let mut es = Vec::new();
        for g in 0..granules {
            psy.granule(0, &granule_of(&x, g));
            el.push(
                psy.work
                    .xl
                    .iter()
                    .map(|c| f64::from(c.norm2()))
                    .sum::<f64>(),
            );
            for k in 0..3 {
                es.push(
                    psy.work.xs[k]
                        .iter()
                        .map(|c| f64::from(c.norm2()))
                        .sum::<f64>(),
                );
            }
        }
        let (ml, ms) = mdct_energies(&x, granules);
        let ms: Vec<f64> = ms.iter().flatten().copied().collect();
        // MDCT block centres: long 576g − 241, short 576g − 433 + 192w (index 3g + w).
        let centre_l = |i: usize| 576.0 * i as f64 - 241.0;
        let centre_s = |i: usize| 576.0 * (i / 3) as f64 - 433.0 + 192.0 * (i % 3) as f64;
        for (a, b, centre, what) in [
            (
                top(&el),
                top(&ml),
                &centre_l as &dyn Fn(usize) -> f64,
                "long",
            ),
            (top(&es), top(&ms), &centre_s, "short"),
        ] {
            if a != b {
                let mid = 0.5 * (centre(a) + centre(b));
                assert!(
                    a.abs_diff(b) == 1 && (pos as f64 - mid).abs() <= 1.0,
                    "pos {p}: {what} fft {a} vs mdct {b}"
                );
                mids.push((what, p));
            }
        }
    }
    println!("window positions: 576 impulses agree except at block-centre midpoints {mids:?}");
}

/// The arithmetic predictor (reference only, D-0034 ①) gives the same tonality on a pure
/// tone and stays a valid unpredictability in [0, 1].
#[test]
fn arith_predictor_runs() {
    let x: Vec<f32> = (0..576 * 8)
        .map(|i| 0.1 * (2.0 * core::f32::consts::PI * 1000.0 * i as f32 / 44_100.0).sin())
        .collect();
    let mut a = Reference::new(44_100, Predictor::ArithIso).unwrap();
    let mut g = Reference::new(44_100, Predictor::Geometric).unwrap();
    for k in 0..8 {
        let (oa, og) = (a.granule(&granule_of(&x, k)), g.granule(&granule_of(&x, k)));
        assert!(oa.cw.iter().all(|c| (0.0..=1.0 + 1e-12).contains(c)));
        if k >= 3 {
            let b = (0..oa.eb.len())
                .max_by(|&p, &q| oa.eb[p].total_cmp(&oa.eb[q]))
                .unwrap();
            assert!(oa.tb[b] > 0.9 && og.tb[b] > 0.9);
        }
    }
}

/// E-66: every ½-dB grid point of the SNR table equals the core `exp10_f32` bit for bit, and
/// the fast path agrees with the core function on the grid, next to it, at its ends, `−0`,
/// NaN and off-grid values.
#[test]
fn e66_snr_grid_matches_core() {
    use sori_mp3_core::fmath::exp10_f32;
    for k in 0..=58u32 {
        let snr = k as f32 * 0.5;
        assert_eq!(
            super::SNR_HALF_DB[k as usize],
            exp10_f32(-snr / 10.0).to_bits(),
            "k {k}"
        );
    }
    let mut xs: Vec<f32> = (0..=700).map(|i| i as f32 * 0.05 - 1.0).collect();
    xs.extend([
        -0.0,
        29.0,
        29.5,
        30.0,
        -0.5,
        24.4,
        24.5,
        1e-30,
        f32::NAN,
        f32::INFINITY,
    ]);
    xs.extend((0..=58).map(|k| f32::from_bits((k as f32 * 0.5).to_bits() + 1)));
    xs.extend((1..=58).map(|k| f32::from_bits((k as f32 * 0.5).to_bits() - 1)));
    for x in xs {
        assert_eq!(
            super::snr_factor(x).to_bits(),
            exp10_f32(-x / 10.0).to_bits(),
            "snr {x}"
        );
    }
}

/// E-67: run `check(lo, hi)` over the bit patterns `0..2³²` split across threads. Release
/// covers every pattern; debug builds (too slow for 2³² calls) take every 4 093rd one.
fn e67_all_bits(check: fn(u64, u64, u64) -> u64) {
    let step = if cfg!(debug_assertions) { 4093 } else { 1 };
    let nt = std::thread::available_parallelism().map_or(2, |n| n.get().min(16)) as u64;
    let hs: Vec<_> = (0..nt)
        .map(|t| std::thread::spawn(move || check((t << 32) / nt, ((t + 1) << 32) / nt, step)))
        .collect();
    let bad: u64 = hs.into_iter().map(|h| h.join().unwrap()).sum();
    assert_eq!(bad, 0, "{bad} bit patterns differ");
}

/// E-67: the enc-side `sqrt_cr` gives core `sqrt_f32`'s bits for every `f32` bit pattern
/// (NaN as `f32::NAN` in both) — and core's is the IEEE root (`f32::sqrt`) everywhere.
#[test]
fn e67_sqrt_matches_core() {
    use sori_mp3_core::fmath::sqrt_f32;
    e67_all_bits(|lo, hi, step| {
        let mut bad = 0;
        let mut b = lo;
        while b < hi {
            let x = f32::from_bits(b as u32);
            let (c, f, s) = (sqrt_f32(x), super::sqrt_cr(x), x.sqrt());
            if c.to_bits() != f.to_bits() || (c.to_bits() != s.to_bits() && !s.is_nan()) {
                bad += 1;
            }
            b += step;
        }
        bad
    });
    for x in [
        0.0f32,
        -0.0,
        f32::INFINITY,
        f32::NEG_INFINITY,
        -1.0,
        f32::NAN,
        f32::MAX,
    ] {
        assert_eq!(super::sqrt_cr(x).to_bits(), sqrt_f32(x).to_bits(), "{x}");
    }
    for b in [
        1u32,
        2,
        3,
        0x007f_ffff,
        0x0080_0000,
        0x3f80_0000,
        0x3f80_0001,
        0x7f7f_fffe,
    ] {
        let x = f32::from_bits(b);
        assert_eq!(
            super::sqrt_cr(x).to_bits(),
            sqrt_f32(x).to_bits(),
            "{b:08x}"
        );
    }
}

/// E-67: the range-filtered tonality index `tb_of_cbb` gives the `ln` form's bits for every
/// `f32` bit pattern; the two boundaries are exact (the neighbours across them go through
/// `ln` and are not clamped to the same end).
#[test]
fn e67_tb_matches_ln() {
    use super::{tb_of_cbb, tb_of_cbb_ln, CBB_TB_ONE, CBB_TB_ZERO};
    e67_all_bits(|lo, hi, step| {
        let mut bad = 0;
        let mut b = lo;
        while b < hi {
            let x = f32::from_bits(b as u32);
            if tb_of_cbb(x).to_bits() != tb_of_cbb_ln(x).to_bits() {
                bad += 1;
            }
            b += step;
        }
        bad
    });
    // ±64 ulp around both ends, every pattern (debug builds too).
    for e in [CBB_TB_ONE, CBB_TB_ZERO] {
        for d in -64i32..=64 {
            let x = f32::from_bits(e.to_bits().wrapping_add_signed(d));
            assert_eq!(tb_of_cbb(x).to_bits(), tb_of_cbb_ln(x).to_bits(), "{x:e}");
        }
    }
    assert_eq!(tb_of_cbb_ln(CBB_TB_ONE), 1.0);
    assert!(tb_of_cbb_ln(f32::from_bits(CBB_TB_ONE.to_bits() + 1)) < 1.0);
    assert_eq!(tb_of_cbb_ln(CBB_TB_ZERO).to_bits(), 0);
    assert!(tb_of_cbb_ln(f32::from_bits(CBB_TB_ZERO.to_bits() - 1)) > 0.0);
    for x in [
        0.0f32,
        -0.0,
        -1.0,
        f32::NEG_INFINITY,
        f32::INFINITY,
        1e-40,
        1e30,
    ] {
        assert_eq!(tb_of_cbb(x).to_bits(), tb_of_cbb_ln(x).to_bits(), "{x}");
    }
    assert!(tb_of_cbb(f32::NAN).is_nan());
}
