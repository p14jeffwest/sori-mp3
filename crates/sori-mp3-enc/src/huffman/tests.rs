//! Huffman round trip (design 08 §8 ③): plan + write, then decode with the decoder's own
//! `core::huffman` engine; values must match and the predicted bit count must equal the
//! written one.

#![allow(
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]

use super::*;
use sori_mp3_core::huffman::{decode_pair, decode_quad};
use sori_mp3_core::tables::{COUNT1_A, COUNT1_B, ISO_BIG_VALUE_TABLES};
use sori_mp3_core::BitReader;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u32) -> u32 {
        (self.next() % u64::from(n)) as u32
    }
    fn signed(&mut self, mag: u32) -> i32 {
        let v = mag as i32;
        if self.next() & 1 == 1 {
            -v
        } else {
            v
        }
    }
}

/// Generators of 08 §8 ③: zero, |v| ≤ 1, sparse, small / mid / large, 8206, and a
/// "spectrum-like" decay (large low lines, a count1 tail, zeros).
fn granule(rng: &mut Rng, kind: u32) -> [i32; 576] {
    let mut is = [0i32; 576];
    match kind {
        0 => {}
        1 => {
            let density = 1 + rng.below(100);
            for v in &mut is {
                if rng.below(100) < density {
                    *v = rng.signed(1);
                }
            }
        }
        2 => {
            for _ in 0..rng.below(12) {
                let at = rng.below(576) as usize;
                let m = 1 + rng.below(8206);
                is[at] = rng.signed(m);
            }
        }
        3..=5 => {
            let max = [3, 15, 8206][kind as usize - 3];
            let end = rng.below(577) as usize;
            for v in &mut is[..end] {
                let m = rng.below(max + 1);
                *v = rng.signed(m);
            }
        }
        6 => {
            for (i, v) in is.iter_mut().enumerate() {
                let m = if i % 7 == 0 { 8206 } else { rng.below(20) };
                *v = rng.signed(m);
            }
        }
        _ => {
            let big = rng.below(400) as usize;
            let tail = big + rng.below(200) as usize;
            for (i, v) in is.iter_mut().enumerate() {
                if i < big {
                    let scale = 1 + 2000 / (1 + i as u32);
                    let m = rng.below(scale.min(8206) + 1);
                    *v = rng.signed(m);
                } else if i < tail.min(576) {
                    let m = u32::from(rng.below(3) == 0);
                    *v = rng.signed(m);
                }
            }
        }
    }
    is
}

/// Decode part 3 like the decoder (design 02 §6): pairs per region, then count1 quads
/// until the bit budget is used up (at most 576 lines).
fn decode(bytes: &[u8], bits: u32, p: &HuffPlan, sfb_row: usize) -> [i32; 576] {
    let mut out = [0i32; 576];
    let mut r = BitReader::new(bytes);
    let rb = region_bounds(&p.side(), sfb_row);
    let bounds = [
        0,
        usize::from(rb.r1),
        usize::from(rb.r2),
        usize::from(rb.end),
    ];
    for reg in 0..3 {
        let t = usize::from(p.table_select[reg]);
        for i in (bounds[reg]..bounds[reg + 1]).step_by(2) {
            if let Some(tab) = &ISO_BIG_VALUE_TABLES[t] {
                let (x, y) = decode_pair(&mut r, tab).expect("pair");
                out[i] = i32::from(x);
                out[i + 1] = i32::from(y);
            }
        }
    }
    let tree = if p.count1table_select {
        COUNT1_B.as_ref()
    } else {
        COUNT1_A.as_ref()
    };
    let mut i = usize::from(rb.end);
    while r.position() < bits as usize && i + 4 <= 576 {
        let q = decode_quad(&mut r, tree).expect("quad");
        for k in 0..4 {
            out[i + k] = i32::from(q[k]);
        }
        i += 4;
    }
    assert_eq!(
        r.position(),
        bits as usize,
        "decoder consumed a different bit count"
    );
    out
}

#[test]
fn round_trip_through_core_decoder() {
    let mut rng = Rng(0x5eed_1234_abcd_ef01);
    let mut total = 0u64;
    for n in 0..4200u32 {
        let kind = n % 8;
        let is = granule(&mut rng, kind);
        let sfb_row = (n % 3) as usize; // MPEG-1 rows 44.1 / 48 / 32 kHz
        let p = plan(&is, sfb_row).expect("all values ≤ 8206");
        let mut w = BitWriter::new();
        write(&mut w, &is, &p, sfb_row);
        assert_eq!(
            w.bit_len() as u32,
            p.bits,
            "granule {n} kind {kind}: predicted ≠ written"
        );
        let mut c = Counter(0);
        write(&mut c, &is, &p, sfb_row);
        assert_eq!(c.0, p.bits);
        assert!(p.big_values <= 288);
        let back = decode(w.as_bytes(), p.bits, &p, sfb_row);
        assert_eq!(back, is, "granule {n} kind {kind} {p:?}");
        total += u64::from(p.bits);
    }
    assert!(total > 0);
}

#[test]
fn layout_edges() {
    let mut is = [0i32; 576];
    assert_eq!(layout(&is), (0, 0));
    is[575] = 1;
    assert_eq!(layout(&is), (0, 576)); // one count1 quad at the very top
    is[575] = 2;
    assert_eq!(layout(&is), (288, 576));
    is[575] = 0;
    is[0] = -1;
    is[5] = 1;
    // Trailing zero pairs dropped (top 6), one quad 2..6, the pair (−1, 0) stays big.
    assert_eq!(layout(&is), (1, 6));
    is[1] = 7;
    assert_eq!(layout(&is), (1, 6));
    is[1] = 0;
    is[0] = 0;
    is[3] = -1;
    assert_eq!(layout(&is), (1, 6)); // quads count down from top, so (0, 0) stays a big pair
}

/// The pre-E-54 `layout`: zero pairs dropped one by one from the top.
fn layout_ref(is: &[i32; 576]) -> (usize, usize) {
    let mut top = 576;
    while top > 0 && is[top - 1] == 0 && is[top - 2] == 0 {
        top -= 2;
    }
    let mut k = top;
    while k >= 4 && is[k - 4..k].iter().all(|v| v.unsigned_abs() <= 1) {
        k -= 4;
    }
    (k / 2, top)
}

#[test]
fn layout_matches_pairwise_reference() {
    // E-54 ④: every single and every pair of non-zero lines (values ±1, ±2, extreme), then
    // seeded random spectra of every density and tail length.
    let vals = [1, -1, 2, -2, i32::MIN, i32::MAX];
    let mut is = [0i32; 576];
    assert_eq!(layout(&is), layout_ref(&is));
    for a in 0..576 {
        for &v in &vals {
            is[a] = v;
            assert_eq!(layout(&is), layout_ref(&is), "line {a} = {v}");
            for b in (a + 1..576).step_by(7) {
                is[b] = v.wrapping_neg();
                assert_eq!(layout(&is), layout_ref(&is), "lines {a}, {b}");
                is[b] = 0;
            }
            is[a] = 0;
        }
    }
    let mut s = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    for n in 0..20_000 {
        #[allow(clippy::cast_possible_truncation)] // ≤ 576
        let end = (next() % 577) as usize;
        let dense = next() % 8;
        let mut is = [0i32; 576];
        for v in &mut is[..end] {
            let r = next();
            if r % 8 < dense {
                #[allow(clippy::cast_possible_truncation)] // < 9
                let m = ((r >> 8) % 9) as i32;
                *v = if (r >> 20) & 1 == 0 { m } else { -m };
            }
        }
        assert_eq!(layout(&is), layout_ref(&is), "spectrum {n}");
    }
}

#[test]
fn table_choice_rules() {
    // m = 1: tables 1, 2, 3, 5 … all allowed; the cheapest wins.
    let ones = [1i32, 0, 0, 1, 1, 1];
    let (t, bits) = choose_table(&ones);
    assert_eq!(
        bits,
        (1..32)
            .filter(|&t| u32::from(YLEN[t]) > 1 && LINBITS[t] == 0)
            .map(|t| region_bits(&ones, t))
            .min()
            .unwrap()
    );
    assert!(t != 0 && t != 4 && t != 14);
    // m = 15 uses a table without linbits (13 or 15).
    let (t, _) = choose_table(&[15, 0]);
    assert!(t == 13 || t == 15);
    // m = 16 needs linbits ≥ 1: table 16 or 24.
    let (t, _) = choose_table(&[16, 3]);
    assert!(t == 16 || t == 24, "{t}");
    // m = 8206 needs 13 linbits: 23 or 31.
    let (t, _) = choose_table(&[8206, -8206]);
    assert!(t == 23 || t == 31, "{t}");
    assert_eq!(choose_table(&[0, 0, 0, 0]), (0, 0));
    assert!(plan(&[8207; 576], 0).is_none());
}

#[test]
fn packed_table_matches_source_arrays() {
    for t in 1..32usize {
        let Some(codes) = big_value_codes(t) else {
            continue;
        };
        for (j, &(hlen, hcod)) in codes.iter().enumerate() {
            let e = ENC[usize::from(OFF[t]) + j];
            assert_eq!(
                (e & 31, e >> 5),
                (u32::from(hlen), hcod),
                "table {t} entry {j}"
            );
        }
    }
}

#[test]
fn region_counts_fit_side_info() {
    for row in 0..3 {
        for end in (0..=576).step_by(2) {
            let (a, c) = region_counts(end, row);
            assert!(a <= 15 && c <= 7);
        }
    }
}

/// Design 09 §9 ②: `count_bits(ix, Exact)` = the bits actually written, the decoder reads
/// the same values back with the enumerated regions and tables, and the exact plan never
/// costs more than the `Simple` one (it enumerates the 08 §5.3 split too).
#[test]
fn exact_plan_round_trip_and_not_worse() {
    let mut rng = Rng(0x0e05_b0e0_5b0e_05b1);
    let (mut saved, mut total) = (0u64, 0u64);
    for n in 0..4200u32 {
        let kind = n % 8;
        let is = granule(&mut rng, kind);
        let sfb_row = (n % 3) as usize;
        let simple = plan(&is, sfb_row).expect("≤ 8206");
        let p = plan_exact(&is, sfb_row).expect("≤ 8206");
        assert!(p.bits <= simple.bits, "granule {n} kind {kind}");
        assert!(p.region0_count <= 15 && p.region1_count <= 7);
        assert_eq!((p.big_values, p.top), (simple.big_values, simple.top));
        let mut w = BitWriter::new();
        write(&mut w, &is, &p, sfb_row);
        assert_eq!(w.bit_len() as u32, p.bits, "granule {n} kind {kind}");
        let back = decode(w.as_bytes(), p.bits, &p, sfb_row);
        assert_eq!(back, is, "granule {n} kind {kind} {p:?}");
        saved += u64::from(simple.bits - p.bits);
        total += u64::from(simple.bits);
    }
    assert!(saved > 0 && total > 0);
}

/// `band_min_bits` is the cheapest table's count over a band's pairs (09 §3.1).
#[test]
fn band_min_bits_is_the_cheapest_table() {
    let mut rng = Rng(0x0e05_b0e0_5b0e_05b2);
    for n in 0..2000u32 {
        let is = granule(&mut rng, n % 8);
        let lo = 2 * rng.below(200) as usize;
        let hi = (lo + 2 * rng.below(40) as usize).min(576);
        let band = &is[lo..hi];
        let m = band.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0);
        let best = (0..32usize)
            .filter_map(|t| pairs_cost(band, t))
            .min()
            .unwrap();
        assert_eq!(band_min_bits(band), Some(best), "case {n} max {m}");
    }
}

/// E-53: the pre-E-53 table choice (every candidate priced by `region_bits`), the reference
/// of the histogram path.
fn choose_table_ref(is: &[i32]) -> (u8, u32) {
    let m = is.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0);
    let mut best: (usize, u32) = (0, 0);
    if m == 0 {
        return (0, 0);
    }
    let mut consider = |t: usize| {
        let bits = region_bits(is, t);
        if best.0 == 0 || bits < best.1 {
            best = (t, bits);
        }
    };
    if m <= 15 {
        for &t in &SMALL_TABLES {
            if u32::from(YLEN[t]) > m {
                consider(t);
            }
        }
    } else {
        let need = u32::BITS - (m - 15).leading_zeros();
        for range in [16..24usize, 24..32] {
            if let Some(t) = range.clone().find(|&t| u32::from(LINBITS[t]) >= need) {
                consider(t);
            }
        }
    }
    (best.0 as u8, best.1)
}

/// E-53: `choose_table` (histogram path above a size) = the reference on every region
/// length 0..=288 pairs and every maximum magnitude 0..=20, with sparse and dense spectra.
#[test]
fn choose_table_matches_reference() {
    let mut r = Rng(0x5eed_e053);
    for pairs in (0..=288usize).step_by(7).chain([1, 2, 3, 4, 5, 287, 288]) {
        for m in 0..=20u32 {
            for dense in [false, true] {
                let is: alloc::vec::Vec<i32> = (0..2 * pairs)
                    .map(|_| {
                        let v = r.next() as u32;
                        if !dense && v % 3 != 0 {
                            return 0;
                        }
                        let mag = if m == 0 { 0 } else { (v >> 8) % (m + 1) };
                        if v & 1 == 0 {
                            mag as i32
                        } else {
                            -(mag as i32)
                        }
                    })
                    .collect();
                assert_eq!(
                    choose_table(&is),
                    choose_table_ref(&is),
                    "pairs {pairs} m {m} dense {dense}"
                );
            }
        }
    }
}

#[test]
fn packer_writes_the_same_bits_as_the_writer() {
    // E-56 ⓐ: random runs of `put` (n = 0..=32, junk above n, every start offset of the
    // writer) through `Packer` vs straight `BitWriter::write`: same bytes, same bit length.
    let mut r = Rng(0x2545_f491_4f6c_dd1d);
    for case in 0..4000 {
        let lead = r.below(40);
        let mut a = BitWriter::new();
        let mut b = BitWriter::new();
        for _ in 0..lead {
            let v = r.next() as u32;
            a.write(v, 1);
            b.write(v, 1);
        }
        let mut pk = Packer::new(&mut b);
        let puts = r.below(300);
        for _ in 0..puts {
            let n = match r.below(8) {
                0 => 0,
                1 => 32,
                2 => 31,
                _ => 1 + r.below(19),
            };
            let v = r.next() as u32;
            a.write(v, n);
            pk.put(v, n);
        }
        pk.finish();
        assert_eq!(a.bit_len(), b.bit_len(), "case {case}");
        assert_eq!(a.as_bytes(), b.as_bytes(), "case {case}");
    }
}

#[test]
fn packer_matches_writer_on_planned_granules() {
    // E-56 ⓐ: part 3 of planned random granules (all tables via `plan`) written through
    // `Packer` equals the direct write.
    let mut r = Rng(0x6a09_e667_f3bc_c908);
    for case in 0..2000 {
        let mut is = [0i32; 576];
        let top = 2 * r.below(289) as usize;
        let mag = [1u32, 2, 4, 15, 40, 300, 8000][case % 7];
        for v in &mut is[..top] {
            if r.below(3) > 0 {
                *v = r.signed(mag);
            }
        }
        let row = case % 3;
        let Some(p) = plan(&is, row) else {
            panic!("case {case}: no plan");
        };
        let mut a = BitWriter::new();
        let mut b = BitWriter::new();
        let lead = r.below(16);
        a.write(0x5a5a, lead);
        b.write(0x5a5a, lead);
        write(&mut a, &is, &p, row);
        let mut pk = Packer::new(&mut b);
        write(&mut pk, &is, &p, row);
        pk.finish();
        assert_eq!(a.as_bytes(), b.as_bytes(), "case {case}");
        assert_eq!(a.bit_len(), b.bit_len(), "case {case}");
    }
}

#[test]
fn gathered_puts_match_part_by_part_reference() {
    // E-56 ⓐ: `put_pair` / `put_quad` (one run) vs the part-by-part references, into a
    // writer at every bit offset and into a counter: every big-values table with magnitudes
    // up to its limit (linbits included), every count1 pattern with every sign.
    let mut r = Rng(0xbb67_ae85_84ca_a73b);
    for t in 1..32usize {
        if t == 4 || t == 14 {
            continue;
        }
        let lin = u32::from(LINBITS[t]);
        let lim = if lin > 0 {
            15 + (1u32 << lin) - 1
        } else {
            u32::from(YLEN[t]) - 1
        };
        let mags: alloc::vec::Vec<u32> = (0..=lim.min(20))
            .chain([lim.saturating_sub(1), lim])
            .chain((0..40).map(|_| r.below(lim + 1)))
            .collect();
        for &mx in &mags {
            for &my in &mags {
                for sg in 0..4u32 {
                    let x = if sg & 1 == 1 { -(mx as i32) } else { mx as i32 };
                    let y = if sg & 2 == 2 { -(my as i32) } else { my as i32 };
                    let lead = r.below(8);
                    let (mut a, mut b) = (BitWriter::new(), BitWriter::new());
                    a.write(0x55, lead);
                    b.write(0x55, lead);
                    put_pair(&mut a, t, x, y);
                    put_pair_ref(&mut b, t, x, y);
                    assert_eq!(a, b, "table {t} ({x}, {y})");
                    let (mut ca, mut cb) = (Counter(0), Counter(0));
                    put_pair(&mut ca, t, x, y);
                    put_pair_ref(&mut cb, t, x, y);
                    assert_eq!(ca, cb);
                }
            }
        }
    }
    for idx in 0..16usize {
        for sg in 0..16usize {
            let q: [i32; 4] = core::array::from_fn(|i| {
                let on = (idx >> (3 - i)) & 1 == 1;
                let neg = (sg >> i) & 1 == 1;
                i32::from(on) * if neg { -1 } else { 1 }
            });
            for table_b in [false, true] {
                for lead in 0..8 {
                    let (mut a, mut b) = (BitWriter::new(), BitWriter::new());
                    a.write(0x2a, lead);
                    b.write(0x2a, lead);
                    put_quad(&mut a, &q, table_b);
                    put_quad_ref(&mut b, &q, table_b);
                    assert_eq!(a, b, "{q:?} {table_b}");
                }
                let (mut ca, mut cb) = (Counter(0), Counter(0));
                put_quad(&mut ca, &q, table_b);
                put_quad_ref(&mut cb, &q, table_b);
                assert_eq!(ca, cb);
            }
        }
    }
}

/// E-65: [`choose_table`] before E-65 (both linbits tables priced by [`region_bits`]), the
/// reference of the one-pass pricing.
fn choose_table_e64(is: &[i32]) -> (u8, u32) {
    let m = is.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0);
    let mut best: (usize, u32) = (0, 0);
    if m == 0 {
        return (0, 0);
    }
    let consider = |t: usize, best: &mut (usize, u32)| {
        let bits = region_bits(is, t);
        if best.0 == 0 || bits < best.1 {
            *best = (t, bits);
        }
    };
    if m <= 15 {
        for &t in &SMALL_TABLES {
            if u32::from(YLEN[t]) > m {
                consider(t, &mut best);
            }
        }
    } else {
        let need = u32::BITS - (m - 15).leading_zeros();
        for range in [16..24usize, 24..32] {
            if let Some(t) = range.clone().find(|&t| u32::from(LINBITS[t]) >= need) {
                consider(t, &mut best);
            }
        }
    }
    #[allow(clippy::cast_possible_truncation)] // t < 32
    (best.0 as u8, best.1)
}

/// E-65: the one-pass linbits pricing gives the same `(table, bits)` as pricing each table
/// with `put_pair` — random regions of every length, magnitudes up to 8206 (every linbits
/// width), sparse and dense escapes, and exact ties.
#[test]
fn e65_choose_table_matches_e64() {
    let mut rng = Rng(0xe65);
    for trial in 0..20_000u32 {
        let pairs = 1 + rng.below(288) as usize;
        let top = [16, 17, 30, 31, 46, 300, 1000, 8206][(trial % 8) as usize];
        let dense = rng.below(4);
        let is: alloc::vec::Vec<i32> = (0..2 * pairs)
            .map(|_| {
                let mag = match (dense, rng.below(8)) {
                    (0, 0) | (1, 0..=2) | (2, 0..=5) | (3, _) => rng.below(top + 1),
                    _ => rng.below(16),
                };
                rng.signed(mag)
            })
            .collect();
        let mut is = is;
        is[0] = rng.signed(top); // at least one escape so m > 15
        assert_eq!(choose_table(&is), choose_table_e64(&is), "trial {trial}");
        let (t1, t2) = (16 + (trial as usize % 8), 24 + (trial as usize / 8 % 8));
        let m = is.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0);
        if table_allows(t1, m) && table_allows(t2, m) {
            assert_eq!(
                linbits_bits2(&is, t1, t2),
                (region_bits(&is, t1), region_bits(&is, t2))
            );
        }
    }
    // m ≤ 15 regions are untouched by E-65 but must still agree.
    for _ in 0..5000 {
        let pairs = 1 + rng.below(288) as usize;
        let top = 1 + rng.below(15);
        let is: alloc::vec::Vec<i32> = (0..2 * pairs)
            .map(|_| {
                let mag = rng.below(top + 1);
                rng.signed(mag)
            })
            .collect();
        assert_eq!(choose_table(&is), choose_table_e64(&is));
    }
}

/// Task E-94 reference: the least big-values bits over the 128 splits, each region priced by
/// [`choose_table`] on its lines (through `region_bounds`, as the writer reads them).
fn region_search_ref(is: &[i32; 576], sfb_row: usize, fixed: &HuffPlan) -> u32 {
    let mut best = u32::MAX;
    for r0 in 0..16u8 {
        for r1 in 0..8u8 {
            let mut q = *fixed;
            q.region0_count = r0;
            q.region1_count = r1;
            let rb = region_bounds(&q.side(), sfb_row);
            let b = [
                0,
                usize::from(rb.r1),
                usize::from(rb.r2),
                usize::from(rb.end),
            ];
            let bits: u32 = (0..3).map(|r| choose_table(&is[b[r]..b[r + 1]]).1).sum();
            best = best.min(bits);
        }
    }
    best
}

/// Task E-94 (R-57 ②): the region search writes the bits it counts, the decoder reads the
/// same values back, it never costs more than the fixed rule, it reaches the least of the
/// 128 splits with 08 §5.4's table per region (the reference above; `plan_exact`, which also
/// tries the linbits tables on small values, can only be as cheap or cheaper), and it keeps
/// the fixed rule's split when that is as cheap.
#[test]
fn e94_region_search_lossless_and_least() {
    let mut rng = Rng(0x0e94_0e94_0e94_0e94);
    let (mut saved, mut total, mut moved) = (0u64, 0u64, 0u32);
    for n in 0..4200u32 {
        let kind = n % 8;
        let is = granule(&mut rng, kind);
        let sfb_row = (n % 9) as usize;
        let fixed = plan(&is, sfb_row).expect("≤ 8206");
        let p = plan_search(&is, sfb_row).expect("≤ 8206");
        let exact = plan_exact(&is, sfb_row).expect("≤ 8206");
        assert!(p.bits <= fixed.bits, "granule {n} kind {kind}");
        assert!(p.bits >= exact.bits, "granule {n} kind {kind}");
        // The fixed rule's big-values bits (the rest of `bits` is the count1 part).
        let big = (0..3)
            .map(|r| {
                let rb = region_bounds(&fixed.side(), sfb_row);
                let b = [
                    0,
                    usize::from(rb.r1),
                    usize::from(rb.r2),
                    usize::from(rb.end),
                ];
                choose_table(&is[b[r]..b[r + 1]]).1
            })
            .sum::<u32>();
        assert_eq!(
            p.bits,
            fixed.bits - big + region_search_ref(&is, sfb_row, &fixed),
            "granule {n} kind {kind}"
        );
        assert!(p.region0_count <= 15 && p.region1_count <= 7);
        assert_eq!(
            (p.big_values, p.top, p.count1table_select),
            (fixed.big_values, fixed.top, fixed.count1table_select)
        );
        if p.bits == fixed.bits {
            assert_eq!(p, fixed, "granule {n}: a tie keeps the fixed rule");
        } else {
            moved += 1;
        }
        let mut w = BitWriter::new();
        write(&mut w, &is, &p, sfb_row);
        assert_eq!(w.bit_len() as u32, p.bits, "granule {n} kind {kind}");
        let back = decode(w.as_bytes(), p.bits, &p, sfb_row);
        assert_eq!(back, is, "granule {n} kind {kind} {p:?}");
        saved += u64::from(fixed.bits - p.bits);
        total += u64::from(fixed.bits);
    }
    assert!(saved > 0 && total > 0 && moved > 0);
}
