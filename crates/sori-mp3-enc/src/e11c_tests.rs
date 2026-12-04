//! E-11c (design 17 §3, §10.7, D-0264 ⑤·D-0270 ③): the calibrated VBR table (T-103) and
//! ABR — the slow log-λ integral on the default gain path.

extern crate std;

use std::vec::Vec;

use crate::outer::ShortReservoirDraw;
use crate::stereo::GainMsSplit;
use crate::{Encoder, EncoderConfig, RateMode};

/// Deterministic noise in `[-1, 1)` (LCG, tests only).
struct Lcg(u32);

impl Lcg {
    #[allow(clippy::cast_precision_loss)]
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) as f32 / 8_388_608.0 - 1.0
    }
}

/// Section of the synthetic ABR stream (17 §3.2 script 4's shape): seconds and kind.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    /// Tones over a moderate noise floor, slowly modulated (music-like, steady).
    Steady,
    /// Digital silence.
    Silence,
    /// Loud, dense broadband noise with clicks (the "loud" section).
    Loud,
}

/// Stereo or mono PCM of `parts` at `fs` (interleaved).
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
pub(crate) fn abr_signal(fs: u32, nch: usize, parts: &[(Part, f32)]) -> Vec<f32> {
    let mut out = Vec::new();
    let mut rng = Lcg(0x5EED_1234);
    let mut t0 = 0usize;
    let fsf = fs as f32;
    let tones = [
        (220.0f32, 0.12f32),
        (330.0, 0.08),
        (523.3, 0.06),
        (1_244.5, 0.03),
        (3_100.0, 0.015),
        (7_000.0, 0.006),
    ];
    let mut lp = [0f32; 2];
    for &(part, secs) in parts {
        let n = (secs * fsf) as usize;
        for i in 0..n {
            let t = (t0 + i) as f32 / fsf;
            for (c, lpc) in lp.iter_mut().enumerate().take(nch) {
                let v = match part {
                    Part::Silence => 0.0,
                    Part::Steady => {
                        let env = 0.7 + 0.3 * (core::f32::consts::TAU * 0.23 * t).sin();
                        let mut s = 0.0;
                        for (k, &(f, a)) in tones.iter().enumerate() {
                            let ph = core::f32::consts::TAU * f * t + (k + c) as f32;
                            s += a * ph.sin();
                        }
                        // Pink-ish noise floor (one-pole low pass of white noise).
                        *lpc = 0.9 * *lpc + 0.1 * rng.next();
                        env * (s + 0.05 * *lpc + 0.004 * rng.next())
                    }
                    Part::Loud => {
                        let click = if (t0 + i) % (fs as usize / 7) < 40 {
                            0.5
                        } else {
                            0.0
                        };
                        0.35 * rng.next() + click * rng.next()
                    }
                };
                out.push(v);
            }
        }
        t0 += n;
    }
    out
}

/// ABR `kbps` with the E-11c control and fills: E-42's 96·192 segment defaults (inheritance
/// and w4) are switched out — `e42_tests` covers them.
fn abr(fs: u32, nch: u8, kbps: u16) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, 128);
    c.mode = RateMode::Abr { kbps };
    c.overrides.no_abr_inherit = true;
    c.overrides.no_abr_w4 = true;
    // E-50: ABR 128·160 = T-146 `d2`; this file pins the E-11c path.
    c.overrides.no_abr_d2_128_160 = true;
    // E-62: and without ABR 128's M/S correlation rule.
    c.overrides.no_abr_ms_corr = true;
    c
}

/// One ABR run: the encoder after flush and its output.
fn run(c: EncoderConfig, x: &[f32]) -> (Encoder, Vec<u8>) {
    let mut e = Encoder::new(c).unwrap();
    let mut out = Vec::new();
    e.push(x).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    if let Some(t) = e.info_frame() {
        out[..t.len()].copy_from_slice(t);
    }
    (e, out)
}

/// kbps of frames `a..b` of the log (stream rate `fs`, `spf` samples per frame).
#[allow(clippy::cast_precision_loss)]
fn kbps(e: &Encoder, a: usize, b: usize, fs: u32, spf: u32) -> f64 {
    let log = e.abr_log();
    let b = b.min(log.len());
    let bytes: u64 = log[a..b].iter().map(|r| u64::from(r.len)).sum();
    bytes as f64 * 8.0 * f64::from(fs) / ((b - a) as f64 * f64::from(spf) * 1000.0)
}

/// σ/μ of `λ = 2^{L/1024}` over the VBR frames `a..b`.
#[allow(clippy::cast_precision_loss)]
fn lambda_cv(enc: &Encoder, from: usize, to: usize) -> f64 {
    let lambda: Vec<f64> = enc.abr_log()[from..to]
        .iter()
        .filter_map(|rec| rec.l)
        .map(|l| (f64::from(l) / 1024.0).exp2())
        .collect();
    let count = lambda.len() as f64;
    let mu = lambda.iter().sum::<f64>() / count;
    let var = lambda.iter().map(|v| (v - mu) * (v - mu)).sum::<f64>() / count;
    var.sqrt() / mu
}

/// Frame index of second `t` at stream rate `fs`.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn frame_at(t: f32, fs: u32, spf: u32) -> usize {
    (f64::from(t) * f64::from(fs) / f64::from(spf)) as usize
}

/// The 17 §8 ③ (X18) stream: steady 40 s, silence 15 s, loud 20 s, steady 45 s.
const X18: [(Part, f32); 4] = [
    (Part::Steady, 40.0),
    (Part::Silence, 15.0),
    (Part::Loud, 20.0),
    (Part::Steady, 45.0),
];

/// 17 §8 ③ (X18) on the synthetic 2-minute stream, targets 64/96/128/192 (44.1 kHz stereo
/// — LSF, 32 kHz, 44.1, 44.1): active-frame mean within 2 % of the target, `λ` σ/μ ≤ 0.3
/// in each steady section (its first 5 s — two time constants — left out: the λ₀ frames,
/// and the integral paying back the loud section), no clamp. The silence is inactive.
#[test]
fn e11c_x18_abr_control() {
    let x = abr_signal(44_100, 2, &X18);
    for k in [64u16, 96, 128, 192] {
        let (e, _) = run(abr(44_100, 2, k), &x);
        let st = e.stats();
        let (fs, spf) = e.rate_spf();
        let active = f64::from(st.abr_active_bps) / 1000.0;
        let err = active / f64::from(k) - 1.0;
        let cv1 = lambda_cv(&e, frame_at(5.0, fs, spf), frame_at(40.0, fs, spf));
        let cv2 = lambda_cv(&e, frame_at(80.0, fs, spf), frame_at(120.0, fs, spf));
        std::eprintln!(
            "ABR {k}: active {active:.2} ({:+.2} %), file {:.2}, σ/μ {cv1:.3} / {cv2:.3}, L0 {:?}, capped {}",
            100.0 * err,
            f64::from(st.file_bps) / 1000.0,
            e.abr_l0(),
            st.vbr_capped,
        );
        assert!(err.abs() <= 0.02, "{k}: active mean {active:.2}");
        assert!(cv1 <= 0.3 && cv2 <= 0.3, "{k}: λ σ/μ {cv1:.3} {cv2:.3}");
        assert_eq!(st.abr_clamped, 0, "{k}: clamped");
        // The silence (40–55 s) is inactive and below the file mean.
        let log = e.abr_log();
        let (a, b) = (frame_at(41.0, fs, spf), frame_at(54.0, fs, spf));
        assert!(log[a..b].iter().all(|r| !r.active), "{k}: silence active");
        assert!(
            st.file_bps < st.abr_active_bps,
            "{k}: file mean ≥ active mean"
        );
    }
}

/// 17 §3.3: no wind-up — after 30 s of silence the first 2 s of music are within ±25 % of
/// the target (inactive frames do not enter the integral).
#[test]
fn e11c_no_windup_after_silence() {
    let x = abr_signal(
        44_100,
        2,
        &[
            (Part::Steady, 20.0),
            (Part::Silence, 30.0),
            (Part::Steady, 20.0),
        ],
    );
    for k in [64u16, 128] {
        let (e, _) = run(abr(44_100, 2, k), &x);
        let (fs, spf) = e.rate_spf();
        let after = kbps(
            &e,
            frame_at(50.0, fs, spf),
            frame_at(52.0, fs, spf),
            fs,
            spf,
        );
        std::eprintln!("ABR {k}: first 2 s after silence {after:.1}");
        assert!(
            (after / f64::from(k) - 1.0).abs() <= 0.25,
            "{k}: {after:.1} after silence"
        );
        assert_eq!(e.stats().abr_clamped, 0);
    }
}

/// The λ₀ frames (17 §3.4, §10.7): the first 8 frames are CBR at the smallest table
/// bitrate ≥ the target, then `L_0` is set and the frames vary; an all-silent start keeps
/// the CBR frames until music comes.
// E-56: the default rate table resamples (feature `resample`).
#[cfg(feature = "resample")]
#[test]
fn e11c_lambda0_frames() {
    let x = abr_signal(44_100, 2, &[(Part::Steady, 4.0)]);
    let (e, mp3) = run(abr(44_100, 2, 100), &x);
    let log = e.abr_log();
    assert!(log[..8].iter().all(|r| r.l.is_none()), "λ₀ frames are CBR");
    assert!(log[8..].iter().all(|r| r.l.is_some()));
    assert!(e.abr_l0().is_some());
    // 100 → the 96 segment's 32 kHz stream; i_cbr = 112 kbps = 504 bytes at 32 kHz.
    assert_eq!(e.rate_spf(), (32_000, 1152));
    assert!(log[..8].iter().all(|r| r.len == 504), "{:?}", &log[..8]);
    assert!(log[8..].iter().any(|r| r.len != 504));
    assert!(!mp3.is_empty());
    let x = abr_signal(44_100, 2, &[(Part::Silence, 2.0), (Part::Steady, 2.0)]);
    let (e, _) = run(abr(44_100, 2, 128), &x);
    let log = e.abr_log();
    let first = log.iter().position(|r| r.l.is_some()).unwrap();
    assert!(first > 50, "λ₀ waited for music: {first}");
    assert!(log[..first].iter().filter(|r| r.active).count() >= 1);
}

/// The bundle of `⌊target⌋_tab` (17 §10.1, §10.2): an ABR configuration is the CBR one of
/// its segment key in stream rate, version, band and every tool value, except the two
/// values VBR turns off (r3's draw, S2's split — §10.3) and the header index; 160 and 256
/// keep the caller-mode rows (E-30·E-31 measured CBR only: no C39 + C41, no `CMpA`; E-36:
/// no DH + g0 at 192).
// E-56: the default rate table resamples (feature `resample`).
#[cfg(feature = "resample")]
#[test]
fn e11c_abr_uses_the_segment_bundle() {
    for fs in [44_100u32, 48_000] {
        for (t, seg) in [
            (8u16, 8u16),
            (33, 32),
            (48, 48),
            (64, 64),
            (70, 64),
            (96, 96),
            (100, 96),
            (112, 112),
            (128, 128),
            (150, 128),
            (160, 160),
            (192, 192),
            (224, 224),
            (256, 256),
            (300, 256),
        ] {
            // E-73: CBR 128's M/S correlation row is the caller's CBR mode only (as E-33's
            // values) — compared without it.
            let mut cbr = EncoderConfig::cbr(fs, 2, seg);
            cbr.overrides.no_cbr_ms_corr = true;
            let cbr = cbr.validate().unwrap();
            let got = abr(fs, 2, t).validate().unwrap();
            let mut want = cbr;
            want.short_draw = ShortReservoirDraw::Current;
            want.gain_ms_split = GainMsSplit::Equal;
            if seg == 160 || seg == 192 {
                assert_eq!(want.gg_shift, 4, "CBR {seg} C39");
                want.gg_shift = 0;
                want.psy_flags.ath_shape = crate::AthShape::Table;
            }
            // E-36: ABR 192 keeps the bundle without the caller-mode 192 values (DH above, g0;
            // the rule is CBR's like r3).
            if seg == 192 {
                assert_eq!(want.hf_cap_guard, Some(0), "CBR 192 g0");
                want.hf_cap_guard = None;
            }
            // E-33: ABR 128·150 (key 128) keeps the bundle without the caller-mode 128 values.
            if seg == 128 {
                crate::e33_tests::undo_d33pg(&mut want, &got);
            }
            // E-43: ABR on the 32 kHz 96 key keeps the bundle without T-138 G1a.
            if seg == 96 && want.header.sample_rate_hz() == 32_000 {
                crate::e43_tests::undo_pdg96(&mut want);
            }
            if seg == 256 {
                // E-30's `CMpA` (ATH −12, r3, `MsAlways`) is CBR's; ABR keeps E-29's B4 row.
                let mut g = got;
                g.ms = want.ms;
                g.psy_flags = want.psy_flags;
                g.header = want.header;
                g.abr = None;
                assert_eq!(g, want, "fs {fs} ABR {t}: B4 part of CMpA");
                assert_ne!(got.psy_flags, want.psy_flags, "no ATH −12 for ABR 256");
                continue;
            }
            if cbr.header.version.is_lsf() && cbr.lsf_quant == crate::LsfQuant::Flat {
                // D-0253 ①: the flat quantiser of a DEFAULT LSF row → ABR runs the gain one
                // (α ½, as the ⑧ rows).
                assert_eq!(got.lsf_quant, crate::LsfQuant::Gain, "fs {fs} ABR {t}");
                want.lsf_quant = got.lsf_quant;
                want.quant_shape = got.quant_shape;
            }
            assert_eq!(got.abr, Some(t));
            assert_eq!(got.vbr, None);
            assert_eq!(
                got.header.sample_rate_hz(),
                cbr.header.sample_rate_hz(),
                "fs {fs} ABR {t}"
            );
            let mut g = got;
            g.header.bitrate_index = cbr.header.bitrate_index;
            g.abr = None;
            assert_eq!(g, want, "fs {fs} ABR {t} ≠ CBR {seg}");
        }
    }
    // The named cases of the task: `--abr 96` = the 32 kHz 96 bundle, r3 off.
    let g = abr(44_100, 2, 96).validate().unwrap();
    assert_eq!(g.header.sample_rate_hz(), 32_000);
    assert!(g.attack.pre_gate_hf.is_some(), "C29");
    assert_eq!(g.short_draw, ShortReservoirDraw::Current, "r3 off");
    let g = abr(44_100, 2, 128).validate().unwrap();
    assert_eq!(g.header.sample_rate_hz(), 44_100);
    assert!(g.sf_repr.is_some(), "B4");
    assert_eq!(g.ms, crate::MsStereo::MsAlways);
}
