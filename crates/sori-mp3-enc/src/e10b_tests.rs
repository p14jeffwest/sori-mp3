//! E-10b tests: the design 16 tonality estimates (`sfm_mdct` `flatness`/`johnston`,
//! `pred_mdct`, §1.4) on both models, the sfb 21 threshold (`extrapolate`, §6.3 i–ii) and
//! cost weight (§6.3 iii–iv), the `S` rows against `psy-flags-tables.txt`, validation, plus
//! the `## 결과` measurement (ignored).

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::large_enum_variant,
    clippy::needless_range_loop,
    clippy::manual_assert_eq,
    clippy::items_after_statements,
    clippy::semicolon_if_nothing_returned
)]

extern crate std;

use alloc::vec;
use alloc::vec::Vec;
use std::println;

use crate::analysis::Analysis;
use crate::e04_tests::{music_with_clicks, Rng};
use crate::hull::{self, Unit};
use crate::psy::fast::{FastEnergy, FastPsy};
use crate::psy::flags::{
    sfb21_ratio, Applied, PsyFlags, Sfb21Thr, Sfb21Weight, Tonality, TonalityMap, S_LONG_44,
    S_LONG_48, S_SHORT_48,
};
use crate::psy::tables::{self, TABLES};
use crate::psy::tone::{D_REF, GAMMA_MDST};
use crate::psy::{Psy, PsyOut};
use crate::rate::{self, Analysed, Sfb21Cost, MAX_BANDS};
use crate::stream::{encode_to_vec, Encoder, EncoderConfig};
use crate::{EncodeError, Feature, PsyModel};

const TEXT: &str = include_str!("../../../docs/design/tables/psy-flags-tables.txt");

const FLAT: Tonality = Tonality::SfmMdct(TonalityMap::Flatness);
const JOHN: Tonality = Tonality::SfmMdct(TonalityMap::Johnston);

fn flags(f: impl FnOnce(&mut PsyFlags)) -> PsyFlags {
    let mut p = PsyFlags::BASE;
    f(&mut p);
    p
}

fn tone(t: Tonality) -> PsyFlags {
    flags(|f| f.tonality = Some(t))
}

/// One model fed granule by granule, the reference model one granule late with an MDCT
/// tonality; per modelled granule: the output, `tb` and the tonality input `c` (`c̄` or
/// `α`; empty for `chaos_fft`).
struct Run {
    out: Vec<PsyOut>,
    tb: Vec<Vec<f32>>,
    c: Vec<Vec<f32>>,
}

fn run(fast_model: bool, fs: u32, f: PsyFlags, x: &[f32]) -> Run {
    let mut a = Analysis::new();
    let mut r = Run {
        out: Vec::new(),
        tb: Vec::new(),
        c: Vec::new(),
    };
    let grans = x.len() / 576;
    let mut iso = Psy::new(fs, 1).unwrap();
    let mut fast = FastPsy::new(fs, 1, FastEnergy::Mdct2Avg2, 4).unwrap();
    if fast_model {
        assert!(fast.set_flags(f));
    } else {
        assert!(iso.set_flags(f));
    }
    let lag = if fast_model { fast.lag() } else { iso.lag() };
    // One extra silent granule: the look-ahead of the last one.
    for g in 0..grans + lag {
        let pcm: [f32; 576] = core::array::from_fn(|i| x.get(576 * g + i).copied().unwrap_or(0.0));
        let mut sub = [[0.0f32; 32]; 18];
        for (t, s) in sub.iter_mut().enumerate() {
            let slot: [f32; 32] = core::array::from_fn(|j| pcm[32 * t + j]);
            *s = a.slot(&slot);
        }
        let g = g as u64;
        let (o, w, c) = if fast_model {
            fast.push(0, g, &sub);
            if g < lag as u64 {
                continue;
            }
            let o = fast.long(0, g - lag as u64);
            (o, &fast.work, fast.c.clone())
        } else if lag == 0 {
            (iso.granule(0, &pcm), &iso.work, Vec::new())
        } else {
            iso.push(0, g, &sub, &pcm);
            if g == 0 {
                continue;
            }
            let o = iso.granule_lagged(0, g - 1);
            let c = iso.tone.as_ref().unwrap().c.clone();
            (o, &iso.work, c)
        };
        r.out.push(o);
        r.tb.push(w.tb.clone());
        r.c.push(c);
    }
    assert_eq!(r.out.len(), grans);
    r
}

fn sine(n: usize, f: f64, amp: f64, fs: u32) -> Vec<f32> {
    (0..n)
        .map(|i| (amp * (2.0 * core::f64::consts::PI * f * i as f64 / f64::from(fs)).sin()) as f32)
        .collect()
}

fn noise(n: usize, amp: f32, seed: u64) -> Vec<f32> {
    let mut r = Rng(seed);
    (0..n).map(|_| amp * r.gauss()).collect()
}

/// Long partition whose FFT-line centre is nearest to `hz`.
fn partition_at(fs: u32, hz: f64) -> usize {
    let t = tables::for_rate(fs).unwrap();
    let mut start = 0usize;
    let mut best = (f64::INFINITY, 0);
    for (b, p) in t.long.iter().enumerate() {
        let n = usize::from(p.lines);
        let c = (start as f64 + (n as f64 - 1.0) / 2.0) * f64::from(fs) / 1024.0;
        if (c - hz).abs() < best.0 {
            best = ((c - hz).abs(), b);
        }
        start += n;
    }
    best.1
}

fn mean(v: impl Iterator<Item = f64>) -> f64 {
    let (s, n) = v.fold((0.0, 0usize), |(s, n), x| (s + x, n + 1));
    s / n as f64
}

/// Rows `S` of the text file bit for bit, and the short rule recomputed from C.8
/// (16 §0.3, §6.1); `D_ref` and `γ` as the design's literals.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn tables_match_text() {
    let mut n = 0;
    for line in TEXT.lines().filter(|l| l.starts_with("S ")) {
        let f: Vec<&str> = line.split_whitespace().collect();
        let (rate, bo, rem, extra) = (f[1], f[2], f[3], f[4]);
        let got = match rate {
            "48" => Some(S_LONG_48),
            "44.1" => Some(S_LONG_44),
            _ => None,
        };
        match got {
            Some(s) => {
                assert_eq!(u32::from(s.bo), bo.parse::<u32>().unwrap(), "{line}");
                assert_eq!(
                    s.rem.to_bits(),
                    rem.parse::<f32>().unwrap().to_bits(),
                    "{line}"
                );
                let ex: Vec<u32> = extra.split(',').map(|v| v.parse().unwrap()).collect();
                assert_eq!(ex.len(), usize::from(s.extra), "{line}");
                assert_eq!(ex[0], u32::from(s.bo) + 1, "{line}");
            }
            None => assert_eq!((rate, rem, extra), ("32", "0.000", "-")),
        }
        n += 1;
    }
    assert_eq!(n, 3);
    // Long and short sources from the C.7/C.8 tables: `1 − w2` of the last sfb's last
    // partition plus the partitions after it.
    for t in &TABLES[..3] {
        let a = Applied::new(t, flags(|f| f.sfb21_thr = Sfb21Thr::Extrapolate)).unwrap();
        for (sfb, parts, src) in [
            (t.long_sfb, t.long, a.s21_long),
            (t.short_sfb, t.short, a.s21_short),
        ] {
            let last = sfb.last().unwrap();
            let rem = 1.0 - f64::from(last.w2);
            let extra = parts.len() - 1 - usize::from(last.bo);
            match src {
                Some(s) => {
                    assert_eq!(s.bo, last.bo);
                    assert!((f64::from(s.rem) - rem).abs() < 1e-6, "{} {rem}", t.rate);
                    assert_eq!(usize::from(s.extra), extra);
                }
                None => assert!(rem < 1e-9 && extra == 0, "{}: source missing", t.rate),
            }
        }
    }
    assert_eq!(S_SHORT_48.rem.to_bits(), 0.382f32.to_bits());
    assert_eq!(D_REF.to_bits(), 1.6f32.to_bits());
    assert_eq!(GAMMA_MDST.to_bits(), 0.5615f32.to_bits());
    assert_eq!(FastEnergy::Mdct2PlusMdstEst.gamma(), GAMMA_MDST);
    assert_eq!(FastEnergy::Mdct2.gamma().to_bits(), 0.2807f32.to_bits());
}

/// 16 §1.4 `sfm_mdct`: white noise → tb ≈ 0; 1 kHz and 5 kHz tones → tb ≥ 0.9 at the tone's
/// partition (`flatness`), α > 0.3 (`johnston`) — both models.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn sfm_mdct_noise_and_tones() {
    let fs = 44_100;
    let n = 576 * 24;
    let wn = noise(n, 0.05, 7);
    for fast_model in [false, true] {
        let r = run(fast_model, fs, tone(FLAT), &wn);
        let tb = mean(r.tb[4..].iter().flatten().map(|&v| f64::from(v)));
        println!("sfm flatness noise fast={fast_model}: mean tb {tb:.4}");
        assert!(tb < 0.05, "fast={fast_model}: noise tb {tb}");
        let r = run(fast_model, fs, tone(JOHN), &wn);
        let al = mean(r.c[4..].iter().flatten().map(|&v| f64::from(v)));
        println!("sfm johnston noise fast={fast_model}: mean α {al:.4}");
        assert!(al < 0.05, "fast={fast_model}: noise α {al}");
        for hz in [1000.0, 5000.0] {
            let x = sine(n, hz, 0.3, fs);
            let p = partition_at(fs, hz);
            let r = run(fast_model, fs, tone(FLAT), &x);
            let tb = r.tb[4..].iter().map(|v| v[p]).fold(f32::INFINITY, f32::min);
            // α: the largest over partitions and granules — the statistic of 16 §1.2 script 2
            // (`verify_psy_flags.py` check_johnston: "sinusoid partitions max alpha > 0.3").
            let r = run(fast_model, fs, tone(JOHN), &x);
            let (mut al, mut at) = (0.0f32, 0);
            for v in &r.c[4..] {
                for (q, &a) in v.iter().enumerate() {
                    if a > al {
                        (al, at) = (a, q);
                    }
                }
            }
            let tbj = mean(r.tb[4..].iter().map(|v| f64::from(v[p])));
            println!(
                "sfm tone {hz} Hz fast={fast_model} p{p}: min tb (flatness) {tb:.3}; α {al:.3} \
                 (p{at}), mean tb (johnston, p{p}) {tbj:.3}"
            );
            assert!(tb >= 0.9, "{hz} fast={fast_model}: tb {tb}");
            assert!(al > 0.3, "{hz} fast={fast_model}: α {al}");
        }
    }
}

/// 16 §1.4 `pred_mdct`: white noise `c̄ ≈ 0.76`, a tone ≈ 0, an exponentially decaying
/// tone (−6 dB / 20 ms) ≈ 0; the first two granules `c̄ = 1`.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn pred_mdct_noise_tone_decay() {
    let fs = 44_100;
    let n = 576 * 24;
    let wn = noise(n, 0.05, 11);
    for fast_model in [false, true] {
        let r = run(fast_model, fs, tone(Tonality::PredMdct), &wn);
        assert!(r.c[0].iter().chain(&r.c[1]).all(|&v| v == 1.0));
        // Partitions with ≥ 8 MDCT lines (16 §1.3 measured the noise over wide partitions).
        let c = mean(r.c[4..].iter().flatten().map(|&v| f64::from(v)));
        println!("pred noise fast={fast_model}: mean c̄ {c:.4}");
        assert!((c - 0.76).abs() < 0.05, "fast={fast_model}: noise c̄ {c}");
        for hz in [1000.0, 5000.0] {
            let p = partition_at(fs, hz);
            let x = sine(n, hz, 0.3, fs);
            let r = run(fast_model, fs, tone(Tonality::PredMdct), &x);
            let c = r.c[4..].iter().map(|v| v[p]).fold(0.0f32, f32::max);
            // −6 dB per 20 ms from 0.5.
            let k = -(6.0 / 20.0) * core::f64::consts::LN_10 / 0.02;
            let d: Vec<f32> = sine(n, hz, 0.5, fs)
                .iter()
                .enumerate()
                .map(|(i, &v)| (f64::from(v) * (k * i as f64 / f64::from(fs)).exp()) as f32)
                .collect();
            let r = run(fast_model, fs, tone(Tonality::PredMdct), &d);
            // While the tone is well above the floor (first ~200 ms).
            let cd = r.c[4..14].iter().map(|v| v[p]).fold(0.0f32, f32::max);
            println!("pred tone {hz} Hz fast={fast_model} p{p}: max c̄ {c:.4}, decaying {cd:.4}");
            assert!(c < 0.05, "{hz} fast={fast_model}: tone c̄ {c}");
            assert!(cd < 0.05, "{hz} fast={fast_model}: decay c̄ {cd}");
        }
    }
}

/// 16 §6.3 (i): `extrapolate` at 44.1 kHz on high-band white noise — `ratio_21` is the
/// thr/eb of partitions 61 (× 0.04) and 62; (ii) at 32 kHz it is `ratio20`; at 48 kHz the
/// short sfb 12 uses partition 37 × 0.382.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn sfb21_extrapolate() {
    let n = 576 * 8;
    for fs in [44_100u32, 48_000, 32_000] {
        // High-pass-ish noise: first difference of white noise.
        let w = noise(n + 1, 0.2, 3);
        let x: Vec<f32> = (0..n).map(|i| w[i + 1] - w[i]).collect();
        let base = run(false, fs, PsyFlags::BASE, &x);
        let mut m = Psy::new(fs, 1).unwrap();
        assert!(m.set_flags(flags(|f| f.sfb21_thr = Sfb21Thr::Extrapolate)));
        for g in 0..n / 576 {
            let pcm: [f32; 576] = core::array::from_fn(|i| x[576 * g + i]);
            let o = m.granule(0, &pcm);
            let w = &m.work;
            assert_eq!(o.ratio_l[..21], base.out[g].ratio_l[..21]);
            match fs {
                44_100 => {
                    let en = 0.04 * w.eb[61] + w.eb[62];
                    let thm = 0.04 * w.thr[61] + w.thr[62];
                    assert_eq!(o.ratio_l[21], thm / en);
                    assert!(o.ratio_l[21] != o.ratio_l[20]);
                }
                48_000 => {
                    let en = 0.092 * w.eb[60] + w.eb[61];
                    let thm = 0.092 * w.thr[60] + w.thr[61];
                    assert_eq!(o.ratio_l[21], thm / en);
                    // Granule 0's first short windows lie before the signal.
                    for k in 0..3 {
                        if g < 2 {
                            break;
                        }
                        let r = (0.382 * w.thr_s[k][37]) / (0.382 * w.eb_s[k][37]);
                        assert_eq!(o.ratio_s[k][12], r);
                    }
                }
                _ => {
                    assert_eq!(o.ratio_l[21], o.ratio_l[20]);
                    assert_eq!(o, base.out[g]);
                }
            }
        }
        // No energy in the source → ratio20.
        let t = tables::for_rate(fs).unwrap();
        let a = Applied::new(t, flags(|f| f.sfb21_thr = Sfb21Thr::Extrapolate)).unwrap();
        let z = vec![0.0f32; t.long.len()];
        assert_eq!(sfb21_ratio(a.s21_long, &z, &z, 0.25), 0.25);
    }
}

/// A long hull unit of a noise spectrum with energy in sfb 21 (09 §6.1 inputs).
fn unit(w21: Sfb21Cost) -> Unit {
    let row = 0; // MPEG-1 44.1 kHz
    let mut r = Rng(5);
    let x: [f32; 576] = core::array::from_fn(|i| {
        let a = if i >= 418 { 0.02 } else { 0.05 };
        a * r.gauss()
    });
    let an = Analysed::new(&x, row);
    let mask: [f32; MAX_BANDS] = core::array::from_fn(|b| 0.01 * an.energy[b]);
    let init = rate::init(&an, &mask, row);
    let sfc = rate::represent(&init.sf, init.scale);
    let mut u = Unit::new(
        an,
        &mask,
        init,
        sfc,
        1500,
        crate::hull::HullGg1::Linear,
        true,
    );
    u.w21 = w21;
    u
}

/// 16 §6.3 (iii): `w21 = 0.5` halves every distortion of the sfb 21 hull (band zero
/// included) and every edge slope exactly; other bands unchanged. (iv) `ignore`: one point,
/// coded at the `global_gain` step, `D = 0`.
#[test]
fn sfb21_weight_hull() {
    let (p1, m1) = hull::band_hull(&unit(Sfb21Cost::ONE), 21);
    let (p5, m5) = hull::band_hull(&unit(Sfb21Cost::Weight(0.5)), 21);
    println!("sfb 21 hull w1 {p1:?} μ {m1:?}");
    assert!(p1.len() >= 2, "need an edge: {p1:?}");
    assert_eq!(p1.len(), p5.len());
    for ((r1, d1), (r5, d5)) in p1.iter().zip(&p5) {
        assert_eq!(r1, r5);
        assert_eq!(*d5, 0.5 * d1);
    }
    for (a, b) in m1.iter().zip(&m5) {
        assert_eq!(*b, 0.5 * a);
    }
    for b in 0..21 {
        assert_eq!(
            hull::band_hull(&unit(Sfb21Cost::ONE), b),
            hull::band_hull(&unit(Sfb21Cost::Weight(0.5)), b)
        );
    }
    let (pi, mi) = hull::band_hull(&unit(Sfb21Cost::Ignore), 21);
    assert_eq!(pi.len(), 1);
    assert!(mi.is_empty());
    assert!(pi[0].0 > 0 && pi[0].1 == 0.0, "{pi:?}");
    // Weight 0: band zero is the cheapest and costs nothing — the hull is that point.
    let (p0, _) = hull::band_hull(&unit(Sfb21Cost::Weight(0.0)), 21);
    assert_eq!(p0, vec![(0, 0.0)]);
    // The gain search's mask: M/w for the scalefactor-less band, ∞ for 0 and `ignore`.
    let u = unit(Sfb21Cost::ONE);
    let m = u.mask;
    let lay = u.an.lay;
    assert_eq!(Sfb21Cost::Weight(0.5).init_mask(&lay, &m)[21], 2.0 * m[21]);
    assert_eq!(Sfb21Cost::Weight(0.5).init_mask(&lay, &m)[..21], m[..21]);
    assert_eq!(Sfb21Cost::Ignore.init_mask(&lay, &m)[21], f32::INFINITY);
    assert_eq!(Sfb21Cost::ONE.init_mask(&lay, &m), m);
}

#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn validation() {
    let c = EncoderConfig::cbr(44_100, 2, 128).with_output_rate(crate::RateSelect::Input);
    assert_eq!(c.overrides.tonality, None);
    assert_eq!(c.overrides.sfb21_thr, Sfb21Thr::Ratio20);
    assert_eq!(c.overrides.sfb21_weight, Sfb21Weight::One);
    let bad = |f: &dyn Fn(&mut EncoderConfig), fs: u32| {
        let mut c = EncoderConfig::cbr(fs, 1, 64).with_output_rate(crate::RateSelect::Input);
        f(&mut c);
        Encoder::new(c).err()
    };
    let range = Some(EncodeError::Unsupported(Feature::PsyFlagRange));
    assert_eq!(
        bad(
            &|c| c.overrides.sfb21_weight = Sfb21Weight::Percent(101),
            44_100
        ),
        range
    );
    assert_eq!(
        bad(
            &|c| c.overrides.sfb21_weight = Sfb21Weight::Percent(100),
            44_100
        ),
        None
    );
    let chaos = Some(EncodeError::Unsupported(Feature::ChaosFftFast));
    assert_eq!(
        bad(
            &|c| {
                c.overrides.psy_model = PsyModel::Fast;
                c.overrides.tonality = Some(Tonality::ChaosFft);
            },
            44_100
        ),
        chaos
    );
    assert_eq!(
        bad(&|c| c.overrides.tonality = Some(Tonality::ChaosFft), 44_100),
        None
    );
    let lsf = Some(EncodeError::Unsupported(Feature::PsyFlagsLsf));
    for fs in [22_050, 24_000, 16_000] {
        for t in [FLAT, JOHN, Tonality::PredMdct, Tonality::ChaosFft] {
            assert_eq!(bad(&|c| c.overrides.tonality = Some(t), fs), lsf);
        }
        assert_eq!(
            bad(&|c| c.overrides.sfb21_thr = Sfb21Thr::Extrapolate, fs),
            lsf
        );
        for w in [
            Sfb21Weight::Table,
            Sfb21Weight::Percent(50),
            Sfb21Weight::Ignore,
        ] {
            assert_eq!(bad(&|c| c.overrides.sfb21_weight = w, fs), lsf);
        }
    }
    // The models refuse too.
    let mut p = FastPsy::new(44_100, 1, FastEnergy::Mdct2Avg2, 4).unwrap();
    assert!(!p.set_flags(tone(Tonality::ChaosFft)));
    let mut p = Psy::new(22_050, 1).unwrap();
    assert!(!p.set_flags(tone(FLAT)));
    assert!(!p.set_flags(flags(|f| f.sfb21_thr = Sfb21Thr::Extrapolate)));
}

/// Explicitly asking for a model's own tonality changes nothing: `chaos_fft` on the
/// reference model, `sfm_mdct`·`flatness` on the fast one (16 §0.2).
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn explicit_model_tonality_is_the_default() {
    let fs = 44_100;
    let n = fs as usize;
    let a = music_with_clicks(n, fs, 3);
    let pcm: Vec<f32> = a.iter().flat_map(|&v| [v, 0.5 * v]).collect();
    for (model, t) in [(PsyModel::Iso, Tonality::ChaosFft), (PsyModel::Fast, FLAT)] {
        let mut c = EncoderConfig::cbr(fs, 2, 128).with_output_rate(crate::RateSelect::Input);
        c.overrides.psy_model = model;
        // E-33: the 128 default fills `pred_mdct` — compare on the table-free path.
        c.overrides.rate_table = crate::RateTable::Off;
        let b = encode_to_vec(c, &pcm).unwrap();
        c.overrides.tonality = Some(t);
        assert!(encode_to_vec(c, &pcm).unwrap() == b, "{model:?}");
    }
}

/// Mean `part2_3_length` per granule/channel and main-data fill of a stream.
fn bit_use(mp3: &[u8]) -> (f64, f64) {
    use sori_mp3_core::{FrameIter, InfoTag, SideInfo};
    let (mut p23, mut gc, mut total) = (0u64, 0u64, 0u64);
    for f in FrameIter::new(mp3) {
        if InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
            continue;
        }
        let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
        for gr in 0..usize::from(si.granules()) {
            for ch in 0..usize::from(si.channels()) {
                p23 += u64::from(si.gr[gr][ch].part2_3_length);
                gc += 1;
            }
        }
        let si_bytes = if f.header.mode == sori_mp3_core::ChannelMode::Mono {
            17
        } else {
            32
        } + if f.header.crc_protected { 2 } else { 0 };
        total += 8 * (f.bytes.len() as u64 - 4 - si_bytes);
    }
    (p23 as f64 / gc as f64, p23 as f64 / total as f64)
}

/// `## 결과` measurement: per flag, the mask shift against the model's default (E-10a's
/// definition: mean over granules and long sfb 0..=20 of `10·log10(ratio_flag/ratio_base)`,
/// sfb 21 separately for `extrapolate`), the mean `part2_3_length` change and fill (CBR
/// 64/128/160/192, 44.1 kHz stereo, three items, both models, gain and hull search for the
/// sfb 21 weights) and the model time per granule/channel. Release:
/// `cargo test --release -p sori-mp3-enc --lib e10b_report -- --ignored --nocapture`.
#[test]
#[ignore = "measurement report"]
fn e10b_report() {
    use std::time::Instant;
    let fs = 44_100;
    let n = fs as usize * 8;
    let a = music_with_clicks(n, fs, 1);
    let b = music_with_clicks(n, fs, 2);
    let mut r = Rng(4);
    let decay: Vec<f32> = (0..n)
        .map(|i| {
            let t = (i % (fs as usize / 2)) as f32 / fs as f32;
            let f = [261.6f32, 329.6, 392.0, 523.3][(i / (fs as usize / 2)) % 4];
            0.4 * (-t * 6.0).exp() * (2.0 * core::f32::consts::PI * f * i as f32 / fs as f32).sin()
                + 0.002 * r.gauss()
        })
        .collect();
    // Bright: music plus loud high-band noise (sfb 21 has energy).
    let w = noise(n + 1, 0.05, 9);
    let bright: Vec<f32> = (0..n).map(|i| 0.7 * a[i] + (w[i + 1] - w[i])).collect();
    let items: Vec<(&str, Vec<f32>)> = vec![
        (
            "music",
            a.iter()
                .zip(&b)
                .flat_map(|(&x, &y)| [x, 0.6 * y + 0.4 * x])
                .collect(),
        ),
        ("decay", decay.iter().flat_map(|&v| [v, v * 0.9]).collect()),
        (
            "bright",
            bright.iter().flat_map(|&v| [v, 0.8 * v]).collect(),
        ),
    ];
    let fset: Vec<(&str, PsyFlags)> = vec![
        ("sfm flatness", tone(FLAT)),
        ("sfm johnston", tone(JOHN)),
        ("pred_mdct", tone(Tonality::PredMdct)),
        (
            "sfb21 extrapolate",
            flags(|f| f.sfb21_thr = Sfb21Thr::Extrapolate),
        ),
    ];
    for fast_model in [false, true] {
        for (item, pcm) in &items {
            let mono: Vec<f32> = pcm.iter().step_by(2).copied().collect();
            let base = run(fast_model, fs, PsyFlags::BASE, &mono);
            for (name, f) in &fset {
                if fast_model && *name == "sfm flatness" {
                    continue;
                }
                let o = run(fast_model, fs, *f, &mono);
                let (mut sum, mut cnt, mut moved, mut s21, mut n21) = (0.0f64, 0u64, 0u64, 0.0, 0);
                for (r0, r1) in base.out.iter().zip(&o.out) {
                    for b in 0..22 {
                        if r0.ratio_l[b] > 0.0 && r1.ratio_l[b] > 0.0 {
                            let d = 10.0 * f64::from(r1.ratio_l[b] / r0.ratio_l[b]).log10();
                            if b == 21 {
                                s21 += d;
                                n21 += 1;
                                continue;
                            }
                            sum += d;
                            cnt += 1;
                            if d.abs() > 0.01 {
                                moved += 1;
                            }
                        }
                    }
                }
                println!(
                    "E-10b mask {} {item:<6} {name:<18}: mean {:+6.2} dB  moved {:5.1} % of sfb  sfb21 {:+6.2} dB",
                    if fast_model { "fast" } else { "iso " },
                    sum / cnt.max(1) as f64,
                    100.0 * moved as f64 / cnt.max(1) as f64,
                    s21 / f64::from(n21.max(1))
                );
            }
        }
    }
    type Set = fn(&mut EncoderConfig);
    let enc: Vec<(&str, Set)> = vec![
        ("base", |_| {}),
        ("sfm flatness", |c| c.overrides.tonality = Some(FLAT)),
        ("sfm johnston", |c| c.overrides.tonality = Some(JOHN)),
        ("pred_mdct", |c| {
            c.overrides.tonality = Some(Tonality::PredMdct)
        }),
        ("sfb21 extrapolate", |c| {
            c.overrides.sfb21_thr = Sfb21Thr::Extrapolate;
        }),
        ("w21 table", |c| {
            c.overrides.sfb21_weight = Sfb21Weight::Table
        }),
        ("w21 0", |c| {
            c.overrides.sfb21_weight = Sfb21Weight::Percent(0)
        }),
        ("w21 ignore", |c| {
            c.overrides.sfb21_weight = Sfb21Weight::Ignore
        }),
    ];
    for model in [PsyModel::Iso, PsyModel::Fast] {
        for hull_path in [false, true] {
            for kbps in [64u16, 128, 160, 192] {
                for (item, pcm) in &items {
                    let mut base_p23 = 0.0;
                    for (name, set) in &enc {
                        if model == PsyModel::Fast && *name == "sfm flatness" {
                            continue;
                        }
                        if hull_path && !name.starts_with("w21") && *name != "base" {
                            continue;
                        }
                        let mut c = EncoderConfig::cbr(fs, 2, kbps)
                            .with_output_rate(crate::RateSelect::Input);
                        c.overrides.psy_model = model;
                        if hull_path {
                            c.overrides.quant_search = crate::QuantSearch::Hull;
                        }
                        set(&mut c);
                        let mp3 = encode_to_vec(c, pcm).unwrap();
                        let (p23, fill) = bit_use(&mp3);
                        if *name == "base" {
                            base_p23 = p23;
                        }
                        println!(
                            "E-10b {:<4} {} {kbps:>3} {item:<6} {name:<18}: part2_3 {p23:7.1}  {:+6.2} %  fill {:5.1} %",
                            if model == PsyModel::Iso { "iso" } else { "fast" },
                            if hull_path { "hull" } else { "gain" },
                            100.0 * (p23 / base_p23 - 1.0),
                            100.0 * fill
                        );
                    }
                }
            }
        }
    }
    // Model time per granule/channel (best of 7); the analysis filterbank (both models'
    // MDCT input) is outside the timing, the analysis MDCT of the reference model's MDCT
    // tonality inside (it is extra work there).
    let mono: Vec<f32> = items[0].1.iter().step_by(2).copied().collect();
    let sub = crate::e04_tests::subbands(&mono);
    let grans = sub.len();
    for fast_model in [false, true] {
        for (name, f) in [
            ("base", PsyFlags::BASE),
            ("sfm flatness", tone(FLAT)),
            ("sfm johnston", tone(JOHN)),
            ("pred_mdct", tone(Tonality::PredMdct)),
            (
                "sfb21 extrapolate",
                flags(|f| f.sfb21_thr = Sfb21Thr::Extrapolate),
            ),
        ] {
            let mut best = f64::INFINITY;
            for _ in 0..7 {
                let t = Instant::now();
                if fast_model {
                    let mut p = FastPsy::new(fs, 1, FastEnergy::Mdct2Avg2, 4).unwrap();
                    assert!(p.set_flags(f));
                    p.transform = crate::Transform::Fast;
                    let lag = p.lag();
                    for (g, s) in sub.iter().enumerate() {
                        p.push(0, g as u64, s);
                        if g >= lag {
                            core::hint::black_box(p.long(0, (g - lag) as u64));
                        }
                    }
                } else {
                    let mut p = Psy::new(fs, 1).unwrap();
                    assert!(p.set_flags(f));
                    p.tone
                        .iter_mut()
                        .for_each(|t| t.transform = crate::Transform::Fast);
                    for (g, s) in sub.iter().enumerate() {
                        let pcm: [f32; 576] = core::array::from_fn(|i| mono[576 * g + i]);
                        if p.lag() == 0 {
                            core::hint::black_box(p.granule(0, &pcm));
                        } else {
                            p.push(0, g as u64, s, &pcm);
                            if g > 0 {
                                core::hint::black_box(p.granule_lagged(0, g as u64 - 1));
                            }
                        }
                    }
                }
                best = best.min(t.elapsed().as_secs_f64());
            }
            println!(
                "E-10b model {} {name:<18}: {:6.2} µs/granule",
                if fast_model { "fast" } else { "iso " },
                1e6 * best / grans as f64
            );
        }
    }
}
