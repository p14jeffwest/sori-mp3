//! S-57 (design 11 §2.6.11): the C29 tonal guard — engineering-sample tests.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]

extern crate std;

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::e07a_tests::{cfg, decode, run};
use crate::psy::fft::Cplx;
use crate::psy::sfm_db;
use crate::{
    EncodeError, Encoder, EncoderConfig, Feature, HfBand, HfTonalGuard, Overrides, PreGateHf,
    PsyModel, TonalWin,
};

const HF15: PreGateHf = PreGateHf {
    band: HfBand::Above6k,
    db: 15,
};

fn c29(kbps: u16, f: impl Fn(&mut Overrides)) -> EncoderConfig {
    c29_at(44_100, kbps, f)
}

fn c29_at(fs: u32, kbps: u16, f: impl Fn(&mut Overrides)) -> EncoderConfig {
    cfg(fs, 2, kbps, |o: &mut Overrides| {
        o.attack_pre_gate_db = Some(15);
        o.attack_pre_gate_hf = Some(HF15);
        f(o);
    })
}

/// The handed-off ES arm `tm` (`sfm-min:9/12`, 11 §2.6.11).
const TS: HfTonalGuard = HfTonalGuard::Tonal {
    win: TonalWin::Min,
    sfm_db: 9,
    share_db: 12,
};

/// A loud low tone with, every ~0.3 s, either a short high-passed noise burst (a hi-hat
/// stand-in, R-28 §1.3) or — `tonal` — three quiet sines in 7–10 kHz that switch on within
/// ~1 ms and last 0.15 s (a brass brightening stand-in: a tonal high band with a small
/// share of the post window).
fn hf_events(n: usize, fs: u32, seed: u64, tonal: bool) -> Vec<f32> {
    let mut rng = Rng(seed);
    let w = 2.0 * core::f32::consts::PI / fs as f32;
    let mut x: Vec<f32> = (0..n)
        .map(|i| {
            // a quiet broadband floor (−60 dB): without one the long window's empty high band
            // is the bass's leakage skirt, sloped, which the flatness reads as tonal
            0.5 * (w * 110.0 * i as f32).sin()
                + 0.2 * (w * 220.0 * i as f32).sin()
                + 0.0005 * rng.gauss()
        })
        .collect();
    let step = (fs as usize * 3) / 10;
    let mut t = step / 2;
    while t + 64 < n {
        if tonal {
            let len = (fs as usize * 15 / 100).min(n - t);
            for k in 0..len {
                let ramp = (k as f32 / 40.0).min(1.0);
                let i = (t + k) as f32;
                x[t + k] += 0.012
                    * ramp
                    * ((w * 7000.0 * i).sin() + (w * 8150.0 * i).sin() + (w * 9300.0 * i).sin());
            }
        } else {
            // a white-noise burst, first-differenced (high-passed): flat across 6–16 kHz
            let mut prev = 0.0f32;
            for k in 0..96 {
                let v = rng.gauss();
                x[t + k] += 0.1 * (v - prev) * (-(k as f32) / 32.0).exp();
                prev = v;
            }
        }
        t += step + (rng.next() % 500) as usize;
    }
    let mut out = Vec::with_capacity(2 * n);
    for v in x {
        out.push(v);
        out.push(v);
    }
    out
}

fn shorts(c: EncoderConfig, pcm: &[f32]) -> (Vec<u8>, usize, u32) {
    let (mp3, mut enc) = run(c, pcm, None);
    let n = enc.frame_log.iter().filter(|r| r.short).count();
    let g = enc.coder_mut().hf_guarded;
    (mp3, n, g)
}

/// `sfm_db`: a flat spectrum is 0 dB, a Rayleigh-like noise near `−10·log₁₀ e^γ ≈ −2.5`
/// dB, a few lines among empty ones near the −60 dB floor's share, silence 0 (flat).
#[test]
fn s57_sfm() {
    let c = |re: f32| Cplx { re, im: 0.0 };
    let flat: Vec<Cplx> = (0..64).map(|_| c(1.0)).collect();
    assert!(sfm_db(&flat).abs() < 1e-4);
    assert!(sfm_db(&[c(0.0); 32]).abs() < f32::EPSILON);
    let mut rng = Rng(0x5701);
    let noise: Vec<Cplx> = (0..4096)
        .map(|_| Cplx {
            re: rng.gauss(),
            im: rng.gauss(),
        })
        .collect();
    let v = sfm_db(&noise);
    assert!((v + 2.5).abs() < 0.3, "noise {v}");
    let lines: Vec<Cplx> = (0..64)
        .map(|k| c(if k % 16 == 0 { 1.0 } else { 0.0 }))
        .collect();
    let v = sfm_db(&lines);
    assert!(v < -40.0, "lines {v}");
}

/// The guard off is today's bytes; `Drop` is C29 off; each arm decodes and is deterministic.
/// On high-band noise clicks the tonal guard drops nothing (the bytes of C29 alone); on
/// tonal high-band onsets it drops the leg and the SHORT frames fall towards C29 off.
#[test]
fn s57_bytes() {
    assert_eq!(Overrides::default().attack_hf_tonal_guard, None);
    let fs = 44_100;
    let at = |tonal: bool| hf_events(fs as usize * 3, fs, 0x5702, tonal);
    for tonal in [false, true] {
        let pcm = at(tonal);
        let (base, n_base, _) = shorts(c29(128, |_| {}), &pcm);
        let (none, ..) = shorts(c29(128, |o| o.attack_hf_tonal_guard = None), &pcm);
        assert_eq!(none, base);
        let (off, n_off, _) = shorts(cfg(fs, 2, 128, |o| o.attack_pre_gate_db = Some(15)), &pcm);
        let (drop, ..) = shorts(
            c29(128, |o| o.attack_hf_tonal_guard = Some(HfTonalGuard::Drop)),
            &pcm,
        );
        assert_eq!(drop, off, "Drop = C29 off");
        let (ts, n_ts, g) = shorts(c29(128, |o| o.attack_hf_tonal_guard = Some(TS)), &pcm);
        assert_eq!(
            ts,
            run(c29(128, |o| o.attack_hf_tonal_guard = Some(TS)), &pcm, None).0
        );
        let _ = decode(&ts);
        if tonal {
            assert!(
                n_base > n_off,
                "C29 adds SHORT on tonal onsets: {n_base} {n_off}"
            );
            assert!(g > 0 && n_ts < n_base, "guard {g}: {n_ts} vs {n_base}");
        } else {
            assert!(n_base > n_off, "C29 catches the clicks: {n_base} {n_off}");
            assert_eq!((g, &ts), (0, &base), "clicks are flat");
        }
    }
}

/// Refused: no C29, values outside 11 §2.6.11, a flatness guard on the fast model.
#[test]
fn s57_ranges() {
    let refused = |c: EncoderConfig| {
        matches!(
            Encoder::new(c),
            Err(EncodeError::Unsupported(Feature::HfTonalGuard))
        )
    };
    assert!(refused(cfg(44_100, 2, 128, |o| {
        o.attack_pre_gate_db = Some(15);
        o.attack_hf_tonal_guard = Some(TS);
    })));
    for (sfm_db, share_db) in [(0u8, 0u8), (5, 0), (9, 10), (18, 12)] {
        let g = HfTonalGuard::Tonal {
            win: TonalWin::Long,
            sfm_db,
            share_db,
        };
        assert!(refused(c29(128, |o| o.attack_hf_tonal_guard = Some(g))));
    }
    for d in [0u8, 9, 20] {
        assert!(refused(c29(128, |o| o.attack_hf_tonal_guard =
            Some(HfTonalGuard::Share(d)))));
    }
    assert!(refused(c29(128, |o| {
        o.psy_model = PsyModel::Fast;
        o.attack_hf_tonal_guard = Some(TS);
    })));
    for g in [TS, HfTonalGuard::Share(15), HfTonalGuard::Drop] {
        assert!(Encoder::new(c29(128, |o| o.attack_hf_tonal_guard = Some(g))).is_ok());
    }
}

/// Probe (not a check): the high-band flatness of every detector output whose (b2) passes
/// on the high-band leg only, on the PCM files in `S57_PCM` (stereo 44.1 kHz f32le).
#[test]
#[ignore = "diagnostic: needs S57_PCM"]
fn s57_probe() {
    let Ok(dir) = std::env::var("S57_PCM") else {
        return;
    };
    let t = 10f32.powf(1.5);
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    paths.sort();
    for p in paths {
        let b = std::fs::read(&p).unwrap();
        let pcm: Vec<f32> = b
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        let g = Some(HfTonalGuard::Tonal {
            win: TonalWin::Long,
            sfm_db: 15,
            share_db: 0,
        });
        let fs = std::env::var("S57_FS").map_or(44_100, |v| v.parse().unwrap());
        let (_, mut enc) = run(c29_at(fs, 128, |o| o.attack_hf_tonal_guard = g), &pcm, None);
        let co = enc.coder_mut();
        let pr = &co.hf_probe;
        let bl = &co.blocks;
        let db = |x: f32| 10.0 * x.max(1e-30).log10();
        if std::env::var("S57_EV").is_ok() {
            for (gi, a, s) in pr {
                if a.gate_post > 0.0 && !a.pre_gate_passes(t) && a.pre_gate_hf_passes(t) {
                    let bt = bl.get(*gi as usize).map(|b| std::format!("{b:?}"));
                    std::println!(
                        "  ev g{gi} {:?} rho {:.1} rho_hf {:.1} r {:.1} hfshare {:.1} sfm {:.1} {:.1} on {:?}",
                        bt,
                        db(a.gate_post / a.gate_pre),
                        db(a.gate_post_hf / a.gate_pre_hf),
                        db(a.r),
                        db(a.gate_post_hf / a.gate_post),
                        s[0],
                        s[1],
                        a.onset
                    );
                }
            }
        }
        let mut hf: [Vec<f32>; 2] = [Vec::new(), Vec::new()];
        let mut full: [Vec<f32>; 2] = [Vec::new(), Vec::new()];
        for (_, a, s) in pr {
            if a.gate_post <= 0.0 {
                continue;
            }
            let f = a.pre_gate_passes(t);
            let h = a.pre_gate_hf_passes(t);
            for w in 0..2 {
                if f {
                    full[w].push(s[w]);
                } else if h {
                    hf[w].push(s[w]);
                }
            }
        }
        let q = |v: &mut Vec<f32>| -> std::string::String {
            if v.is_empty() {
                return "-".into();
            }
            v.sort_by(f32::total_cmp);
            let at = |r: f32| v[((v.len() - 1) as f32 * r) as usize];
            std::format!(
                "{:.1}/{:.1}/{:.1}/{:.1}/{:.1}",
                at(0.1),
                at(0.25),
                at(0.5),
                at(0.75),
                at(0.9)
            )
        };
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        let (nh, nf) = (hf[0].len(), full[0].len());
        std::println!(
            "{name}\thf-only {nh}\tL {}\tS {}\tfull {nf}\tL {}\tS {}",
            q(&mut hf[0]),
            q(&mut hf[1]),
            q(&mut full[0]),
            q(&mut full[1])
        );
    }
}
