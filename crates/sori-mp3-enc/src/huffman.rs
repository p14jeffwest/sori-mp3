//! Huffman coding of one granule/channel (11172-3 §2.4.1.7 p.18, §C.1.5.3.7 p.97–98,
//! §C.1.5.4.4 p.104–105; design 08 §5, D-0053 ④), long blocks (E-01).
//!
//! The code tables are not transcribed again: [`ENC`] is generated at compile time from the
//! decoder's source arrays `HUFFnn_CODES` (`core::tables`), packed as `hcod << 5 | hlen`.
//! Counting and writing go through the same [`Sink`] code path, so the predicted bit count
//! is the written bit count by construction (and the tests check it).

use sori_mp3_core::huffman::region_bounds;
use sori_mp3_core::tables::{
    big_value_codes, COUNT1_A_CODES, COUNT1_B_CODES, LINBITS, SFB_LONG, YLEN,
};
use sori_mp3_core::{BitWriter, BlockType, GranuleChannel};

use crate::quant::MAX_IX;

/// Where Huffman bits go: a real [`BitWriter`] or a [`Counter`].
pub trait Sink {
    /// Append the low `n` bits of `value`.
    fn put(&mut self, value: u32, n: u32);

    /// Append the low `n ≤ 64` bits of `value` (task E-56 ⓐ): by default as at most two
    /// [`Sink::put`]s — the same bits in the same order.
    #[inline]
    fn put_long(&mut self, value: u64, n: u32) {
        if n > 32 {
            #[allow(clippy::cast_possible_truncation)] // the high `n − 32` bits
            self.put((value >> 32) as u32, n - 32);
            #[allow(clippy::cast_possible_truncation)] // the low 32 bits
            self.put(value as u32, 32);
        } else {
            #[allow(clippy::cast_possible_truncation)] // n ≤ 32
            self.put(value as u32, n);
        }
    }
}

impl Sink for BitWriter {
    fn put(&mut self, value: u32, n: u32) {
        self.write(value, n);
    }
}

/// A sink that gathers bits in a 64-bit register and hands them to a [`BitWriter`] in
/// whole bytes (task E-56 ⓐ): the same bits in the same order as writing each `put` straight
/// to the writer, with one `BitWriter::write` per 32 bits instead of one per code word or
/// sign. The first hand-over is shortened to the writer's next byte boundary, so every later
/// one appends four whole bytes. Call [`Packer::finish`] before reading the writer again;
/// until then up to 31 bits are held here.
#[derive(Debug)]
pub struct Packer<'a> {
    w: &'a mut BitWriter,
    /// The pending bits are the low `n` bits (above them: already written bits, ignored).
    acc: u64,
    n: u32,
    /// Bits of the next hand-over: `32 − (bit_len mod 8)` first, then 32.
    lim: u32,
}

impl<'a> Packer<'a> {
    /// A packer in front of `w` (nothing pending).
    pub fn new(w: &'a mut BitWriter) -> Self {
        #[allow(clippy::cast_possible_truncation)] // < 8
        let lim = 32 - (w.bit_len() & 7) as u32;
        Self {
            w,
            acc: 0,
            n: 0,
            lim,
        }
    }

    /// Write the pending bits (fewer than 32) to the writer.
    pub fn finish(self) {
        if self.n > 0 {
            #[allow(clippy::cast_possible_truncation)] // n < 32: the low n bits
            self.w.write(self.acc as u32, self.n);
        }
    }
}

impl Sink for Packer<'_> {
    #[inline]
    fn put(&mut self, value: u32, n: u32) {
        debug_assert!(n <= 32, "Packer::put: n = {n} > 32");
        let n = n.min(32);
        // `BitWriter::write` ignores the bits of `value` above `n`; so does this mask. With
        // `self.n < self.lim ≤ 32` before, at most 63 bits are live after the shift, and
        // fewer than 32 after a hand-over.
        let v = u64::from(value) & ((1u64 << n) - 1);
        self.acc = (self.acc << n) | v;
        self.n += n;
        if self.n >= self.lim {
            self.n -= self.lim;
            #[allow(clippy::cast_possible_truncation)] // the `lim` bits above the pending ones
            self.w.write((self.acc >> self.n) as u32, self.lim);
            self.lim = 32;
        }
    }
}

/// A sink that only counts bits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counter(pub u32);

impl Sink for Counter {
    fn put(&mut self, _value: u32, n: u32) {
        self.0 += n;
    }

    #[inline]
    fn put_long(&mut self, _value: u64, n: u32) {
        self.0 += n;
    }
}

/// Distinct big-values code tables (17–23 use 16's codes, 25–31 use 24's).
const BASES: [usize; 15] = [1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12, 13, 15, 16, 24];

/// Total entries of the 15 distinct tables (`Σ xlen·ylen`).
const ENC_LEN: usize = 1378;

/// Offset of each base table's entries in [`ENC`], indexed by `table_select` (17–23 and
/// 25–31 point at 16 and 24; 0, 4, 14 unused).
const OFF: [u16; 32] = {
    let mut off = [0u16; 32];
    let mut at = 0usize;
    let mut b = 0;
    while b < BASES.len() {
        let t = BASES[b];
        #[allow(clippy::cast_possible_truncation)] // at < 1378
        let v = at as u16;
        off[t] = v;
        at += YLEN[t] as usize * YLEN[t] as usize;
        b += 1;
    }
    let mut t = 17;
    while t < 32 {
        if t != 24 {
            off[t] = if t < 24 { off[16] } else { off[24] };
        }
        t += 1;
    }
    assert!(at == ENC_LEN);
    off
};

/// Packed encoding table: `ENC[OFF[t] + x·ylen + y] = hcod << 5 | hlen` (design 08 §7).
static ENC: [u32; ENC_LEN] = {
    let mut enc = [0u32; ENC_LEN];
    let mut b = 0;
    while b < BASES.len() {
        let t = BASES[b];
        let Some(codes) = big_value_codes(t) else {
            panic!("missing table");
        };
        let mut j = 0;
        while j < codes.len() {
            let (hlen, hcod) = codes[j];
            assert!(hlen >= 1 && hlen <= 19 && hcod < (1 << hlen));
            enc[OFF[t] as usize + j] = (hcod << 5) | hlen as u32;
            j += 1;
        }
        b += 1;
    }
    enc
};

/// Append the low `n` bits of `v` to the bit run `(acc, len)` (`len + n ≤ 64`).
#[inline]
fn push_bits(acc: &mut u64, len: &mut u32, v: u32, n: u32) {
    *acc = (*acc << n) | (u64::from(v) & ((1u64 << n) - 1));
    *len += n;
}

/// Write one big-values pair `(x, y)` with table `t ≠ 0` (design 08 §5.5): codeword,
/// x's linbits, x's sign, y's linbits, y's sign. Magnitudes must fit the table.
///
/// Task E-56 ⓐ: the parts are gathered into one run (at most 19 + 2·(13 + 1) = 47 bits) and
/// put once or twice — the bits and their order are those of `put_pair_ref`.
fn put_pair<S: Sink>(s: &mut S, t: usize, x: i32, y: i32) {
    let lin = u32::from(LINBITS[t]);
    let ylen = usize::from(YLEN[t]);
    let (ax, ay) = (x.unsigned_abs(), y.unsigned_abs());
    let (cx, cy) = if lin > 0 {
        (ax.min(15), ay.min(15))
    } else {
        (ax, ay)
    };
    let code = ENC[usize::from(OFF[t]) + cx as usize * ylen + cy as usize];
    let (mut acc, mut len) = (0u64, 0u32);
    push_bits(&mut acc, &mut len, code >> 5, code & 31);
    if lin > 0 && ax >= 15 {
        push_bits(&mut acc, &mut len, ax - 15, lin);
    }
    if x != 0 {
        push_bits(&mut acc, &mut len, u32::from(x < 0), 1);
    }
    if lin > 0 && ay >= 15 {
        push_bits(&mut acc, &mut len, ay - 15, lin);
    }
    if y != 0 {
        push_bits(&mut acc, &mut len, u32::from(y < 0), 1);
    }
    s.put_long(acc, len);
}

/// Write one count1 quadruple (each value 0 or ±1) with table A or B: codeword of
/// `8|v| + 4|w| + 2|x| + |y|` (first value is the MSB — design 08 §10 E3), then a sign per
/// non-zero value.
///
/// Task E-56 ⓐ: codeword and signs (at most 6 + 4 bits) in one `put` — the bits and their
/// order are those of `put_quad_ref`.
fn put_quad<S: Sink>(s: &mut S, q: &[i32], table_b: bool) {
    let idx = q
        .iter()
        .fold(0usize, |acc, &v| (acc << 1) | usize::from(v != 0));
    let (hlen, hcod) = if table_b {
        COUNT1_B_CODES[idx]
    } else {
        COUNT1_A_CODES[idx]
    };
    let (mut acc, mut len) = (0u64, 0u32);
    push_bits(&mut acc, &mut len, hcod, u32::from(hlen));
    for &v in q {
        if v != 0 {
            push_bits(&mut acc, &mut len, u32::from(v < 0), 1);
        }
    }
    s.put_long(acc, len);
}

/// Reference of [`put_pair`] (before task E-56, one `put` per part; tests).
///
/// Write one big-values pair `(x, y)` with table `t ≠ 0` (design 08 §5.5): codeword,
/// x's linbits, x's sign, y's linbits, y's sign. Magnitudes must fit the table.
#[cfg(test)]
pub(crate) fn put_pair_ref<S: Sink>(s: &mut S, t: usize, x: i32, y: i32) {
    let lin = u32::from(LINBITS[t]);
    let ylen = usize::from(YLEN[t]);
    let (ax, ay) = (x.unsigned_abs(), y.unsigned_abs());
    let (cx, cy) = if lin > 0 {
        (ax.min(15), ay.min(15))
    } else {
        (ax, ay)
    };
    let code = ENC[usize::from(OFF[t]) + cx as usize * ylen + cy as usize];
    s.put(code >> 5, code & 31);
    if lin > 0 && ax >= 15 {
        s.put(ax - 15, lin);
    }
    if x != 0 {
        s.put(u32::from(x < 0), 1);
    }
    if lin > 0 && ay >= 15 {
        s.put(ay - 15, lin);
    }
    if y != 0 {
        s.put(u32::from(y < 0), 1);
    }
}

/// Reference of [`put_quad`] (before task E-56, one `put` per part; tests).
///
/// Write one count1 quadruple (each value 0 or ±1) with table A or B: codeword of
/// `8|v| + 4|w| + 2|x| + |y|` (first value is the MSB — design 08 §10 E3), then a sign per
/// non-zero value.
#[cfg(test)]
pub(crate) fn put_quad_ref<S: Sink>(s: &mut S, q: &[i32], table_b: bool) {
    let idx = q
        .iter()
        .fold(0usize, |acc, &v| (acc << 1) | usize::from(v != 0));
    let (hlen, hcod) = if table_b {
        COUNT1_B_CODES[idx]
    } else {
        COUNT1_A_CODES[idx]
    };
    s.put(hcod, u32::from(hlen));
    for &v in q {
        if v != 0 {
            s.put(u32::from(v < 0), 1);
        }
    }
}

/// Bits of the pairs in `is[lo..hi]` with table `t` (0 → no bits).
fn region_bits(is: &[i32], t: usize) -> u32 {
    if t == 0 {
        return 0;
    }
    let mut c = Counter(0);
    for p in is.chunks_exact(2) {
        put_pair(&mut c, t, p[0], p[1]);
    }
    c.0
}

/// Tables without linbits that can code magnitude `m` (`xlen > m`).
const SMALL_TABLES: [usize; 13] = [1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12, 13, 15];

/// Cheapest table for one region (design 08 §5.4): `m = 0` → table 0; `m ≤ 15` → every
/// table without linbits whose `xlen > m`; `m > 15` → the smallest of 16–23 and of 24–31
/// with `linbits ≥ bitlen(m − 15)`. Ties go to the smaller number. Returns
/// `(table, bits)`.
fn choose_table(is: &[i32]) -> (u8, u32) {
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
        // E-53: with many pairs, count each (|x|, |y|) cell once and price every candidate
        // table from the cell counts — the same integer sum as `region_bits` (code lengths
        // plus one sign bit per non-zero value; no linbits below 16), so the same choice.
        let cand = SMALL_TABLES
            .iter()
            .filter(|&&t| u32::from(YLEN[t]) > m)
            .count();
        let side = m as usize + 1;
        let pairs = is.len() / 2;
        if pairs * cand > pairs + side * side * cand {
            let (hist, signs) = pair_histogram(is);
            for &t in &SMALL_TABLES {
                if u32::from(YLEN[t]) > m {
                    let bits = hist_bits(&hist, side, t) + signs;
                    if best.0 == 0 || bits < best.1 {
                        best = (t, bits);
                    }
                }
            }
        } else {
            for &t in &SMALL_TABLES {
                if u32::from(YLEN[t]) > m {
                    consider(t, &mut best);
                }
            }
        }
    } else {
        let need = u32::BITS - (m - 15).leading_zeros();
        let t1 = (16..24).find(|&t| u32::from(LINBITS[t]) >= need);
        let t2 = (24..32).find(|&t| u32::from(LINBITS[t]) >= need);
        // Both ranges reach linbits 13, so either both have a table or neither has (m > 8206:
        // no table, `(0, 0)` as before).
        let (Some(t1), Some(t2)) = (t1, t2) else {
            return (0, 0);
        };
        // E-65: both linbits tables priced in one pass over the pairs.
        let (b1, b2) = linbits_bits2(is, t1, t2);
        best = if b2 < b1 { (t2, b2) } else { (t1, b1) };
    }
    #[allow(clippy::cast_possible_truncation)] // t < 32
    (best.0 as u8, best.1)
}

/// E-65 (design 20 §2.8): `(region_bits(is, t1), region_bits(is, t2))` for a table `t1` of
/// 16–23 and `t2` of 24–31 (both coding every magnitude of `is`) in one pass: each pair's
/// clamped cell, sign bits and escape count are found once and priced in both code tables
/// (16's and 24's — the tables of a group share their codes). The same integer sums as
/// [`put_pair`] into a [`Counter`] (codeword length, `linbits` per magnitude ≥ 15, a sign bit
/// per non-zero value), so the same choice.
fn linbits_bits2(is: &[i32], t1: usize, t2: usize) -> (u32, u32) {
    const O1: usize = OFF[16] as usize;
    const O2: usize = OFF[24] as usize;
    let (mut c1, mut c2, mut extra) = (0u32, 0u32, 0u32);
    let mut esc = 0u32;
    for p in is.chunks_exact(2) {
        let (ax, ay) = (p[0].unsigned_abs(), p[1].unsigned_abs());
        let cell = ax.min(15) as usize * 16 + ay.min(15) as usize;
        c1 += ENC[O1 + cell] & 31;
        c2 += ENC[O2 + cell] & 31;
        esc += u32::from(ax >= 15) + u32::from(ay >= 15);
        extra += u32::from(ax != 0) + u32::from(ay != 0);
    }
    (
        c1 + extra + esc * u32::from(LINBITS[t1]),
        c2 + extra + esc * u32::from(LINBITS[t2]),
    )
}

/// E-53: counts of the magnitude pairs `(|x|, |y|)` of `is` (all magnitudes ≤ 15) at
/// `16·|x| + |y|`, and the number of non-zero values (one sign bit each).
#[allow(clippy::cast_possible_truncation)] // ≤ 288 pairs, ≤ 576 values
fn pair_histogram(is: &[i32]) -> ([u16; 256], u32) {
    let mut hist = [0u16; 256];
    let mut signs = 0u32;
    for p in is.chunks_exact(2) {
        let (ax, ay) = (p[0].unsigned_abs(), p[1].unsigned_abs());
        hist[(ax as usize) * 16 + ay as usize] += 1;
        signs += u32::from(ax != 0) + u32::from(ay != 0);
    }
    (hist, signs)
}

/// E-53: code-length bits of the pairs counted in `hist` (cells `x, y < side`) with table
/// `t` (no linbits, `YLEN[t] ≥ side`) — `region_bits` without the sign bits.
fn hist_bits(hist: &[u16; 256], side: usize, t: usize) -> u32 {
    let ylen = usize::from(YLEN[t]);
    let base = usize::from(OFF[t]);
    let mut bits = 0u32;
    for x in 0..side {
        for y in 0..side {
            let h = u32::from(hist[x * 16 + y]);
            if h != 0 {
                bits += h * (ENC[base + x * ylen + y] & 31);
            }
        }
    }
    bits
}

/// `(big_values, top)` of the Huffman-ordered spectrum (design 08 §5.2): `top` is the end
/// after dropping trailing zero pairs (rzero), and `[2·big_values, top)` is the count1
/// region of quadruples with all magnitudes ≤ 1.
pub fn layout(is: &[i32; 576]) -> (usize, usize) {
    // E-54 ④: the highest non-zero line found 8 lines at a time (an OR per chunk), then
    // `top` = the pair end above it — the same value as dropping zero pairs one by one
    // (`layout_ref` in the tests).
    let top = is
        .chunks_exact(8)
        .rposition(|c| c.iter().fold(0, |a, &v| a | v) != 0)
        .map_or(0, |c| {
            let last = (8 * c..8 * c + 8).rfind(|&i| is[i] != 0).unwrap_or(8 * c);
            (last + 2) & !1
        });
    let mut k = top;
    while k >= 4 && is[k - 4..k].iter().all(|v| v.unsigned_abs() <= 1) {
        k -= 4;
    }
    (k / 2, top)
}

/// `(region0_count, region1_count)` of design 08 §5.3 for `window_switching_flag = 0`.
fn region_counts(end: usize, sfb_row: usize) -> (u8, u8) {
    let long = &SFB_LONG[sfb_row];
    let n = (0..23).find(|&i| usize::from(long[i]) >= end).unwrap_or(22);
    #[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)] // n ≤ 22
    let n = n as i32;
    let a = ((n + 1) / 3).clamp(1, 16);
    let c = (n - a - n / 4).clamp(1, 8);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0..16, 0..8
    (((a - 1) as u8), ((c - 1) as u8))
}

/// Huffman side-info values and bit count of one long-block granule/channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HuffPlan {
    /// Pairs in the big-values region.
    pub big_values: u16,
    /// Table per region.
    pub table_select: [u8; 3],
    /// Bands in region 0, minus one.
    pub region0_count: u8,
    /// Bands in region 1, minus one.
    pub region1_count: u8,
    /// `true`: count1 table B.
    pub count1table_select: bool,
    /// End of the count1 region (lines).
    pub top: u16,
    /// Part 3 bits (big values + count1).
    pub bits: u32,
    /// Block type: [`BlockType::Normal`] counts regions (08 §5.3); the others use the fixed
    /// regions of `window_switching_flag = 1` (11 §7.3, §7.5).
    pub block: BlockType,
}

impl HuffPlan {
    /// Plan of an all-zero granule (no part 3 bits).
    pub const ZERO: Self = Self {
        big_values: 0,
        table_select: [0; 3],
        region0_count: 0,
        region1_count: 0,
        count1table_select: false,
        top: 0,
        bits: 0,
        block: BlockType::Normal,
    };

    /// Copy the Huffman fields and the block type into a granule/channel side info
    /// (`mixed_block_flag = 0`; window switching sets the implicit region counts the parser
    /// derives: 8 for short, 7 otherwise, and 36).
    pub fn apply(&self, gc: &mut GranuleChannel) {
        gc.big_values = self.big_values;
        gc.table_select = self.table_select;
        gc.count1table_select = self.count1table_select;
        gc.window_switching_flag = self.block != BlockType::Normal;
        gc.block_type = self.block;
        gc.mixed_block_flag = false;
        if gc.window_switching_flag {
            gc.table_select[2] = 0;
            gc.region0_count = if self.block == BlockType::Short { 8 } else { 7 };
            gc.region1_count = 36;
        } else {
            gc.region0_count = self.region0_count;
            gc.region1_count = self.region1_count;
        }
    }

    fn side(&self) -> GranuleChannel {
        let mut gc = GranuleChannel::default();
        self.apply(&mut gc);
        gc
    }
}

/// Plan the Huffman coding of a long-block granule (design 08 §5.2–5.4, 09 §3.4 `Simple`):
/// layout, region counts, cheapest table per region, cheaper count1 table (ties → A).
/// `None` if a magnitude exceeds 8206 (the quantiser must refuse such steps first).
#[allow(clippy::cast_possible_truncation)] // big_values ≤ 288, top ≤ 576
#[cfg_attr(not(test), allow(dead_code))]
pub fn plan(is: &[i32; 576], sfb_row: usize) -> Option<HuffPlan> {
    plan_block(is, sfb_row, BlockType::Normal)
}

/// [`plan`] for block type `block`: start, stop and short blocks (Huffman order) have the
/// fixed regions of `window_switching_flag = 1` — region 0 = `[0, SFB_LONG[8])` (start/stop)
/// or `[0, 3·Sh[3])` (short), region 1 = the rest, two tables (design 11 §7.3, §7.5).
#[allow(clippy::cast_possible_truncation)] // big_values ≤ 288, top ≤ 576
pub fn plan_block(is: &[i32; 576], sfb_row: usize, block: BlockType) -> Option<HuffPlan> {
    if is.iter().any(|v| v.unsigned_abs() > MAX_IX) {
        return None;
    }
    let (big_values, top) = layout(is);
    let end = 2 * big_values;
    let (region0_count, region1_count) = if block == BlockType::Normal {
        region_counts(end, sfb_row)
    } else {
        (0, 0)
    };
    let mut p = HuffPlan {
        big_values: big_values as u16,
        table_select: [0; 3],
        region0_count,
        region1_count,
        count1table_select: false,
        top: top as u16,
        bits: 0,
        block,
    };
    let rb = region_bounds(&p.side(), sfb_row);
    let bounds = [
        0,
        usize::from(rb.r1),
        usize::from(rb.r2),
        usize::from(rb.end),
    ];
    let mut bits = 0;
    for r in 0..3 {
        let (t, b) = choose_table(&is[bounds[r]..bounds[r + 1]]);
        p.table_select[r] = t;
        bits += b;
    }
    let (mut a, mut b) = (Counter(0), Counter(0));
    for q in is[end..top].chunks_exact(4) {
        put_quad(&mut a, q, false);
        put_quad(&mut b, q, true);
    }
    p.count1table_select = b.0 < a.0;
    p.bits = bits + a.0.min(b.0);
    Some(p)
}

/// The 29 big-values tables of 09 §3.5 (`table_select` values that exist; 0 handled apart).
const ALL_TABLES: [usize; 29] = [
    1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12, 13, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28,
    29, 30, 31,
];

/// Whether table `t ≠ 0` codes magnitude `m`: `xlen > m` without linbits, else
/// `m ≤ 15 + 2^linbits − 1`.
fn table_allows(t: usize, m: u32) -> bool {
    let lin = u32::from(LINBITS[t]);
    if lin == 0 {
        u32::from(YLEN[t]) > m
    } else {
        m <= 15 + ((1u32 << lin) - 1)
    }
}

/// Bit cost of the pairs of `is` with table `t` (0 = all zero), `None` if `t` cannot code
/// them.
fn pairs_cost(is: &[i32], t: usize) -> Option<u32> {
    let m = is.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0);
    if t == 0 {
        return (m == 0).then_some(0);
    }
    table_allows(t, m).then(|| region_bits(is, t))
}

/// `R_b^min` of design 09 §3.1: the fewest bits any table spends on the pairs of one band
/// (all its pairs counted as big values — the E-05 hull's band rate, an estimate of the
/// band's share of part 3). `None` above 8206.
pub fn band_min_bits(is: &[i32]) -> Option<u32> {
    if is.iter().any(|v| v.unsigned_abs() > MAX_IX) {
        return None;
    }
    core::iter::once(0)
        .chain(ALL_TABLES)
        .filter_map(|t| pairs_cost(is, t))
        .min()
}

/// `count_bits(ix, Exact)` (design 09 §3.4–§3.5): like [`plan_block`], but a long
/// (`block_type` 0) granule gets the region split and tables of least total bits by exact
/// enumeration — region 0 of `a ∈ 1..=min(16, n)` bands, region 1 of
/// `c ∈ 1..=min(8, max(1, n − a))` bands (`n` = bands covering the big values), the cheapest
/// of table 0 (all-zero region) and the 29 tables in every region, from per-band prefix
/// sums. Ties go to the smaller `a`, then `c`, then table numbers. Window-switching blocks
/// have fixed regions, so they are planned as by [`plan_block`]. `None` above 8206.
#[allow(clippy::cast_possible_truncation, clippy::needless_range_loop)] // a, c ≤ 16; t < 32
pub fn plan_exact(is: &[i32; 576], sfb_row: usize) -> Option<HuffPlan> {
    let mut p = plan_block(is, sfb_row, BlockType::Normal)?;
    let end = 2 * usize::from(p.big_values);
    if end == 0 {
        return Some(p);
    }
    let long = &SFB_LONG[sfb_row];
    let n = (0..23).find(|&j| usize::from(long[j]) >= end).unwrap_or(22);
    // Per-band costs of table index k (0 = table 0, 1.. = ALL_TABLES), prefix sums over
    // bands with a count of bands the table cannot code.
    let table = |k: usize| if k == 0 { 0 } else { ALL_TABLES[k - 1] };
    let mut pre = [[0u32; 23]; NT];
    let mut bad = [[0u16; 23]; NT];
    for j in 0..n {
        let lo = usize::from(long[j]);
        let hi = usize::from(long[j + 1]).min(end);
        for k in 0..NT {
            let (c, b) = match pairs_cost(&is[lo..hi], table(k)) {
                Some(c) => (c, 0),
                None => (0, 1),
            };
            pre[k][j + 1] = pre[k][j] + c;
            bad[k][j + 1] = bad[k][j] + b;
        }
    }
    let region = |lo: usize, hi: usize| -> (u32, u8) {
        if lo >= hi {
            return (0, 0);
        }
        let mut best = (u32::MAX, 0u8);
        for k in 0..NT {
            if bad[k][hi] == bad[k][lo] {
                let c = pre[k][hi] - pre[k][lo];
                if c < best.0 {
                    best = (c, table(k) as u8);
                }
            }
        }
        best
    };
    let mut best: Option<(u32, usize, usize, [u8; 3])> = None;
    for a in 1..=n.min(16) {
        let r0 = region(0, a);
        for c in 1..=8.min((n - a).max(1)) {
            let m = (a + c).min(n);
            let r1 = region(a, m);
            let r2 = region(m, n);
            let cost = r0.0 + r1.0 + r2.0;
            if best.is_none_or(|b| cost < b.0) {
                best = Some((cost, a, c, [r0.1, r1.1, r2.1]));
            }
        }
    }
    let (cost, a, c, ts) = best?;
    p.region0_count = (a - 1) as u8;
    p.region1_count = (c - 1) as u8;
    p.table_select = ts;
    let mut ca = Counter(0);
    let mut cb = Counter(0);
    for q in is[end..usize::from(p.top)].chunks_exact(4) {
        put_quad(&mut ca, q, false);
        put_quad(&mut cb, q, true);
    }
    p.bits = cost + ca.0.min(cb.0);
    Some(p)
}

/// Table indices of [`plan_exact`]: table 0 and [`ALL_TABLES`].
const NT: usize = 30;

/// Write part 3 of a planned granule (design 08 §5.5). Writes exactly `plan.bits` bits.
pub fn write<S: Sink>(s: &mut S, is: &[i32; 576], plan: &HuffPlan, sfb_row: usize) {
    let rb = region_bounds(&plan.side(), sfb_row);
    let bounds = [
        0,
        usize::from(rb.r1),
        usize::from(rb.r2),
        usize::from(rb.end),
    ];
    for r in 0..3 {
        let t = usize::from(plan.table_select[r]);
        if t == 0 {
            continue;
        }
        for p in is[bounds[r]..bounds[r + 1]].chunks_exact(2) {
            put_pair(s, t, p[0], p[1]);
        }
    }
    for q in is[usize::from(rb.end)..usize::from(plan.top)].chunks_exact(4) {
        put_quad(s, q, plan.count1table_select);
    }
}

/// Part 3 bits of a planned long-block granule per band (tests, E-10d): `edges` are the
/// band start lines, ascending from 0; a pair or quadruple counts in the band of its first
/// line. The sum is `plan.bits`.
#[cfg(test)]
pub fn band_bits(is: &[i32; 576], plan: &HuffPlan, sfb_row: usize, edges: &[usize]) -> [u32; 22] {
    let rb = region_bounds(&plan.side(), sfb_row);
    let bounds = [
        0,
        usize::from(rb.r1),
        usize::from(rb.r2),
        usize::from(rb.end),
    ];
    let band = |k: usize| edges.iter().rposition(|&e| e <= k).unwrap_or(0).min(21);
    let mut out = [0u32; 22];
    for r in 0..3 {
        let t = usize::from(plan.table_select[r]);
        if t == 0 {
            continue;
        }
        let mut k = bounds[r];
        for p in is[bounds[r]..bounds[r + 1]].chunks_exact(2) {
            let mut c = Counter(0);
            put_pair(&mut c, t, p[0], p[1]);
            out[band(k)] += c.0;
            k += 2;
        }
    }
    let mut k = usize::from(rb.end);
    for q in is[usize::from(rb.end)..usize::from(plan.top)].chunks_exact(4) {
        let mut c = Counter(0);
        put_quad(&mut c, q, plan.count1table_select);
        out[band(k)] += c.0;
        k += 4;
    }
    out
}

#[cfg(test)]
mod tests;
