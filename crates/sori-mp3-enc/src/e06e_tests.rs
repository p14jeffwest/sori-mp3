//! Task E-06e: `ms_mask_mono = ReassignGated { tau_db }` — the granule gate of 12 §2.3.1.1
//! (S-35, D-0166 ①). Tests 12 §9.1 ⑨ (gate unit, mirrors `docs/design/tables/
//! verify_ms_gate.py` check 1–3 and 5) and ⑩ (bytes: L = R → `Reassign`, wide stereo →
//! `Off`), plus the report branches for `e06c_report`/`e06d_report`.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::uninlined_format_args,
    clippy::many_single_char_names
)]

extern crate std;
use std::vec::Vec;

use sori_mp3_core::BlockType;

use crate::hull::{HullGg1, HullWiden, QuantSearch};
use crate::rate::{reorder_short, Analysed, Layout};
use crate::stereo::{self, gate_passes, MsMaskMono, MsStereo, MsThreshold};
use crate::stream::{Encoder, EncoderConfig, Feature, InfoTagMode};
use crate::EncodeError;

/// Deterministic generator (64-bit LCG + Box–Muller), test-only.
struct Rng(u64);

impl Rng {
    fn uniform(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    }

    fn gauss(&mut self) -> f64 {
        let (u, v) = (self.uniform(), self.uniform());
        (-2.0 * u.ln()).sqrt() * (2.0 * core::f64::consts::PI * v).cos()
    }

    /// 1/f-ish random MDCT granule (the script's `spectrum`).
    fn spectrum(&mut self) -> [f32; 576] {
        core::array::from_fn(|k| (self.gauss() / (1.0 + k as f64 / 8.0)) as f32)
    }
}

/// The table cases of 12 §2.3.1.1 (`verify_ms_gate.py` `make_cases`/`EXPECTED`): name,
/// `(L, R)` maker and the gate at `τ_dB` 20/30/40 (`None` = splits granule by granule).
type Maker = fn(&mut Rng) -> ([f32; 576], [f32; 576]);

fn noise(r: &mut Rng, x: &[f32; 576], rel_db: f64) -> [f32; 576] {
    let n: Vec<f64> = (0..576)
        .map(|k| r.gauss() / (1.0 + k as f64 / 8.0))
        .collect();
    let ex: f64 = x.iter().map(|&v| f64::from(v).powi(2)).sum();
    let en: f64 = n.iter().map(|v| v * v).sum();
    let a = (ex / en * 10f64.powf(rel_db / 10.0)).sqrt();
    core::array::from_fn(|k| (f64::from(x[k]) + n[k] * a) as f32)
}

fn corr(r: &mut Rng, rho: f64) -> ([f32; 576], [f32; 576]) {
    let (a, b) = (r.spectrum(), r.spectrum());
    let c = (1.0 - rho * rho).sqrt();
    (
        a,
        core::array::from_fn(|k| (rho * f64::from(a[k]) + c * f64::from(b[k])) as f32),
    )
}

fn cases() -> [(&'static str, Maker, [Option<bool>; 3]); 9] {
    let t = Some(true);
    let f = Some(false);
    [
        (
            "L = R",
            |r| {
                let x = r.spectrum();
                (x, x)
            },
            [t, t, t],
        ),
        (
            "n -40",
            |r| {
                let x = r.spectrum();
                (x, noise(r, &x, -40.0))
            },
            [t, t, t],
        ),
        (
            "n -30",
            |r| {
                let x = r.spectrum();
                (x, noise(r, &x, -30.0))
            },
            [t, t, f],
        ),
        (
            "n -20",
            |r| {
                let x = r.spectrum();
                (x, noise(r, &x, -20.0))
            },
            [t, f, f],
        ),
        (
            "0.95 L",
            |r| {
                let x = r.spectrum();
                (x, x.map(|v| (0.95 * f64::from(v)) as f32))
            },
            [t, t, f],
        ),
        (
            "0.8 L",
            |r| {
                let x = r.spectrum();
                (x, x.map(|v| (0.8 * f64::from(v)) as f32))
            },
            [f, f, f],
        ),
        ("rho 0.99", |r| corr(r, 0.99), [None, f, f]),
        ("rho 0.9", |r| corr(r, 0.9), [f, f, f]),
        ("independent", |r| corr(r, 0.0), [f, f, f]),
    ]
}

/// `(E_M, E_S)` band energies of one granule as the encoder takes them (`band_mask` →
/// `Analysed::energy`, Huffman order) for the long (row 0 = 44.1 kHz) or short layout.
fn energies(l: &[f32; 576], r: &[f32; 576], bt: BlockType) -> ([f32; 39], [f32; 39]) {
    let (m, s) = stereo::ms_forward(l, r);
    let lay = Layout::new(0, bt, [0; 3]);
    let h = |x: &[f32; 576]| {
        if bt == BlockType::Short {
            reorder_short(x, 0)
        } else {
            *x
        }
    };
    (
        Analysed::with_layout(&h(&m), lay).energy,
        Analysed::with_layout(&h(&s), lay).energy,
    )
}

fn inv_tau(tau_db: u8) -> f64 {
    MsMaskMono::ReassignGated { tau_db }.gate_inv_tau().unwrap()
}

/// 12 §9.1 ⑨: the table's synthetic inputs × `τ_dB` 20/30/40 decide as the table (and as
/// `verify_ms_gate.py` check 1) in every one of 300 granules, long and short alike
/// (check 3); L = R gives S exactly 0 and passes at every `τ_dB` (check 2); silence passes.
#[test]
fn e06e_gate_table() {
    let mut rng = Rng(0x0e06e);
    for (name, mk, exp) in cases() {
        let mut split = 0;
        for _ in 0..300 {
            let (l, r) = mk(&mut rng);
            let (em, es) = energies(&l, &r, BlockType::Normal);
            let (sm, ss) = energies(&l, &r, BlockType::Short);
            for (i, t) in [20u8, 30, 40].into_iter().enumerate() {
                let d = gate_passes(&em, &es, inv_tau(t));
                assert_eq!(
                    d,
                    gate_passes(&sm, &ss, inv_tau(t)),
                    "{name} τ {t}: long ≠ short"
                );
                match exp[i] {
                    Some(e) => assert_eq!(d, e, "{name} τ {t}"),
                    None => split += usize::from(d),
                }
            }
            if name == "L = R" {
                assert!(es.iter().all(|&v| v == 0.0), "L = R: S ≠ 0");
                for t in [10u8, 20, 30, 40, 50, 60] {
                    assert!(gate_passes(&em, &es, inv_tau(t)));
                }
            }
        }
        if exp[0].is_none() {
            std::println!("{name}: τ 20 passes {split}/300 granules");
            assert!(split > 0 && split < 300, "{name}: τ 20 does not split");
        }
    }
    let z = [0f32; 39];
    assert!([10u8, 20, 30, 40, 50, 60]
        .into_iter()
        .all(|t| gate_passes(&z, &z, inv_tau(t))));
    // Equality passes; one ulp more S fails.
    assert!(gate_passes(&[1000.0], &[1.0], 1e3));
    assert!(!gate_passes(&[1000.0], &[1.000_001], 1e3));
}

/// 12 §9.1 ⑨: `τ_dB ∉ {10, 20, …, 60}` → `Unsupported(MsGateRange)`; in range accepted;
/// `j1_mld` refuses `ReassignGated` exactly as it refuses `Off` (⑩ ③).
#[test]
fn e06e_gate_range() {
    for t in [0u8, 5, 15, 25, 70, 255] {
        let mut c = EncoderConfig::cbr(44_100, 2, 128).with_output_rate(crate::RateSelect::Input);
        c.overrides.ms_mask_mono = MsMaskMono::ReassignGated { tau_db: t };
        assert_eq!(
            Encoder::new(c).err(),
            Some(EncodeError::Unsupported(Feature::MsGateRange)),
            "τ {t}"
        );
    }
    for t in [10u8, 20, 30, 40, 50, 60] {
        let mut c = EncoderConfig::cbr(44_100, 2, 128).with_output_rate(crate::RateSelect::Input);
        c.overrides.ms_mask_mono = MsMaskMono::ReassignGated { tau_db: t };
        assert!(Encoder::new(c).is_ok(), "τ {t}");
    }
    for m in [MsMaskMono::Off, MsMaskMono::ReassignGated { tau_db: 30 }] {
        let mut c = EncoderConfig::cbr(44_100, 2, 128).with_output_rate(crate::RateSelect::Input);
        c.overrides.ms_threshold = MsThreshold::J1Mld;
        c.overrides.ms_mask_mono = m;
        assert_eq!(
            Encoder::new(c).err(),
            Some(EncodeError::Unsupported(Feature::MsJ1Mld))
        );
    }
}

/// `MsHullFine` (T-52 (d₀): `MsHull + Hull`, `hull_gg1 = Search`, `FineAtZero`) with mask
/// rule `m`.
fn cfg_fine(fs: u32, kbps: u16, m: MsMaskMono) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, 2, kbps).with_output_rate(crate::RateSelect::Input);
    c.overrides.quant_search = QuantSearch::Hull;
    c.overrides.hull_gg1 = HullGg1::Search;
    c.overrides.ms_stereo = MsStereo::MsHull;
    c.overrides.hull_widen = HullWiden::FineAtZero;
    c.overrides.ms_mask_mono = m;
    c.info_tag = InfoTagMode::Placeholder;
    c
}

/// Encode; returns the stream and the gate's (passed, evaluated) granules.
fn encode(c: EncoderConfig, pcm: &[f32]) -> (Vec<u8>, (u32, u32)) {
    crate::e06d_tests::GATE.with(|g| g.set((0, 0)));
    let mut e = Encoder::new(c).unwrap();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    let mut out = Vec::new();
    e.drain_into(&mut out);
    (out, crate::e06d_tests::GATE.with(core::cell::Cell::get))
}

/// Interleaved stereo, 0.6 s: `l(n)`, `r(n)` from one generator.
fn stereo(fs: u32, mut f: impl FnMut(usize) -> (f32, f32)) -> Vec<f32> {
    (0..fs as usize * 3 / 5)
        .flat_map(|n| {
            let (a, b) = f(n);
            [a, b]
        })
        .collect()
}

/// 12 §9.1 ⑩ ① L = R sine and white noise (44.1/48 kHz, CBR 96/128, `MsHullFine`):
/// `ReassignGated { 30 }` is byte-identical to `Reassign` (every granule passes);
/// ② wide stereo (independent L, R and ρ = 0.9): byte-identical to `Off` (= (d₀), every
/// granule fails — masks `min_lr`, no ties).
#[test]
fn e06e_gate_bytes() {
    let gated = MsMaskMono::ReassignGated { tau_db: 30 };
    for fs in [44_100u32, 48_000] {
        let w = 2.0 * core::f64::consts::PI / f64::from(fs);
        let mut rng = Rng(u64::from(fs));
        let sine = stereo(fs, |n| {
            let v =
                (0.3 * (w * 440.0 * n as f64).sin() + 0.1 * (w * 3_150.0 * n as f64).sin()) as f32;
            (v, v)
        });
        let white = stereo(fs, |_| {
            let v = (0.1 * rng.gauss()) as f32;
            (v, v)
        });
        let indep = stereo(fs, |_| {
            ((0.1 * rng.gauss()) as f32, (0.1 * rng.gauss()) as f32)
        });
        let rho = stereo(fs, |_| {
            let (a, b) = (rng.gauss(), rng.gauss());
            (
                (0.1 * a) as f32,
                (0.1 * (0.9 * a + 0.435_889_894 * b)) as f32,
            )
        });
        for kbps in [96u16, 128] {
            for (name, x) in [("sine", &sine), ("white", &white)] {
                let (g, (p, n)) = encode(cfg_fine(fs, kbps, gated), x);
                let (d, _) = encode(cfg_fine(fs, kbps, MsMaskMono::Reassign), x);
                assert!(n > 0 && p == n, "{fs} {kbps} {name}: gate {p}/{n}");
                assert!(g == d, "{fs} {kbps} {name}: ReassignGated{{30}} ≠ Reassign");
            }
            for (name, x) in [("independent", &indep), ("rho 0.9", &rho)] {
                let (g, (p, n)) = encode(cfg_fine(fs, kbps, gated), x);
                let (d0, _) = encode(cfg_fine(fs, kbps, MsMaskMono::Off), x);
                let (d, _) = encode(cfg_fine(fs, kbps, MsMaskMono::Reassign), x);
                assert!(n > 0 && p == 0, "{fs} {kbps} {name}: gate {p}/{n}");
                assert!(g == d0, "{fs} {kbps} {name}: ReassignGated{{30}} ≠ Off");
                std::println!(
                    "{fs} {kbps} {name}: Reassign {} Off",
                    if d == d0 { "=" } else { "≠" }
                );
            }
        }
    }
}
