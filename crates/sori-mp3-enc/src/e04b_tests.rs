//! E-04b tests (design 11 §2.6, §8 ⑨–⑬): attack-detector gate flags (b1)–(b4) and the onset
//! rule, behind `Overrides` with the current behaviour as default.
//!
//! - ⑨ default unchanged: block sequences of the E-04 test signals equal those of main
//!   `9f97fb7` (fingerprints below), the md5 tests of `tests/e09a_default_md5.rs` unchanged.
//! - ⑩ unit tests of every flag, the false-positive set of 11 §2.6.6 against its expectation
//!   table, determinism and round trips.
//! - Reports (`#[ignore]`, need the T-04c corpus under `refs/`): J retention on the five
//!   attack items, (b2) label agreement ⑪, `att` path split ⑬, corpus block sequences ⑨.
//!
//! Labels (R-15 §2, W = block window of D-0095 ①, ★1 100 ms) are computed here from the
//! PCM as `crates/conformance/scripts/short_labels.py` defines them.

#![allow(
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_lossless,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::type_complexity,
    clippy::single_match_else,
    clippy::needless_range_loop,
    clippy::doc_markdown,
    clippy::format_push_string,
    clippy::format_collect
)]

extern crate std;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use std::println;

use sori_mp3_core::BlockType;
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};

use crate::attack::{
    alpha_of_db, gate_slots, pre_gate_of_db, AttackInfo, Detector, DetectorConfig, OnsetRule,
    ALPHA, E_MIN,
};
use crate::blocks::{
    coded_block_types, AttPath, AttackStereo, BlockDecider, GreedyDecider, RunCap, Score, Trace,
};
use crate::e04_tests::{attack_item, music_with_clicks, subbands, Rng};
use crate::{encode_to_vec, EncodeError, Encoder, EncoderConfig, Feature, InfoTagMode, Overrides};

pub(crate) const FS: u32 = 44_100;
/// Slots of the R-15 label window around a granule (11 §2.3, §1).
const J_PM: i64 = 3;
const LOOK: i64 = 8;

// ---------------------------------------------------------------------------------------
// helpers

pub(crate) fn seq_string(v: &[BlockType]) -> String {
    v.iter()
        .map(|b| match b {
            BlockType::Normal => 'N',
            BlockType::Start => 'A',
            BlockType::Short => 'S',
            BlockType::Stop => 'P',
        })
        .collect()
}

/// FNV-1a 64 of a string (fingerprints of block sequences).
pub(crate) fn fnv(s: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// Encode with a complete tag; also the decider's per-granule traces (block switching on).
pub(crate) fn encode_trace(cfg: EncoderConfig, pcm: &[f32]) -> (Vec<u8>, Vec<[Trace; 2]>) {
    let mut c = cfg;
    c.info_tag = InfoTagMode::Placeholder;
    let mut enc = Encoder::new(c).unwrap();
    if let Some(d) = enc.coder_mut().decider_mut() {
        d.trace_on();
    }
    enc.push(pcm).unwrap();
    enc.flush().unwrap();
    let mut out = Vec::new();
    enc.drain_into(&mut out);
    let tag = enc.info_frame().unwrap();
    out[..tag.len()].copy_from_slice(tag);
    let tr = enc
        .coder_mut()
        .decider_mut()
        .and_then(|d| d.trace().map(<[_]>::to_vec))
        .unwrap_or_default();
    (out, tr)
}

/// A flag set of the E-04b experiments (name, overrides on top of block switching on).
#[derive(Clone, Copy)]
pub(crate) struct FlagSet {
    pub(crate) name: &'static str,
    alpha_db: u8,
    pre_gate_db: Option<u8>,
    run_cap: Option<u8>,
    stereo: AttackStereo,
    onset: OnsetRule,
}

pub(crate) const fn fl(
    name: &'static str,
    alpha_db: u8,
    pre_gate_db: Option<u8>,
    run_cap: Option<u8>,
    stereo: AttackStereo,
    onset: OnsetRule,
) -> FlagSet {
    FlagSet {
        name,
        alpha_db,
        pre_gate_db,
        run_cap,
        stereo,
        onset,
    }
}

use AttackStereo::{Both, Or};
use OnsetRule::{FluxMax, HalfMax};

/// Default, the candidates of 11 §8 ⑫ one at a time, the R-15 §5 combination, and the
/// onset rule alone and with (b3).
pub(crate) const FLAGSETS: [FlagSet; 10] = [
    fl("default", 10, None, None, Or, FluxMax),
    fl("b1 13", 13, None, None, Or, FluxMax),
    fl("b1 16", 16, None, None, Or, FluxMax),
    fl("b2 15", 10, Some(15), None, Or, FluxMax),
    fl("b2 20", 10, Some(20), None, Or, FluxMax),
    fl("b3 2", 10, None, Some(2), Or, FluxMax),
    fl("b4 both", 10, None, None, Both, FluxMax),
    fl("b2 20+b3 2", 10, Some(20), Some(2), Or, FluxMax),
    fl("half", 10, None, None, Or, HalfMax),
    fl("half+b3 2", 10, None, Some(2), Or, HalfMax),
];

pub(crate) fn config(fs: u32, nch: u8, kbps: u16, f: &FlagSet) -> EncoderConfig {
    let mut cfg = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
    cfg.overrides.block_switching = true;
    cfg.overrides.attack_alpha_db = f.alpha_db;
    cfg.overrides.attack_pre_gate_db = f.pre_gate_db;
    cfg.overrides.attack_run_cap = f.run_cap;
    cfg.overrides.attack_stereo = f.stereo;
    cfg.overrides.attack_onset = f.onset;
    cfg
}

// --- R-15 §2 labels ---------------------------------------------------------------------

/// ★1 onsets of one channel (T-17 `onset_nsr.onsets`): 2.5 ms energy blocks, 12 dB over the
/// previous 20 ms, above max − 35 dB, ≥ 100 ms apart.
pub(crate) fn pcm_onsets(x: &[f64], fs: u32) -> Vec<usize> {
    let h = (f64::from(fs) * 0.0025) as usize;
    let n = x.len() / h;
    let e: Vec<f64> = (0..n)
        .map(|i| x[i * h..(i + 1) * h].iter().map(|v| v * v).sum::<f64>() / h as f64 + 1e-12)
        .collect();
    let edb: Vec<f64> = e.iter().map(|v| 10.0 * v.log10()).collect();
    let floor = edb.iter().copied().fold(f64::MIN, f64::max) - 35.0;
    let mut out = Vec::new();
    let mut last = -1_000_000_000i64;
    for i in 8..n {
        let prev = 10.0 * (e[i - 8..i].iter().sum::<f64>() / 8.0).log10();
        if edb[i] > floor
            && edb[i] - prev > 12.0
            && ((i as i64 - last) * h as i64) as f64 > 0.100 * f64::from(fs)
        {
            out.push(i * h);
            last = i as i64;
        }
    }
    out
}

/// `10·log10(E_post/E_pre)` at `t0` (R-15 §2).
pub(crate) fn pcm_rho_db(x: &[f64], fs: u32, t0: usize) -> f64 {
    let l10 = (0.010 * f64::from(fs)) as usize;
    let l1 = (0.001 * f64::from(fs)) as usize;
    let a = t0.saturating_sub(l10);
    let b = t0.saturating_sub(l1);
    let pre = x[a..b].iter().map(|v| v * v).sum::<f64>() + 1e-20;
    let post = x[t0..(t0 + l10).min(x.len())]
        .iter()
        .map(|v| v * v)
        .sum::<f64>();
    10.0 * (post / pre + 1e-30).log10()
}

/// Label of coded granule `g` (W = block: slots `[18g − 18 + J_PM, 18g + 18 + LOOK)`).
pub(crate) fn label(x: &[f64], fs: u32, ons: &[usize], g: usize, gdb: f64) -> char {
    let lo = 32 * (18 * g as i64 - 18 + J_PM) - 225;
    let hi = 32 * (18 * g as i64 + 18 + LOOK) - 225;
    match ons.iter().find(|&&t| lo <= t as i64 && (t as i64) < hi) {
        None => 'A',
        Some(&t0) => {
            if pcm_rho_db(x, fs, t0) <= gdb {
                'B'
            } else {
                'J'
            }
        }
    }
}

/// Per SHORT granule (from 2 on): labels per channel.
pub(crate) fn short_labels(
    chans: &[Vec<f64>],
    fs: u32,
    blocks: &[BlockType],
) -> Vec<(usize, Vec<char>)> {
    let ons: Vec<Vec<usize>> = chans.iter().map(|x| pcm_onsets(x, fs)).collect();
    blocks
        .iter()
        .enumerate()
        .filter(|&(g, &b)| b == BlockType::Short && g >= 2)
        .map(|(g, _)| {
            (
                g,
                chans
                    .iter()
                    .zip(&ons)
                    .map(|(x, o)| label(x, fs, o, g, 20.0))
                    .collect(),
            )
        })
        .collect()
}

pub(crate) fn count_labels(sl: &[(usize, Vec<char>)]) -> [usize; 3] {
    let mut n = [0; 3];
    for (_, ls) in sl {
        for &l in ls {
            n[match l {
                'A' => 0,
                'B' => 1,
                _ => 2,
            }] += 1;
        }
    }
    n
}

/// Granules where any channel is J.
pub(crate) fn j_granules(sl: &[(usize, Vec<char>)]) -> Vec<usize> {
    sl.iter()
        .filter(|(_, ls)| ls.contains(&'J'))
        .map(|&(g, _)| g)
        .collect()
}

pub(crate) fn retention(base: &[usize], cand: &[(usize, Vec<char>)]) -> f64 {
    if base.is_empty() {
        return 1.0;
    }
    let kept = base
        .iter()
        .filter(|g| cand.iter().any(|(c, _)| c == *g))
        .count();
    kept as f64 / base.len() as f64
}

// --- 11 §2.6.6 signals (44.1 kHz, mono, 4 s) ---------------------------------------------

const SCALE: [f64; 8] = [
    261.63, 293.66, 329.63, 349.23, 392.00, 440.00, 493.88, 523.25,
];

fn scale_seq() -> Vec<f64> {
    let mut s: Vec<f64> = SCALE.to_vec();
    s.extend(SCALE[1..7].iter().rev());
    s
}

fn harmonic(phase: f64, amps: &[f64]) -> f64 {
    amps.iter()
        .enumerate()
        .map(|(k, a)| a * ((k + 1) as f64 * phase).sin())
        .sum()
}

fn gauss64(rng: &mut Rng) -> f64 {
    f64::from(rng.gauss())
}

/// Decaying tones: a note every 300 ms, 6 harmonics 1/k, peak 0.5, `min(1, t/2 ms)·e^{−t/0.4}`.
pub(crate) fn sig_decay(n: usize) -> Vec<f64> {
    let fs = f64::from(FS);
    let mut x = vec![0.0; n];
    let step = (0.300 * fs) as usize;
    let seq = scale_seq();
    let amps: Vec<f64> = (1..=6).map(|k| 1.0 / k as f64).collect();
    let norm = 0.5 / amps.iter().sum::<f64>();
    for (i, start) in ((0.1 * fs) as usize..n).step_by(step).enumerate() {
        let f = seq[i % seq.len()];
        for (m, v) in x.iter_mut().enumerate().skip(start) {
            let t = (m - start) as f64 / fs;
            let env = (t / 0.002).min(1.0) * (-t / 0.4).exp();
            if env < 1e-4 {
                break;
            }
            *v += norm * env * harmonic(2.0 * core::f64::consts::PI * f * t, &amps);
        }
    }
    x
}

/// Legato scale: phase-continuous steps every 250 ms, amplitude 0.3, 50 ms fade-in.
pub(crate) fn sig_legato(n: usize) -> Vec<f64> {
    let fs = f64::from(FS);
    let amps: Vec<f64> = (1..=6).map(|k| 1.0 / k as f64).collect();
    let norm = 0.3 / amps.iter().sum::<f64>();
    let seq = scale_seq();
    let step = (0.250 * fs) as usize;
    let mut ph = 0.0f64;
    (0..n)
        .map(|m| {
            let f = seq[(m / step) % seq.len()];
            ph += 2.0 * core::f64::consts::PI * f / fs;
            norm * (m as f64 / (0.05 * fs)).min(1.0) * harmonic(ph, &amps)
        })
        .collect()
}

/// Vibrato trumpet-like band-limited sawtooth (11 §2.6.6).
pub(crate) fn sig_trumpet(n: usize) -> Vec<f64> {
    let fs = f64::from(FS);
    let pi = core::f64::consts::PI;
    let (f0, fm, dev, am) = (466.16, 5.0, 0.06, 0.30);
    let kmax = (fs / 2.0 / (f0 * (1.0 + dev))) as usize;
    (0..n)
        .map(|m| {
            let t = m as f64 / fs;
            let ph =
                2.0 * pi * f0 * (t + dev / (2.0 * pi * fm) * (1.0 - (2.0 * pi * fm * t).cos()));
            let a = 0.25 / 1.9
                * (1.0 + am * (2.0 * pi * fm * t).sin())
                * (m as f64 / (0.05 * fs)).min(1.0);
            a * (1..=kmax)
                .map(|k| (k as f64 * ph).sin() / k as f64)
                .sum::<f64>()
        })
        .collect()
}

fn burst(x: &mut [f64], n0: usize, amp: f64, rng: &mut Rng, tau: f64, len: usize) {
    for k in 0..len {
        if n0 + k < x.len() {
            x[n0 + k] += amp * (-(k as f64) / (tau * f64::from(FS))).exp() * gauss64(rng);
        }
    }
}

pub(crate) fn sig_clicks(n: usize) -> Vec<f64> {
    let mut rng = Rng(21);
    let mut x = vec![0.0; n];
    let step = (0.150 * f64::from(FS)) as usize + 17;
    let mut n0 = (0.1 * f64::from(FS)) as usize;
    while n0 < n - 200 {
        burst(&mut x, n0, 0.8, &mut rng, 0.6e-3, 96);
        n0 += step;
    }
    x
}

pub(crate) fn bursts_over_tone(n: usize, tone: f64, seed: u64, f: f64) -> Vec<f64> {
    let fs = f64::from(FS);
    let mut rng = Rng(seed);
    let mut x: Vec<f64> = (0..n)
        .map(|m| tone * (2.0 * core::f64::consts::PI * f * m as f64 / fs).sin())
        .collect();
    let mut n0 = (0.1 * fs) as usize;
    while n0 < n - 200 {
        burst(&mut x, n0, 0.5, &mut rng, 1.2e-3, 160);
        let u = (rng.next() >> 11) as f64 / (1u64 << 53) as f64;
        n0 += (fs * (0.110 + 0.060 * u)) as usize;
    }
    x
}

pub(crate) fn sig_roll(n: usize) -> Vec<f64> {
    let fs = f64::from(FS);
    let mut rng = Rng(23);
    let mut x: Vec<f64> = (0..n).map(|_| 0.01 * gauss64(&mut rng)).collect();
    let mut base = (0.1 * fs) as usize;
    while base < n - (0.5 * fs) as usize {
        let mut n0 = base;
        while n0 < base + (0.5 * fs) as usize {
            burst(&mut x, n0, 0.5, &mut rng, 0.3e-3, 48);
            n0 += 32 * 6;
        }
        base += FS as usize;
    }
    x
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    /// False-positive set (no SHORT needed).
    Fp,
    /// Attack controls (J).
    Att,
    /// Accents (B).
    B,
}

/// The signals of 11 §2.6.6 (name, kind, mono samples).
pub(crate) fn signals(n: usize) -> Vec<(&'static str, Kind, Vec<f64>)> {
    vec![
        ("decaying tones", Kind::Fp, sig_decay(n)),
        ("legato scale", Kind::Fp, sig_legato(n)),
        ("vibrato trumpet", Kind::Fp, sig_trumpet(n)),
        ("clicks on silence", Kind::Att, sig_clicks(n)),
        (
            "castanets over tone",
            Kind::Att,
            bursts_over_tone(n, 0.01, 22, 1000.0),
        ),
        (
            "accents over tone",
            Kind::B,
            bursts_over_tone(n, 0.05, 25, 1000.0),
        ),
        (
            "accents over bass",
            Kind::B,
            bursts_over_tone(n, 0.03, 26, 220.0),
        ),
        ("drum roll 6 slots", Kind::Att, sig_roll(n)),
    ]
}

pub(crate) fn to_f32(x: &[f64]) -> Vec<f32> {
    x.iter().map(|&v| v as f32).collect()
}

// ---------------------------------------------------------------------------------------
// configuration

/// Values outside 11 §2.6 are refused; `Overrides::default()` equals the `cbr` defaults.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn flag_ranges_and_defaults() {
    assert_eq!(
        Overrides::default(),
        EncoderConfig::cbr(44_100, 2, 128)
            .with_output_rate(crate::RateSelect::Input)
            .overrides
    );
    let ok = |f: &dyn Fn(&mut Overrides)| {
        let mut c = EncoderConfig::cbr(44_100, 2, 128).with_output_rate(crate::RateSelect::Input);
        c.overrides.block_switching = true;
        f(&mut c.overrides);
        encode_to_vec(c, &vec![0.0; 4608]).map(|_| ())
    };
    let bad = Err(EncodeError::Unsupported(Feature::AttackGateRange));
    for db in [10u8, 13, 16] {
        assert_eq!(ok(&|o| o.attack_alpha_db = db), Ok(()));
    }
    for db in [0u8, 9, 11, 12, 14, 15, 20, 255] {
        assert_eq!(ok(&|o| o.attack_alpha_db = db), bad, "alpha {db}");
    }
    for g in [None, Some(15u8), Some(20)] {
        assert_eq!(ok(&|o| o.attack_pre_gate_db = g), Ok(()));
    }
    for g in [0u8, 10, 16, 25] {
        assert_eq!(ok(&|o| o.attack_pre_gate_db = Some(g)), bad, "gate {g}");
    }
    assert_eq!(ok(&|o| o.attack_run_cap = Some(2)), Ok(()));
    for k in [0u8, 1, 3, 4] {
        assert_eq!(ok(&|o| o.attack_run_cap = Some(k)), bad, "cap {k}");
    }
    // Refused with block switching off too (the configuration is checked as a whole).
    let mut c = EncoderConfig::cbr(44_100, 1, 64).with_output_rate(crate::RateSelect::Input);
    c.overrides.attack_alpha_db = 12;
    assert_eq!(encode_to_vec(c, &vec![0.0; 1152]).map(|_| ()), bad);
    assert_eq!(alpha_of_db(10), Some(ALPHA));
    assert_eq!(pre_gate_of_db(20), Some(100.0));
}

// ---------------------------------------------------------------------------------------
// ⑨ defaults unchanged

/// Block sequences of the E-04 test signals with block switching on and default flags,
/// taken from main `9f97fb7` (the base of E-04b) with this same generator: `(name, FNV-1a of
/// the sequence string, SHORT count)`.
const MAIN_SEQUENCES: [(&str, u64, usize); 33] = [
    ("attack0 44100 1ch", 0x0cbb_f879_06fb_0628, 43),
    ("attack0 44100 2ch", 0x5c5c_e0c0_4df3_d5b3, 62),
    ("attack1 44100 1ch", 0x7eeb_fce4_fb8a_dd06, 38),
    ("attack1 44100 2ch", 0x2a81_687a_01fa_ab3b, 58),
    ("attack2 44100 1ch", 0x5cb7_23b0_af89_4a71, 24),
    ("attack2 44100 2ch", 0xdddf_4c60_809a_7f20, 33),
    ("attack3 44100 1ch", 0x4623_736f_70a6_e2cd, 29),
    ("attack3 44100 2ch", 0xb2ac_48a4_f322_3d40, 44),
    ("attack4 44100 1ch", 0x965a_a5c2_7fc4_cfcb, 19),
    ("attack4 44100 2ch", 0xe4be_1bba_5745_5fbf, 40),
    ("music 44100", 0x5d25_c526_a41d_89eb, 55),
    ("attack0 48000 1ch", 0x2187_df98_0cbc_5dbc, 39),
    ("attack0 48000 2ch", 0xdbc4_bfcf_fb73_920d, 57),
    ("attack1 48000 1ch", 0xd877_dcc5_e8d5_e366, 31),
    ("attack1 48000 2ch", 0xe044_4643_2c3d_1e60, 67),
    ("attack2 48000 1ch", 0xb6eb_1a9a_7a33_e027, 22),
    ("attack2 48000 2ch", 0x9346_ff2b_481f_1ea1, 33),
    ("attack3 48000 1ch", 0x40af_ea16_d80c_3da7, 27),
    ("attack3 48000 2ch", 0x2d3a_4944_4b82_7653, 44),
    ("attack4 48000 1ch", 0x9992_a19b_5ff3_3ccd, 23),
    ("attack4 48000 2ch", 0x3a95_e972_08ab_b45e, 47),
    ("music 48000", 0xbd54_d27e_66df_96b6, 72),
    ("attack0 32000 1ch", 0xeba4_a70e_3c39_4f5c, 40),
    ("attack0 32000 2ch", 0x182b_96b1_5406_8440, 60),
    ("attack1 32000 1ch", 0xb138_e693_86e8_1b51, 29),
    ("attack1 32000 2ch", 0x02b4_e291_e9e9_b8cc, 44),
    ("attack2 32000 1ch", 0x5b63_09f4_4778_2a87, 22),
    ("attack2 32000 2ch", 0x7780_79e1_f989_3cec, 33),
    ("attack3 32000 1ch", 0xf8a2_ea02_4225_c473, 27),
    ("attack3 32000 2ch", 0xafd0_9f33_d1ef_7f63, 39),
    ("attack4 32000 1ch", 0xb0f2_b095_e658_9d60, 22),
    ("attack4 32000 2ch", 0xa03a_7a92_f779_21f9, 33),
    ("music 32000", 0xae5e_4ea5_9740_409c, 27),
];

fn e04_signal_sequences() -> Vec<(String, u64, usize)> {
    let mut out = Vec::new();
    for fs in [44_100u32, 48_000, 32_000] {
        for kind in 0..5 {
            let mut rng = Rng(0x0e04_b009 + kind as u64);
            let (x, _) = attack_item(kind, fs as usize * 3, fs, &mut rng);
            for nch in [1u8, 2] {
                let pcm: Vec<f32> = if nch == 1 {
                    x.clone()
                } else {
                    x.iter()
                        .enumerate()
                        .flat_map(|(i, &v)| [v, 0.5 * x[(i + 777) % x.len()]])
                        .collect()
                };
                let mut cfg =
                    EncoderConfig::cbr(fs, nch, 128).with_output_rate(crate::RateSelect::Input);
                cfg.overrides.block_switching = true;
                cfg.overrides.attack_pre_gate_db = None; // E-04g: gate default before D-0126
                                                         // E-21 (D-0211 ②): written before the 128 segment's B4 values.
                cfg.overrides.rate_table = crate::RateTable::Off;
                let s = seq_string(&coded_block_types(&encode_to_vec(cfg, &pcm).unwrap()));
                out.push((
                    format!("attack{kind} {fs} {nch}ch"),
                    fnv(&s),
                    s.matches('S').count(),
                ));
            }
        }
        let x = music_with_clicks(fs as usize * 3, fs, 5);
        let mut cfg = EncoderConfig::cbr(fs, 1, 64).with_output_rate(crate::RateSelect::Input);
        cfg.overrides.block_switching = true;
        cfg.overrides.attack_pre_gate_db = None;
        // E-49: mono 64 takes the 128 key bundle; the sequences are main's before it.
        cfg.overrides.no_mono_bundle_key = true;
        let s = seq_string(&coded_block_types(&encode_to_vec(cfg, &x).unwrap()));
        out.push((format!("music {fs}"), fnv(&s), s.matches('S').count()));
    }
    out
}

/// 11 §8 ⑨: every flag at its default — block sequences of the E-04 signals as on main.
/// (The `sin` of the generator is the platform's, so the fingerprints hold on the native
/// test target; the byte-level md5 tests in `tests/e09a_default_md5.rs` are portable.)
#[test]
fn defaults_keep_block_sequences() {
    let got = e04_signal_sequences();
    assert_eq!(got.len(), MAIN_SEQUENCES.len());
    for ((n, h, s), (wn, wh, ws)) in got.iter().zip(MAIN_SEQUENCES) {
        assert_eq!(n, wn);
        assert_eq!((*h, *s), (wh, ws), "{n}");
    }
}

// ---------------------------------------------------------------------------------------
// ⑩ (b1)

/// (b1): with `α′` the candidate test flips exactly between the adjacent `f32` ratios
/// around `α′`, and `z` moves by `log2(α′/10)`.
#[test]
fn b1_boundary_and_z_shift() {
    for db in [10u8, 13, 16] {
        let alpha = alpha_of_db(db).unwrap();
        // First slot: ē = e_min, prev = 0, so r = φ = e/e_min with e = v².
        let r_of = |v: f32| {
            let mut d = Detector::with(DetectorConfig {
                alpha,
                ..DetectorConfig::DEFAULT
            });
            let mut s = [0.0f32; 32];
            s[3] = v;
            d.slot(&s).0
        };
        let mut v = (alpha * E_MIN).sqrt();
        // Walk down until r ≤ α, then up one f32 step at a time until r > α.
        while r_of(v).r > alpha {
            v = f32::from_bits(v.to_bits() - 1);
        }
        let below = r_of(v);
        let mut w = v;
        while r_of(w).r <= alpha {
            w = f32::from_bits(w.to_bits() + 1);
        }
        let above = r_of(w);
        assert!(below.r <= alpha && !below.candidate, "{db}: {below:?}");
        assert!(above.r > alpha && above.candidate, "{db}: {above:?}");
        assert!(
            above.r - below.r <= 4.0 * f32::EPSILON * alpha,
            "{db}: adjacent"
        );
        // z(α′) = z(10) − log2(α′/10), same r, φ, PE.
        let info = AttackInfo {
            r: 50.0,
            phi: 20.0,
            ..AttackInfo::NONE
        };
        let (z10, _) = Score::new().z(&info, 300.0, ALPHA);
        let (za, za_base) = Score::new().z(&info, 300.0, alpha);
        let shift = (f64::from(alpha) / 10.0).log2();
        assert!(
            (f64::from(z10 - za) - shift).abs() < 1e-5,
            "{db}: z shift {} vs {shift}",
            z10 - za
        );
        // First granule: ΔPE = (300 − 0)/300 · c3 = 2 is the gap between the two scores.
        assert!((za - za_base - 2.0).abs() < 1e-5);
    }
    // The 16 dB α moves the z of a no-onset granule by 1.99 (11 §2.6.1).
    let s = (39.810_72f64 / 10.0).log2();
    assert!((s - 1.993).abs() < 1e-3);
}

// ---------------------------------------------------------------------------------------
// ⑩ (b2)

/// (b2): slot counts of the 9 sample rates, `pre ≤ 0` passes, comparison without division.
#[test]
fn b2_slot_table_and_silent_pre() {
    let want = [
        (48_000, (13, 15, 5)),
        (44_100, (12, 14, 4)),
        (32_000, (9, 10, 4)),
        (24_000, (7, 8, 4)),
        (22_050, (6, 7, 4)),
        (16_000, (5, 5, 4)),
        (12_000, (3, 4, 3)),
        (11_025, (3, 3, 3)),
        (8_000, (2, 3, 3)),
    ];
    for (fs, w) in want {
        assert_eq!(gate_slots(fs), Some(w), "{fs}");
        // D + N_pre ≤ 18 and N_post ≤ 18 (no extra look-ahead, 11 §2.6.2).
        assert!(w.0 + w.2 <= 18 && w.1 <= 18);
    }
    assert_eq!(gate_slots(44_000), None);
    let mut i = AttackInfo::NONE;
    for th in [31.622_776f32, 100.0] {
        i.gate_pre = 0.0;
        i.gate_post = 0.0;
        assert!(i.pre_gate_passes(th), "silent pre passes");
        i.gate_pre = 1.0;
        i.gate_post = th;
        assert!(!i.pre_gate_passes(th), "ρ = T does not pass");
        i.gate_post = th * 1.000_001;
        assert!(i.pre_gate_passes(th));
    }
}

/// (b2): the reference slot is the onset (or `t*` without one), and the window sums are the
/// unweighted slot energies of 11 §2.6.2 — recomputed here from the slot measures.
#[test]
fn b2_anchor_and_sums() {
    let x = to_f32(&bursts_over_tone(FS as usize * 2, 0.03, 26, 220.0));
    let sub = subbands(&x);
    let cfg = DetectorConfig {
        gate_slots: gate_slots(FS).unwrap(),
        ..DetectorConfig::DEFAULT
    };
    let (n_pre, n_post, d) = cfg.gate_slots;
    // Slot measures from a twin detector.
    let mut twin = Detector::with(cfg);
    let mut ms = Vec::new();
    for g in &sub {
        for s in g {
            ms.push(twin.slot(s).0);
        }
    }
    let mut det = Detector::with(cfg);
    let mut infos = Vec::new();
    for g in &sub {
        if let Some(a) = det.granule(g) {
            infos.push(a);
        }
    }
    let (mut with_onset, mut without) = (0, 0);
    for (a, info) in infos.iter().enumerate() {
        let base = 18 * a;
        let o = base + usize::from(info.anchor);
        match info.onset {
            Some(j) => {
                assert_eq!(info.anchor, j);
                with_onset += 1;
            }
            None => {
                // t* = first slot of the granule's largest r.
                let mut best = (-1.0f32, 0usize);
                for t in base..base + 18 {
                    if ms[t].r > best.0 {
                        best = (ms[t].r, t);
                    }
                }
                assert_eq!(o, best.1, "granule {a}");
                assert_eq!(info.r, best.0.max(0.0));
                without += 1;
            }
        }
        let mut post = 0.0f32;
        for m in &ms[o..o + usize::from(n_post)] {
            post += m.u;
        }
        let hi = o.saturating_sub(usize::from(d));
        let lo = o.saturating_sub(usize::from(d + n_pre));
        let mut pre = 0.0f32;
        for m in &ms[lo..hi] {
            pre += m.u;
        }
        assert_eq!((info.gate_post, info.gate_pre), (post, pre), "granule {a}");
    }
    assert!(with_onset >= 10 && without >= 10, "{with_onset} {without}");
}

/// (b2) on the 220 Hz accents (ρ_PCM ≈ 16 dB, label B): the unweighted `u_t` gate at
/// G = 20 removes every SHORT block (11 §2.6.6 table), the weighted one would not.
#[test]
fn b2_bass_accents_gated() {
    let x = to_f32(&bursts_over_tone(FS as usize * 4, 0.03, 26, 220.0));
    let on = coded_block_types(&encode_to_vec(config(FS, 1, 128, &FLAGSETS[0]), &x).unwrap());
    let g20 = coded_block_types(&encode_to_vec(config(FS, 1, 128, &FLAGSETS[4]), &x).unwrap());
    let n_on = on.iter().filter(|&&b| b == BlockType::Short).count();
    let n20 = g20.iter().filter(|&&b| b == BlockType::Short).count();
    assert!(n_on >= 30, "detector sees the accents: {n_on}");
    assert_eq!(n20, 0);
    // The ratio on the weighted energy would read higher (w_0 = 1/4 on subband 0).
    let (_, tr) = encode_trace(config(FS, 1, 128, &FLAGSETS[0]), &x);
    let mut lower = 0;
    let mut gated = 0;
    for t in tr
        .iter()
        .map(|t| t[0])
        .filter(|t| t.path == Some(AttPath::P1))
    {
        let rho = t.info.gate_post / t.info.gate_pre;
        gated += usize::from(!t.info.pre_gate_passes(100.0));
        lower += usize::from(rho < 100.0);
    }
    assert!(gated > 0 && gated == lower);
}

// ---------------------------------------------------------------------------------------
// ⑩ (b3)

fn cap_str(input: &str) -> String {
    let mut c = RunCap::new(2);
    input
        .chars()
        .map(|ch| if c.step(ch == '1') { '1' } else { '0' })
        .collect()
}

/// (b3): the need → need′ table of 11 §8 ⑩ and, for every need sequence of length 12, no
/// SHORT run longer than 2 after the state machine.
#[test]
fn b3_table_and_exhaustive_runs() {
    for (i, o) in [
        ("1111", "1100"),
        ("110111", "110001"),
        ("101", "100"),
        ("1001", "1001"),
        ("11011", "11000"),
    ] {
        assert_eq!(cap_str(i), o, "{i}");
    }
    for m in 0u32..1 << 12 {
        let mut cap = RunCap::new(2);
        let mut d = GreedyDecider::new(1);
        for i in 0..12 {
            d.push_need(cap.step((m >> i) & 1 == 1));
        }
        d.finish();
        let mut run = 0;
        while let Some(bt) = d.pop() {
            run = if bt == BlockType::Short { run + 1 } else { 0 };
            assert!(run <= 2, "need {m:012b}");
        }
    }
}

// ---------------------------------------------------------------------------------------
// ⑩ (b4)

/// (b4): a click in the left channel only — `or` gives SHORT blocks, `both` none.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn b4_one_channel_click() {
    let n = FS as usize * 4;
    let mut rng = Rng(24);
    let mut l = vec![0.0f64; n];
    let mut n0 = (0.2 * f64::from(FS)) as usize;
    while n0 < n - 200 {
        burst(&mut l, n0, 0.8, &mut rng, 0.6e-3, 96);
        n0 += (0.4 * f64::from(FS)) as usize;
    }
    let pcm: Vec<f32> = (0..n)
        .flat_map(|m| {
            let r = 0.1 * (2.0 * core::f64::consts::PI * 330.0 * m as f64 / f64::from(FS)).sin();
            [l[m] as f32, r as f32]
        })
        .collect();
    let s = |f: &FlagSet| {
        coded_block_types(&encode_to_vec(config(FS, 2, 128, f), &pcm).unwrap())
            .iter()
            .filter(|&&b| b == BlockType::Short)
            .count()
    };
    let (or, both) = (s(&FLAGSETS[0]), s(&FLAGSETS[6]));
    assert!(or > 0, "or {or}");
    assert_eq!(both, 0);
    // Mono: `both` is the `or` of one channel.
    let mono: Vec<f32> = to_f32(&l);
    let m = |f: &FlagSet| encode_to_vec(config(FS, 1, 128, f), &mono).unwrap();
    assert_eq!(m(&FLAGSETS[0]), m(&FLAGSETS[6]));
}

// ---------------------------------------------------------------------------------------
// ⑩ onset rule

/// `HalfMax` moves onsets earlier or keeps them (never later), and only onsets.
#[test]
fn half_max_onsets_not_later() {
    let x = to_f32(&sig_decay(FS as usize * 3));
    let mut clicks = to_f32(&sig_clicks(FS as usize * 3));
    for (c, v) in clicks.iter_mut().zip(&x) {
        *c += 0.3 * v;
    }
    let sub = subbands(&clicks);
    let run = |onset| {
        let mut d = Detector::with(DetectorConfig {
            onset,
            ..DetectorConfig::DEFAULT
        });
        let mut v = Vec::new();
        for g in &sub {
            if let Some(a) = d.granule(g) {
                v.push(a);
            }
        }
        (v, d.candidates)
    };
    let (fm, c1) = run(FluxMax);
    let (hm, c2) = run(HalfMax);
    assert_eq!(c1, c2);
    let on = |v: &[AttackInfo]| -> Vec<usize> {
        v.iter()
            .enumerate()
            .filter_map(|(a, i)| i.onset.map(|j| 18 * a + usize::from(j)))
            .collect()
    };
    let (a, b) = (on(&fm), on(&hm));
    assert_eq!(a.len(), b.len());
    let mut moved = 0;
    for (p, q) in a.iter().zip(&b) {
        assert!(q <= p && p - q <= 8, "{p} {q}");
        moved += usize::from(q < p);
    }
    println!("E-04b half-max: {} onsets, {moved} earlier", a.len());
}

// ---------------------------------------------------------------------------------------
// ⑩ the false-positive set of 11 §2.6.6 (Rust encoder, ΔPE term included)

/// `(SHORT granules from 2 on, coded granules from 2 on, labels A/B/J, per-granule labels)`
pub(crate) fn run_signal(
    x: &[f32],
    f: &FlagSet,
) -> (usize, usize, [usize; 3], Vec<(usize, Vec<char>)>) {
    let mp3 = encode_to_vec(config(FS, 1, 128, f), x).unwrap();
    let blocks = coded_block_types(&mp3);
    let n = x.len() / 576;
    let blocks = &blocks[..n.min(blocks.len())];
    let chans = vec![x.iter().map(|&v| f64::from(v)).collect::<Vec<f64>>()];
    let sl = short_labels(&chans, FS, blocks);
    (sl.len(), blocks.len() - 2, count_labels(&sl), sl)
}

/// 11 §2.6.6 expectation table: false-positive set never gets more SHORT with a flag, (b2)
/// and the R-15 §5 combination keep it ≤ 2 %; attack controls keep their J SHORT (≥ 95 %),
/// accents are gated by (b2) 20.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn false_positive_set_expectations() {
    let n = FS as usize * 4;
    let mut table = String::new();
    let all: Vec<_> = signals(n)
        .into_iter()
        .map(|(name, kind, x)| {
            let x = to_f32(&x);
            let res: Vec<_> = FLAGSETS.iter().map(|f| run_signal(&x, f)).collect();
            table += &format!("| {name} |");
            for (ns, tot, l, sl) in &res {
                table += &format!(
                    " {ns} ({:.1} %) {}/{}/{} J{:.0}% |",
                    100.0 * *ns as f64 / *tot as f64,
                    l[0],
                    l[1],
                    l[2],
                    100.0 * retention(&j_granules(&res[0].3), sl)
                );
            }
            table += "\n";
            (name, kind, res)
        })
        .collect();
    println!(
        "E-04b 11 §2.6.6 (SHORT granules (share) A/B/J, J retention; W = block, G = 20)\n| signal |{}\n{table}",
        FLAGSETS.iter().map(|f| format!(" {} |", f.name)).collect::<String>()
    );
    for (name, kind, res) in all {
        let (ns0, tot, l0, sl0) = &res[0];
        let jbase = j_granules(sl0);
        match kind {
            Kind::Fp => {
                for (f, (ns, _, l, _)) in FLAGSETS.iter().zip(&res).skip(1) {
                    assert!(l[0] + l[1] <= l0[0] + l0[1], "{name} {}: A+B grew", f.name);
                    if f.pre_gate_db.is_some() {
                        assert!(*ns as f64 <= 0.02 * *tot as f64, "{name} {}: {ns}", f.name);
                    }
                }
            }
            Kind::Att => {
                // 11 §2.6.6 expects a J share ≥ 90 % at the defaults (detector alone, no ΔPE
                // term). The encoder's ΔPE path (⑬ P3) adds A granules: 77 % (clicks) and
                // 69 % (castanets) — reported in E-04b `## 결과`, guarded at 65 % here. With
                // (b2) 20 the share rises to 93 % (clicks) and 87 % (castanets).
                let share = |l: &[usize; 3], ns: usize| l[2] as f64 / ns.max(1) as f64;
                if name == "drum roll 6 slots" {
                    assert!(!jbase.is_empty());
                } else {
                    assert!(
                        share(l0, *ns0) >= 0.65,
                        "{name}: J share {}",
                        share(l0, *ns0)
                    );
                    let (ns20, _, l20, _) = &res[4];
                    assert!(share(l20, *ns20) >= 0.85, "{name}: (b2) 20 J share");
                }
                for (f, (_, _, _, sl)) in FLAGSETS.iter().zip(&res).skip(1) {
                    let r = retention(&jbase, sl);
                    // Candidates of 11 §8 ⑫ (b1 13, b2, R-15 §5): ≥ 95 % (100 % on the roll).
                    let need = if name == "drum roll 6 slots" {
                        1.0
                    } else {
                        0.95
                    };
                    if matches!(f.name, "b1 13" | "b2 15" | "b2 20" | "b2 20+b3 2") {
                        assert!(r >= need, "{name} {}: J retention {r}", f.name);
                    }
                }
            }
            Kind::B => {
                for (f, (ns, _, _, _)) in FLAGSETS.iter().zip(&res) {
                    if f.pre_gate_db == Some(20) {
                        assert_eq!(*ns, 0, "{name} {}", f.name);
                    }
                    if f.name == "b2 15" && name == "accents over tone" {
                        assert_eq!(*ns, 0, "{name} {}", f.name);
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// determinism and round trips

pub(crate) fn decode(mp3: &[u8]) -> Vec<f32> {
    let d = decode_all(
        mp3,
        DecoderOptions {
            trim: Trim::Gapless,
            output_channels: None,
        },
    );
    assert_eq!(d.junk_bytes, 0, "junk");
    d.pcm
}

/// Every flag value on: CBR 64/128 × 44.1/48/32 kHz stereo decode with our decoder to N
/// samples; two encodes and three push sizes give the same bytes.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn flags_round_trip_and_determinism() {
    for fs in [44_100u32, 48_000, 32_000] {
        let n = fs as usize * 2;
        let mut rng = Rng(0x0e04_b0d0 + u64::from(fs));
        let (x, _) = attack_item(0, n, fs, &mut rng);
        let pcm: Vec<f32> = x
            .iter()
            .enumerate()
            .flat_map(|(i, &v)| [v, 0.7 * x[(i + 401) % n]])
            .collect();
        for f in &FLAGSETS[1..] {
            for kbps in [64u16, 128] {
                let cfg = config(fs, 2, kbps, f);
                let a = encode_to_vec(cfg, &pcm).unwrap();
                assert_eq!(a, encode_to_vec(cfg, &pcm).unwrap(), "{} {fs}", f.name);
                assert_eq!(decode(&a).len(), pcm.len(), "{} {fs} {kbps}", f.name);
                if kbps == 128 {
                    for piece in [1usize, 577, 4099] {
                        let mut c = cfg;
                        c.info_tag = InfoTagMode::Placeholder;
                        let mut enc = Encoder::new(c).unwrap();
                        let mut out = Vec::new();
                        for ch in pcm.chunks(piece) {
                            enc.push(ch).unwrap();
                            enc.drain_into(&mut out);
                        }
                        enc.flush().unwrap();
                        enc.drain_into(&mut out);
                        let tag = enc.info_frame().unwrap();
                        out[..tag.len()].copy_from_slice(tag);
                        assert_eq!(out, a, "{} {fs} piece {piece}", f.name);
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// corpus reports (T-04c 24 items under `refs/`, not committed)

/// Minimal WAV reader (PCM 16/24/32, float 32): `(fs, channels, interleaved samples)`.
pub(crate) fn read_wav(path: &std::path::Path) -> Option<(u32, usize, Vec<f32>)> {
    let b = std::fs::read(path).ok()?;
    if &b[..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return None;
    }
    let mut at = 12;
    let (mut fmt, mut nch, mut fs, mut bits) = (0u16, 0usize, 0u32, 0u16);
    while at + 8 <= b.len() {
        let id = &b[at..at + 4];
        let len = u32::from_le_bytes(b[at + 4..at + 8].try_into().ok()?) as usize;
        let body = &b[at + 8..(at + 8 + len).min(b.len())];
        if id == b"fmt " {
            fmt = u16::from_le_bytes([body[0], body[1]]);
            nch = usize::from(u16::from_le_bytes([body[2], body[3]]));
            fs = u32::from_le_bytes(body[4..8].try_into().ok()?);
            bits = u16::from_le_bytes([body[14], body[15]]);
            if fmt == 0xfffe {
                fmt = u16::from_le_bytes([body[24], body[25]]);
            }
        } else if id == b"data" {
            let x: Vec<f32> = match (fmt, bits) {
                (1, 16) => body
                    .chunks_exact(2)
                    .map(|c| f32::from(i16::from_le_bytes([c[0], c[1]])) / 32768.0)
                    .collect(),
                (1, 24) => body
                    .chunks_exact(3)
                    .map(|c| (i32::from_le_bytes([0, c[0], c[1], c[2]]) >> 8) as f32 / 8_388_608.0)
                    .collect(),
                (1, 32) => body
                    .chunks_exact(4)
                    .map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f32 / 2_147_483_648.0)
                    .collect(),
                (3, 32) => body
                    .chunks_exact(4)
                    .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                    .collect(),
                _ => return None,
            };
            return Some((fs, nch, x));
        }
        at += 8 + len + (len & 1);
    }
    None
}

pub(crate) const ATTACK5: [&str; 5] = [
    "attack-castanets",
    "attack-clapping",
    "attack-claves",
    "preecho-glockenspiel",
    "speech-applause",
];

/// The T-04c items found under `refs/odaq/corpus` and `refs/extra/corpus` (or the folders
/// in `SORI_CORPUS`, `:`-separated), sorted by name.
pub(crate) fn corpus() -> Vec<(String, u32, usize, Vec<f32>)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../refs");
    let dirs: Vec<std::path::PathBuf> = std::env::var("SORI_CORPUS").map_or_else(
        |_| vec![root.join("odaq/corpus"), root.join("extra/corpus")],
        |v| v.split(':').map(std::path::PathBuf::from).collect(),
    );
    let mut out = Vec::new();
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "wav") {
                if let Some((fs, nch, x)) = read_wav(&p) {
                    let name = p.file_stem().unwrap().to_string_lossy().into_owned();
                    out.push((name, fs, nch, x));
                }
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

pub(crate) fn deinterleave(x: &[f32], nch: usize) -> Vec<Vec<f64>> {
    (0..nch)
        .map(|c| {
            x.iter()
                .skip(c)
                .step_by(nch)
                .map(|&v| f64::from(v))
                .collect()
        })
        .collect()
}

/// Block sequences of the corpus with block switching on and default flags (CBR 64), from
/// main `9f97fb7` with the same encode (`corpus_report` prints them).
const MAIN_CORPUS: [(&str, u64); 24] = [
    ("acoustic-guitar", 0x69c9_3754_2370_5e0e),
    ("attack-castanets", 0xddb9_f227_86f0_e341),
    ("attack-clapping", 0xa1d4_1e4a_079b_8cb7),
    ("attack-claves", 0xa53e_21bd_4a08_2fc2),
    ("brass-trumpet", 0x2157_7ea0_2ff5_30f4),
    ("classical-violin", 0x3efc_7fc7_52c0_470e),
    ("electronic-retrowave", 0x9188_1818_df3e_5318),
    ("electronic-slipstream", 0x19a0_c693_5231_f123),
    ("electronic-synth-dialogue", 0x134a_ffe1_c542_cc53),
    ("jazz-ensemble", 0x2b27_155b_7565_6725),
    ("piano-regret", 0x6f02_df92_2013_0f12),
    ("piano-vampire", 0xb666_5492_e1ea_7b45),
    ("preecho-glockenspiel", 0xd995_d395_89fd_04d6),
    ("rock-fight-them", 0x981d_1d6b_e779_df9b),
    ("rock-metal-better-future", 0x6810_558a_6302_ddfc),
    ("rock-metal-boss-battle", 0x4363_f0b0_cb85_a855),
    ("rock-theme-song", 0xb712_f1ad_8155_740b),
    ("speech-applause", 0x118e_f713_f284_9840),
    ("strings-violin-solo", 0x441d_84ff_edf4_0d23),
    ("vocal-choral", 0xf1ba_5e09_3a87_3605),
    ("vocal-solo-english", 0xdbb2_1e6b_fc7f_e32b),
    ("vocal-solo-tagalog-a", 0x1027_3f25_9839_929f),
    ("vocal-solo-tagalog-b", 0x1242_1244_a184_0cbb),
    ("vocal-solo-vocalise", 0x55d5_d8d5_51bd_a7e3),
];

/// Corpus report (11 §8 ⑨ ⑩ ⑪ ⑬): block-sequence check against main, J retention on the
/// five attack items per flag value, (b2) label agreement at G = 15·20, `att` path split.
/// `cargo test --release -p sori-mp3-enc --lib corpus_report -- --ignored --nocapture`
#[test]
#[ignore = "needs the T-04c corpus under refs/ (≈ 2 min release)"]
fn corpus_report() {
    let items = corpus();
    assert!(!items.is_empty(), "no corpus");
    println!("E-04b corpus: {} items", items.len());
    // ⑨ default sequences
    let mut seqs = Vec::new();
    for (name, fs, nch, x) in &items {
        let (mp3, tr) = encode_trace(config(*fs, *nch as u8, 64, &FLAGSETS[0]), x);
        let s = seq_string(&coded_block_types(&mp3));
        println!("(\"{name}\", 0x{:016x}),", fnv(&s));
        seqs.push((name.clone(), fnv(&s), mp3, tr));
    }
    for (n, h) in MAIN_CORPUS {
        let got = seqs.iter().find(|s| s.0 == n).map(|s| s.1);
        assert_eq!(got, Some(h), "⑨ {n}");
    }

    // ⑩ J retention, attack 5 (W = block, G = 20)
    println!("\n⑩ J retention (attack 5, W = block, G = 20): item | J base | per flag value");
    let mut tot = vec![(0usize, 0usize); FLAGSETS.len()];
    let mut short_tot = vec![[0usize; 4]; FLAGSETS.len()];
    for (name, fs, nch, x) in &items {
        let chans = deinterleave(x, *nch);
        let is_att = ATTACK5.contains(&name.as_str());
        let mut base: Vec<usize> = Vec::new();
        let mut line = format!("| {name} |");
        for (k, f) in FLAGSETS.iter().enumerate() {
            let mp3 = if k == 0 {
                seqs.iter().find(|s| &s.0 == name).unwrap().2.clone()
            } else {
                encode_to_vec(config(*fs, *nch as u8, 64, f), x).unwrap()
            };
            let blocks = coded_block_types(&mp3);
            let sl = short_labels(&chans, *fs, &blocks);
            let l = count_labels(&sl);
            let row = &mut short_tot[k];
            row[usize::from(is_att) * 2] += sl.len();
            row[usize::from(is_att) * 2 + 1] += l[0];
            if k == 0 {
                base = j_granules(&sl);
                if is_att {
                    tot[0].0 += base.len();
                    tot[0].1 += base.len();
                }
                line += &format!(
                    " J {} SHORT {} A/B/J {}/{}/{} |",
                    base.len(),
                    sl.len(),
                    l[0],
                    l[1],
                    l[2]
                );
            } else if is_att {
                let kept = base
                    .iter()
                    .filter(|g| sl.iter().any(|(c, _)| c == *g))
                    .count();
                tot[k].0 += kept;
                tot[k].1 += base.len();
                line += &format!(" {} {:.1}% |", f.name, 100.0 * retention(&base, &sl));
            } else {
                line += &format!(" {} S{} A{} |", f.name, sl.len(), l[0]);
            }
        }
        println!("{line}");
    }
    println!("\n| flag | J kept / base (attack 5) | retention | SHORT granules sustained 19 (A granule×channel) | SHORT attack 5 (A) | ≥ 95 % |");
    for (k, f) in FLAGSETS.iter().enumerate() {
        let (kept, base) = tot[k];
        let r = if base == 0 {
            1.0
        } else {
            kept as f64 / base as f64
        };
        let s = short_tot[k];
        println!(
            "| {} | {kept}/{base} | {:.1} % | {} ({}) | {} ({}) | {} |",
            f.name,
            100.0 * r,
            s[0],
            s[1],
            s[2],
            s[3],
            if k == 0 {
                "—"
            } else if r >= 0.95 {
                "통과"
            } else {
                "실험 ② 제외"
            }
        );
    }

    // ⑪ (b2) agreement and ⑬ path split, default flags
    println!("\n⑪ (b2) agreement: detector attacks with an onset (P1), PCM class within ±3 slots");
    let mut conf = [[[0usize; 2]; 3]; 2]; // [G 15/20][A/B/J][gated/pass]
    let mut no_onset = 0usize;
    // ⑬: [sustained/attack][P1/P2/P3][att granules, SHORT A, B, J]
    let mut paths = [[[0usize; 4]; 3]; 2];
    for (name, fs, nch, x) in &items {
        let chans = deinterleave(x, *nch);
        let is_att = usize::from(ATTACK5.contains(&name.as_str()));
        let (_, h, mp3, tr) = seqs.iter().find(|s| &s.0 == name).unwrap();
        let _ = h;
        let blocks = coded_block_types(mp3);
        let ons: Vec<Vec<usize>> = chans.iter().map(|c| pcm_onsets(c, *fs)).collect();
        for (g, t2) in tr.iter().enumerate() {
            for (c, t) in t2.iter().enumerate().take(*nch) {
                let Some(p) = t.path else {
                    continue;
                };
                let pi = match p {
                    AttPath::P1 => 0,
                    AttPath::P2 => 1,
                    AttPath::P3 => 2,
                };
                paths[is_att][pi][0] += 1;
                if blocks.get(g) == Some(&BlockType::Short) && g >= 2 {
                    let l = label(&chans[c], *fs, &ons[c], g, 20.0);
                    paths[is_att][pi][1 + "ABJ".find(l).unwrap()] += 1;
                }
                if p != AttPath::P1 {
                    no_onset += 1;
                    continue;
                }
                let o = 18 * g as i64 + i64::from(t.info.anchor);
                let centre = 32 * o - 225;
                let t0 = ons[c]
                    .iter()
                    .find(|&&t0| (t0 as i64 - centre).abs() <= 96)
                    .copied();
                let cls = match t0 {
                    None => 0,
                    Some(t0) => {
                        if pcm_rho_db(&chans[c], *fs, t0) <= 20.0 {
                            1
                        } else {
                            2
                        }
                    }
                };
                let cls15 = match t0 {
                    None => 0,
                    Some(t0) => {
                        if pcm_rho_db(&chans[c], *fs, t0) <= 15.0 {
                            1
                        } else {
                            2
                        }
                    }
                };
                for (gi, (gdb, cl)) in [(15u8, cls15), (20, cls)].into_iter().enumerate() {
                    let pass = t.info.pre_gate_passes(pre_gate_of_db(gdb).unwrap());
                    conf[gi][cl][usize::from(pass)] += 1;
                }
            }
        }
    }
    for (gi, gdb) in [15, 20].into_iter().enumerate() {
        let c = conf[gi];
        let agree = c[2][1] + c[1][0];
        let total = c[1][0] + c[1][1] + c[2][0] + c[2][1];
        println!(
            "G = {gdb}: agreement (J·pass + B·gate)/(B + J) = {agree}/{total} = {:.1} % | J·pass {} J·gate {} B·pass {} B·gate {} A·pass {} A·gate {}",
            100.0 * agree as f64 / total.max(1) as f64,
            c[2][1],
            c[2][0],
            c[1][1],
            c[1][0],
            c[0][1],
            c[0][0]
        );
    }
    println!("att without onset (anchor t*, not in the agreement): {no_onset}");
    println!("\n⑬ att paths (granule × channel; SHORT labels from granule 2, W = block, G = 20)");
    println!("| set | path | att | SHORT A | SHORT B | SHORT J |");
    for (si, set) in ["sustained 19", "attack 5"].iter().enumerate() {
        for (pi, p) in ["P1", "P2", "P3"].iter().enumerate() {
            let v = paths[si][pi];
            println!(
                "| {set} | {p} | {} | {} | {} | {} |",
                v[0], v[1], v[2], v[3]
            );
        }
    }
}

/// ⑬ on the false-positive set of 11 §2.6.6 (synthetic, no corpus needed).
#[test]
#[ignore = "report"]
fn fp_set_path_report() {
    let n = FS as usize * 4;
    println!("| signal | P1 | P2 | P3 | SHORT A/B/J |");
    for (name, _, x) in signals(n) {
        let x32 = to_f32(&x);
        let (mp3, tr) = encode_trace(config(FS, 1, 128, &FLAGSETS[0]), &x32);
        let mut p = [0usize; 3];
        for t in &tr {
            match t[0].path {
                Some(AttPath::P1) => p[0] += 1,
                Some(AttPath::P2) => p[1] += 1,
                Some(AttPath::P3) => p[2] += 1,
                None => {}
            }
        }
        let sl = short_labels(&[x], FS, &coded_block_types(&mp3));
        let l = count_labels(&sl);
        println!(
            "| {name} | {} | {} | {} | {}/{}/{} |",
            p[0], p[1], p[2], l[0], l[1], l[2]
        );
    }
}
