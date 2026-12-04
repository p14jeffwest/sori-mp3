//! E-08a unit tests (design 14 §7.1 ②③): the cut on MDCT coefficients and what the rate
//! control does with the zeroed bands. The table ①, the decoded spectrum ④, the sample-rate
//! advice ⑤ and the LAME tag ⑥ are in `tests/e08a_bandwidth.rs`.

#![allow(
    clippy::float_cmp,
    clippy::cast_possible_truncation,
    clippy::needless_range_loop
)]

use sori_mp3_core::tables::{SFB_LONG, SFB_SHORT};
use sori_mp3_core::BlockType;

use crate::bandwidth::{lowpass, table_cutoff, Cutoff};
use crate::e04_tests::Rng;
use crate::encoder::Config;
use crate::rate::{self, Analysed, FLAT_RATIO};

fn noise(seed: u64, scale: f32) -> [f32; 576] {
    let mut r = Rng(seed);
    core::array::from_fn(|_| scale * r.uniform())
}

/// 14 §7.1 ②: long/start/stop blocks — every line `k ≥ k_c` is 0 and every line below is
/// untouched; short blocks — the same per window on the short lines in subband order.
#[test]
fn lowpass_zeroes_exactly_the_lines_above_the_cut() {
    for (n, &(long, short)) in [
        (0u16, 0u8),
        (196, 66),
        (418, 139),
        (467, 156),
        (509, 170),
        (575, 191),
        (576, 192),
    ]
    .iter()
    .enumerate()
    {
        let cut = Cutoff { long, short };
        let x = noise(0x0e08_a000 + n as u64, 3.0);
        for bt in [
            BlockType::Normal,
            BlockType::Start,
            BlockType::Stop,
            BlockType::Short,
        ] {
            let mut y = x;
            lowpass(&mut y, bt, cut);
            for sb in 0..32 {
                for j in 0..18 {
                    let i = 18 * sb + j;
                    let above = if bt == BlockType::Short {
                        // Window w = j / 6, short line f = 6·sb + j % 6.
                        6 * sb + j % 6 >= usize::from(short)
                    } else {
                        i >= usize::from(long)
                    };
                    if above {
                        assert_eq!(y[i], 0.0, "{bt:?} cut {long}/{short} line {i}");
                    } else {
                        assert_eq!(y[i].to_bits(), x[i].to_bits(), "{bt:?} line {i} changed");
                    }
                }
            }
        }
    }
    // No cut: nothing changes.
    let x = noise(7, 1.0);
    let mut y = x;
    lowpass(&mut y, BlockType::Normal, Cutoff::NONE);
    lowpass(&mut y, BlockType::Short, Cutoff::NONE);
    assert_eq!(x, y);
    assert!(Cutoff::NONE.is_none());
}

/// 14 §2.3 / §7.1 ③ (E-02 path): bands wholly above the cut have no energy, are zero bands
/// with scalefactor 0 and quantise to 0 (no bits, no distortion); a line-level cut inside
/// sfb 21 leaves that band's energy — and with it its mask `M = ratio·E` — made of the
/// lines below `k_c` only.
#[test]
fn rate_control_sees_cut_bands_as_empty() {
    // 44.1 kHz: 128 kbps stereo cuts at the sfb 21 boundary (418), 160 kbps inside (467),
    // 64 kbps at sfb 19 (288).
    let row = 0;
    for (kbps, k_c) in [(64u16, 288usize), (128, 418), (160, 467)] {
        let cut = table_cutoff(44_100, 2, kbps).unwrap();
        assert_eq!(usize::from(cut.long), k_c);
        let mut x = noise(0x5eed_0000 + u64::from(kbps), 20.0);
        lowpass(&mut x, BlockType::Normal, cut);
        let an = Analysed::new(&x, row);
        let edges = &SFB_LONG[row];
        for b in 0..rate::BANDS {
            let (lo, hi) = (usize::from(edges[b]), usize::from(edges[b + 1]));
            if lo >= k_c {
                assert_eq!(an.energy[b], 0.0, "{kbps}: band {b}");
                assert_eq!(an.sum_h[b], 0.0);
            } else {
                // Same order as `Analysed`: lines ascending, below the cut only.
                let mut e = 0.0f32;
                for &v in &x[lo..hi.min(k_c)] {
                    e += v * v;
                }
                assert_eq!(an.energy[b], e, "{kbps}: band {b}");
                assert!(e > 0.0);
            }
        }
        let mask: [f32; rate::MAX_BANDS] = core::array::from_fn(|b| FLAT_RATIO * an.energy[b]);
        let init = rate::init(&an, &mask, row);
        for b in 0..rate::BANDS {
            if usize::from(edges[b]) >= k_c {
                assert!(init.zero[b], "{kbps}: band {b} not a zero band");
                assert_eq!(init.sf[b], 0);
                assert_eq!(init.e_star[b], rate::E_MAX);
            }
        }
        let sfc = rate::represent(&init.sf, init.scale);
        let f = rate::search_gg(&an, &sfc, init.gg0, 3000, None, row);
        assert!(!f.fallback);
        assert!(
            f.ix[k_c..].iter().all(|&v| v == 0),
            "{kbps}: coded above k_c"
        );
        assert!(usize::from(f.plan.top) <= k_c.next_multiple_of(4));
        // Bits of the cut spectrum = bits of the same lines with the tail never present:
        // nothing above k_c is counted.
        let mut ix = f.ix;
        for v in &mut ix[k_c..] {
            *v = 0;
        }
        assert_eq!(ix, f.ix);
        // Distortion of the cut bands is 0 (the decoder outputs 0 there and x is 0).
        for b in 0..rate::BANDS {
            if usize::from(edges[b]) >= k_c {
                let e = f.sfc.exponent(i32::from(f.gg), b);
                assert_eq!(rate::band_noise(&x, &f.ix, e, row, b), 0.0);
            }
        }
    }
}

/// Short blocks: windows cut at the short line give empty `(sfb, window)` bands above it.
#[test]
fn short_bands_above_the_cut_are_empty() {
    let row = 0;
    let cut = table_cutoff(44_100, 2, 128).unwrap(); // short 139: inside short sfb 11
    let mut x = noise(0xabc, 10.0);
    lowpass(&mut x, BlockType::Short, cut);
    let xh = rate::reorder_short(&x, row);
    let lay = rate::Layout::new(row, BlockType::Short, [0; 3]);
    let an = Analysed::with_layout(&xh, lay);
    let sh = &SFB_SHORT[row];
    for s in 0..13 {
        for w in 0..3 {
            let b = 3 * s + w;
            if usize::from(sh[s]) >= usize::from(cut.short) {
                assert_eq!(an.energy[b], 0.0, "sfb {s} window {w}");
            } else {
                assert!(an.energy[b] > 0.0, "sfb {s} window {w}");
            }
        }
    }
}

/// `Config::new` takes the table row; the frame coder applies it (default on).
#[test]
fn config_defaults_to_the_table_cut() {
    let c = Config::new(2, 44_100, 128).unwrap();
    assert_eq!(
        c.cut,
        Cutoff {
            long: 418,
            short: 139
        }
    );
    assert_eq!(c.lowpass_tag, 160);
    let c = Config::new(1, 32_000, 320).unwrap();
    assert_eq!(c.cut, Cutoff::NONE);
    assert_eq!(c.lowpass_tag, 160); // Nyquist 16 kHz
    let c = Config::new(2, 22_050, 8).unwrap();
    assert_eq!(
        c.cut,
        Cutoff {
            long: 200,
            short: 74
        }
    );
}
