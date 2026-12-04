//! E-05d crate-internal tests: the scalefactor representation chosen by bits (design 09
//! §6.5.1, §9 ⑥c) and its measurement report.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::needless_range_loop,
    clippy::format_push_string
)]

extern crate std;

use alloc::vec;
use alloc::vec::Vec;
use std::{format, println};

use sori_mp3_core::tables::PRETAB;
use sori_mp3_core::{BitWriter, BlockType};
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};

use crate::huffman;
use crate::hull::QuantSearch;
use crate::rate::{self, Analysed, Layout, Scalefac, MAX_BANDS};
use crate::sfrepr::{self, candidate, Choice, Count, ReprSet, SfRepr, LOG, ORDER};
use crate::stream::{encode_to_vec, Encoder, EncoderConfig, InfoTagMode, Preset};

/// xorshift in [−0.5, 0.5).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 40) as f32 / (1u64 << 24) as f32) - 0.5
    }
    fn below(&mut self, n: u32) -> u32 {
        ((self.next() + 0.5) * n as f32) as u32 % n
    }
}

/// A long-block granule: decaying noise with a few silent bands (so `preflag` and `scfsi`
/// have room), deterministic per seed.
fn granule(seed: u64, row: usize) -> [f32; 576] {
    let mut r = Rng(seed | 1);
    let lay = Layout::long(row);
    let mut x = [0.0f32; 576];
    let lvl = 0.5 + r.next();
    for b in 0..22 {
        // 1 band in 4 silent; the level falls with frequency at a random rate.
        if r.below(4) == 0 {
            continue;
        }
        let a = lvl * (-(b as f32) * (0.1 + 0.1 * r.next())).exp();
        for i in lay.band(b) {
            x[i] = a * r.next();
        }
    }
    x
}

/// Rule representation at the searched gain for `x` (flat mask): `(an, gg, sfc, ix, plan)`.
fn rule_fit(x: &[f32; 576], row: usize, budget: u32) -> Option<rate::Fitted> {
    let an = Analysed::new(x, row);
    let init = rate::init(&an, &an.flat_mask(), row);
    let sfc = rate::represent(&init.sf, init.scale);
    let f = rate::search_gg(&an, &sfc, init.gg0, budget, None, row);
    (!f.fallback).then_some(f)
}

/// Part 2 + part 3 as written by the 08 writers.
fn written(sfc: &Scalefac, ix: &[i32; 576], plan: &huffman::HuffPlan, row: usize) -> usize {
    let mut w = BitWriter::new();
    rate::write_part2(&mut w, sfc);
    huffman::write(&mut w, ix, plan, row);
    w.bit_len()
}

fn sfc_long(sf: &[u8], scale: bool, preflag: bool) -> Scalefac {
    let mut s = rate::represent_plain(sf, scale);
    s.preflag = preflag;
    s
}

/// 09 §9 ⑥c: `K_b`, `sf_b` and refusal at the `SFMAX`/0 edges, and a band of sfb 11–20 that
/// only `preflag` makes representable at scale 0.
#[test]
fn candidate_units_and_edges() {
    let lay = Layout::long(1);
    let gg = 200;
    let all = [true; MAX_BANDS];
    // Rule: scale 1, preflag 0, sf 4 in sfb 17 (16 scale-0 units), 1 in band 0, 0 elsewhere.
    let mut sf = [0u8; 22];
    sf[0] = 1;
    sf[17] = 4;
    let rule = sfc_long(&sf, true, false);
    // (0,0): sfb 17 needs K = 8 > SFMAX 7 → refused.
    assert!(candidate(&lay, gg, &rule, &all, false, false).is_none());
    // (0,1): pretab 3 → sf 5, allowed; but sfb 0..10 have pretab 0 and sfb 11..20 with
    // K = 0 would need sf = −pretab < 0 → refused unless those bands are uncoded.
    assert_eq!(PRETAB[17], 3);
    assert!(candidate(&lay, gg, &rule, &all, false, true).is_none());
    let mut coded = [false; MAX_BANDS];
    coded[0] = true;
    coded[17] = true;
    let c = candidate(&lay, gg, &rule, &coded, false, true).unwrap();
    assert_eq!((c.k[0], c.sf[0]), (2, 2));
    assert_eq!((c.k[17], c.sf[17]), (8, 5));
    assert_eq!(c.e[17], rule.exponent(gg, 17)); // 16 units = 8 scale-0 steps exactly
                                                // (1,1): K_17 = 4 → sf 1; K_0 = 1.
    let c = candidate(&lay, gg, &rule, &coded, true, true).unwrap();
    assert_eq!((c.k[17], c.sf[17], c.sf[0]), (4, 1, 1));
    // SFMAX edge: sf 7 in sfb 11 at scale 0 is allowed, 15 in sfb 10, and one more unit is
    // refused.
    let mut sf = [0u8; 22];
    sf[10] = 15;
    sf[11] = 7;
    let rule = sfc_long(&sf, false, false);
    let c = candidate(&lay, gg, &rule, &all, false, false).unwrap();
    assert_eq!((c.sf[10], c.sf[11]), (15, 7));
    let mut sf2 = sf;
    sf2[11] = 4; // scale 1: 16 units → scale 0 needs 8 > 7
    let rule1 = sfc_long(&sf2, true, false);
    assert!(candidate(&lay, gg, &rule1, &all, false, false).is_none());
    // Zero edge with preflag: K = pretab exactly gives sf 0 (allowed).
    let mut sf = [0u8; 22];
    sf[11..21].copy_from_slice(&PRETAB[11..21]);
    let rule = sfc_long(&sf, false, false);
    let c = candidate(&lay, gg, &rule, &all, false, true).unwrap();
    assert!(c.sf[11..21].iter().all(|&v| v == 0));
}

/// 09 §9 ⑥c: `e'_b ∈ {e^R_b, e^R_b − 2}`, and `− 2` only where the scale grows (scale 0 →
/// 1 with an odd unit count); short blocks only `p = 0`.
#[test]
fn steps_at_most_one_finer() {
    let mut r = Rng(0x05d1);
    let (mut finer, mut seen) = (0usize, 0usize);
    for row in [0usize, 1, 2] {
        for _ in 0..3000 {
            let short = r.below(3) == 0;
            let lay = if short {
                Layout::new(
                    row,
                    BlockType::Short,
                    [r.below(3) as u8, 0, r.below(2) as u8],
                )
            } else {
                Layout::long(row)
            };
            let scale = r.below(2) == 1;
            let mut sf = [0u8; MAX_BANDS];
            for b in 0..lay.sf_bands() {
                sf[b] = r.below(u32::from(lay.sfmax(b)) + 1) as u8;
            }
            let rule = if short {
                rate::represent_short(&sf, scale, lay.sbg)
            } else {
                // A preflag rule needs sf ≥ 0 after removing pretab — draw it on top.
                let pre = r.below(2) == 1;
                if pre {
                    for b in 11..21 {
                        sf[b] = sf[b].min(lay.sfmax(b) - PRETAB[b]);
                    }
                }
                sfc_long(&sf, scale, pre)
            };
            let coded: [bool; MAX_BANDS] = core::array::from_fn(|_| r.below(5) != 0);
            let gg = 150 + r.below(100) as i32;
            for (s, p) in ORDER {
                let c = candidate(&lay, gg, &rule, &coded, s, p);
                if short && p {
                    assert!(c.is_none());
                    continue;
                }
                let Some(c) = c else { continue };
                seen += 1;
                for b in 0..lay.sf_bands() {
                    let d = rule.exponent(gg, b) - c.e[b];
                    assert!(d == 0 || d == 2, "row {row} b {b}: {d}");
                    if d == 2 {
                        assert!(s && !rule.scale && coded[b]);
                        finer += 1;
                    }
                    if coded[b] {
                        // The representation sends exactly that step.
                        let mut t = scalefac_of(&lay, &c, s, p);
                        t.sbg = lay.sbg;
                        assert_eq!(t.exponent(gg, b), c.e[b]);
                    }
                }
                if s == rule.scale && p == rule.preflag {
                    for b in (0..lay.sf_bands()).filter(|&b| coded[b]) {
                        assert_eq!(c.sf[b], rule.sf[b]); // Rule itself reproduces
                    }
                }
            }
        }
    }
    println!("candidates {seen}, finer bands {finer}");
    assert!(finer > 0 && seen > 5000);
}

fn scalefac_of(lay: &Layout, c: &sfrepr::Candidate, s: bool, p: bool) -> Scalefac {
    sfrepr::scalefac_of(lay, c, s, p)
}

/// 09 §9 ⑥c: a tie keeps `Rule` — one coded band at scalefactor 0 costs the same in every
/// representation.
#[test]
fn tie_keeps_rule() {
    let row = 1;
    let lay = Layout::long(row);
    let mut x = [0.0f32; 576];
    for (k, i) in lay.band(0).enumerate() {
        x[i] = if k % 2 == 0 { 0.3 } else { -0.2 };
    }
    let f = rule_fit(&x, row, 400).unwrap();
    assert!(f.sfc.sf.iter().all(|&v| v == 0) && !f.sfc.scale);
    let an = Analysed::new(&x, row);
    let gg = i32::from(f.gg);
    for set in [ReprSet::Full, ReprSet::Scales] {
        assert!(
            sfrepr::choose(&an, gg, &f.sfc, &f.ix, &f.plan, set, Count::Simple, None).is_none()
        );
    }
}

/// 09 §9 ⑥c: on thousands of granules the chosen representation's `part2 + part3` equals
/// what the 08 writers write, never exceeds `Rule`'s, keeps every coded band at its step or
/// one step finer, and sends zeros where `Rule` does; the reduced set keeps `preflag`.
#[test]
fn chosen_bits_are_written_bits() {
    let (mut n, mut won, mut won_s, mut pre_on) = (0usize, 0usize, 0usize, 0usize);
    for seed in 1..=1500u64 {
        let row = (seed % 3) as usize;
        let x = granule(seed * 7919, row);
        let budget = 300 + (seed % 9) as u32 * 150;
        let Some(f) = rule_fit(&x, row, budget) else {
            continue;
        };
        let an = Analysed::new(&x, row);
        let gg = i32::from(f.gg);
        let rule_cost = f.sfc.part2 + f.plan.bits;
        assert_eq!(written(&f.sfc, &f.ix, &f.plan, row), rule_cost as usize);
        n += 1;
        for (set, count) in [
            (ReprSet::Full, Count::Simple),
            (ReprSet::Full, Count::Exact),
            (ReprSet::Scales, Count::Simple),
        ] {
            let Some(c) = sfrepr::choose(&an, gg, &f.sfc, &f.ix, &f.plan, set, count, None) else {
                continue;
            };
            let cost = c.sfc.part2 + c.plan.bits;
            assert_eq!(
                written(&c.sfc, &c.ix, &c.plan, row),
                cost as usize,
                "seed {seed}"
            );
            if count == Count::Simple {
                assert!(cost < rule_cost, "seed {seed}");
            }
            if set == ReprSet::Scales {
                assert_eq!(c.sfc.preflag, f.sfc.preflag);
                won_s += 1;
            } else if count == Count::Simple {
                won += 1;
                pre_on += usize::from(c.sfc.preflag && !f.sfc.preflag);
            }
            for b in 0..21 {
                let band = an.lay.band(b);
                let coded = band.clone().any(|i| f.ix[i] != 0);
                if coded {
                    let d = f.sfc.exponent(gg, b) - c.sfc.exponent(gg, b);
                    assert!(d == 0 || d == 2);
                    if d == 0 {
                        assert!(band.clone().all(|i| c.ix[i] == f.ix[i]));
                    }
                } else {
                    assert!(band.clone().all(|i| c.ix[i] == 0));
                    assert_eq!(c.sfc.sf[b], 0);
                }
            }
            // sfb 21 is untouched.
            assert!(an.lay.band(21).all(|i| c.ix[i] == f.ix[i]));
        }
    }
    println!("granules {n}, Full wins {won} (preflag turned on {pre_on}), Scales wins {won_s}");
    assert!(n > 1000 && won > 50 && won_s > 0 && pre_on > 0);
}

/// 09 §9 ⑥c `scfsi`: granule 1 counts part 2 with granule 0's sharing — a granule 1 equal to
/// granule 0 takes granule 0's representation and shares every group; a representation
/// whose `preflag` differs from granule 0's shares nothing (p.102).
#[test]
fn granule1_counts_scfsi() {
    let mut found = 0;
    for seed in 1..=400u64 {
        let row = 1;
        let x = granule(seed * 104_729, row);
        let Some(f) = rule_fit(&x, row, 900) else {
            continue;
        };
        let an = Analysed::new(&x, row);
        let gg = i32::from(f.gg);
        let Some(g0) = sfrepr::choose(
            &an,
            gg,
            &f.sfc,
            &f.ix,
            &f.plan,
            ReprSet::Full,
            Count::Simple,
            None,
        ) else {
            continue;
        };
        // Granule 1 = the same spectrum and gain; Rule again, granule 0 = Bits' choice.
        let c = sfrepr::choose(
            &an,
            gg,
            &f.sfc,
            &f.ix,
            &f.plan,
            ReprSet::Full,
            Count::Simple,
            Some(&g0.sfc),
        )
        .expect("sharing granule 0's representation is cheaper than Rule");
        assert_eq!((c.sfc.scale, c.sfc.preflag), (g0.sfc.scale, g0.sfc.preflag));
        let shared = rate::with_scfsi(&c.sfc, &g0.sfc);
        assert_eq!(shared.scfsi, [true; 4], "seed {seed}");
        assert_eq!(shared.part2, 0);
        // The written length with scfsi = part 2 (with sharing) + part 3.
        assert_eq!(
            written(&shared, &c.ix, &c.plan, row),
            (shared.part2 + c.plan.bits) as usize
        );
        // Different preflag: no sharing at all.
        let mut other = c.sfc;
        other.preflag = !other.preflag;
        assert_eq!(rate::with_scfsi(&other, &g0.sfc).scfsi, [false; 4]);
        found += 1;
    }
    assert!(found > 10, "{found}");
}

/// The broadband stereo test signal of E-05c (T-26).
fn input(fs: u32, nch: u8, secs_x10: usize) -> Vec<f32> {
    let st = crate::e05c_tests::t26_signal(fs as usize * secs_x10 / 10, fs);
    if nch == 2 {
        st
    } else {
        st.iter().step_by(2).copied().collect()
    }
}

fn cfg(fs: u32, nch: u8, kbps: u16, q: QuantSearch, repr: SfRepr, preset: Preset) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
    // E-21 (D-0211 ②): written before the 128 segment's B4 values.
    c.overrides.rate_table = crate::RateTable::Off;
    c.preset = preset;
    c.overrides.quant_search = q;
    c.overrides.sf_repr = repr;
    c
}

/// `Rule` set explicitly = the default bytes, both searches, both presets; `Bits` changes
/// the bytes. E-04g: block switching off as when this was written (D-0126 turned it on — on
/// this short input the hull search at 128 kbps with block switching then finds no granule
/// where `Bits` wins, so the bytes stay equal).
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn rule_is_default_bytes() {
    let pcm = input(44_100, 2, 15);
    for q in [QuantSearch::Gain, QuantSearch::Hull] {
        for kbps in [64u16, 128] {
            let mut d =
                EncoderConfig::cbr(44_100, 2, kbps).with_output_rate(crate::RateSelect::Input);
            d.overrides.rate_table = crate::RateTable::Off;
            d.overrides.block_switching = false;
            d.overrides.quant_search = q;
            let base = encode_to_vec(d, &pcm).unwrap();
            for preset in [Preset::Normal, Preset::Fast] {
                let mut c = cfg(44_100, 2, kbps, q, SfRepr::Rule, preset);
                c.overrides.block_switching = false;
                assert_eq!(
                    encode_to_vec(c, &pcm).unwrap(),
                    base,
                    "{q:?} {kbps} {preset:?}"
                );
            }
            let mut b = cfg(44_100, 2, kbps, q, SfRepr::Bits, Preset::Normal);
            b.overrides.block_switching = false;
            assert_ne!(encode_to_vec(b, &pcm).unwrap(), base, "{q:?} {kbps}");
        }
    }
}

/// LSF rates refuse `Bits` (no LSF scalefactors yet, 09 §6.5.1 last item).
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn lsf_refuses_bits() {
    for fs in [16_000u32, 22_050, 24_000] {
        let c = cfg(fs, 1, 64, QuantSearch::Gain, SfRepr::Bits, Preset::Normal);
        assert!(matches!(
            Encoder::new(c),
            Err(crate::EncodeError::Unsupported(
                crate::stream::Feature::SfReprLsf
            ))
        ));
        let c = cfg(fs, 1, 64, QuantSearch::Gain, SfRepr::Rule, Preset::Normal);
        assert!(Encoder::new(c).is_ok());
    }
}

fn log_on() {
    LOG.with(|l| *l.borrow_mut() = Some(Vec::new()));
}

fn log_take() -> Vec<Choice> {
    LOG.with(|l| l.borrow_mut().take().unwrap_or_default())
}

/// Every run of `Bits` (full and reduced) × search × CBR 64/128 × 44.1/48/32 kHz stereo
/// (+ mono 44.1): budget and 4095 bits hold, every choice costs at most `Rule`'s at the same
/// gain (thousands of real granules — the encoder asserts the written bits per unit),
/// our decoder decodes to exactly N samples, two encodes and three push sizes give the same
/// bytes.
#[cfg(feature = "experiments")] // D-0138 ①: experiment values
#[test]
fn bits_streams_are_valid() {
    let mut choices: Vec<Choice> = Vec::new();
    for q in [QuantSearch::Gain, QuantSearch::Hull] {
        for preset in [Preset::Normal, Preset::Fast] {
            let mut runs = vec![(44_100u32, 1u8, 64u16)];
            for fs in [44_100u32, 48_000, 32_000] {
                for kbps in [64u16, 128] {
                    runs.push((fs, 2, kbps));
                }
            }
            for (fs, nch, kbps) in runs {
                let pcm = input(fs, nch, 10);
                let c = cfg(fs, nch, kbps, q, SfRepr::Bits, preset);
                log_on();
                let mp3 = encode_to_vec(c, &pcm).unwrap();
                let ch = log_take();
                let mut enc = Encoder::new(c).unwrap();
                enc.push(&pcm).unwrap();
                enc.flush().unwrap();
                let co = enc.coder_mut();
                assert!(co.log.iter().all(|g| g.used <= crate::hull::MAX_PART23));
                assert!(co.hull_log.iter().all(|s| s.used <= s.budget));
                if preset == Preset::Fast {
                    assert!(ch.iter().all(|c| c.chosen.1 == c.rule.1));
                }
                choices.extend(ch);
                assert_eq!(mp3, encode_to_vec(c, &pcm).unwrap(), "{q:?} {fs} {kbps}");
                for step in [1usize, 577, 4099] {
                    let mut c = c;
                    c.info_tag = InfoTagMode::Placeholder;
                    let mut e = Encoder::new(c).unwrap();
                    let mut out = Vec::new();
                    for part in pcm.chunks(step * usize::from(nch)) {
                        e.push(part).unwrap();
                        e.drain_into(&mut out);
                    }
                    e.flush().unwrap();
                    e.drain_into(&mut out);
                    let tag = e.info_frame().unwrap();
                    out[..tag.len()].copy_from_slice(tag);
                    assert_eq!(out, mp3, "{q:?} {fs} {kbps} step {step}");
                }
                let d = decode_all(
                    &mp3,
                    DecoderOptions {
                        trim: Trim::Gapless,
                        output_channels: None,
                    },
                );
                assert!(
                    d.flags
                        .iter()
                        .all(|(_, f)| !f.concealed && !f.main_data_missing),
                    "{q:?} {fs} {kbps}: concealed"
                );
                assert_eq!(d.pcm.len(), pcm.len(), "{q:?} {fs} {kbps}: length");
            }
        }
    }
    let worse = choices.iter().filter(|c| c.cost > c.rule_cost).count();
    let better = choices.iter().filter(|c| c.cost < c.rule_cost).count();
    println!("choices {}, better {better}, worse {worse}", choices.len());
    assert!(choices.len() > 3000);
    assert_eq!(worse, 0);
    assert!(better > 0);
}

/// One measured variant.
#[derive(Clone, Copy)]
struct Variant {
    name: &'static str,
    q: QuantSearch,
    repr: SfRepr,
    preset: Preset,
}

const VARIANTS: [Variant; 5] = [
    Variant {
        name: "Gain Rule",
        q: QuantSearch::Gain,
        repr: SfRepr::Rule,
        preset: Preset::Normal,
    },
    Variant {
        name: "Gain Bits(full)",
        q: QuantSearch::Gain,
        repr: SfRepr::Bits,
        preset: Preset::Normal,
    },
    Variant {
        name: "Gain Bits(scales)",
        q: QuantSearch::Gain,
        repr: SfRepr::Bits,
        preset: Preset::Fast,
    },
    Variant {
        name: "Hull Rule",
        q: QuantSearch::Hull,
        repr: SfRepr::Rule,
        preset: Preset::Normal,
    },
    Variant {
        name: "Hull Bits(full)",
        q: QuantSearch::Hull,
        repr: SfRepr::Bits,
        preset: Preset::Normal,
    },
];

/// Sums over the corpus of one `(kbps, variant)`.
#[derive(Default, Clone, Copy)]
struct Sums {
    /// Coded granule/channels (some bits), their part 2 and part 2 + 3.
    coded: usize,
    part2: u64,
    used: u64,
    scale: usize,
    preflag: usize,
    /// Band NMR under the model mask (count, Σ dB).
    nmr: (u64, f64),
    /// `choose` calls, wins, Σ (Rule cost − chosen cost).
    calls: usize,
    wins: usize,
    saved: u64,
    secs: f64,
    audio: f64,
}

/// E-05d measurement (09 §9 ⑥c, enc side): T-04c corpus × CBR 64/128, `Rule` vs `Bits`
/// (full / the fast preset's two scales) on the gain search and `Rule` vs `Bits` on the
/// hull search — part 2 share, `scalefac_scale`/`preflag` use, bits moved to part 3, band
/// NMR, encode speed (test build: includes the test logging, compare within a run).
/// `cargo test --release -p sori-mp3-enc --lib e05d_report -- --ignored --nocapture`
#[test]
#[ignore = "needs the T-04c corpus under refs/"]
fn e05d_report() {
    let items = crate::e04b_tests::corpus();
    assert!(!items.is_empty(), "no corpus");
    println!("E-05d corpus: {} items", items.len());
    for kbps in [64u16, 128] {
        let mut sums = [Sums::default(); VARIANTS.len()];
        let mut per_item = std::string::String::new();
        for (name, fs, nch, x) in &items {
            per_item += &format!("| {name} |");
            for (vi, v) in VARIANTS.iter().enumerate() {
                let c = cfg(*fs, *nch as u8, kbps, v.q, v.repr, v.preset);
                log_on();
                let t = std::time::Instant::now();
                let mut enc = Encoder::new(c).unwrap();
                enc.push(x).unwrap();
                enc.flush().unwrap();
                let secs = t.elapsed().as_secs_f64();
                let ch = log_take();
                let s = &mut sums[vi];
                s.secs += secs;
                s.audio += x.len() as f64 / (*nch as f64 * f64::from(*fs));
                s.calls += ch.len();
                for c in &ch {
                    if c.cost < c.rule_cost {
                        s.wins += 1;
                        s.saved += u64::from(c.rule_cost - c.cost);
                    }
                }
                let (mut p2, mut used, mut n) = (0u64, 0u64, 0usize);
                for g in &enc.coder_mut().log {
                    if g.used == 0 {
                        continue;
                    }
                    n += 1;
                    p2 += u64::from(g.part2);
                    used += u64::from(g.used);
                    s.scale += usize::from(g.scale);
                    s.preflag += usize::from(g.preflag);
                    s.nmr.0 += u64::from(g.nmr_mask.0);
                    s.nmr.1 += g.nmr_mask.1;
                }
                s.coded += n;
                s.part2 += p2;
                s.used += used;
                per_item += &format!(" {:.1} |", 100.0 * p2 as f64 / used.max(1) as f64);
            }
            per_item += "\n";
        }
        println!("\n== CBR {kbps}: part 2 share % per item ({})", {
            let v: Vec<&str> = VARIANTS.iter().map(|v| v.name).collect();
            v.join(" | ")
        });
        println!("{per_item}");
        println!("| variant | part2 % | scale use | preflag use | part2 b/gr | part3 b/gr | NMR dB (mean band) | wins/calls | saved b/win | ×realtime |");
        for (v, s) in VARIANTS.iter().zip(&sums) {
            let n = s.coded.max(1) as f64;
            println!(
                "| {} | {:.2} | {:.3} | {:.3} | {:.1} | {:.1} | {:.3} | {}/{} ({:.1} %) | {:.1} | {:.1} |",
                v.name,
                100.0 * s.part2 as f64 / s.used.max(1) as f64,
                s.scale as f64 / n,
                s.preflag as f64 / n,
                s.part2 as f64 / n,
                (s.used - s.part2) as f64 / n,
                s.nmr.1 / s.nmr.0.max(1) as f64,
                s.wins,
                s.calls,
                100.0 * s.wins as f64 / s.calls.max(1) as f64,
                s.saved as f64 / s.wins.max(1) as f64,
                s.audio / s.secs
            );
        }
    }
}

/// 09 §9 ⑥c short blocks: only the two scales (`p = 0`), part 2 + part 3 = the written
/// bits, `subblock_gain` kept.
#[test]
fn short_blocks_scale_only() {
    log_on();
    let (mut n, mut won) = (0usize, 0usize);
    for seed in 1..=600u64 {
        let row = (seed % 3) as usize;
        let mut r = Rng(seed * 31 + 7);
        let sbg = [r.below(3) as u8, r.below(2) as u8, 0];
        let lay = Layout::new(row, BlockType::Short, sbg);
        let mut x = [0.0f32; 576];
        for b in 0..39 {
            if r.below(4) == 0 {
                continue;
            }
            let a = (0.6 + r.next()) * (-(b as f32) * 0.08).exp() / f32::from(1 + 3 * sbg[b % 3]);
            for i in lay.band(b) {
                x[i] = a * r.next();
            }
        }
        let an = Analysed::with_layout(&x, lay);
        let init = rate::init(&an, &an.flat_mask(), row);
        let sfc = rate::represent_short(&init.sf, init.scale, sbg);
        let f = rate::search_gg(
            &an,
            &sfc,
            init.gg0,
            250 + (seed % 7) as u32 * 120,
            None,
            row,
        );
        if f.fallback {
            continue;
        }
        n += 1;
        let gg = i32::from(f.gg);
        if let Some(c) = sfrepr::choose(
            &an,
            gg,
            &f.sfc,
            &f.ix,
            &f.plan,
            ReprSet::Full,
            Count::Exact,
            None,
        ) {
            won += 1;
            assert!(c.sfc.short && !c.sfc.preflag && c.sfc.sbg == sbg);
            assert_ne!(c.sfc.scale, f.sfc.scale);
            assert_eq!(
                written(&c.sfc, &c.ix, &c.plan, row),
                (c.sfc.part2 + c.plan.bits) as usize
            );
        }
    }
    let log = log_take();
    assert!(log.iter().all(|c| c.short && !c.chosen.1));
    println!("short granules {n}, wins {won}");
    assert!(n > 400 && won > 0);
}

/// Writes `Bits` streams (search × CBR 64/128 × 44.1/48/32 kHz stereo, 3 s) to
/// `$E05D_OUT/<q>-<fs>-<kbps>.mp3` with the input length in the name, for an ffmpeg decode
/// check outside the test.
/// `E05D_OUT=dir cargo test --release -p sori-mp3-enc --lib e05d_write_streams -- --ignored`
#[test]
#[ignore = "writes files for the ffmpeg check"]
fn e05d_write_streams() {
    let dir = std::env::var("E05D_OUT").expect("E05D_OUT");
    for (qn, q) in [("gain", QuantSearch::Gain), ("hull", QuantSearch::Hull)] {
        for fs in [44_100u32, 48_000, 32_000] {
            for kbps in [64u16, 128] {
                let pcm = input(fs, 2, 30);
                let mp3 =
                    encode_to_vec(cfg(fs, 2, kbps, q, SfRepr::Bits, Preset::Normal), &pcm).unwrap();
                let n = pcm.len() / 2;
                std::fs::write(format!("{dir}/{qn}-{fs}-{kbps}-n{n}.mp3"), mp3).unwrap();
            }
        }
    }
}
