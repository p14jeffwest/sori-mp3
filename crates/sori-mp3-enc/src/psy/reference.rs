//! Slow `f64` reference of the psychoacoustic model (design 06 §6.1; `reference` feature
//! and tests only): direct O(N²) DFT, dense N×N spreading, `std` math, both predictors
//! (`geometric` = the encoder's, `arith_iso` = the original text's polar extrapolation,
//! D-0034 ①). Every intermediate value is returned so the fast path can be checked step by
//! step (06 §6.3).

// Short names follow the formulas of design 06 §3.
#![allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::too_many_lines,
    clippy::needless_range_loop
)]

extern crate std;

use alloc::vec;
use alloc::vec::Vec;

use super::tables::{RateTables, Sfb};
use super::{CONV1, CONV2, HIST, LONG_N, NMT, RPELEV, RPELEV2, SHORT_N, TMN};

/// Unpredictability predictor (06 §3 c, §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Predictor {
    /// `X̂ = X₁²·conj(X₂)/|X₂|²` (base, D-0034 ①).
    Geometric,
    /// `r̂ = 2r₁ − r₂`, `φ̂ = 2φ₁ − φ₂` (11172-3 D.2.4 c).
    ArithIso,
}

/// `(re, im)`.
pub type C64 = (f64, f64);

/// Every intermediate value of one granule/channel.
#[derive(Debug, Clone, Default)]
pub struct RefOut {
    /// Long spectrum (513).
    pub xl: Vec<C64>,
    /// Short spectra (3 × 129).
    pub xs: [Vec<C64>; 3],
    /// Unpredictability per long line.
    pub cw: Vec<f64>,
    /// Partition energy.
    pub eb: Vec<f64>,
    /// Weighted unpredictability.
    pub cb: Vec<f64>,
    /// Spread energy.
    pub ecb: Vec<f64>,
    /// Spread unpredictability.
    pub ct: Vec<f64>,
    /// Tonality index.
    pub tb: Vec<f64>,
    /// SNR dB.
    pub snr: Vec<f64>,
    /// Threshold before the rise limit.
    pub nbb: Vec<f64>,
    /// Threshold.
    pub thr: Vec<f64>,
    /// Long sfb energy / threshold / ratio (21).
    pub en_l: Vec<f64>,
    /// See `en_l`.
    pub thm_l: Vec<f64>,
    /// See `en_l`.
    pub ratio_l: Vec<f64>,
    /// Short partition energy per window.
    pub eb_s: [Vec<f64>; 3],
    /// Short spread energy per window.
    pub ecb_s: [Vec<f64>; 3],
    /// Short threshold per window.
    pub thr_s: [Vec<f64>; 3],
    /// Short sfb energy / threshold / ratio per window (12).
    pub en_s: [Vec<f64>; 3],
    /// See `en_s`.
    pub thm_s: [Vec<f64>; 3],
    /// See `en_s`.
    pub ratio_s: [Vec<f64>; 3],
    /// Perceptual entropy.
    pub pe: f64,
    /// `Σ |lines·ln(thr/(eb+1))|` (scale for comparing `pe`).
    pub pe_abs: f64,
}

/// `sprdngf` with `std` math (06 §3 e).
pub fn sprdngf(i: f64, j: f64, lsf: bool) -> f64 {
    let (up, down) = if lsf { (1.0, 1.5) } else { (1.5, 3.0) };
    let tmpx = if j >= i { up * (j - i) } else { down * (j - i) };
    let t = tmpx - 0.5;
    let x = 8.0 * (t * t - 2.0 * t).min(0.0);
    let u = tmpx + 0.474;
    let tmpy = 15.811_389 + 7.5 * u - 17.5 * (1.0 + u * u).sqrt();
    if tmpy < -100.0 {
        return 0.0;
    }
    let v = 10f64.powf((x + tmpy) / 10.0);
    if v > 1e-6 {
        v
    } else {
        0.0
    }
}

/// The reference model of one channel.
#[derive(Debug, Clone)]
pub struct Reference {
    t: &'static RateTables,
    pred: Predictor,
    hist: Vec<f64>,
    l1: Vec<C64>,
    l2: Vec<C64>,
    s2: Vec<C64>,
    nbb1: Vec<f64>,
    nbb2: Vec<f64>,
}

#[allow(clippy::cast_precision_loss)]
fn dft(x: &[f64]) -> Vec<C64> {
    let n = x.len();
    (0..=n / 2)
        .map(|k| {
            let (mut re, mut im) = (0.0, 0.0);
            for (i, &v) in x.iter().enumerate() {
                let a = core::f64::consts::PI * ((2 * k * i) % (2 * n)) as f64 / n as f64;
                re += v * a.cos();
                im -= v * a.sin();
            }
            (re, im)
        })
        .collect()
}

#[allow(clippy::cast_precision_loss)]
fn window(n: usize) -> Vec<f64> {
    (0..n)
        .map(|i| {
            (0.5 - 0.5 * (core::f64::consts::PI * (2 * i + 1) as f64 / n as f64).cos()) * 32768.0
                / n as f64
        })
        .collect()
}

fn norm(z: C64) -> f64 {
    (z.0 * z.0 + z.1 * z.1).sqrt()
}

fn spread(parts: &[super::tables::Part], e: &[f64], lsf: bool) -> (Vec<f64>, Vec<f64>) {
    let n = parts.len();
    let mut out = vec![0.0; n];
    let mut rn = vec![0.0; n];
    for b in 0..n {
        let j = f64::from(parts[b].bval);
        let (mut acc, mut sum) = (0.0, 0.0);
        for bb in 0..n {
            let s = sprdngf(f64::from(parts[bb].bval), j, lsf);
            acc += e[bb] * s;
            sum += s;
        }
        out[b] = acc;
        rn[b] = 1.0 / sum;
    }
    (out, rn)
}

fn to_sfb(sfb: &[Sfb], eb: &[f64], thr: &[f64]) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
    let g = |v: &[f64], i: usize| v.get(i).copied().unwrap_or(0.0);
    let mut en = Vec::new();
    let mut thm = Vec::new();
    let mut r = Vec::new();
    for m in sfb {
        let (bu, bo) = (usize::from(m.bu), usize::from(m.bo));
        let f = |v: &[f64]| {
            let mut a = f64::from(m.w1) * v[bu];
            for b in bu + 1..bo {
                a += g(v, b);
            }
            a + f64::from(m.w2) * g(v, bo)
        };
        let (e, t) = (f(eb), f(thr));
        en.push(e);
        thm.push(t);
        r.push(if e == 0.0 { 0.0 } else { t / e });
    }
    (en, thm, r)
}

impl Reference {
    /// Reference model for `rate` with `pred`.
    pub fn new(rate: u32, pred: Predictor) -> Option<Self> {
        let t = super::tables::for_rate(rate)?;
        Some(Self {
            t,
            pred,
            hist: vec![0.0; HIST],
            l1: vec![(0.0, 0.0); LONG_N / 2 + 1],
            l2: vec![(0.0, 0.0); LONG_N / 2 + 1],
            s2: vec![(0.0, 0.0); SHORT_N / 2 + 1],
            nbb1: vec![f64::INFINITY; t.long.len()],
            nbb2: vec![f64::INFINITY; t.long.len()],
        })
    }

    fn unpred(&self, x: C64, x1: C64, x2: C64) -> f64 {
        match self.pred {
            Predictor::Geometric => {
                let m2 = x2.0 * x2.0 + x2.1 * x2.1;
                let h = if m2 == 0.0 {
                    (0.0, 0.0)
                } else {
                    let a = (x1.0 * x1.0 - x1.1 * x1.1, 2.0 * x1.0 * x1.1);
                    (
                        (a.0 * x2.0 + a.1 * x2.1) / m2,
                        (a.1 * x2.0 - a.0 * x2.1) / m2,
                    )
                };
                let den = norm(x) + norm(h);
                if den == 0.0 {
                    0.0
                } else {
                    norm((x.0 - h.0, x.1 - h.1)) / den
                }
            }
            Predictor::ArithIso => {
                let (r, f) = (norm(x), x.1.atan2(x.0));
                let rh = 2.0 * norm(x1) - norm(x2);
                let fh = 2.0 * x1.1.atan2(x1.0) - x2.1.atan2(x2.0);
                let den = r + rh.abs();
                if den == 0.0 {
                    0.0
                } else {
                    let dr = r * f.cos() - rh * fh.cos();
                    let di = r * f.sin() - rh * fh.sin();
                    (dr * dr + di * di).sqrt() / den
                }
            }
        }
    }

    /// Analyse the next 576 samples (`f32` input as the encoder sees it).
    pub fn granule(&mut self, x: &[f32; 576]) -> RefOut {
        let t = self.t;
        self.hist.copy_within(576.., 0);
        for (h, &v) in self.hist[HIST - 576..].iter_mut().zip(x) {
            *h = f64::from(v);
        }
        let wl = window(LONG_N);
        let ws = window(SHORT_N);
        let buf: Vec<f64> = (0..LONG_N).map(|n| self.hist[n] * wl[n]).collect();
        let mut o = RefOut {
            xl: dft(&buf),
            ..RefOut::default()
        };
        for k in 0..3 {
            let off = 192 + 192 * k;
            let b: Vec<f64> = (0..SHORT_N).map(|n| self.hist[off + n] * ws[n]).collect();
            o.xs[k] = dft(&b);
        }
        let mut cw = vec![0.0; LONG_N / 2 + 1];
        for (k, c) in cw.iter_mut().enumerate().take(6) {
            *c = self.unpred(o.xl[k], self.l1[k], self.l2[k]);
        }
        let mut cs = [0.0; 52];
        for (k, c) in cs.iter_mut().enumerate().skip(2) {
            *c = self.unpred(o.xs[1][k], o.xs[0][k], self.s2[k]);
        }
        for (k, c) in cw.iter_mut().enumerate() {
            if (6..206).contains(&k) {
                *c = cs[(k + 2) / 4];
            } else if k >= 206 {
                *c = 0.4;
            }
        }
        self.l2 = core::mem::replace(&mut self.l1, o.xl.clone());
        self.s2.clone_from(&o.xs[2]);
        let nl = t.long.len();
        let (mut eb, mut cb) = (vec![0.0; nl], vec![0.0; nl]);
        let mut line = 0;
        for (b, p) in t.long.iter().enumerate() {
            for k in line..line + usize::from(p.lines) {
                let r2 = o.xl[k].0 * o.xl[k].0 + o.xl[k].1 * o.xl[k].1;
                eb[b] += r2;
                cb[b] += cw[k] * r2;
            }
            line += usize::from(p.lines);
        }
        let (ecb, rnorm) = spread(t.long, &eb, t.lsf);
        let (ct, _) = spread(t.long, &cb, t.lsf);
        let (mut tb, mut snr, mut nbb, mut thr) =
            (vec![0.0; nl], vec![0.0; nl], vec![0.0; nl], vec![0.0; nl]);
        for (b, p) in t.long.iter().enumerate() {
            tb[b] = if ecb[b] == 0.0 {
                0.0
            } else if ct[b] <= 0.0 {
                1.0
            } else {
                (f64::from(CONV1) + f64::from(CONV2) * (ct[b] / ecb[b]).ln()).clamp(0.0, 1.0)
            };
            snr[b] =
                f64::from(p.minval).max(tb[b] * f64::from(TMN) + (1.0 - tb[b]) * f64::from(NMT));
            nbb[b] = ecb[b] * rnorm[b] * 10f64.powf(-snr[b] / 10.0);
            let lim = nbb[b]
                .min(f64::from(RPELEV) * self.nbb1[b])
                .min(f64::from(RPELEV2) * self.nbb2[b]);
            thr[b] = f64::from(p.qthr).max(lim);
        }
        self.nbb2 = core::mem::replace(&mut self.nbb1, nbb.clone());
        let (mut pe, mut pe_abs) = (0.0, 0.0);
        for (b, p) in t.long.iter().enumerate() {
            let term = f64::from(p.lines) * (thr[b] / (eb[b] + 1.0)).ln();
            pe -= term;
            pe_abs += term.abs();
        }
        (o.en_l, o.thm_l, o.ratio_l) = to_sfb(t.long_sfb, &eb, &thr);
        for k in 0..3 {
            let ns = t.short.len();
            let mut e = vec![0.0; ns];
            let mut line = 0;
            for (b, p) in t.short.iter().enumerate() {
                for z in &o.xs[k][line..line + usize::from(p.lines)] {
                    e[b] += z.0 * z.0 + z.1 * z.1;
                }
                line += usize::from(p.lines);
            }
            let (ec, rn) = spread(t.short, &e, t.lsf);
            let th: Vec<f64> = t
                .short
                .iter()
                .enumerate()
                .map(|(b, p)| {
                    let f = if t.lsf {
                        f64::from(p.snr)
                    } else {
                        10f64.powf(f64::from(p.snr) / 10.0)
                    };
                    f64::from(p.qthr).max(ec[b] * rn[b] * f)
                })
                .collect();
            (o.en_s[k], o.thm_s[k], o.ratio_s[k]) = to_sfb(t.short_sfb, &e, &th);
            o.eb_s[k] = e;
            o.ecb_s[k] = ec;
            o.thr_s[k] = th;
        }
        o.cw = cw;
        o.eb = eb;
        o.cb = cb;
        o.ecb = ecb;
        o.ct = ct;
        o.tb = tb;
        o.snr = snr;
        o.nbb = nbb;
        o.thr = thr;
        o.pe = pe;
        o.pe_abs = pe_abs;
        o
    }
}
