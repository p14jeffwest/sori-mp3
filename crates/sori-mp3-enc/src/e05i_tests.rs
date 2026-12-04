//! Task E-05i: T-44 finding I (L = R `Hull` loss), the `Hull` default `hull_gg1 = Search`
//! (D-0147 ③) and the `Hull` scfsi with a SHORT granule (11172-3 2.4.3.4).
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::needless_range_loop,
    clippy::too_many_lines,
    clippy::format_push_string,
    clippy::many_single_char_names
)]

extern crate std;
use std::println;

use crate::encoder::GranuleLog;
use crate::hull::{HullGg1, QuantSearch};
use crate::stereo::MsStereo;
use crate::stream::{Encoder, EncoderConfig, InfoTagMode};
use std::string::String;
use std::vec::Vec;

fn vocalise() -> Option<(u32, Vec<f32>)> {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../refs/extra/corpus/vocal-solo-vocalise.wav");
    crate::e04b_tests::read_wav(&p).map(|(fs, _, x)| (fs, x))
}

/// Encode with the log; returns (mp3, granule logs, hull frame stats).
pub(crate) fn run(
    cfg: EncoderConfig,
    x: &[f32],
) -> (Vec<u8>, Vec<GranuleLog>, Vec<crate::hull::HullStats>) {
    let mut c = cfg;
    c.info_tag = InfoTagMode::Placeholder;
    let mut enc = Encoder::new(c).unwrap();
    enc.push(x).unwrap();
    enc.flush().unwrap();
    let mut mp3 = Vec::new();
    enc.drain_into(&mut mp3);
    if let Some(tag) = enc.info_frame() {
        mp3[..tag.len()].copy_from_slice(tag);
    }
    let log = core::mem::take(&mut enc.coder_mut().log);
    let hl = core::mem::take(&mut enc.coder_mut().hull_log);
    (mp3, log, hl)
}

fn lr_cfg(fs: u32, nch: u8, kbps: u16, q: QuantSearch, g: HullGg1) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
    c.overrides.block_switching = false;
    c.overrides.long_blocks_only = true;
    c.overrides.ms_stereo = MsStereo::LrOnly;
    c.overrides.quant_search = q;
    c.overrides.hull_gg1 = g;
    c
}

/// Finding I probe: per long sfb mean NMR (dB, bands with energy), noise share and part 3
/// bits, `Gain` vs `Hull`, mono at `kbps / 2` and L = R at `kbps`.
#[test]
#[ignore = "E-05i probe (prints, refs/extra/corpus)"]
fn e05i_probe_bands() {
    let Some((fs, x)) = vocalise() else {
        println!("skip");
        return;
    };
    let lr: Vec<f32> = x.iter().flat_map(|&v| [v, v]).collect();
    let kbps: u16 = std::env::var("E05I_KBPS").map_or(128, |v| v.parse().unwrap());
    for (label, nch, k, pcm) in [("mono", 1u8, kbps / 2, &x), ("L=R", 2, kbps, &lr)] {
        for (name, q, g) in [
            ("Gain", QuantSearch::Gain, HullGg1::Search),
            ("Hull+Search", QuantSearch::Hull, HullGg1::Search),
            ("Hull+Log", QuantSearch::Hull, HullGg1::Log),
        ] {
            let (_, log, _) = run(lr_cfg(fs, nch, k, q, g), pcm);
            let mut nmr = [0f64; 22];
            let mut cnt = [0u32; 22];
            let mut bits = [0f64; 22];
            let mut noise = [0f64; 22];
            let mut used = 0f64;
            let mut budget = 0f64;
            let mut over = 0u32;
            for l in &log {
                used += f64::from(l.used);
                budget += f64::from(l.budget);
                for b in 0..22 {
                    bits[b] += f64::from(l.bands.bits[b]);
                    noise[b] += f64::from(l.bands.noise[b]);
                    if l.bands.mask[b] > 0.0 && l.bands.noise[b] > 0.0 {
                        let d = 10.0 * f64::from(l.bands.noise[b] / l.bands.mask[b]).log10();
                        nmr[b] += d;
                        cnt[b] += 1;
                        if d > 0.0 {
                            over += 1;
                        }
                    }
                }
            }
            let n = log.len() as f64;
            let tot_noise: f64 = noise.iter().sum();
            let mut s = std::format!(
                "{label} {k} {name}: used/budget {:.3} over-mask {} ",
                used / budget,
                over
            );
            for b in 0..22 {
                s += &std::format!(
                    "| {b}: {:.1}dB {:.0}b {:.0}% ",
                    nmr[b] / f64::from(cnt[b].max(1)),
                    bits[b] / n,
                    100.0 * noise[b] / tot_noise
                );
            }
            println!("{s}");
            // Band 14: NMR percentiles and zeroed (bits 0, energy present) granules.
            let mut v: Vec<(f64, bool)> = log
                .iter()
                .filter(|l| l.bands.mask[14] > 0.0 && l.bands.noise[14] > 0.0)
                .map(|l| {
                    (
                        10.0 * f64::from(l.bands.noise[14] / l.bands.mask[14]).log10(),
                        l.bands.bits[14] == 0,
                    )
                })
                .collect();
            for (i, l) in log.iter().enumerate() {
                if l.bands.bits[14] == 0
                    && l.bands.noise[14] > 1e3 * l.bands.mask[14]
                    && l.bands.mask[14] > 0.0
                {
                    let e: Vec<String> = (0..22)
                        .map(|b| {
                            std::format!(
                                "{:.0}/{}",
                                10.0 * f64::from(l.bands.noise[b] / l.bands.mask[b].max(1e-30))
                                    .log10(),
                                l.bands.bits[b]
                            )
                        })
                        .collect();
                    println!(
                        "  zeroed14 granule-unit {i} used {} budget {} {:?}",
                        l.used, l.budget, e
                    );
                }
            }
            v.sort_by(|a, b| a.0.total_cmp(&b.0));
            let pc = |q: f64| v[((v.len() - 1) as f64 * q) as usize].0;
            let zeroed = v.iter().filter(|t| t.1).count();
            let worst: Vec<String> = v
                .iter()
                .rev()
                .take(8)
                .map(|t| std::format!("{:.1}{}", t.0, if t.1 { "z" } else { "" }))
                .collect();
            println!(
                "  sfb14 n {} p50 {:.1} p90 {:.1} p99 {:.1} zeroed {zeroed} worst {:?}",
                v.len(),
                pc(0.5),
                pc(0.9),
                pc(0.99),
                worst
            );
        }
    }
}

/// Finding I probe: the full-scale click near 0.1 s (input granules 6–9) — per coded
/// granule bits, budget and model NMR of the first 16 granules, `Gain` vs `Hull`.
#[test]
#[ignore = "E-05i probe (prints, refs/extra/corpus)"]
fn e05i_probe_click() {
    let Some((fs, x)) = vocalise() else {
        println!("skip");
        return;
    };
    let kbps: u16 = std::env::var("E05I_KBPS").map_or(64, |v| v.parse().unwrap());
    let blocks = std::env::var("E05I_BLOCKS").is_ok();
    for (name, q, g) in [
        ("Gain", QuantSearch::Gain, HullGg1::Search),
        ("Hull+Search", QuantSearch::Hull, HullGg1::Search),
    ] {
        let mut c = lr_cfg(fs, 1, kbps, q, g);
        if blocks {
            c.overrides.block_switching = true;
            c.overrides.long_blocks_only = false;
        }
        let (_, log, hl) = run(c, &x);
        println!("== {name} mono {kbps} blocks {blocks}");
        for (i, l) in log.iter().enumerate().take(18) {
            let (n, s) = l.nmr_mask;
            let worst = (0..22)
                .filter(|&b| l.bands.mask[b] > 0.0 && l.bands.noise[b] > 0.0)
                .map(|b| 10.0 * f64::from(l.bands.noise[b] / l.bands.mask[b]).log10())
                .fold(f64::NEG_INFINITY, f64::max);
            println!(
                "gr {i}: {:?} budget {} used {} gg? part2 {} nmr mean {:.1} worst {:.1}",
                l.block,
                l.budget,
                l.used,
                l.part2,
                s / f64::from(n.max(1)),
                worst
            );
        }
        for (f, h) in hl.iter().enumerate().take(9) {
            println!(
                "frame {f}: budget {} used {} est {} gap {} slack {} no_edge {} widened {} trace {:?}",
                h.budget, h.used, h.est, h.gap, h.slack, h.no_edge, h.widened, h.trace
            );
        }
    }
}

/// Bursts of noise after near-silence (granules coded as zero next to SHORT ones) over a
/// quiet tone: `nch` interleaved channels, the second channel delayed by `lag` samples.
fn bursts(fs: u32, secs: f32, nch: usize, lag: usize) -> Vec<f32> {
    let n = (fs as f32 * secs) as usize;
    let mut s = 0x9e37_79b9_7f4a_7c15u64;
    let mut rnd = || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        ((s >> 11) as f32 / (1u64 << 53) as f32) * 2.0 - 1.0
    };
    let mono: Vec<f32> = (0..n + lag)
        .map(|i| {
            let p = i % 6000;
            let env = if p < 1500 {
                0.0
            } else {
                0.6 * (-((p - 1500) as f32) / 900.0).exp()
            };
            let tone = 0.002 * (i as f32 * 0.031).sin() * f32::from(u8::from(i % 24_000 > 12_000));
            env * rnd() + tone
        })
        .collect();
    let mut out = Vec::with_capacity(n * nch);
    for i in 0..n {
        out.push(mono[i + lag]);
        if nch == 2 {
            // A small side signal late in each burst: S quiet (zero-coded) at the attack.
            let side = if i % 6000 > 2400 { 0.01 * rnd() } else { 0.0 };
            out.push(mono[i] + side);
        }
    }
    out
}

/// 11172-3 2.4.3.4: no `scfsi` bit for a channel with a SHORT granule in the frame — every
/// quantiser path (`Gain`, `Hull` × gg1 rules, `MsHull`, `sf_repr = Bits`, `sf_smooth`).
#[test]
fn e05i_no_scfsi_with_short_granule() {
    use crate::sfrepr::SfRepr;
    use crate::smooth::SfSmooth;
    use sori_mp3_core::{BlockType, FrameIter, InfoTag, SideInfo};
    let mut short_frames = 0usize;
    for (fs, kbps) in [(44_100u32, 64u16), (48_000, 128), (32_000, 96)] {
        for nch in [1u8, 2] {
            for lag in [0usize, 37] {
                let pcm = bursts(fs, 1.5, usize::from(nch), lag);
                for q in [QuantSearch::Gain, QuantSearch::Hull] {
                    for ms in [MsStereo::LrOnly, MsStereo::MsHull] {
                        if ms == MsStereo::MsHull && (nch == 1 || q == QuantSearch::Gain) {
                            continue;
                        }
                        for (repr, smooth) in [
                            (SfRepr::Rule, SfSmooth::Off),
                            (SfRepr::Bits, SfSmooth::Off),
                            (SfRepr::Rule, SfSmooth::Equal),
                        ] {
                            let mut c = EncoderConfig::cbr(fs, nch, kbps)
                                .with_output_rate(crate::RateSelect::Input);
                            c.overrides.quant_search = q;
                            c.overrides.ms_stereo = ms;
                            c.overrides.sf_repr = repr;
                            c.overrides.sf_smooth = smooth;
                            let (mp3, _, _) = run(c, &pcm);
                            for (i, f) in FrameIter::new(&mp3).enumerate() {
                                if InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
                                    continue;
                                }
                                let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
                                for ch in 0..usize::from(f.header.channels()) {
                                    let short = si.gr[0][ch].block_type == BlockType::Short
                                        || si.gr[1][ch].block_type == BlockType::Short;
                                    short_frames += usize::from(short);
                                    assert!(
                                    !(short && si.scfsi[ch].iter().any(|&b| b)),
                                    "{fs} {kbps} {nch} {q:?} {ms:?} {repr:?} {smooth:?}: frame \
                                     {i} ch {ch} scfsi {:?} with a SHORT granule",
                                    si.scfsi[ch]
                                );
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(short_frames > 100, "SHORT frames {short_frames}");
}

fn scfsi_short(mp3: &[u8]) -> u32 {
    use sori_mp3_core::{BlockType, FrameIter, InfoTag, SideInfo};
    let mut n = 0;
    for f in FrameIter::new(mp3) {
        if InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
            continue;
        }
        let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
        for ch in 0..usize::from(f.header.channels()) {
            let short = si.gr[0][ch].block_type == BlockType::Short
                || si.gr[1][ch].block_type == BlockType::Short;
            n += u32::from(short && si.scfsi[ch].iter().any(|&b| b));
        }
    }
    n
}

pub(crate) fn snr_db(x: &[f32], d: &[f32]) -> f64 {
    let (mut s, mut e) = (0f64, 0f64);
    for (&a, &b) in x.iter().zip(d) {
        s += f64::from(a).powi(2);
        e += f64::from(a - b).powi(2);
    }
    10.0 * (s / e.max(1e-30)).log10()
}

/// E-05i measurement: T-04c 24 items × CBR 64/96/128, the current default blocks (on +
/// G 15), `LrOnly + Hull` and `MsHull + Hull` (`hull_gg1` default = `Search`) — model NMR
/// (mean band NMR under the model mask), decode SNR (whole item, pooled), frames with
/// `scfsi` next to a SHORT granule, ×realtime; then `vocal-solo-vocalise` L = R at 96/128
/// (blocks on and off) against `Gain` and the mono copy at half the rate.
/// `cargo test --release -p sori-mp3-enc --features experiments --lib e05i_report -- --ignored --nocapture`
#[test]
#[ignore = "needs the T-04c corpus under refs/"]
fn e05i_report() {
    let items = crate::e04b_tests::corpus();
    assert!(!items.is_empty(), "no corpus");
    println!("E-05i corpus: {} items", items.len());
    println!("| CBR | path | model NMR dB | decode SNR dB | scfsi+SHORT ch-frames | ×realtime |");
    println!("|---|---|---|---|---|---|");
    for kbps in [64u16, 96, 128] {
        for (name, ms) in [
            ("LrOnly + Hull", MsStereo::LrOnly),
            ("MsHull + Hull", MsStereo::MsHull),
        ] {
            let (mut nmr, mut nn, mut s, mut e, mut bad, mut secs, mut audio) =
                (0f64, 0u64, 0f64, 0f64, 0u32, 0f64, 0f64);
            for (_, fs, nch, x) in &items {
                let mut c = EncoderConfig::cbr(*fs, *nch as u8, kbps)
                    .with_output_rate(crate::RateSelect::Input);
                c.overrides.quant_search = QuantSearch::Hull;
                c.overrides.hull_gg1 = HullGg1::Search;
                if *nch == 2 {
                    c.overrides.ms_stereo = ms;
                }
                let t = std::time::Instant::now();
                let (mp3, log, _) = run(c, x);
                secs += t.elapsed().as_secs_f64();
                audio += x.len() as f64 / (*nch as f64 * f64::from(*fs));
                for l in &log {
                    nn += u64::from(l.nmr_mask.0);
                    nmr += l.nmr_mask.1;
                }
                let d = crate::e06a_tests::decode(&mp3);
                for (&a, &b) in x.iter().zip(&d) {
                    s += f64::from(a).powi(2);
                    e += f64::from(a - b).powi(2);
                }
                bad += scfsi_short(&mp3);
            }
            println!(
                "| {kbps} | {name} | {:.3} | {:.2} | {bad} | {:.1} |",
                nmr / nn.max(1) as f64,
                10.0 * (s / e).log10(),
                audio / secs
            );
        }
    }
    let Some((fs, x)) = vocalise() else {
        println!("vocalise: skip");
        return;
    };
    let lr: Vec<f32> = x.iter().flat_map(|&v| [v, v]).collect();
    println!("\nvocal-solo-vocalise decode SNR dB (whole item / without 2880..6912 = the click)");
    println!("| blocks | kbps | input | Gain | Hull + Search | Gain − Hull |");
    println!("|---|---|---|---|---|---|");
    let cut = |v: &[f32], nch: usize| -> Vec<f32> {
        v.iter()
            .enumerate()
            .filter(|(i, _)| !(2880..6912).contains(&(i / nch)))
            .map(|(_, &a)| a)
            .collect()
    };
    for blocks in [true, false] {
        for kbps in [96u16, 128] {
            for (label, nch, k, pcm) in [("L=R", 2usize, kbps, &lr), ("mono", 1, kbps / 2, &x)] {
                let mut r = [(0f64, 0f64); 2];
                for (j, q) in [QuantSearch::Gain, QuantSearch::Hull]
                    .into_iter()
                    .enumerate()
                {
                    let mut c = lr_cfg(fs, nch as u8, k, q, HullGg1::Search);
                    if blocks {
                        let d = EncoderConfig::cbr(fs, nch as u8, k)
                            .with_output_rate(crate::RateSelect::Input)
                            .overrides;
                        c.overrides.block_switching = d.block_switching;
                        c.overrides.long_blocks_only = d.long_blocks_only;
                    }
                    let (mp3, _, _) = run(c, pcm);
                    let d = crate::e06a_tests::decode(&mp3);
                    r[j] = (snr_db(pcm, &d), snr_db(&cut(pcm, nch), &cut(&d, nch)));
                }
                println!(
                    "| {} | {kbps} | {label} {k} | {:.2} / {:.2} | {:.2} / {:.2} | {:.2} / {:.2} |",
                    if blocks { "on" } else { "off" },
                    r[0].0,
                    r[0].1,
                    r[1].0,
                    r[1].1,
                    r[0].0 - r[1].0,
                    r[0].1 - r[1].1
                );
            }
        }
    }
}

/// Finding I probe: L = R at `kbps` against mono at `kbps / 2` (the same bits per channel)
/// on the hull path, `Log` and `Search` — per granule the two channels' units (bits,
/// global gain) and the mono unit, and the frame bits.
#[test]
#[ignore = "E-05i probe (prints, refs/extra/corpus)"]
fn e05i_probe_lr_vs_mono() {
    let Some((fs, x)) = vocalise() else {
        println!("skip");
        return;
    };
    let lr: Vec<f32> = x.iter().flat_map(|&v| [v, v]).collect();
    for kbps in [96u16, 128] {
        for g in [HullGg1::Log, HullGg1::Search] {
            let (_, lm, hm) = run(lr_cfg(fs, 1, kbps / 2, QuantSearch::Hull, g), &x);
            let (_, ls, hs) = run(lr_cfg(fs, 2, kbps, QuantSearch::Hull, g), &lr);
            let pairs = ls.len() / 2;
            let (mut ch_diff, mut sum_abs, mut same_as_mono) = (0usize, 0f64, 0usize);
            for k in 0..pairs.min(lm.len()) {
                let (l, r) = (&ls[2 * k], &ls[2 * k + 1]);
                ch_diff += usize::from(l.used != r.used);
                let d = f64::from(l.used) - f64::from(lm[k].used);
                sum_abs += d.abs();
                same_as_mono += usize::from(l.used == lm[k].used && r.used == lm[k].used);
            }
            let fm: f64 = hm.iter().map(|h| f64::from(h.used)).sum::<f64>() / hm.len() as f64;
            let fs2: f64 = hs.iter().map(|h| f64::from(h.used)).sum::<f64>() / hs.len() as f64;
            let gap = |h: &[crate::hull::HullStats]| {
                h.iter().map(|s| f64::from(s.gap)).sum::<f64>() / h.len() as f64
            };
            println!(
                "{kbps} {g:?}: granules {pairs}/{} — L ≠ R bits {ch_diff}, unit bits = mono {same_as_mono} \
                 ({:.1} %), mean |L − mono| {:.1} b; frame bits L=R/2 {:.1} vs mono {:.1}; gap \
                 corrections/frame {:.2} vs {:.2}",
                lm.len(),
                100.0 * same_as_mono as f64 / pairs as f64,
                sum_abs / pairs as f64,
                fs2 / 2.0,
                fm,
                gap(&hs),
                gap(&hm)
            );
        }
    }
}

/// A vocalise-like line (harmonic voice with vibrato over a quiet noise floor) with one
/// full-scale click at 0.10 s — the finding I mechanism without the corpus.
pub(crate) fn voice_with_click(fs: u32, secs: f32) -> Vec<f32> {
    let n = (fs as f32 * secs) as usize;
    let mut s = 0x2545_f491_4f6c_dd1du64;
    let mut rnd = || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        ((s >> 11) as f32 / (1u64 << 53) as f32) * 2.0 - 1.0
    };
    let click = (0.10 * fs as f32) as usize;
    let mut ph = 0f32;
    (0..n)
        .map(|i| {
            let t = i as f32 / fs as f32;
            let f0 = 220.0 * (1.0 + 0.012 * (2.0 * core::f32::consts::PI * 5.5 * t).sin());
            ph += 2.0 * core::f32::consts::PI * f0 / fs as f32;
            let mut v = 0f32;
            for h in 1..=8u8 {
                v += (0.25 / f32::from(h)) * (f32::from(h) * ph).sin();
            }
            let att = (t / 0.05).min(1.0);
            let k = if (click..click + 64).contains(&i) {
                0.99 * if (i - click) % 2 == 0 { 1.0 } else { -1.0 }
            } else {
                0.0
            };
            (att * v + 0.003 * rnd() + k).clamp(-1.0, 1.0)
        })
        .collect()
}

/// D-0154 ③ (E-05i ②, the enc twin of `t44_lr_vocalise`): with blocks off (long only,
/// `LrOnly`), the decode SNR gap `Gain − Hull` (default `hull_gg1 = Search`) of an L = R
/// copy at `k` kbps stays within 2 dB of the mono gap at `k / 2` (the same bits per
/// channel) — `Hull` treats two equal channels as two mono channels.
#[test]
fn e05i_lr_gap_matches_mono_half_rate() {
    let fs = 44_100u32;
    let x = voice_with_click(fs, 1.2);
    let lr: Vec<f32> = x.iter().flat_map(|&v| [v, v]).collect();
    for kbps in [96u16, 128] {
        let gap = |nch: u8, k: u16, pcm: &[f32]| {
            let mut snr = [0f64; 2];
            for (j, q) in [QuantSearch::Gain, QuantSearch::Hull]
                .into_iter()
                .enumerate()
            {
                let c = lr_cfg(fs, nch, k, q, HullGg1::default());
                let (mp3, _, _) = run(c, pcm);
                snr[j] = snr_db(pcm, &crate::e06a_tests::decode(&mp3));
            }
            snr[0] - snr[1]
        };
        let (g_lr, g_mono) = (gap(2, kbps, &lr), gap(1, kbps / 2, &x));
        println!(
            "{kbps}: Gain − Hull L=R {g_lr:.2} dB, mono {} {g_mono:.2} dB",
            kbps / 2
        );
        assert!(
            g_lr <= g_mono + 2.0,
            "{kbps}: L = R gap {g_lr:.2} dB > mono gap {g_mono:.2} + 2 dB"
        );
    }
}
