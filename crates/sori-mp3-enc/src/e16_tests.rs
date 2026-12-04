//! Task E-16 (design 19 §3, §6): the LSF `scalefac_compress` choice (③ — closed form =
//! the 19 §3.2 enumeration, the 02 §4.3 read-back, never more bits than MPEG-1, the hand
//! example `sfc` 184 / 27 bits), the L1 unit checks (④ — LSF model tables, `init` within the
//! row 0 widths, part 2 = Σ n·slen, budgets), the L3 rounding of `⌊p·f_s/200⌋`, and the
//! enc measurement report (`#[ignore]`, 19 §4 꼴 — reference only). Compiled with the
//! `experiments` feature only; the public-interface tests are `tests/e16_lsf.rs`.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    clippy::doc_markdown,
    clippy::uninlined_format_args,
    clippy::needless_range_loop
)]

extern crate std;

use alloc::format;
use alloc::vec::Vec;
use std::println;

use sori_mp3_core::scalefac::read_lsf;
use sori_mp3_core::tables::{NR_OF_SFB, SFB_LONG};
use sori_mp3_core::{BitReader, BitWriter, BlockType, GranuleChannel};

use crate::bandwidth::Cutoff;
use crate::e04_tests::Rng;
use crate::e05c_tests::t26_signal;
use crate::e05f_tests::clap_signal;
use crate::lsf::{self, choose_compress_lsf, choose_compress_lsf_ref, decode, represent_lsf};
use crate::rate;
use crate::{Encoder, EncoderConfig, LsfLowpass, LsfQuant, QuantShape};

/// Row 0 widths per value: long sfb 0–10 four bits, 11–20 three; short sfb 0–5 four, 6–11
/// three (19 §3.2 — the MPEG-1 SFMAX).
fn cap(short: bool, k: usize) -> u8 {
    if short {
        if k < 18 {
            15
        } else {
            7
        }
    } else {
        rate::sfmax(k)
    }
}

/// Write `sf` with `lsf::write_part2` and read it back with the decoder's 02 §4.3 reader.
fn read_back(sf: &[u8], short: bool) -> (Vec<u8>, u16, u32) {
    let s = represent_lsf(sf, false, short, [0; 3]);
    let mut w = BitWriter::new();
    lsf::write_part2(&mut w, &s);
    let written = w.bit_len() as u32;
    let bytes = w.into_bytes();
    let gc = GranuleChannel {
        scalefac_compress: s.compress,
        window_switching_flag: short,
        block_type: if short {
            BlockType::Short
        } else {
            BlockType::Normal
        },
        ..GranuleChannel::default()
    };
    let mut r = BitReader::new(&bytes);
    let got = read_lsf(&mut r, &gc, false).unwrap();
    let v: Vec<u8> = if short {
        (0..36).map(|k| got.s[k / 3][k % 3]).collect()
    } else {
        got.l[..21].to_vec()
    };
    assert_eq!(u32::from(got.part2_bits), written);
    assert!(!got.preflag);
    (v, got.part2_bits, s.part2)
}

/// 19 §3.2 손계산 예 (verify_lsf_path.py 4): MPEG-1 `scalefac_compress` 9 / 42 bits, LSF
/// `sfc` 184 (row 0, slen (2, 1, 2, 0)) / 27 bits.
#[test]
fn hand_example() {
    let sf = [
        3u8, 3, 2, 2, 2, 1, 1, 1, 1, 0, 0, 2, 2, 1, 1, 0, 0, 0, 0, 0, 0,
    ];
    let mut full = [0u8; rate::MAX_BANDS];
    full[..21].copy_from_slice(&sf);
    let m1 = rate::represent_plain(&full, false);
    assert_eq!((m1.compress, m1.part2), (9, 42));
    assert_eq!(choose_compress_lsf(&sf, false), Some((184, 27)));
    assert_eq!(choose_compress_lsf_ref(&sf, false), Some((184, 27)));
    assert_eq!(decode(184), ([2, 1, 2, 0], 0));
    let (v, bits, part2) = read_back(&sf, false);
    assert_eq!(v, sf);
    assert_eq!((bits, part2), (27, 27));
}

/// 19 §6 ③: on 10⁵ random scalefactor sets (long and short, values within the row 0 widths,
/// some with zero tails so row 1 wins) the closed form equals the enumeration, the code reads
/// back to the same values with `part2` bits (every 8th set), and never needs more bits than
/// the MPEG-1 representation.
#[test]
fn choose_equals_enumeration() {
    let mut rng = Rng(0x05ee_de16);
    let (mut row1, mut saved, mut n) = ([0usize; 2], [0u64; 2], [0u64; 2]);
    for t in 0..100_000usize {
        let short = t % 2 == 1;
        let len = if short { 36 } else { 21 };
        let mut sf = [0u8; 36];
        // Per set a ceiling per part, so the needs vary.
        let top: [u64; 4] = core::array::from_fn(|_| rng.next() % 17);
        let tail = rng.next() % 4 == 0;
        for k in 0..len {
            let part = k * 4 / len;
            let c = u64::from(cap(short, k)).min(top[part]);
            sf[k] = (rng.next() % (c + 1)) as u8;
            if tail && k >= len - if short { 6 } else { 3 } {
                sf[k] = 0;
            }
        }
        let fast = choose_compress_lsf(&sf[..len], short);
        let slow = choose_compress_lsf_ref(&sf[..len], short);
        assert_eq!(fast, slow, "set {t} short={short}: {:?}", &sf[..len]);
        let (sfc, bits) = fast.unwrap();
        let (slen, row) = decode(sfc);
        let nr = NR_OF_SFB[row][usize::from(short)];
        let sum: u32 = (0..4).map(|p| u32::from(nr[p]) * u32::from(slen[p])).sum();
        assert_eq!(sum, bits);
        assert!(sfc < 500);
        if row == 1 {
            row1[usize::from(short)] += 1;
        }
        let mut full = [0u8; rate::MAX_BANDS];
        full[..len].copy_from_slice(&sf[..len]);
        let mpeg1 = if short {
            rate::represent_short(&full, false, [0; 3]).part2
        } else {
            rate::represent_plain(&full, false).part2
        };
        assert!(bits <= mpeg1, "set {t}: LSF {bits} > MPEG-1 {mpeg1}");
        saved[usize::from(short)] += u64::from(mpeg1 - bits);
        n[usize::from(short)] += 1;
        if t % 8 < 2 {
            let (v, b, part2) = read_back(&sf[..len], short);
            assert_eq!(v, sf[..len].to_vec(), "set {t}: read back");
            assert_eq!(u32::from(b), part2);
        }
    }
    assert!(row1[0] > 0 && row1[1] > 0, "row 1 never chosen: {row1:?}");
    println!(
        "E-16 ③: row 1 chosen long {} / short {}; mean saving vs MPEG-1 long {:.2} / short {:.2} bits",
        row1[0],
        row1[1],
        saved[0] as f64 / n[0] as f64,
        saved[1] as f64 / n[1] as f64
    );
}

/// L3: `⌊p·f_s/200⌋` through `Cutoff::from_hz` gives the line of the exact `p·f_s/200`
/// (14 §2.1: line-level `round(5.76·p)` inside long sfb 21, else the nearest boundary, ties
/// wider) for every `p` ∈ 70..=100 at the three LSF rates.
#[test]
fn lowpass_floor_equals_exact() {
    for fs in [24_000u32, 22_050, 16_000] {
        let row = crate::e14_tests::row_of(fs);
        let long = &SFB_LONG[row];
        for p in 70u32..=100 {
            // The exact line position p·f_s/200 · 1152/f_s = 5.76·p = 144·p/25.
            let x = 144 * p; // ×25
            let exact = if x >= u32::from(long[21]) * 25 {
                ((2 * x + 25) / 50).min(576)
            } else {
                let mut best = u32::from(long[1]);
                for &b in &long[1..=21] {
                    let (d, db) = ((u32::from(b) * 25).abs_diff(x), (best * 25).abs_diff(x));
                    if d < db || (d == db && u32::from(b) > best) {
                        best = u32::from(b);
                    }
                }
                best
            };
            let got = lsf::lowpass_cut(fs, Cutoff::NONE, LsfLowpass::NyquistPct(p as u8));
            let want = if exact >= 576 { 576 } else { exact as u16 };
            assert_eq!(got.long, want, "{fs} p {p}");
        }
    }
}

/// 19 §6 ④: on the L1 path the encoder runs the reference model with the rate's LSF tables
/// (06 §2.4, `psy/tests.rs` checks them against `psy-lsf-d3-d4.txt`), its masks are not the
/// flat mask, `init` stays within the row 0 widths, the representation has no `preflag`/
/// `scfsi`, a row 0/1 code and `part2 = Σ n·slen`, and every granule fits its budget.
#[test]
fn l1_units() {
    for fs in [24_000u32, 22_050, 16_000] {
        for nch in [1u8, 2] {
            let secs = 0.6;
            let st = t26_signal((secs * fs as f32) as usize, fs);
            let tone: Vec<f32> = if nch == 2 {
                st
            } else {
                st.iter().step_by(2).copied().collect()
            };
            for (k, pcm) in [tone, clap_signal(secs, fs, usize::from(nch), 0.01)]
                .iter()
                .enumerate()
            {
                for shape in [QuantShape::Auto, QuantShape::Mask] {
                    let mut c =
                        EncoderConfig::cbr(fs, nch, 64).with_output_rate(crate::RateSelect::Input);
                    c.overrides.lsf_quant = LsfQuant::Gain;
                    c.overrides.quant_shape = shape;
                    let tag = format!("{fs} {nch} input {k} {shape:?}");
                    let mut e = Encoder::new(c).unwrap();
                    assert_eq!(e.coder_mut().psy_tables(), Some((fs, true)), "{tag}");
                    e.coder_mut().capture = Some(Vec::new());
                    e.push(pcm).unwrap();
                    e.flush().unwrap();
                    let caps = e.coder_mut().capture.take().unwrap();
                    assert!(!caps.is_empty(), "{tag}");
                    let mut modelled = 0usize;
                    let mut short_units = 0usize;
                    for cp in &caps {
                        let short = cp.an.lay.is_short();
                        short_units += usize::from(short);
                        let s = &cp.sfc;
                        assert!(!s.preflag && s.scfsi == [false; 4], "{tag}");
                        assert_eq!(s.short, short);
                        assert!(s.compress < 500, "{tag}: code {}", s.compress);
                        let (slen, row) = decode(s.compress);
                        let nr = NR_OF_SFB[row][usize::from(short)];
                        let sum: u32 = (0..4).map(|p| u32::from(nr[p]) * u32::from(slen[p])).sum();
                        assert_eq!(s.part2, sum, "{tag}");
                        let len = if short { 36 } else { 21 };
                        for b in 0..len {
                            assert!(cp.init.sf[b] <= cap(short, b), "{tag}: sf[{b}]");
                            assert_eq!(s.sf[b], cp.init.sf[b], "{tag}: sent as given");
                        }
                        let flat = cp.an.flat_mask();
                        if (0..cp.an.lay.bands()).any(|b| cp.mask[b].to_bits() != flat[b].to_bits())
                        {
                            modelled += 1;
                        }
                    }
                    assert!(modelled > 0, "{tag}: flat masks only");
                    if k == 1 {
                        assert!(short_units > 0, "{tag}: no SHORT unit");
                    }
                    let log = &e.coder_mut().log;
                    assert!(!log.is_empty());
                    for g in log {
                        assert!(g.used <= g.budget, "{tag}: {} > {}", g.used, g.budget);
                    }
                }
            }
        }
    }
}

/// Stream statistics of the enc report: per granule/channel the last coded line's frequency
/// `f_z` (19 §2.1 ①), the share of long sfbs below `f_z` coded all-zero (inner holes — an
/// enc proxy, not T-45's definition), and the part-2 share of part 2 + 3.
fn stream_stats(mp3: &[u8]) -> (Vec<f64>, f64, f64) {
    use sori_mp3_core::tables::{sfb_table_index, ISO_BIG_VALUE_TABLES};
    use sori_mp3_core::{FrameIter, SideInfo};
    use sori_mp3_dec::granule::decode_main_data;
    use sori_mp3_dec::reservoir::{Assembled, BitReservoir};
    use sori_mp3_dec::spectrum::decode_granule;
    let mut res = BitReservoir::new();
    let mut fz = Vec::new();
    let (mut holes, mut below, mut p2, mut p23) = (0u64, 0u64, 0u64, 0u64);
    for f in FrameIter::new(mp3) {
        if f.is_info_tag() {
            continue;
        }
        let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
        let Ok(Assembled::Ready(main)) = res.push(&f.header, f.bytes, &si) else {
            continue;
        };
        let md = decode_main_data(&f.header, &si, &main, &ISO_BIG_VALUE_TABLES);
        let fs = f64::from(f.header.sample_rate_hz());
        let long = &SFB_LONG[sfb_table_index(&f.header)];
        for gr in 0..usize::from(si.granules()) {
            let spec = decode_granule(&f.header, &si, &md, gr);
            for ch in 0..usize::from(si.channels()) {
                let g = &si.gr[gr][ch];
                p23 += u64::from(g.part2_3_length);
                p2 += u64::from(sori_mp3_core::scalefac::part2_bits(
                    &f.header,
                    g,
                    gr,
                    ch,
                    &si.scfsi[ch],
                ));
                let x = &spec.xr[ch];
                let short = g.window_switching_flag && g.block_type == BlockType::Short;
                if short {
                    let top = (0..576)
                        .filter(|&i| x[i] != 0.0)
                        .map(|i| 6 * (i / 18) + i % 6)
                        .max();
                    fz.push(top.map_or(0.0, |f| (f + 1) as f64 * fs / 384.0));
                    continue;
                }
                let top = (0..576).rev().find(|&i| x[i] != 0.0);
                fz.push(top.map_or(0.0, |k| (k + 1) as f64 * fs / 1152.0));
                if let Some(k) = top {
                    for b in 0..21 {
                        let (lo, hi) = (usize::from(long[b]), usize::from(long[b + 1]));
                        if hi <= k {
                            below += 1;
                            if x[lo..hi].iter().all(|&v| v == 0.0) {
                                holes += 1;
                            }
                        }
                    }
                }
            }
        }
    }
    (
        fz,
        holes as f64 / below.max(1) as f64,
        p2 as f64 / p23.max(1) as f64,
    )
}

/// `q`-quantile of `v` (sorted copy, nearest rank).
fn quantile(v: &[f64], q: f64) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    s[((s.len() - 1) as f64 * q).round() as usize]
}

/// Enc measurement report (19 §4 꼴, reference only — the judgement is the test task's):
/// the extra corpus (`refs/extra/corpus`, make-extra-corpus.sh), first 15 s, resampled
/// outside the encoder by ffmpeg to half the rate (48 → 24, 44.1 → 22.05 kHz, channels as
/// the file), CBR 48/64: (s24) = today's LSF default, ① L1 (α ½), ② L1 + α 1, ③ L3 (p 90),
/// ④ L1 + L3 — decoded SNR against the resampled input, `f_z` median/p10, inner-hole share,
/// part-2 share, ×rt.
#[test]
#[ignore = "E-16 measurement report (needs refs/extra/corpus and ffmpeg; release build)"]
fn e16_report() {
    use std::process::Command;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../refs/extra/corpus");
    let Ok(dir) = std::fs::read_dir(&root) else {
        println!("no corpus");
        return;
    };
    let mut items: Vec<_> = dir.filter_map(Result::ok).map(|e| e.path()).collect();
    items.sort();
    let branches: [(&str, LsfQuant, QuantShape, LsfLowpass); 5] = [
        ("s24", LsfQuant::Flat, QuantShape::Auto, LsfLowpass::Table),
        ("L1", LsfQuant::Gain, QuantShape::Auto, LsfLowpass::Table),
        ("L1a1", LsfQuant::Gain, QuantShape::Mask, LsfLowpass::Table),
        (
            "L3",
            LsfQuant::Flat,
            QuantShape::Auto,
            LsfLowpass::NyquistPct(90),
        ),
        (
            "L1L3",
            LsfQuant::Gain,
            QuantShape::Auto,
            LsfLowpass::NyquistPct(90),
        ),
    ];
    // (kbps, branch, stereo?) → [ΔSNR sum, fz50, fz10, holes, part2, rt, n]
    let mut sum: std::collections::BTreeMap<(u16, usize, bool), [f64; 7]> =
        std::collections::BTreeMap::new();
    println!("| 항목 | ch | kbps | 갈래 | SNR dB | f_z 중앙 kHz | f_z p10 kHz | 안 구멍 % | part2 % | ×rt |");
    println!("|---|---|---|---|---|---|---|---|---|---|");
    for path in items {
        let Some((fs0, nch, _)) = crate::e04b_tests::read_wav(&path) else {
            continue;
        };
        let fs = fs0 / 2;
        let out = Command::new("ffmpeg")
            .args(["-v", "error", "-t", "15", "-i"])
            .arg(&path)
            .args([
                "-ar",
                &format!("{fs}"),
                "-f",
                "f32le",
                "-acodec",
                "pcm_f32le",
                "-",
            ])
            .output()
            .unwrap();
        assert!(out.status.success());
        let pcm: Vec<f32> = out
            .stdout
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        let item = path.file_stem().unwrap().to_string_lossy().into_owned();
        for kbps in [48u16, 64] {
            let mut base = 0.0;
            for (bi, (name, q, shape, l3)) in branches.iter().enumerate() {
                let mut c = EncoderConfig::cbr(fs, nch as u8, kbps)
                    .with_output_rate(crate::RateSelect::Input);
                c.overrides.lsf_quant = *q;
                c.overrides.quant_shape = *shape;
                c.overrides.lsf_lowpass = *l3;
                let t0 = std::time::Instant::now();
                let mp3 = crate::encode_to_vec(c, &pcm).unwrap();
                let rt = pcm.len() as f64 / nch as f64 / f64::from(fs) / t0.elapsed().as_secs_f64();
                let snr = crate::e14_tests::snr_db(&pcm, &mp3);
                if bi == 0 {
                    base = snr;
                }
                let (fz, holes, p2) = stream_stats(&mp3);
                let (m, p10) = (quantile(&fz, 0.5), quantile(&fz, 0.1));
                println!(
                    "| {item} | {nch} | {kbps} | {name} | {snr:.2} | {:.2} | {:.2} | {:.1} | {:.1} | {rt:.0} |",
                    m / 1000.0,
                    p10 / 1000.0,
                    100.0 * holes,
                    100.0 * p2
                );
                let e = sum.entry((kbps, bi, nch == 2)).or_insert([0.0; 7]);
                e[0] += snr - base;
                e[1] += m / 1000.0;
                e[2] += p10 / 1000.0;
                e[3] += 100.0 * holes;
                e[4] += 100.0 * p2;
                e[5] += rt;
                e[6] += 1.0;
            }
        }
    }
    println!();
    println!("| kbps | 묶음 | 갈래 | n | ΔSNR vs s24 dB | f_z 중앙 | f_z p10 | 안 구멍 % | part2 % | ×rt |");
    println!("|---|---|---|---|---|---|---|---|---|---|");
    for ((kbps, bi, st), v) in &sum {
        let n = v[6];
        println!(
            "| {kbps} | {} | {} | {n} | {:+.2} | {:.2} | {:.2} | {:.1} | {:.1} | {:.0} |",
            if *st { "스테레오" } else { "모노" },
            branches[*bi].0,
            v[0] / n,
            v[1] / n,
            v[2] / n,
            v[3] / n,
            v[4] / n,
            v[5] / n
        );
    }
}

/// S-44 v2 (19 §8.4 V1, `LsfQuant::GainLowRate`): `Gain` bytes where `R_eff ≤ 64` (stereo
/// 48·64, mono 32), `Flat` bytes elsewhere (mono 48·64, VBR); refused like `Gain`.
#[test]
fn s44_gain_low_rate() {
    let enc = |c: EncoderConfig, pcm: &[f32]| crate::encode_to_vec(c, pcm).unwrap();
    for fs in [24_000u32, 22_050] {
        let st = t26_signal((0.5 * fs as f32) as usize, fs);
        let mono: Vec<f32> = st.iter().step_by(2).copied().collect();
        for (nch, kbps, gain) in [
            (2u8, 64u16, true),
            (2, 48, true),
            (1, 32, true),
            (1, 48, false),
            (1, 64, false),
        ] {
            let pcm = if nch == 2 { &st } else { &mono };
            let mut c = EncoderConfig::cbr(fs, nch, kbps);
            c.overrides.lsf_quant = LsfQuant::GainLowRate;
            let mut want = c;
            want.overrides.lsf_quant = if gain { LsfQuant::Gain } else { LsfQuant::Flat };
            assert_eq!(enc(c, pcm), enc(want, pcm), "{fs} {nch} {kbps}");
        }
    }
    let mut c = EncoderConfig::cbr(24_000, 2, 64);
    c.overrides.lsf_quant = LsfQuant::GainLowRate;
    c.overrides.quantiser = crate::Quantiser::Flat;
    assert_eq!(
        Encoder::new(c).err(),
        Some(crate::EncodeError::Unsupported(
            crate::Feature::LsfQuantCombo
        ))
    );
}
