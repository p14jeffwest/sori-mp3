//! S-56 (design 16 §1.3.1): the bound on how far `pred_mdct` loosens the mid band —
//! engineering-sample tests.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::float_cmp
)]

extern crate std;

use alloc::vec::Vec;

use crate::analysis::Analysis;
use crate::e04_tests::Rng;
use crate::e07a_tests::{cfg, decode, run};
use crate::psy::flags::{PmCap, PsyFlags, Tonality, PM_CAP_HI_HZ, PM_CAP_LO_HZ};
use crate::psy::{pm_cap_range, tables, Psy};
use crate::{EncodeError, Encoder, EncoderConfig, Feature, Overrides, PsyModel};

/// A sung vowel: 25 harmonics of a 220 Hz voice with 5 Hz vibrato and a slow swell, over a
/// quiet noise floor.
fn voice(n: usize, fs: u32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut ph = 0.0f64;
    (0..n)
        .map(|t| {
            let s = t as f64 / f64::from(fs);
            let f0 = 220.0 * (1.0 + 0.012 * (2.0 * core::f64::consts::PI * 5.0 * s).sin());
            ph += 2.0 * core::f64::consts::PI * f0 / f64::from(fs);
            let env = 0.6 + 0.4 * (2.0 * core::f64::consts::PI * 0.7 * s).sin();
            let mut v = 0.0f64;
            for k in 1..=25 {
                v += (0.25 / f64::from(k)) * (f64::from(k) * ph).sin();
            }
            (env * v) as f32 + 0.002 * rng.gauss()
        })
        .collect()
}

/// Per modelled granule: `tb` and `snr` of every long partition.
type Trace = Vec<(Vec<f32>, Vec<f32>)>;

/// The reference model over mono `x` with the base tonality, `pred_mdct`, or `pred_mdct`
/// with `cap` (one granule late — the MDST estimate).
fn trace(fs: u32, x: &[f32], pred: bool, cap: Option<PmCap>) -> Trace {
    let mut a = Analysis::new();
    let mut p = Psy::new(fs, 1).unwrap();
    if pred {
        assert!(p.set_flags(PsyFlags {
            tonality: Some(Tonality::PredMdct),
            ..PsyFlags::BASE
        }));
    }
    if let Some(c) = cap {
        assert!(p.set_pm_cap(c));
    }
    let lag = p.lag();
    let grans = x.len() / 576;
    let mut out = Vec::new();
    for g in 0..grans + lag {
        let pcm: [f32; 576] = core::array::from_fn(|i| x.get(576 * g + i).copied().unwrap_or(0.0));
        let mut sub = [[0.0f32; 32]; 18];
        for (t, s) in sub.iter_mut().enumerate() {
            let slot: [f32; 32] = core::array::from_fn(|j| pcm[32 * t + j]);
            *s = a.slot(&slot);
        }
        if lag == 0 {
            let _ = p.granule(0, &pcm);
        } else {
            p.push(0, g as u64, &sub, &pcm);
            if g == 0 {
                continue;
            }
            let _ = p.granule_lagged(0, g as u64 - 1);
        }
        out.push((p.work.tb.clone(), p.work.snr.clone()));
    }
    assert_eq!(out.len(), grans);
    out
}

/// The band: every partition of `lo..hi` has its line centre in [600, 3500) Hz and its
/// neighbours do not; at 44.1 kHz it spans long sfb 4–12, at 32 kHz sfb 5–13, at 48 kHz sfb 3–12 (the T-95 loss bands, `baseline-quality.md` §3.81).
#[test]
fn s56_band() {
    for (fs, sfb_lo, sfb_hi) in [
        (44_100u32, 4usize, 12usize),
        (32_000, 5, 13),
        (48_000, 3, 12),
    ] {
        let t = tables::for_rate(fs).unwrap();
        let (lo, hi) = pm_cap_range(t);
        let mut start = Vec::new();
        let mut s = 0u32;
        for p in t.long {
            start.push(s);
            s += u32::from(p.lines);
        }
        let hz = |b: usize| {
            f64::from(2 * start[b] + u32::from(t.long[b].lines) - 1) * f64::from(fs) / 2048.0
        };
        let inside = |b: usize| (f64::from(PM_CAP_LO_HZ)..f64::from(PM_CAP_HI_HZ)).contains(&hz(b));
        assert!(lo < hi, "{fs}");
        assert!((lo..hi).all(inside), "{fs}");
        assert!(!inside(lo - 1) && !inside(hi), "{fs}");
        // sfb of the band edges: the sfb whose partition span holds lo / hi − 1.
        // (an edge partition shared by two sfbs counts for the one inside the band)
        let holds = |m: &tables::Sfb, b: usize| usize::from(m.bu) <= b && b <= usize::from(m.bo);
        let first = t.long_sfb.iter().rposition(|m| holds(m, lo)).unwrap();
        let last = t.long_sfb.iter().position(|m| holds(m, hi - 1)).unwrap();
        std::println!(
            "{fs}: partitions {lo}..{hi} ({:.0}–{:.0} Hz), sfb {first}–{last}",
            hz(lo),
            hz(hi - 1),
        );
        assert_eq!((first, last), (sfb_lo, sfb_hi), "{fs}");
    }
}

/// The model: outside the band the capped run equals `pred_mdct`; inside, (a) `tb =
/// max(tb_P, tb_N − δ)` and (b) `snr = max(snr_P, snr_N − κ)` exactly; on the voice the cap
/// binds somewhere and never loosens.
#[test]
fn s56_model() {
    for fs in [44_100u32, 32_000] {
        let x = voice(fs as usize * 2, fs, 0x5601);
        let (lo, hi) = pm_cap_range(tables::for_rate(fs).unwrap());
        let base = trace(fs, &x, false, None);
        let pred = trace(fs, &x, true, None);
        for cap in [
            PmCap::TbFloor(1),
            PmCap::TbFloor(2),
            PmCap::NoiseCap(1),
            PmCap::NoiseCap(3),
        ] {
            let capped = trace(fs, &x, true, Some(cap));
            let mut bound = 0usize;
            for ((n, p), c) in base.iter().zip(&pred).zip(&capped) {
                for b in 0..p.0.len() {
                    if !(lo..hi).contains(&b) {
                        assert_eq!((c.0[b], c.1[b]), (p.0[b], p.1[b]), "{fs} {cap:?} {b}");
                        continue;
                    }
                    match cap {
                        PmCap::TbFloor(d) => {
                            assert_eq!(c.0[b], p.0[b].max(n.0[b] - f32::from(d) / 10.0));
                        }
                        PmCap::NoiseCap(k) => {
                            assert_eq!(c.0[b], p.0[b]);
                            assert_eq!(c.1[b], p.1[b].max(n.1[b] - f32::from(k)));
                        }
                    }
                    assert!(c.1[b] >= p.1[b], "the cap only tightens");
                    bound += usize::from(c.1[b] > p.1[b]);
                }
            }
            std::println!("{fs} {cap:?}: bound in {bound} partition-granules");
            assert!(bound > 0, "{fs} {cap:?}");
        }
    }
}

fn c96(f: impl Fn(&mut Overrides)) -> EncoderConfig {
    cfg(44_100, 1, 96, |o: &mut Overrides| {
        o.tonality = Some(Tonality::PredMdct);
        f(o);
    })
}

/// Off is the `pred_mdct` bytes; each cap changes them, decodes and is deterministic.
#[test]
fn s56_bytes() {
    assert_eq!(Overrides::default().pm_cap, None);
    let fs = 44_100;
    let pcm = voice(fs as usize * 2, fs, 0x5602);
    let p = run(c96(|_| {}), &pcm, None).0;
    assert_eq!(run(c96(|o| o.pm_cap = None), &pcm, None).0, p);
    for cap in [
        PmCap::TbFloor(1),
        PmCap::TbFloor(2),
        PmCap::NoiseCap(1),
        PmCap::NoiseCap(3),
    ] {
        let a = run(c96(|o| o.pm_cap = Some(cap)), &pcm, None).0;
        assert_ne!(a, p, "{cap:?}");
        assert_eq!(
            a,
            run(c96(|o| o.pm_cap = Some(cap)), &pcm, None).0,
            "deterministic"
        );
        let _ = decode(&a);
    }
}

/// Refused: values off the ES arms, another tonality, the fast model.
#[test]
fn s56_ranges() {
    let refused = |c: EncoderConfig| {
        matches!(
            Encoder::new(c),
            Err(EncodeError::Unsupported(Feature::PmCap))
        )
    };
    for cap in [
        PmCap::TbFloor(0),
        PmCap::TbFloor(3),
        PmCap::NoiseCap(0),
        PmCap::NoiseCap(2),
    ] {
        assert!(refused(c96(|o| o.pm_cap = Some(cap))), "{cap:?}");
    }
    let cap = Some(PmCap::TbFloor(1));
    assert!(refused(cfg(44_100, 1, 96, |o| o.pm_cap = cap)));
    assert!(refused(c96(|o| {
        o.tonality = Some(Tonality::SfmMdct(crate::TonalityMap::Flatness));
        o.pm_cap = cap;
    })));
    assert!(refused(c96(|o| {
        o.psy_model = PsyModel::Fast;
        o.pm_cap = cap;
    })));
    assert!(Encoder::new(c96(|o| o.pm_cap = cap)).is_ok());
}
