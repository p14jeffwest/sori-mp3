//! E-08a tests through the public interface (design 14 §7.1 ①④⑤⑥): the const table against
//! `docs/design/tables/lowpass-table.txt`, the decoded spectrum above the cut, the
//! sample-rate advice table and the LAME tag lowpass byte.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    clippy::needless_range_loop
)]

use sori_mp3_core::tables::ISO_BIG_VALUE_TABLES;
use sori_mp3_core::{BlockType, FrameIter, InfoTag, SideInfo};
use sori_mp3_dec::granule::decode_main_data;
use sori_mp3_dec::reservoir::{Assembled, BitReservoir};
use sori_mp3_dec::spectrum::decode_granule;
use sori_mp3_enc::lab::bandwidth::{
    cut_hz, lame_lowpass_byte, table_cutoff, Cutoff, LowpassRow, LOWPASS_TABLE,
};
use sori_mp3_enc::{
    lab::{encode_to_vec, EncoderConfig, RateReason, SampleRateAdvice},
    Encoder,
};

fn design_file() -> String {
    let p = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/design/tables/lowpass-table.txt"
    );
    std::fs::read_to_string(p).expect("lowpass-table.txt")
}

fn rows(kind: &str) -> Vec<Vec<String>> {
    design_file()
        .lines()
        .map(|l| l.split_whitespace().map(String::from).collect::<Vec<_>>())
        .filter(|p| p.first().is_some_and(|k| k == kind))
        .collect()
}

/// 14 §7.1 ①: the const table is every `L` row of the design file, in order.
#[test]
fn table_equals_design_file() {
    let l = rows("L");
    assert_eq!(l.len(), LOWPASS_TABLE.len());
    for (p, r) in l.iter().zip(LOWPASS_TABLE.iter()) {
        let want = LowpassRow {
            fs: p[2].parse().unwrap(),
            ch: p[3].parse().unwrap(),
            kbps: p[4].parse().unwrap(),
            long: p[8].parse().unwrap(),
            short: p[11].parse().unwrap(),
        };
        assert_eq!(*r, want, "row {p:?}");
        // The integer rounding of `Cutoff::from_hz` gives the same row from the model
        // frequency f_c (column 7) and from the realised frequency (column 10).
        let fc: u32 = p[7].parse().unwrap();
        let real: u32 = p[10].parse().unwrap();
        let c = Cutoff {
            long: want.long,
            short: want.short,
        };
        assert_eq!(Cutoff::from_hz(want.fs, fc), Some(c), "f_c {p:?}");
        assert_eq!(Cutoff::from_hz(want.fs, real), Some(c), "realised {p:?}");
        // The file prints with Python's round-half-even (`{:.0f}`), `cut_hz` rounds half up:
        // they differ only on exact halves (24 kHz, line 543 = 11312.5 Hz).
        let exact2 = 2 * u64::from(want.long) * u64::from(want.fs) / 1152;
        let half = 2 * u64::from(want.long) * u64::from(want.fs) % 1152 == 0 && exact2 % 2 == 1;
        assert_eq!(cut_hz(want.fs, want.long), real + u32::from(half), "{p:?}");
        assert_eq!(
            table_cutoff(want.fs, want.ch, want.kbps),
            Some(c),
            "lookup {p:?}"
        );
    }
    // Bitrates between rows take the row below; below every row, the lowest.
    assert_eq!(table_cutoff(44_100, 2, 150), table_cutoff(44_100, 2, 128));
    assert_eq!(table_cutoff(44_100, 2, 20), table_cutoff(44_100, 2, 32));
    assert_eq!(table_cutoff(11_025, 2, 64), None);
    // `lowpass_hz` rounding: at or above Nyquist no cut; sfb boundary below sfb 21, line
    // inside it.
    assert_eq!(Cutoff::from_hz(44_100, 30_000), Some(Cutoff::NONE));
    assert_eq!(Cutoff::from_hz(44_100, 22_050), Some(Cutoff::NONE));
    assert_eq!(
        Cutoff::from_hz(44_100, 15_000),
        Some(Cutoff {
            long: 418,
            short: 139
        })
    );
    assert_eq!(Cutoff::from_hz(44_100, 17_000).map(|c| c.long), Some(444));
    assert_eq!(Cutoff::from_hz(8_000, 3_000), None);
}

/// 14 §7.1 ⑤: `recommended_sample_rate` = the `A` rows, with `alternative` = the input rate
/// for `Half` / `To16k` (D-0069 ⑤); unsupported inputs.
#[test]
fn sample_rate_advice_table() {
    let a = rows("A");
    assert_eq!(a.len(), 3 * 2 * 14);
    for p in &a {
        let fs: u32 = p[1].parse().unwrap();
        let ch: u8 = p[2].parse().unwrap();
        let kbps: u16 = p[3].parse().unwrap();
        let rate: u32 = p[4].parse().unwrap();
        let reason = match p[5].as_str() {
            "Keep" => RateReason::Keep,
            "KeepBorderline" => RateReason::KeepBorderline,
            "Half" => RateReason::Half,
            "To16k" => RateReason::To16k,
            "BitrateNotInLsf" => RateReason::BitrateNotInLsf,
            r => panic!("reason {r}"),
        };
        let alt = match reason {
            RateReason::Half | RateReason::To16k => Some(fs),
            _ => p[6].parse().ok(),
        };
        let got = Encoder::recommended_sample_rate(fs, kbps, ch);
        let cutoff = table_cutoff(rate, ch, kbps).map(|c| cut_hz(rate, c.long));
        assert_eq!(
            got,
            SampleRateAdvice {
                sample_rate: rate,
                reason,
                alternative: alt,
                cutoff_hz: cutoff.unwrap(),
            },
            "{p:?}"
        );
    }
    for fs in [8_000, 11_025, 12_000, 96_000, 0, 44_101] {
        let got = Encoder::recommended_sample_rate(fs, 128, 2);
        assert_eq!(got.reason, RateReason::UnsupportedInput);
        assert_eq!((got.sample_rate, got.alternative), (fs, None));
    }
    let got = Encoder::recommended_sample_rate(44_100, 128, 3);
    assert_eq!(got.reason, RateReason::UnsupportedInput);
    // MPEG-2 input is kept (no MPEG-2.5).
    for fs in [16_000, 22_050, 24_000] {
        let got = Encoder::recommended_sample_rate(fs, 32, 2);
        assert_eq!((got.sample_rate, got.reason), (fs, RateReason::Keep));
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn uniform(&mut self) -> f32 {
        ((self.next() >> 40) as f32 / (1u64 << 24) as f32) - 0.5
    }
}

/// Broadband test signal: quiet white noise and a tone, with loud 3 ms noise bursts every
/// 0.25 s (attacks → START/SHORT/STOP blocks).
fn bursts(n: usize, fs: u32, nch: u8, seed: u64) -> Vec<f32> {
    let mut r = Rng(seed | 1);
    let period = fs as usize / 4;
    let len = fs as usize * 3 / 1000;
    let mut out = Vec::with_capacity(n * usize::from(nch));
    for i in 0..n {
        let t = i as f32 / fs as f32;
        let tone = 0.03 * (2.0 * std::f32::consts::PI * 440.0 * t).sin();
        let burst = i % period >= period / 2 && i % period < period / 2 + len;
        for _ in 0..nch {
            let a = if burst { 0.8 } else { 0.006 };
            out.push(tone + a * r.uniform());
        }
    }
    out
}

/// Per block kind: (granule/channels seen, lines at or above the cut that are not 0).
#[derive(Default, Debug)]
struct Scan {
    seen: [usize; 4],
    violations: usize,
    above_nonzero: usize,
}

/// Decode the spectrum of every granule/channel and check the lines at and above `cut`.
fn scan(mp3: &[u8], cut: Cutoff) -> Scan {
    let mut s = Scan::default();
    let mut res = BitReservoir::new();
    for f in FrameIter::new(mp3) {
        if f.is_info_tag() {
            continue;
        }
        let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
        let Ok(Assembled::Ready(main)) = res.push(&f.header, f.bytes, &si) else {
            panic!("main data not available");
        };
        let md = decode_main_data(&f.header, &si, &main, &ISO_BIG_VALUE_TABLES);
        for gr in 0..usize::from(si.granules()) {
            let spec = decode_granule(&f.header, &si, &md, gr);
            for ch in 0..usize::from(si.channels()) {
                let g = &si.gr[gr][ch];
                let bt = if g.window_switching_flag {
                    g.block_type
                } else {
                    BlockType::Normal
                };
                assert!(!g.mixed_block_flag);
                s.seen[match bt {
                    BlockType::Normal => 0,
                    BlockType::Start => 1,
                    BlockType::Short => 2,
                    BlockType::Stop => 3,
                }] += 1;
                let xr = &spec.xr[ch];
                for i in 0..576 {
                    let above = if bt == BlockType::Short {
                        6 * (i / 18) + i % 6 >= usize::from(cut.short)
                    } else {
                        i >= usize::from(cut.long)
                    };
                    if above && xr[i] != 0.0 {
                        s.violations += 1;
                    }
                }
                // Control (for the no-lowpass run): anything above the table cut.
                s.above_nonzero += xr[usize::from(cut.long).min(576)..]
                    .iter()
                    .filter(|&&v| v != 0.0)
                    .count();
            }
        }
    }
    s
}

/// 14 §7.1 ④: no line at or above the cut is coded, in any granule and any block kind
/// (NORM/START/SHORT/STOP), at six sample rates × mono/stereo × four CBR rates.
#[test]
fn decoded_spectrum_is_zero_above_the_cut() {
    let mut total = 0usize;
    for fs in [32_000u32, 44_100, 48_000, 16_000, 22_050, 24_000] {
        let rates: [u16; 4] = if fs >= 32_000 {
            [32, 64, 96, 160]
        } else {
            [8, 16, 32, 64]
        };
        for nch in [1u8, 2] {
            for kbps in rates {
                let n = fs as usize; // 1 s
                let pcm = bursts(n, fs, nch, u64::from(fs) + u64::from(kbps));
                // Block switching on (off by default since D-0090): every block kind.
                let mut cfg = EncoderConfig::cbr(fs, nch, kbps)
                    .with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
                cfg.overrides.block_switching = true;
                let mp3 = encode_to_vec(cfg, &pcm).unwrap();
                let cut = table_cutoff(fs, nch, kbps).unwrap();
                let s = scan(&mp3, cut);
                println!(
                    "{fs} Hz {nch} ch {kbps:3} kbps: cut {}/{} ({} Hz), blocks N/St/Sh/Sp {:?}, violations {}",
                    cut.long,
                    cut.short,
                    cut_hz(fs, cut.long),
                    s.seen,
                    s.violations
                );
                assert_eq!(s.violations, 0, "{fs} {nch} {kbps}");
                if fs >= 32_000 {
                    assert!(s.seen.iter().all(|&k| k > 0), "{fs} {nch} {kbps}: {s:?}");
                }
                total += s.seen.iter().sum::<usize>();
            }
        }
    }
    println!("granule/channels checked: {total}");
    // `lowpass_hz` override: line-level inside sfb 21.
    let pcm = bursts(44_100, 44_100, 2, 3);
    let mut cfg =
        EncoderConfig::cbr(44_100, 2, 192).with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
    cfg.lowpass_hz = Some(17_000);
    let cut = Cutoff::from_hz(44_100, 17_000).unwrap();
    assert_eq!(scan(&encode_to_vec(cfg, &pcm).unwrap(), cut).violations, 0);
    // Control: without the cut the same check finds coded lines above the table cut, so
    // the scan can see a violation.
    let mut cfg =
        EncoderConfig::cbr(44_100, 2, 128).with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
    cfg.overrides.no_lowpass = true;
    let cut = table_cutoff(44_100, 2, 128).unwrap();
    let s = scan(&encode_to_vec(cfg, &pcm).unwrap(), cut);
    println!("no_lowpass control: {s:?}");
    assert!(s.violations > 0 && s.above_nonzero > 0);
}

/// 14 §7.1 ⑥: the LAME tag lowpass byte is the realised cut in 100 Hz units, rounded.
#[test]
fn lame_tag_lowpass_is_the_realised_cut() {
    let byte = |mp3: &[u8]| {
        let f = FrameIter::new(mp3).next().unwrap();
        InfoTag::parse(f.bytes).unwrap().lame.unwrap().lowpass
    };
    let expect = |fs: u32, k: u16| ((f64::from(k) * f64::from(fs) / 1152.0) / 100.0 + 0.5) as u8;
    for (fs, nch, kbps) in [
        (44_100u32, 2u8, 128u16),
        (44_100, 2, 160),
        (44_100, 1, 32),
        (48_000, 2, 320),
        (32_000, 2, 64),
        (32_000, 1, 320),
        (22_050, 2, 24),
        (24_000, 1, 8),
        (16_000, 2, 160),
    ] {
        let pcm = bursts(4_000, fs, nch, 9);
        // E-33: the CBR 128 default runs C33's 17 kHz instead of the table row (below) — the
        // table rows on the table-free path.
        let mut c = EncoderConfig::cbr(fs, nch, kbps)
            .with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
        c.overrides.rate_table = sori_mp3_enc::lab::RateTable::Off;
        let mp3 = encode_to_vec(c, &pcm).unwrap();
        let cut = table_cutoff(fs, nch, kbps).unwrap();
        assert_eq!(byte(&mp3), expect(fs, cut.long), "{fs} {nch} {kbps}");
        assert_eq!(byte(&mp3), lame_lowpass_byte(fs, cut));
    }
    // 44.1 kHz stereo 128: 418 lines = 16002 Hz → 160 on the table row; the default (E-33,
    // C33 17 kHz) → 170.
    let pcm = bursts(4_000, 44_100, 2, 9);
    let mut c =
        EncoderConfig::cbr(44_100, 2, 128).with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
    assert_eq!(byte(&encode_to_vec(c, &pcm).unwrap()), 170, "E-33 default");
    c.overrides.rate_table = sori_mp3_enc::lab::RateTable::Off;
    let mp3 = encode_to_vec(c, &pcm).unwrap();
    assert_eq!(byte(&mp3), 160);
    for (f, want) in [(17_000u32, 170u8), (15_000, 160), (30_000, 221)] {
        let mut cfg = EncoderConfig::cbr(44_100, 2, 128)
            .with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
        cfg.lowpass_hz = Some(f);
        assert_eq!(byte(&encode_to_vec(cfg, &pcm).unwrap()), want, "{f} Hz");
    }
    let mut cfg =
        EncoderConfig::cbr(44_100, 2, 128).with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
    cfg.overrides.no_lowpass = true;
    cfg.lowpass_hz = Some(10_000);
    assert_eq!(byte(&encode_to_vec(cfg, &pcm).unwrap()), 0);
}
