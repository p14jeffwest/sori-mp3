//! D-05 / D-07: the `f32` IMDCT + window path against an independent `f64` reference with
//! std `cos`/`sin` (design 04 §9.2 ②) — the fast default path always, the slow reference
//! with the `reference` feature — and perfect reconstruction of an `f64` MDCT analysis
//! through our (fast) `f32` synthesis (TDAC, §9.2 ③).

// Uses the heap API (`decode_all`, `Decoder::push`, …); the heap-free build is covered by
// `tests/noalloc_identity.rs` (task D-13).
#![cfg(feature = "alloc")]
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::needless_range_loop
)]

use std::f64::consts::PI;

use sori_mp3_dec::hybrid::{imdct_overlap, long_block, short_blocks, HybridBlock, SubbandSamples};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// Uniform in [-1, 1).
    fn f(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 52) as f64 - 1.0
    }
}

fn long_sine(i: usize) -> f64 {
    (PI / 36.0 * (i as f64 + 0.5)).sin()
}
fn short_sine(i: usize) -> f64 {
    (PI / 12.0 * (i as f64 + 0.5)).sin()
}

/// Long windows of 11172-3 p.37 in f64.
fn window_f64(bt: u8, i: usize) -> f64 {
    match (bt, i) {
        (1, 18..=23) | (3, 12..=17) => 1.0,
        (1, 24..=29) => short_sine(i - 18),
        (1, 30..) | (3, 0..=5) => 0.0,
        (3, 6..=11) => short_sine(i - 6),
        _ => long_sine(i),
    }
}

fn imdct_f64(x: &[f64], n: usize, i: usize) -> f64 {
    x.iter()
        .enumerate()
        .map(|(k, &v)| {
            v * (PI / (2.0 * n as f64)
                * (2.0 * i as f64 + 1.0 + n as f64 / 2.0)
                * (2 * k + 1) as f64)
                .cos()
        })
        .sum()
}

/// f64 reference of one windowed block (long `bt` 0/1/3, or short with `bt` 2).
fn block_f64(x: &[f64; 18], bt: u8) -> [f64; 36] {
    let mut z = [0.0; 36];
    if bt == 2 {
        for j in 0..3 {
            for i in 0..12 {
                z[6 + 6 * j + i] += imdct_f64(&x[6 * j..6 * j + 6], 12, i) * short_sine(i);
            }
        }
    } else {
        for i in 0..36 {
            z[i] = imdct_f64(x, 36, i) * window_f64(bt, i);
        }
    }
    z
}

/// Design 04 §9.2 ②, §8.3: per sample `|Δ| ≤ 2^-19 Σ|X|`, and over 10 000 random blocks
/// `RMS(Δ) / RMS(x) ≤ 1e-6` — for each `block_type` 0..3. `long`/`short` are the paths
/// under test.
fn check_vs_f64(
    name: &str,
    long: fn(&[f32; 18], u8) -> [f32; 36],
    short: fn(&[f32; 18]) -> [f32; 36],
) {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for bt in 0u8..4 {
        let (mut err2, mut sig2, mut worst) = (0.0f64, 0.0f64, 0.0f64);
        for _ in 0..10_000 {
            let mut x32 = [0.0f32; 18];
            let mut x64 = [0.0f64; 18];
            for k in 0..18 {
                x32[k] = rng.f() as f32;
                x64[k] = f64::from(x32[k]);
            }
            let ours = if bt == 2 { short(&x32) } else { long(&x32, bt) };
            let want = block_f64(&x64, bt);
            let sum_abs: f64 = x64.iter().map(|v| v.abs()).sum();
            let bound = sum_abs * 2f64.powi(-19);
            for i in 0..36 {
                let d = (f64::from(ours[i]) - want[i]).abs();
                assert!(
                    d <= bound,
                    "{name} bt {bt} i {i}: {} vs {}",
                    ours[i],
                    want[i]
                );
                worst = worst.max(d / bound);
                err2 += d * d;
                sig2 += want[i] * want[i];
            }
        }
        let ratio = (err2 / sig2).sqrt();
        println!("{name} bt {bt}: RMS ratio {ratio:.3e}, worst |Δ|/bound {worst:.3}");
        assert!(ratio <= 1e-6, "{name} bt {bt}: RMS ratio {ratio}");
    }
}

#[test]
fn imdct_vs_f64_reference() {
    check_vs_f64("fast", long_block, short_blocks);
}

#[cfg(feature = "reference")]
#[test]
fn imdct_ref_vs_f64_reference() {
    use sori_mp3_dec::hybrid::{long_block_ref, short_blocks_ref};
    check_vs_f64("slow", long_block_ref, short_blocks_ref);
}

/// Window shape used by the decoder in one subband: 0, 1, 3 long, 2 short.
fn subband_type(block: HybridBlock, sb: usize) -> u8 {
    if block.is_short(sb) {
        2
    } else {
        block.long_type(sb)
    }
}

/// f64 MDCT analysis of one 36-sample segment with the window of type `bt` (short: three
/// 12-point MDCTs scaled by 3 so that every block type reconstructs with gain 9).
fn analysis(seg: &[f64], bt: u8) -> [f64; 18] {
    let mut x = [0.0; 18];
    if bt == 2 {
        for j in 0..3 {
            for k in 0..6 {
                x[6 * j + k] = 3.0
                    * (0..12)
                        .map(|i| {
                            seg[6 + 6 * j + i]
                                * short_sine(i)
                                * (PI / 24.0 * (2 * i + 7) as f64 * (2 * k + 1) as f64).cos()
                        })
                        .sum::<f64>();
            }
        }
    } else {
        for k in 0..18 {
            x[k] = (0..36)
                .map(|i| {
                    seg[i]
                        * window_f64(bt, i)
                        * (PI / 72.0 * (2 * i + 19) as f64 * (2 * k + 1) as f64).cos()
                })
                .sum();
        }
    }
    x
}

/// Whether the tail of window type `a` and the head of type `b` form a matching overlap
/// (long sine tail: types 0, 3; short tail: 1, 2; long sine head: 0, 1; short head: 2, 3).
fn compatible(a: u8, b: u8) -> bool {
    matches!(a, 0 | 3) == matches!(b, 0 | 1)
}

/// Analyse a random signal per subband with the decoder's window sequence, synthesise
/// with our `f32` IMDCT + window + overlap, divide by 9 and compare. Returns
/// `(RMS(err)/RMS(signal), outputs skipped as window-incompatible, RMS(err)/RMS(signal)
/// of the skipped outputs)`.
fn tdac_run(blocks: &[HybridBlock], seed: u64) -> (f64, usize, f64) {
    let mut rng = Rng(seed);
    let g = blocks.len();
    let signal: Vec<Vec<f64>> = (0..32)
        .map(|_| (0..18 * (g + 1)).map(|_| rng.f()).collect())
        .collect();
    let mut overlap: SubbandSamples = [[0.0; 18]; 32];
    let (mut err2, mut sig2, mut skipped) = (0.0f64, 0.0f64, 0usize);
    let (mut bad2, mut badsig2) = (0.0f64, 0.0f64);
    for (t, &block) in blocks.iter().enumerate() {
        let mut xr = [0.0f32; 576];
        for sb in 0..32 {
            let seg = &signal[sb][18 * t..18 * t + 36];
            let x = analysis(seg, subband_type(block, sb));
            for k in 0..18 {
                xr[18 * sb + k] = x[k] as f32;
            }
        }
        let mut out: SubbandSamples = [[0.0; 18]; 32];
        imdct_overlap(&xr, block, &mut overlap, &mut out);
        if t == 0 {
            continue; // first granule: only half reconstructed (design 04 §9.3)
        }
        for sb in 0..32 {
            let ok = compatible(subband_type(blocks[t - 1], sb), subband_type(block, sb));
            skipped += usize::from(!ok);
            for i in 0..18 {
                let want = signal[sb][18 * t + i];
                let d = f64::from(out[sb][i]) / 9.0 - want;
                if ok {
                    err2 += d * d;
                    sig2 += want * want;
                } else {
                    bad2 += d * d;
                    badsig2 += want * want;
                }
            }
        }
    }
    let bad = if badsig2 > 0.0 {
        (bad2 / badsig2).sqrt()
    } else {
        0.0
    };
    ((err2 / sig2).sqrt(), skipped, bad)
}

/// Design 04 §9.2 ③: block sequence `0,0,1,2,2,3,0,1,2,3,0` followed by mixed blocks.
///
/// A mixed block's subbands 0, 1 use the type 0 window (p.27) while its other subbands are
/// short, so no single neighbouring block type matches both: entering or leaving a run of
/// mixed blocks breaks reconstruction in subbands 0, 1 (by the window shapes of the
/// standard, not by the decoder). Those subband outputs are skipped and counted; every
/// other output — including subbands 2..32 of every mixed granule and all subbands
/// inside a mixed run — must reconstruct to `RMS ≤ 2^-20 · RMS(signal)`.
#[test]
fn tdac_perfect_reconstruction() {
    use HybridBlock::{Long, Mixed, Short};
    let seq = [
        Long(0),
        Long(0),
        Long(1),
        Short,
        Short,
        Long(3),
        Long(0),
        Long(1),
        Short,
        Long(3),
        Long(0),
        // with mixed blocks
        Long(1),
        Mixed,
        Mixed,
        Short,
        Long(3),
        Long(0),
        Long(1),
        Mixed,
        Long(3),
        Long(0),
    ];
    let (ratio, skipped, bad) = tdac_run(&seq, 1);
    println!(
        "TDAC 0,0,1,2,2,3,0,1,2,3,0 + mixed: RMS ratio {ratio:.3e}, \
         skipped {skipped} (their RMS ratio {bad:.3e})"
    );
    assert!(ratio <= 2f64.powi(-20), "RMS ratio {ratio}");
    // 1→M, M→2, 1→M, M→3: 4 boundaries × subbands 0, 1. They really do not reconstruct,
    // so the test can tell a window mismatch from a pass.
    assert_eq!(skipped, 8);
    assert!(
        bad > 1e-2,
        "skipped outputs unexpectedly reconstruct ({bad})"
    );

    // A run of mixed blocks reconstructs everywhere.
    let (ratio, skipped, _) = tdac_run(&[Mixed; 8], 2);
    println!("TDAC mixed run: RMS ratio {ratio:.3e}");
    assert!(ratio <= 2f64.powi(-20), "mixed run RMS ratio {ratio}");
    assert_eq!(skipped, 0);
}

/// D-0057 ①: mixed start/stop blocks (`block_type` 1/3 + `mixed_block_flag`) keep the
/// type 0 window in subbands 0, 1, so the sequence `0, M1, M, M, M3, 0` matches window
/// shapes in every subband and reconstructs everywhere — the case that `Long(1)` / `Long(3)`
/// around a mixed run cannot cover.
#[test]
fn tdac_mixed_start_stop() {
    use HybridBlock::{Long, Mixed, MixedLong};
    let seq = [
        Long(0),
        MixedLong(1),
        Mixed,
        Mixed,
        MixedLong(3),
        Long(0),
        Long(0),
    ];
    let (ratio, skipped, _) = tdac_run(&seq, 3);
    println!("TDAC 0,M1,M,M,M3,0,0: RMS ratio {ratio:.3e}");
    assert!(ratio <= 2f64.powi(-20), "RMS ratio {ratio}");
    assert_eq!(skipped, 0);
}
