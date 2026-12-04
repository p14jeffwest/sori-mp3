//! E-02 rate-control tests (design 09 §9 ②③⑤, task E-02).

#![allow(
    clippy::needless_range_loop,
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]

extern crate std;

use std::println;
use std::vec::Vec;

use super::*;
use crate::huffman::Counter;
use crate::quant::pow34_sqrt;
use sori_mp3_core::scalefac::{mpeg1_part2_bits, read_mpeg1, Scalefactors};
use sori_mp3_core::sideinfo::GranuleChannel;
use sori_mp3_core::{BitReader, BitWriter};

pub(crate) struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    pub fn uniform(&mut self) -> f32 {
        ((self.next() >> 40) as f32 / (1u64 << 24) as f32) - 0.5
    }
}

/// Spectrum-like random granules: a few loud peaks over a decaying floor, random level.
pub(crate) fn spectrum(rng: &mut Rng, kind: u64) -> [f32; 576] {
    let scale = [1e-3f32, 0.03, 0.3, 3.0, 30.0, 300.0][(kind % 6) as usize];
    let decay = 0.002 + (kind % 7) as f32 * 0.003;
    let mut x: [f32; 576] =
        core::array::from_fn(|i| scale * rng.uniform() * libm_exp(-decay * i as f32));
    for _ in 0..(kind % 9) {
        let at = (rng.next() % 300) as usize;
        x[at] += scale * 20.0 * rng.uniform();
    }
    if kind % 11 == 0 {
        for v in x.iter_mut().skip(200) {
            *v = 0.0;
        }
    }
    x
}

fn libm_exp(v: f32) -> f32 {
    f64::from(v).exp() as f32
}

fn row_of(k: u64) -> usize {
    (k % 3) as usize
}

/// 09 §5.2 unit test: how often the noise model's `e*_b` keeps the real band noise
/// `Σ(x − xr)²` at or under the mask (non-zero bands), per signal level. Reported, plus a
/// loose floor so a broken model is caught.
#[test]
fn init_noise_model_vs_real_noise() {
    let mut rng = Rng(0x1357_9bdf_2468_ace0);
    let (mut under, mut total, mut zero_bands) = (0u32, 0u32, 0u32);
    let mut ratio_db = Vec::new();
    for k in 0..2000u64 {
        let row = row_of(k);
        let x = spectrum(&mut rng, k);
        let an = Analysed::new(&x, row);
        let mask = an.flat_mask();
        let init = init(&an, &mask, row);
        // gg0 is the coarsest non-zero band's e* + 210.
        let top = (0..BANDS)
            .filter(|&b| !init.zero[b] && an.energy[b] > 0.0)
            .map(|b| init.e_star[b])
            .max();
        if let Some(t) = top {
            assert_eq!(i32::from(init.gg0), (210 + t).clamp(0, 255));
        }
        for b in 0..BANDS {
            if an.energy[b] == 0.0 {
                continue;
            }
            if init.zero[b] {
                zero_bands += 1;
                continue;
            }
            let e = init.e_star[b];
            let mut ix = [0; 576];
            let st = step34(e);
            for i in band(row, b) {
                let q = quant(an.a[i], st).unwrap() as i32;
                ix[i] = if x[i] < 0.0 { -q } else { q };
            }
            let n = band_noise(&x, &ix, e, row, b);
            total += 1;
            if n <= mask[b] {
                under += 1;
            }
            ratio_db.push(10.0 * f64::from(n / mask[b]).log10());
            // The rounded-up sf keeps the band's step at or under e* (unless clamped).
            let g = if init.scale { 4 } else { 2 };
            let eb = i32::from(init.gg0) - 210 - g * i32::from(init.sf[b]);
            if b < 21 {
                assert!(eb <= e || init.sf[b] == sfmax(b), "band {b}");
            }
        }
    }
    ratio_db.sort_by(f64::total_cmp);
    let pct = |p: f64| ratio_db[((ratio_db.len() - 1) as f64 * p) as usize];
    println!(
        "E-02 init: noise ≤ mask at e* in {under}/{total} non-zero bands ({:.1} %), \
         zero bands {zero_bands}; real/mask dB p10 {:.2} p50 {:.2} p90 {:.2}",
        100.0 * f64::from(under) / f64::from(total),
        pct(0.1),
        pct(0.5),
        pct(0.9)
    );
    assert!(total > 10_000);
    assert!(
        under * 2 > total,
        "model below mask in under half of the bands"
    );
}

#[test]
fn e_star_is_the_largest_step_under_the_mask() {
    let mut rng = Rng(42);
    for _ in 0..5000 {
        let h = 10f32.powf(rng.uniform() * 16.0);
        let m = 10f32.powf(rng.uniform() * 30.0);
        let e = e_star(h, m);
        assert!((E_MIN..=E_MAX).contains(&e));
        if e > E_MIN || model_noise(h, E_MIN) <= m {
            assert!(model_noise(h, e) <= m);
        }
        if e < E_MAX {
            assert!(model_noise(h, e + 1) > m);
        }
    }
}

#[test]
fn choose_compress_is_cheapest_cover() {
    for n1 in 0..=4u8 {
        for n2 in 0..=3u8 {
            let (k, bits) = choose_compress(n1, n2);
            let (s1, s2) = SLEN_MPEG1[usize::from(k)];
            assert!(s1 >= n1 && s2 >= n2);
            assert_eq!(bits, 11 * u32::from(s1) + 10 * u32::from(s2));
            for (j, &(a, b)) in SLEN_MPEG1.iter().enumerate() {
                if a >= n1 && b >= n2 {
                    let c = 11 * u32::from(a) + 10 * u32::from(b);
                    assert!(c > bits || (c == bits && j >= usize::from(k)));
                }
            }
        }
    }
    assert_eq!(choose_compress(0, 0), (0, 0));
    assert_eq!(choose_compress(1, 0), (5, 21)); // (1,0) does not exist → (1,1)
    assert_eq!(choose_compress(4, 3), (15, 74));
}

/// 09 §9 ② part 2: the written scalefactor bits equal `part2`, equal the decoder's own
/// `mpeg1_part2_bits`, and read back to the same values; and the preflag representation
/// keeps every band's step and the quantised values (09 §5.4 "왜곡 불변").
#[test]
fn part2_count_equals_write_and_preflag_is_invariant() {
    let mut rng = Rng(0xfeed_beef);
    let mut pre_on = 0;
    for k in 0..4000u64 {
        let scale = k % 2 == 1;
        let sf: [u8; BANDS] = core::array::from_fn(|b| {
            if b == 21 {
                0
            } else if k % 3 == 0 && b >= 11 {
                PRETAB[b] + (rng.next() % u64::from(sfmax(b) - PRETAB[b] + 1)) as u8
            } else {
                (rng.next() % (u64::from(sfmax(b)) + 1)) as u8 >> (k % 4)
            }
        });
        let sfc = represent(&sf, scale);
        pre_on += u32::from(sfc.preflag);
        for b in 0..BANDS {
            let plain = Scalefac {
                sf: core::array::from_fn(|b| if b < BANDS { sf[b] } else { 0 }),
                short: false,
                sbg: [0; 3],
                scale,
                preflag: false,
                compress: 0,
                part2: 0,
                scfsi: [false; 4],
            };
            assert_eq!(sfc.exponent(150, b), plain.exponent(150, b), "band {b}");
        }
        let mut w = BitWriter::new();
        write_part2(&mut w, &sfc);
        let mut c = Counter(0);
        write_part2(&mut c, &sfc);
        assert_eq!(w.bit_len() as u32, sfc.part2);
        assert_eq!(c.0, sfc.part2);
        let gc = GranuleChannel {
            scalefac_compress: sfc.compress,
            preflag: sfc.preflag,
            scalefac_scale: sfc.scale,
            ..GranuleChannel::default()
        };
        assert_eq!(u32::from(mpeg1_part2_bits(&gc, 0, &[false; 4])), sfc.part2);
        w.align_byte(false);
        let bytes = w.into_bytes();
        let mut r = BitReader::new(&bytes);
        let back = read_mpeg1(&mut r, &gc, 0, &[false; 4], &Scalefactors::default()).unwrap();
        assert_eq!(&back.l[..21], &sfc.sf[..21]);
        assert_eq!(u32::from(back.part2_bits), sfc.part2);
    }
    println!("E-02 preflag representation chosen in {pre_on}/4000 random sf sets");
    assert!(pre_on > 0);
}

/// The values a decoder reconstructs, through the decoder's own `core::requant`.
fn decoder_xr(ix: &[i32; 576], f_gg: u8, sfc: &Scalefac, row: usize) -> [f32; 576] {
    let header = header_for_row(row);
    let gc = GranuleChannel {
        global_gain: f_gg,
        scalefac_compress: sfc.compress,
        preflag: sfc.preflag,
        scalefac_scale: sfc.scale,
        ..GranuleChannel::default()
    };
    let mut sf = Scalefactors {
        preflag: sfc.preflag,
        ..Scalefactors::default()
    };
    sf.l.copy_from_slice(&sfc.sf[..BANDS]);
    let is: [i16; 576] = core::array::from_fn(|i| ix[i] as i16);
    let mut xr = [0.0f32; 576];
    sori_mp3_core::requant::requantize(&is, &sf, &gc, &header, &mut xr);
    xr
}

fn header_for_row(row: usize) -> sori_mp3_core::FrameHeader {
    use sori_mp3_core::{ChannelMode, Emphasis, FrameHeader, Version};
    // Rows 0..3 are MPEG-1 44.1/48/32 kHz (sample_rate_index = row).
    FrameHeader {
        version: Version::Mpeg1,
        crc_protected: false,
        bitrate_index: 9,
        sample_rate_index: row as u8,
        padding: false,
        private: false,
        mode: ChannelMode::Mono,
        mode_extension: 0,
        copyright: false,
        original: true,
        emphasis: Emphasis::None,
    }
}

/// Property and statistics test of the whole E-02 path (09 §9 ②③⑤):
/// - the result fits the budget and `gg − 1` does not (or is −1);
/// - the planned bits equal the written bits (part 2 + part 3);
/// - the encoder's band noise equals `Σ(x − xr)²` with the decoder's `requant` output,
///   bit for bit;
/// - preflag representation: same values as with plain scalefactors.
///
/// Prints the quantisation-count distribution and the start-point accuracy.
#[test]
fn search_gg_properties_and_statistics() {
    let mut rng = Rng(0x0bad_cafe_1234_5678);
    let mut quants = [0u32; 32];
    let (mut within5, mut within10, mut measured, mut fallbacks, mut cases) = (0, 0, 0, 0, 0);
    let mut b_prev: Option<f32> = None;
    for k in 0..3000u64 {
        let row = row_of(k);
        let x = spectrum(&mut rng, k);
        let budget = [200u32, 500, 900, 1400, 2200, 4095][(k % 6) as usize] + (k % 37) as u32;
        let an = Analysed::new(&x, row);
        let mask = an.flat_mask();
        let init = init(&an, &mask, row);
        let sfc = represent(&init.sf, init.scale);
        let f = search_gg(&an, &sfc, init.gg0, budget, b_prev, row);
        cases += 1;
        if f.fallback {
            fallbacks += 1;
            b_prev = None;
            continue;
        }
        b_prev = f.slope.or(b_prev);
        quants[(f.quantizations as usize).min(31)] += 1;
        if let Some(r) = f.r_at_gg1 {
            measured += 1;
            let rel = (f64::from(r) - f64::from(budget)).abs() / f64::from(budget);
            within5 += u32::from(rel <= 0.05);
            within10 += u32::from(rel <= 0.10);
        }
        let used = f.sfc.part2 + f.plan.bits;
        assert!(used <= budget, "case {k}");
        // gg − 1 does not fit.
        if f.gg > 0 {
            let mut ix = [0; 576];
            let ok = quantize(&an, i32::from(f.gg) - 1, &sfc, row, &mut ix)
                && huffman::plan(&ix, row).is_some_and(|p| sfc.part2 + p.bits <= budget);
            assert!(!ok, "case {k}: gg {} − 1 fits", f.gg);
        }
        // Count = write.
        let mut w = BitWriter::new();
        write_part2(&mut w, &f.sfc);
        huffman::write(&mut w, &f.ix, &f.plan, row);
        assert_eq!(w.bit_len() as u32, used, "case {k}");
        // Same values as the plain (no preflag) scalefactors at this gain.
        let mut plain_ix = [0; 576];
        let plain = Scalefac {
            preflag: false,
            ..represent(&init.sf, init.scale)
        };
        let plain = Scalefac {
            sf: init.sf,
            ..plain
        };
        if f.sfc != Scalefac::ZERO {
            assert!(quantize(&an, i32::from(f.gg), &plain, row, &mut plain_ix));
            assert_eq!(plain_ix, f.ix, "case {k}: preflag changed values");
        }
        // Noise round trip (09 §9 ③).
        let xr = decoder_xr(&f.ix, f.gg, &f.sfc, row);
        for b in 0..BANDS {
            let e = f.sfc.exponent(i32::from(f.gg), b);
            let ours = band_noise(&x, &f.ix, e, row, b);
            let mut theirs = 0.0f32;
            for i in band(row, b) {
                let d = x[i] - xr[i];
                theirs += d * d;
            }
            assert_eq!(ours.to_bits(), theirs.to_bits(), "case {k} band {b}");
        }
    }
    let n: u32 = quants.iter().sum();
    let mean = quants
        .iter()
        .enumerate()
        .map(|(q, &c)| q as f64 * f64::from(c))
        .sum::<f64>()
        / f64::from(n);
    let max = quants.iter().rposition(|&c| c > 0).unwrap_or(0);
    println!(
        "E-02 search (synthetic): cases {cases}, fallback {fallbacks}, quantisations mean \
         {mean:.2} max {max}, histogram {:?}; start point |R−B|/B ≤5 % {:.1} %, ≤10 % {:.1} % \
         of {measured}",
        &quants[..=max],
        100.0 * f64::from(within5) / f64::from(measured),
        100.0 * f64::from(within10) / f64::from(measured)
    );
    assert!(fallbacks * 20 < cases);
}

/// The E-53 `with_layout`: `h[576]` first, then the band sums band by band.
fn with_layout_ref(x: &[f32; 576], lay: Layout) -> Analysed {
    let mut h = [0.0f32; 576];
    let a = core::array::from_fn(|i| {
        let (ai, hi) = pow34_sqrt(x[i].abs());
        h[i] = hi;
        ai
    });
    let mut sum_h = [0.0f32; MAX_BANDS];
    let mut energy = [0.0f32; MAX_BANDS];
    for b in 0..lay.bands() {
        for i in lay.band(b) {
            sum_h[b] += h[i];
            let v = if x[i].is_finite() { x[i] } else { 0.0 };
            energy[b] += v * v;
        }
    }
    Analysed {
        lay,
        x: *x,
        a,
        sum_h,
        energy,
    }
}

#[test]
fn with_layout_one_pass_matches_reference() {
    // E-54 ③: every table row × block type (short with `sbg`), random spectra of every
    // level, plus ±0, subnormal, huge and non-finite lines — all fields bit for bit.
    let bits = |v: &[f32]| v.iter().map(|f| f.to_bits()).collect::<Vec<_>>();
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    let blocks = [
        BlockType::Normal,
        BlockType::Start,
        BlockType::Stop,
        BlockType::Short,
    ];
    let mut n = 0;
    for row in 0..SFB_LONG.len() {
        for &bt in &blocks {
            for kind in 0..60u64 {
                let mut x = spectrum(&mut rng, kind);
                if kind % 5 == 0 {
                    let specials = [
                        0.0,
                        -0.0,
                        f32::MIN_POSITIVE / 4.0,
                        1e30,
                        -1e30,
                        f32::INFINITY,
                        f32::NEG_INFINITY,
                        f32::NAN,
                    ];
                    for (j, &v) in specials.iter().enumerate() {
                        x[(rng.next() % 576) as usize] = v;
                        x[575 - 3 * j] = v;
                    }
                }
                let sbg = [(kind % 8) as u8, (kind % 3) as u8, 0];
                let lay = Layout::new(row, bt, sbg);
                let new = Analysed::with_layout(&x, lay);
                let old = with_layout_ref(&x, lay);
                assert_eq!(bits(&new.x), bits(&old.x));
                assert_eq!(bits(&new.a), bits(&old.a), "a row {row} {bt:?} kind {kind}");
                assert_eq!(bits(&new.sum_h), bits(&old.sum_h), "Σh row {row} {bt:?}");
                assert_eq!(bits(&new.energy), bits(&old.energy), "E row {row} {bt:?}");
                assert_eq!(new.lay, old.lay);
                // E-64: the batched default = the E-54 one-pass form it replaced.
                let e54 = Analysed::with_layout_e54(&x, lay);
                assert_eq!(bits(&new.a), bits(&e54.a), "e54 a row {row} {bt:?}");
                assert_eq!(bits(&new.sum_h), bits(&e54.sum_h), "e54 Σh row {row}");
                assert_eq!(bits(&new.energy), bits(&e54.energy), "e54 E row {row}");
                n += 1;
            }
        }
    }
    assert!(n >= 9 * 4 * 60);
}

/// S-72 (design 20 §2): time of `with_layout` over realistic spectra (run by hand with
/// `--ignored --nocapture`, release; before E-64 with and without `s72`).
#[test]
#[ignore = "timing, run by hand"]
fn s72_bench_with_layout() {
    let mut rng = Rng(0x7272);
    let xs: Vec<[f32; 576]> = (0..64).map(|k| spectrum(&mut rng, k)).collect();
    let lay = Layout::long(2);
    let t0 = std::time::Instant::now();
    let mut acc = 0.0f32;
    for r in 0..20_000 {
        let an = Analysed::with_layout(&xs[r % 64], lay);
        acc += an.sum_h[3] + an.a[100];
    }
    let dt = t0.elapsed();
    std::println!(
        "with_layout: {:.1} ns/call ({acc})",
        dt.as_secs_f64() * 1e9 / 20_000.0
    );
}

/// E-65: the estimate-and-walk `e_star` equals the bisection for every input class —
/// random `Σh ≥ 0`, mask over the whole `f32` range (both signs, subnormal to `MAX`), the bit
/// neighbours of every boundary `κ·Σh·P8(e)`, and zero, infinite and NaN values.
#[test]
fn e65_e_star_matches_bisection() {
    let mut rng = Rng(65);
    let check = |h: f32, m: f32| {
        assert_eq!(
            e_star(h, m),
            e_star_bisect(h, m),
            "h {h:e} ({:#x}) m {m:e} ({:#x})",
            h.to_bits(),
            m.to_bits()
        );
    };
    for _ in 0..200_000 {
        #[allow(clippy::cast_possible_truncation)]
        let (h, m) = (
            f32::from_bits((rng.next() >> 33) as u32), // sign bit clear: Σh ≥ 0 or NaN
            f32::from_bits((rng.next() >> 32) as u32),
        );
        check(h, m);
        let h = 10f32.powf(rng.uniform() * 40.0 - 20.0);
        let m = 10f32.powf(rng.uniform() * 76.0 - 38.0);
        check(h, m);
    }
    for _ in 0..2000 {
        let h = 10f32.powf(rng.uniform() * 16.0);
        for e in E_MIN..=E_MAX {
            let b = model_noise(h, e);
            for d in -2i32..=2 {
                #[allow(clippy::cast_sign_loss)]
                let m = f32::from_bits(b.to_bits().wrapping_add(d as u32));
                check(h, m);
            }
        }
    }
    let hs = [
        0.0,
        -0.0,
        1.0e-45,
        f32::MIN_POSITIVE,
        1.0,
        3.0e38,
        f32::MAX,
        f32::INFINITY,
        f32::NAN,
    ];
    let ms = [
        0.0,
        -0.0,
        -1.0,
        1.0e-45,
        f32::MIN_POSITIVE,
        1.0,
        3.0e38,
        f32::MAX,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NAN,
    ];
    for &h in &hs {
        for &m in &ms {
            check(h, m);
        }
    }
}
