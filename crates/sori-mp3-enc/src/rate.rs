//! E-02 rate control, the "fast" preset's quantisation path (design 09 §5, D-0055 ⑤⑦):
//!
//! 1. [`init`] — scalefactors **once** from the closed-form noise model of Lee et al. 2002
//!    (R-03 §3.1, "Q7"): `N_b(e) ≈ κ · Σ_{i∈b} |x_i|^{1/2} · 2^{3e/8}`, `κ = 0.1640578`.
//!    The largest step `e*_b` whose modelled noise stays under the band mask gives the
//!    starting `global_gain` (coarsest non-zero band) and the scalefactors (09 §5.2).
//! 2. [`represent`] — how those scalefactors are sent: `preflag` only when it describes the
//!    same steps with fewer part-2 bits, smallest `scalefac_compress` (09 §3.3, §5.4).
//! 3. [`search_gg`] — the smallest fitting `global_gain` with the scalefactors **fixed**:
//!    linear rate model start point, then gallop + bisection (09 §5.3).
//!
//! Short blocks (E-04, design 11 §7): the same three steps over the 39 `(sfb, window)`
//! bands of the reordered spectrum, with the window gains `subblock_gain` fixed beforehand by
//! the window-energy heuristic ([`subblock_gains`]); START/STOP blocks are long bands. The
//! band structure is a [`Layout`].
//!
//! Patent checklist (09 §7, D-0030): no perceptual entropy anywhere; the scalefactors are
//! decided before the gain search and never touched inside it; no alternating
//! "sf ↔ gain" iterations (the call graph is `init → represent → search_gg → end`); every
//! quantised value comes from [`quant`] (no per-coefficient decisions).

use crate::quant::{gain, pow43};
use sori_mp3_core::tables::{PRETAB, SFB_LONG, SFB_SHORT, SLEN_MPEG1};
use sori_mp3_core::BlockType;

use crate::huffman::{self, HuffPlan, Sink};
#[cfg(test)]
use crate::quant::pow34_sqrt;
use crate::quant::{p8, quant, step34};

/// Noise model constant `κ` (Lee et al. 2002, R-03 §3.1; 09 §5.2).
pub const KAPPA: f32 = 0.164_057_8;

/// Temporary flat mask ratio `10^(−SNR_flat/10)`, `SNR_flat = 15 dB` (09 §5.1, D-0055 ⑦),
/// until the psychoacoustic model (E-03b) provides `ratio_b`.
pub const FLAT_RATIO: f32 = 0.031_622_776;

/// Range of step exponents reachable with `gg ∈ [0, 255]` (09 §1.2).
pub const E_MIN: i32 = -338;
/// Upper end of the reachable step exponents.
pub const E_MAX: i32 = 45;

/// Long scalefactor bands including the scalefactor-less band 21.
pub const BANDS: usize = 22;

/// Short `(sfb, window)` bands including the scalefactor-less sfb 12: `3·13`.
pub const SHORT_BANDS: usize = 39;

/// Most bands of any layout.
pub const MAX_BANDS: usize = SHORT_BANDS;

/// Cost of long sfb 21 / short sfb 12 (design 16 §6.2, E-10b) as the rate control uses it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sfb21Cost {
    /// `D` (hull, 09 §6.1) and NMR (gain search, 09 §5.3) of those bands times `w21`.
    Weight(f32),
    /// Hull: one point at the `global_gain` step with `D = 0`; gain search: not part of the
    /// "NMR ≤ target" decision (the band is coded at the `global_gain` step either way).
    Ignore,
}

impl Sfb21Cost {
    /// Weight 1: the encoder before E-10b.
    pub const ONE: Self = Self::Weight(1.0);

    /// Whether this is weight 1 (nothing changes).
    pub fn is_one(self) -> bool {
        self == Self::ONE
    }

    /// The mask the closed-form initialisation (09 §5.2) judges `NMR ≤ target` with:
    /// `M_b / w21` for the scalefactor-less bands (`NMR·w21 ≤ 1`), `+∞` for weight 0 and
    /// `Ignore`; the other bands unchanged.
    pub fn init_mask(self, lay: &Layout, mask: &[f32; MAX_BANDS]) -> [f32; MAX_BANDS] {
        let mut m = *mask;
        if self.is_one() {
            return m;
        }
        for v in &mut m[lay.sf_bands()..lay.bands()] {
            *v = match self {
                Self::Weight(w) if w > 0.0 => *v / w,
                _ => f32::INFINITY,
            };
        }
        m
    }
}

/// Band structure of one granule/channel in Huffman (bitstream) order (design 11 §7.1):
/// long, start and stop blocks have the 22 long bands; short blocks have band `k = 3b + w`
/// = window `w` of short sfb `b`, lines `[3·Sh[b] + w·n_b, 3·Sh[b] + (w+1)·n_b)`,
/// `n_b = Sh[b+1] − Sh[b]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    /// Row of the scalefactor band tables.
    pub row: usize,
    /// Block type.
    pub block: BlockType,
    /// `subblock_gain` per window (short blocks; 0 otherwise).
    pub sbg: [u8; 3],
    /// Task E-94 (R-57 ②): the gain search prices a long granule that misses its budget with
    /// the region search ([`crate::huffman::refine_regions`]); `false` = the fixed rule
    /// (design 08 §5.3).
    pub region_search: bool,
    /// S-109 C114 (design 11 §7.3.1): a SHORT unit keeps `scalefac_scale = 0` — the
    /// closed-form start is re-expressed with `g = 2` and no later step picks scale 1.
    pub short_scale0: bool,
    /// S-109 round 2 (C114 `keep:T`): with [`Self::short_scale0`], a closed-form start at
    /// scale 1 whose re-expression would clip `T` or more bands at `SFMAX` keeps scale 1
    /// (0 = never: C114 as is).
    pub short_scale0_keep: u8,
    /// S-114 C114 guard (design 11 §7.3.1): with [`Self::short_scale0`], a closed-form
    /// start at scale 1 whose re-expression would fall short of its scalefactors by at most
    /// `G` scale-0 steps (`0 < max_b (2·sf_b − SFMAX_b) ≤ G`) keeps scale 1 (0 = off).
    pub short_scale0_guard: u8,
    /// S-111 W1 (design 11 §7.2.2): a SHORT unit's windows before the attack edge window
    /// take no scalefactor raise — a bit mask of the windows (bit `w`), set with the window
    /// gains of [`edge_gains`]; 0 = no edge (every window as in 11 §7.2).
    pub pre_edge: u8,
    n: usize,
    edge: [u16; MAX_BANDS + 1],
}

impl Layout {
    /// Long (`block_type` 0) bands of table row `row`.
    pub fn long(row: usize) -> Self {
        Self::new(row, BlockType::Normal, [0; 3])
    }

    /// Bands of block type `block` (`sbg` is used by short blocks only).
    pub fn new(row: usize, block: BlockType, sbg: [u8; 3]) -> Self {
        let mut edge = [0u16; MAX_BANDS + 1];
        let n = if block == BlockType::Short {
            let sh = &SFB_SHORT[row];
            for b in 0..13 {
                let w = sh[b + 1] - sh[b];
                for k in 0..3u16 {
                    edge[3 * b + usize::from(k)] = 3 * sh[b] + k * w;
                }
            }
            edge[SHORT_BANDS] = 576;
            SHORT_BANDS
        } else {
            edge[..=BANDS].copy_from_slice(&SFB_LONG[row][..=BANDS]);
            BANDS
        };
        let sbg = if block == BlockType::Short {
            sbg
        } else {
            [0; 3]
        };
        Self {
            row,
            block,
            sbg,
            region_search: false,
            short_scale0: false,
            short_scale0_keep: 0,
            short_scale0_guard: 0,
            pre_edge: 0,
            n,
            edge,
        }
    }

    /// Short block.
    pub fn is_short(&self) -> bool {
        self.block == BlockType::Short
    }

    /// Bands, including the scalefactor-less ones.
    pub fn bands(&self) -> usize {
        self.n
    }

    /// Bands that carry a scalefactor (21 long, 36 short).
    pub fn sf_bands(&self) -> usize {
        if self.is_short() {
            36
        } else {
            21
        }
    }

    /// Lines of band `b` in Huffman order.
    pub fn band(&self, b: usize) -> core::ops::Range<usize> {
        usize::from(self.edge[b])..usize::from(self.edge[b + 1])
    }

    /// Largest MPEG-1 scalefactor of band `b`: long 15 (0–10) / 7 (11–20); short 15
    /// (sfb 0–5) / 7 (sfb 6–11); 0 for the scalefactor-less bands.
    pub fn sfmax(&self, b: usize) -> u8 {
        if b >= self.sf_bands() {
            0
        } else if self.is_short() {
            if b < 18 {
                15
            } else {
                7
            }
        } else {
            sfmax(b)
        }
    }

    /// Exponent offset of the window gain: `8·sbg_w` for short band `b` (window `b % 3`).
    pub fn sbg_offset(&self, b: usize) -> i32 {
        if self.is_short() {
            8 * i32::from(self.sbg[b % 3])
        } else {
            0
        }
    }
}

/// `subblock_gain` heuristic (design 11 §7.2, D-0028 ③, R-02 §5.5): window energies
/// `E_w` of the short spectrum in **subband order** (`xr[18·sb + 6·w + j]`);
/// `sbg_w = max { k ∈ 0..=7 : E_w · 16^k ≤ E_max }`, 0 for a silent window. 16 = 12 dB and
/// the products are exact powers of two.
pub fn subblock_gains(xr: &[f32; 576]) -> [u8; 3] {
    let mut e = [0.0f32; 3];
    for (w, ew) in e.iter_mut().enumerate() {
        for sb in 0..32 {
            for j in 0..6 {
                let v = xr[18 * sb + 6 * w + j];
                *ew += v * v;
            }
        }
    }
    let max = e[0].max(e[1]).max(e[2]);
    core::array::from_fn(|w| {
        if e[w] == 0.0 {
            return 0;
        }
        let mut k = 0u8;
        let mut v = e[w];
        while k < 7 && v * 16.0 <= max {
            v *= 16.0;
            k += 1;
        }
        k
    })
}

/// S-111 W1 (design 11 §7.2.2, R-65 §5): the attack edge window of a SHORT granule — the
/// first window `w ≥ 1` whose energy (as in [`subblock_gains`]) is more than `e_db` dB above
/// window `w − 1`'s — and the window gains with the windows before it set to 0 (they keep
/// 11 §7.2's gains from the edge on). S-113 G1 (design 11 §7.2.3, R-66 §3): with a depth
/// `d_db > 0`, a window before the edge is zeroed only when its energy is more than `d_db`
/// dB below the granule's largest window (a hit's real leading edge keeps its gains).
/// Returns `(sbg, mask)` — bit `w` set for each zeroed window; 0 when none (the gains of
/// 11 §7.2 unchanged). Only the granule's own window energies are read (no other granule,
/// no hangover). Task E-96: both builds (CBR 320's default).
pub fn edge_gains(xr: &[f32; 576], e_db: u8, d_db: u8) -> ([u8; 3], u8) {
    let mut sbg = subblock_gains(xr);
    let mut e = [0.0f32; 3];
    for (w, ew) in e.iter_mut().enumerate() {
        for sb in 0..32 {
            for j in 0..6 {
                let v = xr[18 * sb + 6 * w + j];
                *ew += v * v;
            }
        }
    }
    // 10^(x/10) without libm: x is an integer number of dB.
    let pow = |x: u8| {
        let mut r = 1.0f32;
        for _ in 0..x {
            r *= 1.258_925_4; // 10^(1/10)
        }
        r
    };
    let r = pow(e_db);
    let edge = (1..3).find(|&w| e[w] > r * e[w - 1]).unwrap_or(0);
    let emax = e[0].max(e[1]).max(e[2]);
    let rd = pow(d_db);
    let mut mask = 0u8;
    for w in 0..edge {
        if d_db == 0 || e[w] * rd < emax {
            sbg[w] = 0;
            mask |= 1 << w;
        }
    }
    (sbg, mask)
}

/// S-111 W1: the closed-form start of a SHORT unit with an attack edge (`lay.pre_edge > 0`)
/// keeps `sf = 0` in the zeroed windows before the edge (band `3s + w`, bit `w` of
/// `pre_edge`) — no scalefactor raise for the near-silent windows. Returns whether the start
/// changed.
pub fn edge_sf(lay: &Layout, init: &mut Init) -> bool {
    if lay.pre_edge == 0 || !lay.is_short() {
        return false;
    }
    let mut changed = false;
    for b in 0..lay.sf_bands() {
        if lay.pre_edge & (1 << (b % 3)) != 0 && init.sf[b] != 0 {
            init.sf[b] = 0;
            changed = true;
        }
    }
    changed
}

/// C30 ② `subblock_gain` from the noise targets (design 11 §7.2.1, S-50): per window `w`,
/// `ē_w = max e*_{b,w}` over the window's bands with energy (its coarsest allowed step),
/// `sbg_w = clamp(⌊(max_w ē_w − ē_w)/8⌋, 0, 7)` — the window whose target is coarsest takes
/// 0, a window whose whole target sits `8k` exponent units (12k dB) finer starts `k` window
/// steps finer; the rest stays with the scalefactors. A window without energy takes 0.
#[cfg(feature = "experiments")]
pub fn subblock_gains_target(an: &Analysed, mask: &[f32; MAX_BANDS]) -> [u8; 3] {
    let lay = an.lay;
    let mut eb = [None::<i32>; 3];
    for (b, &m) in mask.iter().enumerate().take(lay.bands()) {
        if an.energy[b] <= 0.0 {
            continue;
        }
        let e = e_star(an.sum_h[b], m);
        let w = b % 3;
        eb[w] = Some(eb[w].map_or(e, |v: i32| v.max(e)));
    }
    let Some(top) = eb.iter().flatten().copied().max() else {
        return [0; 3];
    };
    core::array::from_fn(|w| {
        eb[w].map_or(0, |e| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0..=7
            let k = ((top - e) / 8).clamp(0, 7) as u8;
            k
        })
    })
}

/// S-109 C114 (design 11 §7.3.1): a SHORT unit's closed-form start that chose
/// `scalefac_scale = 1` re-expressed with `g = 2` — `sf_b ← min(2·sf_b, SFMAX_b)` (a band
/// that would need more keeps `SFMAX_b`, i.e. a coarser step, as any scale-0 coder must).
/// `gg0` is unchanged. Other units and scale-0 starts are left as they are; with
/// `short_scale0_keep = T > 0` a start whose re-expression would clip `T` or more bands keeps
/// scale 1. Returns whether the start changed.
pub fn short_scale0(lay: &Layout, init: &mut Init) -> bool {
    if !lay.short_scale0 || !lay.is_short() || !init.scale {
        return false;
    }
    // Round 2 (`keep:T`): a start that needs scale 1's range (T or more bands would clip)
    // keeps it; only the optional scale-1 choices of the later steps stay barred.
    let t = lay.short_scale0_keep;
    if t > 0 {
        let clipped = (0..lay.sf_bands())
            .filter(|&b| 2 * u16::from(init.sf[b]) > u16::from(lay.sfmax(b)))
            .count();
        if clipped >= usize::from(t) {
            return false;
        }
    }
    // S-114 guard: a start that fits scale 1 but would be clipped by a few steps at scale 0
    // (the precision C114 would lose there is real, not a saturated range) keeps scale 1.
    let g = lay.short_scale0_guard;
    if g > 0 {
        let short = (0..lay.sf_bands())
            .map(|b| (2 * i16::from(init.sf[b]) - i16::from(lay.sfmax(b))).max(0))
            .max()
            .unwrap_or(0);
        if short > 0 && short <= i16::from(g) {
            return false;
        }
    }
    init.scale = false;
    for b in 0..lay.sf_bands() {
        let v = (2 * u16::from(init.sf[b])).min(u16::from(lay.sfmax(b)));
        #[allow(clippy::cast_possible_truncation)] // ≤ 15
        {
            init.sf[b] = v as u8;
        }
    }
    true
}

/// C30 ②b (design 11 §7.2.1, S-50 ES rounds 2–3): `sbg_w += boost` for the windows before
/// the loudest one (window energies of [`subblock_gains`], subband order; the first maximum
/// wins), clamped to 0..=7 — a window before the attack is coded `12·boost` dB finer
/// (negative: coarser) than the window rule alone. `boost = 0` leaves `sbg` unchanged.
pub fn boost_pre_windows(sbg: &mut [u8; 3], xr: &[f32; 576], boost: i8) {
    if boost == 0 {
        return;
    }
    let mut e = [0.0f32; 3];
    for (w, ew) in e.iter_mut().enumerate() {
        for sb in 0..32 {
            for j in 0..6 {
                let v = xr[18 * sb + 6 * w + j];
                *ew += v * v;
            }
        }
    }
    let mut top = 0;
    for w in 1..3 {
        if e[w] > e[top] {
            top = w;
        }
    }
    for (g, &ew) in sbg.iter_mut().zip(e.iter()).take(top) {
        if ew > 0.0 {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0..=7
            let v = (i16::from(*g) + i16::from(boost)).clamp(0, 7) as u8;
            *g = v;
        }
    }
}

/// Short spectrum from subband order (`xr[18·sb + 6·w + j]`) to Huffman order (sfb, window,
/// frequency — design 11 §7.1): `X_w[f] = xr[18·(f/6) + 6w + f%6]`.
pub fn reorder_short(xr: &[f32; 576], row: usize) -> [f32; 576] {
    let sh = &SFB_SHORT[row];
    let mut out = [0.0f32; 576];
    let mut at = 0;
    for b in 0..13 {
        for w in 0..3 {
            for f in usize::from(sh[b])..usize::from(sh[b + 1]) {
                out[at] = xr[18 * (f / 6) + 6 * w + f % 6];
                at += 1;
            }
        }
    }
    out
}

/// Largest MPEG-1 long scalefactor of band `b` (0–10: 4 bits, 11–20: 3 bits; 09 §5.2).
pub const fn sfmax(b: usize) -> u8 {
    if b < 11 {
        15
    } else {
        7
    }
}

/// Lines of long band `b` (`0..22`) in sampling-rate row `row`.
#[cfg(test)]
fn band(row: usize, b: usize) -> core::ops::Range<usize> {
    usize::from(SFB_LONG[row][b])..usize::from(SFB_LONG[row][b + 1])
}

/// Per granule/channel quantities computed once (09 §2.1, §5.2).
#[cfg_attr(test, derive(Debug))]
#[derive(Clone)]
pub struct Analysed {
    /// Band structure.
    pub lay: Layout,
    /// MDCT coefficients (decoder scale), Huffman order.
    pub x: [f32; 576],
    /// `a_i = |x_i|^{3/4}`.
    pub a: [f32; 576],
    /// `Σ_{i∈b} |x_i|^{1/2}`, lines ascending.
    pub sum_h: [f32; MAX_BANDS],
    /// `E_b = Σ_{i∈b} x_i²`, lines ascending.
    pub energy: [f32; MAX_BANDS],
}

/// S-72: the smallest magnitude `pow34_sqrt` does not map to 0 (`2^-100`, 09 §2.4) — the
/// batched [`Analysed::with_layout`] stops after the last such line.
const TINY_LINE: f32 = f32::from_bits(0x0D80_0000);

/// `E_b = Σ_{i∈b} x_i²` (lines ascending, non-finite lines as 0) — the `energy` of
/// [`Analysed::with_layout`] alone, the same sums in the same order (E-24).
#[allow(clippy::needless_range_loop)] // `with_layout`'s loop, kept as is
pub fn band_energies(x: &[f32; 576], lay: &Layout) -> [f32; MAX_BANDS] {
    let mut energy = [0.0f32; MAX_BANDS];
    for b in 0..lay.bands() {
        for i in lay.band(b) {
            let v = if x[i].is_finite() { x[i] } else { 0.0 };
            energy[b] += v * v;
        }
    }
    energy
}

impl Analysed {
    /// Compute `a`, `Σh` and `E` of one long-block granule/channel.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new(x: &[f32; 576], row: usize) -> Self {
        Self::with_layout(x, Layout::long(row))
    }

    /// Compute `a`, `Σh` and `E` of one granule/channel with band structure `lay` (`x` in
    /// Huffman order).
    #[allow(clippy::many_single_char_names)] // a, h, n, b, x of 09 §5.2
    pub fn with_layout(x: &[f32; 576], lay: Layout) -> Self {
        // S-72 (design 20 §2.2): the kernel over the lines first (`pow34_sqrt_lines`,
        // straight-line, two `f64` lanes), only up to the last line that can quantise
        // (`a = h = 0` above it, as `pow34_sqrt` gives); then the band sums in the same
        // order as below — bit-identical (`s72_with_layout_matches`).
        let n = x
            .iter()
            .rposition(|v| v.abs() >= TINY_LINE)
            .map_or(0, |i| i + 1);
        let mut a = [0.0f32; 576];
        let mut h = [0.0f32; 576];
        crate::quant::pow34_sqrt_lines(x, n, &mut a, &mut h);
        let mut sum_h = [0.0f32; MAX_BANDS];
        let mut energy = [0.0f32; MAX_BANDS];
        for b in 0..lay.bands() {
            let (mut sh, mut se) = (0.0f32, 0.0f32);
            for i in lay.band(b) {
                sh += h[i];
                let v = if x[i].is_finite() { x[i] } else { 0.0 };
                se += v * v;
            }
            sum_h[b] = sh;
            energy[b] = se;
        }
        Self {
            lay,
            x: *x,
            a,
            sum_h,
            energy,
        }
    }

    /// The E-54 one-pass `with_layout` (per-line [`pow34_sqrt`]) — the default before E-64,
    /// kept as the reference of the line-batched one (tests).
    #[cfg(test)]
    pub fn with_layout_e54(x: &[f32; 576], lay: Layout) -> Self {
        // E-53: `a_i` and `h_i` from one kernel call per line (`pow34_sqrt`, bit-identical
        // to `pow34` / `sqrt_q`). E-54 ③: one pass, no `h[576]` — each line adds to its own
        // band as it is made; the bands are consecutive line ranges, so every band still
        // sums its lines in ascending order (bit-identical to the band-by-band loop,
        // `with_layout_ref` in the tests).
        let n = lay.bands();
        let mut b = 0;
        let mut end = if n > 0 { lay.band(0).end } else { usize::MAX };
        let (mut sh, mut se) = (0.0f32, 0.0f32);
        let mut sum_h = [0.0f32; MAX_BANDS];
        let mut energy = [0.0f32; MAX_BANDS];
        let a = core::array::from_fn(|i| {
            let (ai, hi) = pow34_sqrt(x[i].abs());
            // Band `b` ends here: store its sums (empty bands store 0) and start the next.
            while i >= end {
                sum_h[b] = sh;
                energy[b] = se;
                (sh, se) = (0.0, 0.0);
                b += 1;
                end = if b < n { lay.band(b).end } else { usize::MAX };
            }
            sh += hi;
            let v = if x[i].is_finite() { x[i] } else { 0.0 };
            se += v * v;
            ai
        });
        if b < n {
            sum_h[b] = sh;
            energy[b] = se;
        }
        Self {
            lay,
            x: *x,
            a,
            sum_h,
            energy,
        }
    }

    /// The temporary flat mask `M_b = FLAT_RATIO · E_b` (09 §5.1).
    pub fn flat_mask(&self) -> [f32; MAX_BANDS] {
        core::array::from_fn(|b| FLAT_RATIO * self.energy[b])
    }
}

/// Modelled band noise `κ · Σh · P8(e)` (two `f32` products in this order; 09 §5.2). Since
/// E-65 [`e_star`] forms it in place (`κ·Σh` once); this is its reference (tests).
#[cfg(test)]
pub fn model_noise(sum_h: f32, e: i32) -> f32 {
    KAPPA * sum_h * p8(e)
}

/// `e*_b = max { e ∈ [−338, 45] : κ·Σh·P8(e) ≤ M }` (09 §5.2). If even `e = −338` is above
/// the mask, −338.
///
/// E-65 (design 20 §2.8): for `Σh ≥ 0` (every band sum of [`Analysed`]; NaN too) the test
/// `κ·Σh·P8(e) ≤ M` (`κ·Σh` rounded once, as before) is true up to one `e` and false above it
/// — `P8` is increasing and each `f32` rounding is monotone; zero, infinite and NaN values
/// make it constant — so `e*_b` is the one place where it turns false (or an end), whatever
/// search finds it. The search starts at `⌊8/3 · log₂(M/κΣh)⌋` (log₂ read from the bits of the
/// quotient, within one step for normal values) and walks to that place: two or three tests
/// instead of the bisection's eleven (`e_star_bisect` in the tests, 09 §5.2 as written; the
/// same results — `e65_e_star_matches_bisection`).
pub fn e_star(sum_h: f32, mask: f32) -> i32 {
    debug_assert!(sum_h >= 0.0 || sum_h.is_nan(), "band sums are not negative");
    let kh = KAPPA * sum_h;
    let fits = |e: i32| kh * p8(e) <= mask;
    // log₂ q ≈ bits(q)/2²³ − 127 (error < 0.09 for normal q); ⌊8/3 · log₂ q⌋ in integers.
    // Any start is right (only the walk's length depends on it).
    // `8/(3·2²³) = 1/(3·2²⁰)`. The sign bit is dropped: a negative mask or a NaN quotient
    // only moves the start of the walk.
    #[allow(clippy::cast_possible_wrap)] // < 2³¹ without the sign bit
    let lg = ((mask / kh).to_bits() & 0x7FFF_FFFF) as i32 - (127 << 23);
    let mut e = lg.div_euclid(3 << 20).clamp(E_MIN, E_MAX);
    // Down to a step that fits (or the end), then up while the next one fits.
    while e > E_MIN && !fits(e) {
        e -= 1;
    }
    while e < E_MAX && fits(e + 1) {
        e += 1;
    }
    e
}

/// `e*_b` by integer bisection (≤ 9 halvings, fixed interval; the model is increasing in `e`)
/// — 09 §5.2 as written and [`e_star`] before E-65, kept as its reference (tests).
#[cfg(test)]
fn e_star_bisect(sum_h: f32, mask: f32) -> i32 {
    if model_noise(sum_h, E_MAX) <= mask {
        return E_MAX;
    }
    if model_noise(sum_h, E_MIN) > mask {
        return E_MIN;
    }
    let (mut lo, mut hi) = (E_MIN, E_MAX); // lo fits the mask, hi does not
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if model_noise(sum_h, mid) <= mask {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// Result of the closed-form initialisation (09 §5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Init {
    /// Starting `global_gain`: `210 + max (e*_b + 8·sbg_w)` over the non-zero bands,
    /// clamped.
    pub gg0: u8,
    /// `scalefac_scale` (`g = 2` or `4`).
    pub scale: bool,
    /// Scalefactors (scalefactor-less and zero bands 0).
    pub sf: [u8; MAX_BANDS],
    /// Bands that quantise to all zeros even at their mask step `e*_b` (or have no energy).
    pub zero: [bool; MAX_BANDS],
    /// `e*_b` per band (`E_MAX` for bands without energy).
    pub e_star: [i32; MAX_BANDS],
}

/// Closed-form scalefactor initialisation (09 §5.2, R-03 §4(c)): `e*_b` per band, zero
/// bands, `gg0`, then `sf_b = ⌈(gg0 − 210 − e*_b)/g⌉` clamped to `SFMAX_b` — rounded so the
/// band's step is at most `e*_b` (noise at or under the target). `scalefac_scale = 1` when
/// three or more bands would exceed `SFMAX` with `g = 2`. Short blocks (11 §7.3): the window
/// gain offset `8·sbg_w` enters `gg0` and every band's step; no `preflag`.
pub fn init(an: &Analysed, mask: &[f32], row: usize) -> Init {
    init_capped(an, mask, row, None)
}

/// [`init`] with the scalefactor-cap shift of 09 §6.5.3 (`sf_cap = Lower`, E-05h) when
/// `l_max` is `Some`: on a long granule, after the scale choice,
/// `D = max(0, max_b(need_b − SFMAX_b))`, `L = min(D, L_max, ⌊gg0/g⌋)`, `gg0 ← gg0 − g·L`,
/// `sf_b = clamp(need_b − L, 0, SFMAX_b)` over the non-zero bands. `None` (and short
/// blocks) is [`init`] exactly.
#[allow(clippy::too_many_lines)] // init with the optional shift
pub fn init_capped(an: &Analysed, mask: &[f32], _row: usize, l_max: Option<i32>) -> Init {
    let lay = &an.lay;
    let (gg0, zero, es) = mask_steps(an, mask);
    let base = i32::from(gg0) - 210;
    let mut sf = [0u8; MAX_BANDS];
    let mut scale = false;
    for s in [false, true] {
        scale = s;
        let g = if s { 4 } else { 2 };
        let mut over = 0;
        for b in 0..lay.sf_bands() {
            sf[b] = 0;
            if zero[b] {
                continue;
            }
            let d = (base - lay.sbg_offset(b) - es[b]).max(0);
            let want = (d + g - 1) / g;
            let max = i32::from(lay.sfmax(b));
            if want > max {
                over += 1;
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // ≤ 15
            {
                sf[b] = want.min(max) as u8;
            }
        }
        if over < 3 {
            break;
        }
    }
    let mut gg0 = gg0;
    // The test build also records `Clamp`'s clamps (E-05h measurement).
    if !lay.is_short() && (l_max.is_some() || cfg!(test)) {
        // 09 §6.5.3: `need_b` before the clamp (the coded bands).
        let g = if scale { 4 } else { 2 };
        let base = i32::from(gg0) - 210;
        let need: [Option<i32>; BANDS] = core::array::from_fn(|b| {
            (b < lay.sf_bands() && !zero[b]).then(|| ((base - es[b]).max(0) + g - 1) / g)
        });
        let c = cap_shift(i32::from(gg0), g, &need, l_max.unwrap_or(0));
        if l_max.is_some() {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0..=255
            {
                gg0 = (i32::from(gg0) - g * c.l) as u8;
            }
            sf[..BANDS].copy_from_slice(&c.sf);
        }
        #[cfg(test)]
        crate::smooth::CAP.with(|t| {
            let mut t = t.borrow_mut();
            t[0] += 1;
            t[1] += u64::from(c.clamped);
            t[2] += u64::from(c.l.unsigned_abs());
            t[3] += u64::from(c.clamped > 0);
            t[4] += u64::from(c.l == c.d && l_max.is_some()) * u64::from(c.clamped);
        });
    }
    Init {
        gg0,
        scale,
        sf,
        zero,
        e_star: es,
    }
}

/// The first half of 09 §5.2: `e*_b` per band (`E_MAX` without energy or with an infinite
/// mask), the bands that quantise to all zeros at `e*_b`, and the start gain
/// `gg0 = 210 + max (e*_b + 8·sbg_w)` over the other bands (255 if there are none).
fn mask_steps(an: &Analysed, mask: &[f32]) -> (u8, [bool; MAX_BANDS], [i32; MAX_BANDS]) {
    let lay = &an.lay;
    let mut zero = [true; MAX_BANDS];
    let mut es = [E_MAX; MAX_BANDS];
    let mut top: Option<i32> = None;
    for b in 0..lay.bands() {
        // An infinite mask (16 §6.2 sfb 21 weight 0 / `ignore`): not part of the decision.
        if an.energy[b] > 0.0 && mask[b] < f32::INFINITY {
            let e = e_star(an.sum_h[b], mask[b]);
            es[b] = e;
            let st = step34(e);
            zero[b] = lay.band(b).all(|i| quant(an.a[i], st) == Some(0));
            if !zero[b] {
                let t = e + lay.sbg_offset(b);
                top = Some(top.map_or(t, |m: i32| m.max(t)));
            }
        }
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped to 0..=255
    let gg0 = top.map_or(255, |t| (210 + t).clamp(0, 255)) as u8;
    (gg0, zero, es)
}

/// Shaping strength of the closed-form scalefactors (design 09 §6.10, C14; task E-14,
/// D-0164 ②): the band steps mixed in the log (`e`) domain between the mask steps of 09 §5.2
/// (`α = 1`) and one step for every band (`α = 0`, scalefactors 0) — `α = eighths/8`. The
/// gain search after it is unchanged. The default [`QuantShape::Auto`] is α ½ where 09 §6.10
/// allows it (D-0172, task E-06f); `Mask` and `Partial { eighths: 4 }` are also outside the
/// `experiments` feature, `None` and the other eighths are measurement only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QuantShape {
    /// The default (D-0172 ③): `Partial { eighths: 4 }` (α ½) where 09 §6.10 allows it —
    /// an MPEG-1 rate, the gain search, the `Iso` quantiser, `sf_cap = Clamp` and no
    /// `quant_shape_hi` — and `Mask` (α 1) bytes everywhere else, without an error. Setting
    /// `Partial { eighths: 4 }` explicitly is refused outside those combinations instead.
    #[default]
    Auto,
    /// `α = 1`: 09 §5.2 (the default before D-0172; the same code path).
    Mask,
    /// `α = 0`: scalefactors 0, `scalefac_scale` 0, the gain alone (the model still runs).
    None,
    /// `α = eighths/8`, `eighths ∈ 1..=7` (others: `Feature::QuantShapeRange`).
    Partial {
        /// `k` of `α = k/8`.
        eighths: u8,
    },
}

impl QuantShape {
    /// α ½ — the default where 09 §6.10 allows it (D-0172).
    pub const HALF: Self = Self::Partial { eighths: 4 };

    /// `k` of `α = k/8`: 8 for `Mask`, 0 for `None`, 4 for `Auto` (where it applies), `None`
    /// out of range.
    pub const fn eighths(self) -> Option<u8> {
        match self {
            Self::Auto => Some(4),
            Self::Mask => Some(8),
            Self::None => Some(0),
            Self::Partial { eighths } if eighths >= 1 && eighths <= 7 => Some(eighths),
            Self::Partial { .. } => None,
        }
    }

    /// `Auto`, `Mask`, `None` or `Partial` with `eighths ∈ 1..=7`.
    pub const fn is_valid(self) -> bool {
        self.eighths().is_some()
    }

    /// A value the `experiments` feature is needed for: `None` and the eighths other than 4.
    pub const fn is_experiment(self) -> bool {
        !matches!(self, Self::Auto | Self::Mask | Self::Partial { eighths: 4 })
    }
}

/// `R_sel` (kbps, 09 §6.11.1) from which [`QuantShape::Auto`] takes [`AUTO_HI_EIGHTHS`]
/// instead of α ½ (09 §6.12.1, E-17).
pub const AUTO_HI_KBPS: u32 = 128;

/// `k` of `Auto` at `R_sel ≥ AUTO_HI_KBPS` (09 §6.12.1): 4 (α ½) until a 총괄 결정 adopts a
/// T-72 value — the bytes do not change at 4.
pub const AUTO_HI_EIGHTHS: u8 = 4;

/// `R_sel` (kbps) of a stream with nominal rate `kbps` (design 17 §4 = 14 §2.1 `R_eff`,
/// 09 §6.11.1): `kbps` for stereo, twice for mono — the one rule for every per-stream
/// bitrate choice ([`auto_quant_shape`], [`crate::LsfQuant::GainLowRate`] via
/// [`crate::RateMode::r_sel`]; task E-20).
pub const fn r_sel(kbps: u32, mono: bool) -> u32 {
    if mono {
        2 * kbps
    } else {
        kbps
    }
}

/// The 09 §6.12.1 table of `Auto` where 09 §6.10 allows α: `k = 4` (α ½) at `R_sel` below
/// [`AUTO_HI_KBPS`] and at the LSF rates (구간 A, 09 §6.11.1), [`AUTO_HI_EIGHTHS`] from it
/// up; `R_sel` = CBR kbps, twice for mono. `k = 8` is `Mask`, `0` is `None`.
pub const fn auto_quant_shape(kbps: u32, mono: bool, lsf: bool) -> QuantShape {
    let r_sel = r_sel(kbps, mono);
    let k = if !lsf && r_sel >= AUTO_HI_KBPS {
        AUTO_HI_EIGHTHS
    } else {
        4
    };
    match k {
        0 => QuantShape::None,
        8.. => QuantShape::Mask,
        eighths => QuantShape::Partial { eighths },
    }
}

/// C38 of design 14 §3.2.3 (S-54, R-31 §4.2): the 'band off' floor of the high M bands —
/// `theta_half` the noise target of a kept band relative to its own energy (`true` ½, `false`
/// 1), `delta_db` ∈ {20, 30} the lowest SMR still kept, `scale` the reach (`false`: the
/// granule's `scalefac_scale` as `init` chose it; `true`: the granule may switch to
/// `scalefac_scale = 1` when that keeps a band `g = 2` cannot reach). Measurement only.
#[cfg(feature = "experiments")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BandFloor {
    /// `θ = 1/2` (`true`) or `θ = 1` (`false`).
    pub theta_half: bool,
    /// `Δ` in dB, 20 or 30.
    pub delta_db: u8,
    /// Reach: may switch the granule to `scalefac_scale = 1`.
    pub scale: bool,
}

#[cfg(feature = "experiments")]
impl BandFloor {
    /// The long sfbs of the floor (14 §3.2.3: sfb 17–20).
    pub fn bands() -> core::ops::RangeInclusive<usize> {
        17..=20
    }

    /// `Δ` ∈ {20, 30}.
    pub fn is_valid(self) -> bool {
        matches!(self.delta_db, 20 | 30)
    }

    /// `10^(−Δ/10)` (tabulated — no `exp` in `no_std`).
    fn smr_min(self) -> f32 {
        if self.delta_db == 20 {
            0.01
        } else {
            0.001
        }
    }
}

/// 17 §10.12 C44 (S-60, R-34 §5.2): the reference of the VBR gain `gg = gg0(M′)`.
#[cfg_attr(not(feature = "experiments"), allow(dead_code))] // the ES values (`experiments`)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VbrRef {
    /// The coarsest non-zero band (17 §10.5 — today's bytes).
    #[default]
    Max,
    /// (i) The `q`-th percentile (ascending, q ∈ {75}) of the bands' target steps
    /// `t_b = e*_b + 8·sbg_w`; the scalefactors are shaped again from it.
    Quantile(u8),
    /// (i) The energy-weighted mean of `t_b` (rounded); shaped again from it.
    EnergyMean,
    /// (ii) The closed loop: the scalefactors of the max reference stay; the gain moves by
    /// `Δ = clamp(round(x̄ − t), −2, 2)` steps (finer when `x̄ > t`), `x̄` = the mean model
    /// excess `e_b − e*_b` over the non-zero bands, `t ∈ 1..=8` (e units).
    Loop(u8),
}

impl VbrRef {
    /// One of the S-60 ES values (p75, the energy mean, the loop with `t ∈ 1..=8`).
    #[cfg_attr(not(feature = "experiments"), allow(dead_code))]
    pub fn is_valid(self) -> bool {
        match self {
            Self::Max | Self::EnergyMean => true,
            Self::Quantile(q) => q == 75,
            Self::Loop(t) => (1..=8).contains(&t),
        }
    }
}

/// Task E-37 (counterfactual knob): the caps of the `Loop(t)` move `Δ` — `coarse` on the
/// coarser side (`x̄ < t`, `Δ ≥ −coarse`), `fine` on the finer side (`Δ ≤ fine`). S-60's loop
/// is `{ coarse: 2, fine: 2 }` (the default); `coarse ∈ 0..=2`, `fine ∈ 1..=2`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopCap {
    /// The largest coarser move (gain steps).
    pub coarse: u8,
    /// The largest finer move (gain steps).
    pub fine: u8,
}

impl LoopCap {
    /// S-60's symmetric ±2.
    pub const DEFAULT: Self = Self { coarse: 2, fine: 2 };

    /// One of the E-37 values.
    #[cfg_attr(not(feature = "experiments"), allow(dead_code))]
    pub fn is_valid(self) -> bool {
        self.coarse <= 2 && (1..=2).contains(&self.fine)
    }
}

impl Default for LoopCap {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// S-62 (17 §10.12.1): the dense-mix guard of the C44 loop. Each channel keeps a slow mean
/// `x̃` of the loop excess `x̄` of its long units (past units only, `x̃ ← x̃ + (x̄ − x̃)·2⁻⁶`,
/// from `t`). A long unit whose `x̃ < lo/10` (before it is updated) is *dense*: its coarser
/// move is capped at 0, and with `sep` its mask keeps the engine's `L_V` instead of the
/// calibrated `L` (the calibration offset is not applied to it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DenseGuard {
    /// The threshold of `x̃` in tenths of an e unit (30, 35, 40, 45 or 50).
    pub lo: u8,
    /// Calibration separation: dense units take the mask scale of `L_V`.
    pub sep: bool,
}

impl DenseGuard {
    /// One of the S-62 values.
    #[cfg_attr(not(feature = "experiments"), allow(dead_code))]
    pub fn is_valid(self) -> bool {
        matches!(self.lo, 30 | 35 | 40 | 45 | 50)
    }

    /// Whether the slow mean `slow_q8` (1/256 e units) is dense.
    pub fn dense(self, slow_q8: i32) -> bool {
        10 * slow_q8 < 256 * i32::from(self.lo)
    }
}

/// S-68 (17 §10.12.2): the kbps floor guard of the C44 loop. The stream keeps the bits the
/// loop's moves have taken off so far — each move `d` (gain steps, positive = coarser) of a
/// unit counts `3d/16` bit per line of its coded bands (one gain step = `2^{3/16}` on the
/// quantised magnitude) — against the frames' coded bits. While that share
/// `S/(B + S)` is above `ρ` (after the first 16 frames), a long unit's coarser move is capped
/// at 0. One pass, past frames only. Task E-55 (D-0350): both builds — VBR V5's
/// [`crate::vbr::VBR_T155`] row holds `ρ` 2 % (T-158 `F″`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KbpsFloor {
    /// `ρ` in tenths of a percent, 5 … 100 (0.5 … 10 %).
    pub rho: u8,
}

impl KbpsFloor {
    /// `ρ` within 0.5 … 10 %.
    #[cfg_attr(not(feature = "experiments"), allow(dead_code))]
    pub fn is_valid(self) -> bool {
        (5..=100).contains(&self.rho)
    }

    /// Whether the taken-off share is above `ρ`: `saved16` = `S` in 1/16 bit, `bits` = `B`.
    pub fn active(self, saved16: i64, bits: u64, frames: u64) -> bool {
        #[allow(clippy::cast_possible_wrap)] // stream bit counts stay far below 2^62
        let b16 = 16 * bits as i64;
        frames >= 16 && saved16 > 0 && 1000 * saved16 > i64::from(self.rho) * (b16 + saved16)
    }

    /// The loop caps of a long unit under the guard (task E-55): `cap` with its coarser move
    /// set to 0 while [`Self::active`], else `cap` untouched; and whether it capped.
    pub fn cap_long(self, cap: LoopCap, saved16: i64, bits: u64, frames: u64) -> (LoopCap, bool) {
        if self.active(saved16, bits, frames) {
            (LoopCap { coarse: 0, ..cap }, true)
        } else {
            (cap, false)
        }
    }
}

/// S-68: lines of the loop's coded bands (not zero, `e* < E_MAX`) of `init`.
pub fn coded_lines(an: &Analysed, init: &Init) -> u32 {
    let lay = &an.lay;
    let mut n = 0;
    for b in 0..lay.bands() {
        if !init.zero[b] && init.e_star[b] < E_MAX {
            n += lay.band(b).len();
        }
    }
    #[allow(clippy::cast_possible_truncation)] // ≤ 576
    {
        n as u32
    }
}

/// S-62: the slow mean's step — `x̃ ← x̃ + ((x̄ − x̃) >> 6)` in 1/256 e units (arithmetic
/// shift: floor).
pub fn slow_step(slow_q8: i32, xbar_q8: i32) -> i32 {
    slow_q8 + ((xbar_q8 - slow_q8) >> 6)
}

/// Task E-37: what C44 did on the VBR first pass (granule/channel units, long and SHORT).
#[cfg(feature = "experiments")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VbrRefTrace {
    /// Units seen (`[long, short]`).
    pub units: [u64; 2],
    /// Units whose gain moved.
    pub moved: [u64; 2],
    /// Σ of the gain moves (gg after − before; negative = finer), as `vbr_ref_stats`.
    pub sum: [i64; 2],
    /// `Loop` only — the applied move `Δ` (positive = finer), index `Δ + 2` (−2..=2).
    pub hist: [[u64; 5]; 2],
    /// `Loop` only — the move before its caps, index `Δ + 4` (clipped to −4..=4).
    pub raw: [[u64; 9]; 2],
    /// `Loop` only — `⌊x̄⌋` (mean model excess, e units), index `⌊x̄⌋ + 4` (clipped to
    /// −4..=11).
    pub xbar: [[u64; 16]; 2],
    /// `Loop` only — `Σ x̄` in 1/256 e units (rounded down per unit).
    pub xbar_q8: [i64; 2],
    /// S-62: long units the dense guard caught (`DenseGuard`; 0 without it).
    pub dense: u64,
}

#[cfg(feature = "experiments")]
impl VbrRefTrace {
    /// Count one unit: `d` = gg after − before, `ex` = the loop's `((Σx, n), t)` before the
    /// move (`None` for other references or a unit without a non-zero band).
    pub(crate) fn record(&mut self, short: bool, d: i32, ex: Option<((i32, i32), u8)>) {
        let s = usize::from(short);
        self.units[s] += 1;
        self.moved[s] += u64::from(d != 0);
        self.sum[s] += i64::from(d);
        let Some(((sum, n), t)) = ex else {
            return;
        };
        #[allow(clippy::cast_sign_loss)] // clamped to 0..
        {
            self.hist[s][(2 - d).clamp(0, 4) as usize] += 1;
            self.raw[s][(loop_move(sum, n, t) + 4).clamp(0, 8) as usize] += 1;
            self.xbar[s][(sum.div_euclid(n) + 4).clamp(0, 15) as usize] += 1;
        }
        self.xbar_q8[s] += i64::from((256 * sum).div_euclid(n));
    }
}

/// The loop's model excess on `init` (17 §10.12 (ii)): `(Σ_b x_b, n)` over the non-zero
/// bands, `x_b = e_b − e*_b` (e units) the step the gain/scalefactors give minus the band's
/// target. `None` without a non-zero band.
pub fn loop_excess(an: &Analysed, init: &Init) -> Option<(i32, i32)> {
    let lay = &an.lay;
    let g = if init.scale { 4 } else { 2 };
    let base = i32::from(init.gg0) - 210;
    let (mut sum, mut n) = (0i32, 0i32);
    for b in 0..lay.bands() {
        if init.zero[b] || init.e_star[b] >= E_MAX {
            continue;
        }
        let sf = if b < lay.sf_bands() {
            i32::from(init.sf[b])
        } else {
            0
        };
        sum += base - lay.sbg_offset(b) - g * sf - init.e_star[b];
        n += 1;
    }
    (n > 0).then_some((sum, n))
}

/// The loop's move before its caps: `round((Σx − t·n)/n)`, halves up (17 §10.12 (ii);
/// positive = finer).
pub fn loop_move(sum: i32, n: i32, t: u8) -> i32 {
    let num = 2 * (sum - i32::from(t) * n) + n;
    num.div_euclid(2 * n)
}

/// 17 §10.12 C44 (S-60) on `init` of a VBR granule/channel (`k` = the α eighths of its
/// shaping, 8 = mask): moves `gg0` (and, for (i), the scalefactors) to the reference `r`.
/// Returns `gg0` after minus before (negative = finer). (Tests; the coder calls
/// [`vbr_reference_capped`].)
#[cfg(all(feature = "experiments", test))]
pub fn vbr_reference(an: &Analysed, init: &mut Init, r: VbrRef, k: u8) -> i32 {
    vbr_reference_capped(an, init, r, k, LoopCap::DEFAULT)
}

/// [`vbr_reference`] with the `Loop` move capped by `cap` (task E-37; other references
/// ignore it).
#[allow(clippy::many_single_char_names)] // the design's symbols
pub fn vbr_reference_capped(an: &Analysed, init: &mut Init, r: VbrRef, k: u8, cap: LoopCap) -> i32 {
    let lay = &an.lay;
    let mut nz = [0usize; MAX_BANDS];
    let mut n = 0;
    for b in 0..lay.bands() {
        if !init.zero[b] && init.e_star[b] < E_MAX {
            nz[n] = b;
            n += 1;
        }
    }
    let nz = &nz[..n];
    if nz.is_empty() || r == VbrRef::Max {
        return 0;
    }
    let t = |b: usize| init.e_star[b] + lay.sbg_offset(b);
    let gg0 = i32::from(init.gg0);
    let to = match r {
        VbrRef::Max => return 0,
        VbrRef::Quantile(q) => {
            let mut v = [0i32; MAX_BANDS];
            for (x, &b) in v.iter_mut().zip(nz) {
                *x = t(b);
            }
            let v = &mut v[..n];
            crate::sort::insertion_by(v, |a, b| a < b);
            // ⌈q·n/100⌉-th smallest (1-based)
            let i = (usize::from(q) * v.len()).div_ceil(100).max(1) - 1;
            210 + v[i]
        }
        VbrRef::EnergyMean => {
            let (mut w, mut s) = (0.0f64, 0.0f64);
            for &b in nz {
                let e = f64::from(an.energy[b]);
                w += e;
                s += e * f64::from(t(b));
            }
            if w <= 0.0 {
                return 0;
            }
            let m = s / w;
            // rounded half away from zero (`as` truncates toward zero; |t| < 2^10)
            #[allow(clippy::cast_possible_truncation)]
            let r = if m >= 0.0 {
                (m + 0.5) as i32
            } else {
                -((-m + 0.5) as i32)
            };
            210 + r
        }
        VbrRef::Loop(tt) => {
            let Some((sum, n)) = loop_excess(an, init) else {
                return 0;
            };
            // round((sum − t·n)/n), halves up, then clamped to [−coarse, fine] (S-60: ±2)
            let d = loop_move(sum, n, tt).clamp(-i32::from(cap.coarse), i32::from(cap.fine));
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0..=255
            {
                init.gg0 = (gg0 - d).clamp(0, 255) as u8;
            }
            return i32::from(init.gg0) - gg0;
        }
    };
    let to = to.clamp(0, gg0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0..=255
    let new = to as u8;
    if new == init.gg0 {
        return 0;
    }
    let (scale, sf) = sf_by_k(lay, &init.zero, &init.e_star, new, |_| k.min(8));
    init.gg0 = new;
    init.scale = scale;
    init.sf = sf;
    to - gg0
}

/// 09 §6.13.1 C39 (S-55, R-32 §5.1) on one long granule/channel after `init`: the gain and
/// scalefactors move to `(gg0 − Δ, sf_b − ⌊Δ/g⌋)` (`g = 2(1 + scalefac_scale)`, `sf_b ≥ 0`).
/// The gain search then settles the gain for the budget, so what stays is the scalefactor
/// shift `k = ⌊Δ/g⌋` (09 §6.13.1). Returns `k`. Both builds (task E-31: the CBR 160 stereo
/// default).
pub fn gg_sf_shift(an: &Analysed, init: &mut Init, delta: u8) -> u8 {
    if an.lay.is_short() || delta == 0 {
        return 0;
    }
    let g = if init.scale { 4 } else { 2 };
    let k = delta / g;
    init.gg0 = init.gg0.saturating_sub(delta);
    for b in 0..an.lay.sf_bands() {
        init.sf[b] = init.sf[b].saturating_sub(k);
    }
    k
}

/// 09 §6.13.2 C40 (S-55, R-32 §5.2) on one long coded granule/channel: for each band of sfb
/// 13–20 (`b < bands`) whose reconstruction energy `Ê_b` is more than `θ` dB under `E_b`, the
/// zero lines are taken in descending `|x|` (ties: lower line) and set to ±1 (sign of `x`)
/// until `Ê_b ≥ E_b·10^(−θ/10)`, none is left, or the next line would take `Ê_b` past
/// `E_b·10^(+θ/10)` (the cap — round 2 of the S-55 ES). Returns the lines, in that order (band
/// ascending), for the caller's bit guard; `ix` is not touched. `theta_tenths` ∈ {5, 10}.
/// No heap (task E-33: C40 is on the CBR 128 default path, whose heap peak is fixed —
/// `tests/e03_alloc.rs`).
pub fn energy_match_lines(
    an: &Analysed,
    ix: &[i32; 576],
    gg: i32,
    sfc: &Scalefac,
    theta_tenths: u8,
) -> EmLines {
    use crate::quant::{gain, pow43};
    let lay = &an.lay;
    let mut out = EmLines {
        idx: [0; 576],
        n: 0,
    };
    if lay.is_short() {
        return out;
    }
    let mut zeros = [0u16; 576];
    // 10^(∓θ/10), tabulated (no `exp` in `no_std`)
    let (floor, ceil) = if theta_tenths == 5 {
        (0.891_250_9, 1.122_018_5)
    } else {
        (0.794_328_2, 1.258_925_4)
    };
    for b in 13..=20usize.min(lay.bands().saturating_sub(1)) {
        let e = an.energy[b];
        if e <= 0.0 {
            continue;
        }
        let st = gain(sfc.exponent(gg, b));
        let one = pow43(1) * st;
        let mut got = 0.0f32;
        let mut nz = 0;
        for i in lay.band(b) {
            if ix[i] == 0 {
                if an.x[i] != 0.0 {
                    #[allow(clippy::cast_possible_truncation)] // i < 576
                    {
                        zeros[nz] = i as u16;
                    }
                    nz += 1;
                }
            } else {
                #[allow(clippy::cast_possible_truncation)] // |ix| ≤ 8206
                let v = pow43(ix[i].unsigned_abs() as u16) * st;
                got += v * v;
            }
        }
        if got >= e * floor {
            continue;
        }
        // Descending |x|, ties by line — a total order, so the lines taken are those of a
        // full sort; E-57: a heap popped only as far as the loop goes (T-160 candidate 2).
        let first = |&p: &u16, &q: &u16| {
            an.a[usize::from(q)]
                .total_cmp(&an.a[usize::from(p)])
                .then(p.cmp(&q))
                .is_lt()
        };
        crate::sort::heapify_first(&mut zeros[..nz], first);
        let mut left = nz;
        while left > 0 {
            // round 2 of the S-55 ES: never past `E_b·10^(θ/10)` — a ±1 line at a coarse
            // step can carry far more than the band's energy
            if got >= e * floor || got + one * one > e * ceil {
                break;
            }
            let i = crate::sort::pop_first(&mut zeros[..nz], &mut left, first);
            got += one * one;
            out.idx[out.n] = i;
            out.n += 1;
        }
    }
    out
}

/// The lines of [`energy_match_lines`], in order (a fixed buffer: no heap).
pub struct EmLines {
    idx: [u16; 576],
    n: usize,
}

impl EmLines {
    /// The line indices.
    pub fn as_slice(&self) -> &[u16] {
        &self.idx[..self.n]
    }
}

/// Counters of [`band_floor`] for one granule/channel.
#[cfg(feature = "experiments")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FloorCount {
    /// Bands that passed the energy test (zero at `init`, SMR ≥ −Δ).
    pub candidates: u32,
    /// Bands kept (a line at ±1 or more at the step they get).
    pub kept: u32,
    /// The granule switched to `scalefac_scale = 1` for them.
    pub scaled: bool,
}

/// 14 §3.2.3 C38 (S-54) on one long granule/channel after `init` (shaping `k` eighths, 8 =
/// the mask steps of 09 §5.2): a band of sfb 17–20 that `init` zeroed, with energy, a
/// scalefactor and `E_b ≥ M_b·10^(−Δ/10)` is a candidate; its wanted depth is
/// `d_b = ē − min(e*(Σh_b, θ·E_b), ē)` (`ē = gg0 − 210`) and it is kept at
/// `sf_b = min(⌈d_b/g⌉, SFMAX_b)` if a line quantises to ±1 or more at `ē − g·sf_b`. With
/// `scale` and `g = 2`: when some candidate is kept with `g = 4` but not with `g = 2`, the
/// granule takes `scalefac_scale = 1` first (the coded bands' `sf_b = min(⌈k·d_b/32⌉,
/// SFMAX_b)`, 09 §6.10 ★ at `g = 4`). `gg0` and the other bands' zero flags are unchanged.
#[cfg(feature = "experiments")]
pub fn band_floor(an: &Analysed, mask: &[f32], init: &mut Init, f: BandFloor, k: u8) -> FloorCount {
    let lay = &an.lay;
    let mut out = FloorCount::default();
    if lay.is_short() {
        return out;
    }
    let base = i32::from(init.gg0) - 210;
    let mut cand: [Option<i32>; BANDS] = [None; BANDS];
    for b in BandFloor::bands() {
        if b >= lay.sf_bands() || !init.zero[b] || an.energy[b] <= 0.0 || mask[b] >= f32::INFINITY {
            continue;
        }
        let e_b = an.energy[b];
        if e_b < mask[b] * f.smr_min() {
            continue;
        }
        let target = if f.theta_half { 0.5 * e_b } else { e_b };
        cand[b] = Some(base - e_star(an.sum_h[b], target).min(base));
        out.candidates += 1;
    }
    // The step band `b` gets with unit `g`, and whether a line survives it.
    let keeps = |b: usize, d: i32, g: i32| {
        let sf = ((d + g - 1) / g).min(i32::from(lay.sfmax(b)));
        let st = step34(base - g * sf);
        (
            sf,
            lay.band(b)
                .any(|i| quant(an.a[i], st).is_some_and(|q| q > 0)),
        )
    };
    // S-109 C114 (task E-96: both builds): no scale 1 in a SHORT unit that keeps scale 0.
    let scale_ok = !(lay.short_scale0 && lay.is_short());
    if f.scale && !init.scale && scale_ok {
        let more = BandFloor::bands()
            .any(|b| cand[b].is_some_and(|d| !keeps(b, d, 2).1 && keeps(b, d, 4).1));
        if more {
            init.scale = true;
            for b in 0..lay.sf_bands() {
                if init.zero[b] {
                    continue;
                }
                let d = (base - lay.sbg_offset(b) - init.e_star[b]).max(0);
                let want = (i32::from(k) * d + 31) / 32;
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // ≤ 15
                {
                    init.sf[b] = want.min(i32::from(lay.sfmax(b))) as u8;
                }
            }
            out.scaled = true;
        }
    }
    let g = if init.scale { 4 } else { 2 };
    for b in BandFloor::bands() {
        let Some(d) = cand[b] else { continue };
        let (sf, kept) = keeps(b, d, g);
        if kept {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0..=15
            {
                init.sf[b] = sf as u8;
            }
            init.zero[b] = false;
            out.kept += 1;
        }
    }
    out
}

/// 09 §6.10 `init_shaped` with `α = k/8` (`k ∈ 0..=8`): the steps, zero bands and `gg0` of
/// 09 §5.2, then `sf_b = ⌈k·d_b/(8g)⌉` (`d_b = max(0, gg0 − 210 − 8·sbg_w − e*_b)`) clamped
/// to `SFMAX_b`, with the §5.2 scale rule counted on those values. `k = 8` is [`init`]
/// itself. Integers only; called once, before the gain search (09 §7 ②③).
pub fn init_shaped(an: &Analysed, mask: &[f32], row: usize, k: u8) -> Init {
    if k >= 8 {
        return init(an, mask, row);
    }
    let (gg0, zero, es) = mask_steps(an, mask);
    let (scale, sf) = shaped_sf(&an.lay, &zero, &es, gg0, k);
    Init {
        gg0,
        scale,
        sf,
        zero,
        e_star: es,
    }
}

/// The ★ line of 09 §6.10: `scalefac_scale` and `sf_b = min(⌈k·d_b/(8g)⌉, SFMAX_b)` for
/// the coded scalefactor bands (zero bands and the scalefactor-less ones 0); scale 1 when
/// three or more bands would exceed `SFMAX` with `g = 2`.
pub fn shaped_sf(
    lay: &Layout,
    zero: &[bool; MAX_BANDS],
    es: &[i32; MAX_BANDS],
    gg0: u8,
    k: u8,
) -> (bool, [u8; MAX_BANDS]) {
    sf_by_k(lay, zero, es, gg0, |_| k)
}

/// Band groups with their own shaping strength (design 09 §6.10.1, C23; task E-14b,
/// D-0164 ③): long sfb `< b_hi` take `α_lo = lo/8`, `≥ b_hi` take `α_hi = hi/8`; short
/// (sfb, window) bands split at the first short sfb starting at or above the long sfb
/// `b_hi` ([`QuantShapeHi::short_edge`]). `ē`·`gg0` stay one per granule (09 §6.10.1), so
/// `(k, k, ·)` is `QuantShape::Partial { eighths: k }` exactly. Measurement only.
#[cfg(feature = "experiments")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuantShapeHi {
    /// Eighths `k_lo ∈ 0..=8` of the low/mid group (0 = flat, 8 = mask).
    pub lo: u8,
    /// Eighths `k_hi ∈ 0..=8` of the high group.
    pub hi: u8,
    /// First long sfb of the high group, `1..=20`.
    pub b_hi: u8,
}

#[cfg(feature = "experiments")]
impl QuantShapeHi {
    /// `lo`, `hi` ∈ 0..=8 and `b_hi` ∈ 1..=20 (others: `Feature::QuantShapeHiRange`).
    pub fn is_valid(self) -> bool {
        self.lo <= 8 && self.hi <= 8 && (1..=20).contains(&self.b_hi)
    }

    /// `b^s_hi = min{ s : 3·SFB_SHORT[row][s] ≥ SFB_LONG[row][b_hi] }` (09 §6.10.1 — an
    /// integer comparison in long lines; 13 if no short sfb starts that high).
    pub fn short_edge(self, row: usize) -> usize {
        let at = SFB_LONG[row][usize::from(self.b_hi)];
        (0..13).find(|&s| 3 * SFB_SHORT[row][s] >= at).unwrap_or(13)
    }

    /// The group edge of `lay` in its own sfb numbers (long `b_hi`, short `b^s_hi`).
    pub fn edge(self, lay: &Layout) -> usize {
        if lay.is_short() {
            self.short_edge(lay.row)
        } else {
            usize::from(self.b_hi)
        }
    }

    /// `k` of band `b` of `lay` (short band `3s + w` belongs to sfb `s`) — the ★ group
    /// choice of `init_grouped`.
    pub fn k_of(self, lay: &Layout, b: usize) -> u8 {
        let sfb = if lay.is_short() { b / 3 } else { b };
        if sfb < self.edge(lay) {
            self.lo
        } else {
            self.hi
        }
    }
}

/// 09 §6.10.1 `init_grouped`: [`init_shaped`] with the band's group `k`
/// ([`QuantShapeHi::k_of`]); `(8, 8, ·)` is [`init`] itself. Once, before the gain search
/// (09 §7 ③).
#[cfg(feature = "experiments")]
pub fn init_grouped(an: &Analysed, mask: &[f32], row: usize, h: QuantShapeHi) -> Init {
    if h.lo >= 8 && h.hi >= 8 {
        return init(an, mask, row);
    }
    let (gg0, zero, es) = mask_steps(an, mask);
    let (scale, sf) = grouped_sf(&an.lay, &zero, &es, gg0, h);
    Init {
        gg0,
        scale,
        sf,
        zero,
        e_star: es,
    }
}

/// The ★ line of 09 §6.10 with the 09 §6.10.1 group `k` per band.
#[cfg(feature = "experiments")]
pub fn grouped_sf(
    lay: &Layout,
    zero: &[bool; MAX_BANDS],
    es: &[i32; MAX_BANDS],
    gg0: u8,
    h: QuantShapeHi,
) -> (bool, [u8; MAX_BANDS]) {
    sf_by_k(lay, zero, es, gg0, |b| h.k_of(lay, b))
}

/// `scalefac_scale` and `sf_b = min(⌈k_b·d_b/(8g)⌉, SFMAX_b)` with the band's `k_b`
/// (09 §6.10 ★, §6.10.1); the scale rule counts the clipped bands of those values.
fn sf_by_k(
    lay: &Layout,
    zero: &[bool; MAX_BANDS],
    es: &[i32; MAX_BANDS],
    gg0: u8,
    k_of: impl Fn(usize) -> u8,
) -> (bool, [u8; MAX_BANDS]) {
    let base = i32::from(gg0) - 210;
    let mut sf = [0u8; MAX_BANDS];
    let mut scale = false;
    for s in [false, true] {
        scale = s;
        let g = if s { 4 } else { 2 };
        let mut over = 0;
        for b in 0..lay.sf_bands() {
            sf[b] = 0;
            if zero[b] {
                continue;
            }
            let d = (base - lay.sbg_offset(b) - es[b]).max(0);
            let k = i32::from(k_of(b));
            let want = (k * d + 8 * g - 1) / (8 * g);
            let max = i32::from(lay.sfmax(b));
            if want > max {
                over += 1;
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // ≤ 15
            {
                sf[b] = want.min(max) as u8;
            }
        }
        if over < 3 {
            break;
        }
    }
    (scale, sf)
}

/// The 09 §6.5.3 shift of one long granule (E-05h).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapShift {
    /// `D = max(0, max_b(need_b − SFMAX_b))` over the coded bands.
    pub d: i32,
    /// `L = min(D, L_max, ⌊gg0/g⌋)` (the start gain moves `g·L` finer).
    pub l: i32,
    /// `sf_b = clamp(need_b − L, 0, SFMAX_b)` (zero bands 0, sfb 21 0).
    pub sf: [u8; BANDS],
    /// Coded bands still clamped (`need_b − L > SFMAX_b`).
    pub clamped: u32,
    /// Their deepest excess `max(need_b − L − SFMAX_b)` in units (0 if none).
    pub depth: i32,
}

/// 09 §6.5.3: the scalefactor-cap shift for the long-band units `need` (`None` = zero
/// band) at start gain `gg0`, unit `g` and `L_max = l_max` (`0` = `Clamp`: `sf_b =
/// min(need_b, SFMAX_b)`, the 09 §5.2 rule). Integers only.
#[allow(clippy::needless_range_loop)] // b indexes `need` and the output
pub fn cap_shift(gg0: i32, g: i32, need: &[Option<i32>; BANDS], l_max: i32) -> CapShift {
    let d = (0..21)
        .filter_map(|b| need[b].map(|n| n - i32::from(sfmax(b))))
        .fold(0, i32::max);
    let l = d.min(l_max).min(gg0 / g);
    let mut out = CapShift {
        d,
        l,
        sf: [0; BANDS],
        clamped: 0,
        depth: 0,
    };
    for b in 0..21 {
        if let Some(n) = need[b] {
            let max = i32::from(sfmax(b));
            let v = n - l;
            if v > max {
                out.clamped += 1;
                out.depth = out.depth.max(v - max);
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0..=15
            {
                out.sf[b] = v.clamp(0, max) as u8;
            }
        }
    }
    out
}

/// How a granule/channel's scalefactors are sent (MPEG-1, `scfsi = 0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scalefac {
    /// Transmitted scalefactors (after removing `pretab` when `preflag`); short blocks:
    /// band `3b + w`.
    pub sf: [u8; MAX_BANDS],
    /// Short block: 36 scalefactors, `slen1` for sfb 0–5 and `slen2` for 6–11.
    pub short: bool,
    /// `subblock_gain` per window (short blocks).
    pub sbg: [u8; 3],
    /// `scalefac_scale`.
    pub scale: bool,
    /// `preflag`.
    pub preflag: bool,
    /// `scalefac_compress`: 0–15 (MPEG-1) or 0–499 (LSF, [`represent_lsf`]).
    pub compress: u16,
    /// Part-2 bits: `11·slen1 + 10·slen2` (long), `18·slen1 + 18·slen2` (short), less the
    /// bands of shared groups ([`Scalefac::scfsi`]).
    pub part2: u32,
    /// Granule 1 (MPEG-1, long bands): groups (sfb 0–5, 6–10, 11–15, 16–20) whose
    /// scalefactors are not sent but copied from granule 0 (09 §6.5). All `false` otherwise.
    pub scfsi: [bool; 4],
}

impl Scalefac {
    /// All zero: `scalefac_compress = 0`, no part-2 bits.
    pub const ZERO: Self = Self {
        sf: [0; MAX_BANDS],
        short: false,
        sbg: [0; 3],
        scale: false,
        preflag: false,
        compress: 0,
        part2: 0,
        scfsi: [false; 4],
    };

    /// Step exponent of band `b` at gain `gg`:
    /// `e_b = gg − 210 − g·(sf_b + preflag·pretab_b)` (09 §1.2); short band `b = 3s + w`:
    /// `gg − 210 − 8·sbg_w − g·sf_b` (11 §7.1).
    pub fn exponent(&self, gg: i32, b: usize) -> i32 {
        let g = if self.scale { 4 } else { 2 };
        if self.short {
            return gg - 210 - 8 * i32::from(self.sbg[b % 3]) - g * i32::from(self.sf[b]);
        }
        let pre = if self.preflag && b < BANDS {
            PRETAB[b]
        } else {
            0
        };
        gg - 210 - g * (i32::from(self.sf[b]) + i32::from(pre))
    }
}

/// `bitlen(v)`: bits needed for `v` (0 → 0).
const fn bitlen(v: u8) -> u8 {
    #[allow(clippy::cast_possible_truncation)] // ≤ 8
    let n = (u8::BITS - v.leading_zeros()) as u8;
    n
}

/// `choose_compress` (09 §3.3): among the `scalefac_compress` values whose `(slen1, slen2)`
/// hold `need1`/`need2` bits, the one with the fewest part-2 bits `11·slen1 + 10·slen2`;
/// ties go to the smaller index. Returns `(index, bits)`. Combinations that do not exist
/// ((1,0), (2,0), (4,0), (4,1)) round up to the next one automatically.
pub fn choose_compress(need1: u8, need2: u8) -> (u8, u32) {
    choose_compress_n(need1, need2, 11, 10)
}

/// [`choose_compress`] with `n1`/`n2` scalefactors per `slen` (short blocks: 18/18).
fn choose_compress_n(need1: u8, need2: u8, n1: u32, n2: u32) -> (u8, u32) {
    let mut best = (15u8, u32::MAX);
    for (k, &(s1, s2)) in SLEN_MPEG1.iter().enumerate() {
        if s1 >= need1 && s2 >= need2 {
            let bits = n1 * u32::from(s1) + n2 * u32::from(s2);
            if bits < best.1 {
                #[allow(clippy::cast_possible_truncation)] // k < 16
                {
                    best = (k as u8, bits);
                }
            }
        }
    }
    best
}

fn compress_of(sf: &[u8]) -> (u8, u32) {
    let m1 = sf[..11].iter().copied().max().unwrap_or(0);
    let m2 = sf[11..21].iter().copied().max().unwrap_or(0);
    choose_compress(bitlen(m1), bitlen(m2))
}

/// Representation of short-block scalefactors (11 §7.3): no `preflag`; `slen1` covers
/// bands 0–17 (sfb 0–5), `slen2` bands 18–35 (sfb 6–11), part 2 = `18·slen1 + 18·slen2`.
pub fn represent_short(sf: &[u8], scale: bool, sbg: [u8; 3]) -> Scalefac {
    let m1 = sf[..18].iter().copied().max().unwrap_or(0);
    let m2 = sf[18..36].iter().copied().max().unwrap_or(0);
    let (compress, part2) = choose_compress_n(bitlen(m1), bitlen(m2), 18, 18);
    let mut s = [0u8; MAX_BANDS];
    s[..36].copy_from_slice(&sf[..36]);
    Scalefac {
        sf: s,
        short: true,
        sbg,
        scale,
        preflag: false,
        compress: u16::from(compress),
        part2,
        scfsi: [false; 4],
    }
}

/// Long-band scalefactors `sf` sent as they are (`preflag = 0`, `scfsi = 0`) with the
/// smallest `scalefac_compress` (09 §3.3).
pub fn represent_plain(sf: &[u8], scale: bool) -> Scalefac {
    let (compress, part2) = compress_of(sf);
    let mut sf0 = [0u8; MAX_BANDS];
    sf0[..BANDS].copy_from_slice(&sf[..BANDS]);
    Scalefac {
        sf: sf0,
        short: false,
        sbg: [0; 3],
        scale,
        preflag: false,
        compress: u16::from(compress),
        part2,
        scfsi: [false; 4],
    }
}

/// Choose the representation of `sf` (09 §5.4): `preflag = 1` with `sf_b − pretab_b` when
/// every band 11–20 has `sf_b ≥ pretab_b` (so every band keeps its step exactly — the
/// distortion cannot change) and it saves part-2 bits; then `choose_compress`. Long bands
/// (`sf.len() ≥ 22`).
pub fn represent(sf: &[u8], scale: bool) -> Scalefac {
    let plain = represent_plain(sf, scale);
    let part2 = plain.part2;
    if !(11..21).all(|b| sf[b] >= PRETAB[b]) {
        return plain;
    }
    let pre: [u8; MAX_BANDS] =
        core::array::from_fn(|b| if b < BANDS { sf[b] - PRETAB[b] } else { 0 });
    let (c2, p2) = compress_of(&pre);
    if p2 < part2 {
        Scalefac {
            sf: pre,
            short: false,
            sbg: [0; 3],
            scale,
            preflag: true,
            compress: u16::from(c2),
            part2: p2,
            scfsi: [false; 4],
        }
    } else {
        plain
    }
}

/// Write the MPEG-1 scalefactors (part 2, `scfsi = 0`; 11172-3 §2.4.1.7 p.18): long bands
/// 0–10 with `slen1` bits, 11–20 with `slen2` bits; short: sfb 0–5 × 3 windows with
/// `slen1`, sfb 6–11 × 3 with `slen2`. Writes exactly `sfc.part2` bits.
pub fn write_part2<S: Sink>(s: &mut S, sfc: &Scalefac) {
    let (s1, s2) = SLEN_MPEG1[usize::from(sfc.compress & 15)];
    if sfc.short {
        for b in 0..36 {
            let n = u32::from(if b < 18 { s1 } else { s2 });
            if n > 0 {
                s.put(u32::from(sfc.sf[b]), n);
            }
        }
        return;
    }
    for b in 0..21 {
        let n = u32::from(if b < 11 { s1 } else { s2 });
        if n > 0 && !sfc.scfsi[scfsi_group(b)] {
            s.put(u32::from(sfc.sf[b]), n);
        }
    }
}

/// `scfsi` group of long band `b < 21`: sfb 0–5, 6–10, 11–15, 16–20 (11172-3 p.25).
pub const fn scfsi_group(b: usize) -> usize {
    if b < 6 {
        0
    } else if b < 11 {
        1
    } else if b < 16 {
        2
    } else {
        3
    }
}

/// `scalefac_compress` and part-2 bits of long scalefactors `sf` with the bands of the
/// `shared` groups left out (09 §3.3 with the scfsi band counts; 09 §6.5).
#[allow(clippy::cast_possible_truncation)] // band counts ≤ 11
pub fn compress_shared(sf: &[u8; MAX_BANDS], shared: [bool; 4]) -> (u8, u32) {
    let (mut m1, mut m2, mut n1, mut n2) = (0u8, 0u8, 0u32, 0u32);
    for b in (0..21).filter(|&b| !shared[scfsi_group(b)]) {
        if b < 11 {
            m1 = m1.max(sf[b]);
            n1 += 1;
        } else {
            m2 = m2.max(sf[b]);
            n2 += 1;
        }
    }
    choose_compress_n(bitlen(m1), bitlen(m2), n1, n2)
}

/// Scalefactor sharing of granule 1 (09 §6.5, MPEG-1): a group whose transmitted
/// scalefactors equal granule 0's is not sent (`scfsi = 1`) — the decoder copies them, so
/// every step stays the same. Needs two long (non-short) granules with the same
/// `scalefac_scale` and `preflag` (p.102; a differing `preflag` turns sharing off).
/// `scalefac_compress` is chosen again over the bands still sent (09 §3.3 with the scfsi
/// band counts); the result keeps the plain representation unless it saves part-2 bits.
pub fn with_scfsi(cur: &Scalefac, gr0: &Scalefac) -> Scalefac {
    if cur.short || gr0.short || cur.scale != gr0.scale || cur.preflag != gr0.preflag {
        return *cur;
    }
    let mut scfsi = [true; 4];
    for b in 0..21 {
        if cur.sf[b] != gr0.sf[b] {
            scfsi[scfsi_group(b)] = false;
        }
    }
    if scfsi == [false; 4] {
        return *cur;
    }
    let (compress, part2) = compress_shared(&cur.sf, scfsi);
    if part2 >= cur.part2 {
        return *cur;
    }
    Scalefac {
        compress: u16::from(compress),
        part2,
        scfsi,
        ..*cur
    }
}

/// Quantise a granule at gain `gg` with scalefactors `sfc` (band steps 09 §1.2, kernel
/// 09 §2.3): `ix[i] = ±quant(a_i, step34(e_b))`. `false` (and `ix` unspecified) if a line
/// exceeds 8206 (09 §2.4).
/// Quantise a granule at gain `gg` with scalefactors `sfc` (band steps 09 §1.2, kernel
/// 09 §2.3): `ix[i] = ±quant(a_i, step34(e_b))`. `false` (and `ix` unspecified) if a line
/// exceeds 8206 (09 §2.4).
#[allow(clippy::cast_possible_wrap)] // magnitude ≤ 8206
pub fn quantize(an: &Analysed, gg: i32, sfc: &Scalefac, _row: usize, ix: &mut [i32; 576]) -> bool {
    let lay = &an.lay;
    for b in 0..lay.bands() {
        let st = step34(sfc.exponent(gg, b));
        for i in lay.band(b) {
            let Some(q) = quant(an.a[i], st) else {
                return false;
            };
            ix[i] = if an.x[i] < 0.0 { -(q as i32) } else { q as i32 };
        }
    }
    true
}

/// S-130 (09 §2.3.2): [`quantize`] with the boundaries of `mode` ([`crate::quant::quant_with`]).
#[cfg(feature = "experiments")]
#[allow(clippy::cast_possible_wrap)] // magnitude ≤ 8206
pub fn quantize_with(
    an: &Analysed,
    gg: i32,
    sfc: &Scalefac,
    ix: &mut [i32; 576],
    mode: u8,
) -> bool {
    let lay = &an.lay;
    for b in 0..lay.bands() {
        let st = step34(sfc.exponent(gg, b));
        for i in lay.band(b) {
            let Some(q) = crate::quant::quant_with(an.a[i], st, mode) else {
                return false;
            };
            ix[i] = if an.x[i] < 0.0 { -(q as i32) } else { q as i32 };
        }
    }
    true
}

/// S-101 C104 (14 §2.4.18): the smallest exponent `e` at which band `b`'s largest line
/// quantises within 8206 (`None` for a band without energy).
#[cfg(feature = "experiments")]
fn ovf_exponent(an: &Analysed, b: usize) -> Option<i32> {
    let amax = an.lay.band(b).map(|i| an.a[i]).fold(0.0f32, f32::max);
    if amax.is_nan() || amax <= 0.0 || !amax.is_finite() {
        return None;
    }
    let (mut lo, mut hi) = (-400i32, 400i32);
    if quant(amax, step34(lo)).is_some() {
        return Some(lo);
    }
    // smallest e with `quant(amax, step34(e))` within range (monotone: larger e is coarser)
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if quant(amax, step34(mid)).is_some() {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    Some(hi)
}

/// S-101 C104 (14 §2.4.18): the shape headroom of a SHORT granule's scalefactors — once,
/// before the gain search. The quantiser range sets a floor under `global_gain`: band `b`
/// overflows below `gg_b = e_ovf_b + (gg − e_b)` (its exponent's offset: `210 + 8·sbg_w +
/// g·sf_b`). The flat floor is `gg_flat = max_b (e_ovf_b + 210)` (no scalefactors, no
/// subblock gain). A band whose own floor lies more than `h` steps above `gg_flat` has its
/// scalefactor lowered just enough (not below 0); `subblock_gain` and `scalefac_scale` stay.
/// Inputs: the lines' magnitudes and the scalefactors only (no PE, no mask, no budget).
/// `None` when no band needs lowering.
#[cfg(feature = "experiments")]
pub fn short_headroom(an: &Analysed, sfc: &Scalefac, h: i32) -> Option<Scalefac> {
    if !sfc.short {
        return None;
    }
    let g = if sfc.scale { 4 } else { 2 };
    let n = an.lay.bands().min(36);
    let mut eo = [None; 36];
    let mut flat = i32::MIN;
    for (b, e) in eo.iter_mut().enumerate().take(n) {
        *e = ovf_exponent(an, b);
        if let Some(v) = *e {
            flat = flat.max(v + 210);
        }
    }
    if flat == i32::MIN {
        return None;
    }
    let mut sf = sfc.sf;
    let mut changed = false;
    for (b, e) in eo.iter().enumerate().take(n) {
        let Some(v) = *e else { continue };
        let floor = v + (0 - sfc.exponent(0, b));
        let excess = floor - (flat + h);
        if excess > 0 && sf[b] > 0 {
            let cut = (excess + g - 1) / g;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0 ≤ … ≤ sf
            let to = (i32::from(sf[b]) - cut).max(0) as u8;
            if to != sf[b] {
                sf[b] = to;
                changed = true;
            }
        }
    }
    changed.then(|| represent_short(&sf, sfc.scale, sfc.sbg))
}

/// S-102 C106 (14 §2.4.19): [`short_headroom`] for a long (NORMAL, START or STOP) granule —
/// once, before the gain search. The effective scalefactor of band `b` is `sf_b + pretab_b`
/// (with `preflag`); band 21 has none. A band whose quantiser-range floor lies more than `h`
/// steps above the flat floor `max_b (e_ovf_b + 210)` has its effective scalefactor lowered
/// just enough (not below 0), and the result is represented afresh ([`represent`]: `preflag`
/// chosen again, `scfsi` 0). MPEG-1 only. Inputs: the lines' magnitudes and the scalefactors
/// only (no PE, no mask, no budget). `None` when no band needs lowering.
#[cfg(feature = "experiments")]
pub fn long_headroom(an: &Analysed, sfc: &Scalefac, h: i32) -> Option<Scalefac> {
    if sfc.short || sfc.compress > 15 {
        return None;
    }
    let g = if sfc.scale { 4 } else { 2 };
    let n = an.lay.bands().min(BANDS + 1);
    let mut eo = [None; BANDS + 1];
    let mut flat = i32::MIN;
    for (b, e) in eo.iter_mut().enumerate().take(n) {
        *e = ovf_exponent(an, b);
        if let Some(v) = *e {
            flat = flat.max(v + 210);
        }
    }
    if flat == i32::MIN {
        return None;
    }
    let mut eff = [0u8; MAX_BANDS];
    for (b, v) in eff.iter_mut().enumerate().take(BANDS) {
        let pre = if sfc.preflag { PRETAB[b] } else { 0 };
        *v = sfc.sf[b] + pre;
    }
    let mut changed = false;
    for (b, e) in eo.iter().enumerate().take(n.min(BANDS)) {
        let Some(v) = *e else { continue };
        let floor = v + (0 - sfc.exponent(0, b));
        let excess = floor - (flat + h);
        if excess > 0 && eff[b] > 0 {
            let cut = (excess + g - 1) / g;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0 ≤ … ≤ eff
            let to = (i32::from(eff[b]) - cut).max(0) as u8;
            if to != eff[b] {
                eff[b] = to;
                changed = true;
            }
        }
    }
    changed.then(|| represent(&eff, sfc.scale))
}

/// Reconstruction error of long band `b` (09 §2.5): `Σ (|x_i| − POW43[|ix_i|]·GAIN[e_b])²`,
/// `f32`, lines ascending — the decoder's requantisation bit for bit (D-0029).
#[cfg_attr(not(test), allow(dead_code))]
pub fn band_noise(x: &[f32; 576], ix: &[i32; 576], e: i32, row: usize, b: usize) -> f32 {
    band_noise_in(x, ix, e, &Layout::long(row), b)
}

/// [`band_noise`] of band `b` of layout `lay` (Huffman order).
#[cfg_attr(not(test), allow(dead_code))]
#[allow(clippy::cast_possible_truncation, clippy::many_single_char_names)] // |ix| ≤ 8206; 09 §2.5 names
pub fn band_noise_in(x: &[f32; 576], ix: &[i32; 576], e: i32, lay: &Layout, b: usize) -> f32 {
    let g = gain(e);
    let mut n = 0.0f32;
    for i in lay.band(b) {
        let d = if ix[i] == 0 {
            x[i]
        } else {
            x[i].abs() - pow43(ix[i].unsigned_abs() as u16) * g
        };
        n += d * d;
    }
    n
}

/// A quantised granule/channel.
#[derive(Debug, Clone, Copy)]
pub struct Fitted {
    /// Quantised values.
    pub ix: [i32; 576],
    /// `global_gain`.
    pub gg: u8,
    /// Scalefactor representation (part 2).
    pub sfc: Scalefac,
    /// Huffman plan (part 3).
    pub plan: HuffPlan,
    /// Quantisations spent in [`search_gg`] (including `R0`, `R4`).
    pub quantizations: u32,
    /// Slope `ΔR/Δgg` of the last two measured points (for the next granule), if any.
    pub slope: Option<f32>,
    #[cfg_attr(not(test), allow(dead_code))]
    /// `part2 + part3` at the model start point `gg1` (R-03 §8 ① accuracy), if measurable.
    pub r_at_gg1: Option<u32>,
    /// No gain fitted with the initial scalefactors: the caller must use the E-01 path.
    pub fallback: bool,
}

/// Outcome of quantising at one gain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Probe {
    /// Not quantised yet.
    Unknown,
    /// A line exceeded 8206 (09 §2.4).
    Over,
    /// `part2 + part3` bits.
    Bits(u32),
}

impl Probe {
    fn bits(self) -> Option<u32> {
        match self {
            Self::Bits(b) => Some(b),
            _ => None,
        }
    }
}

/// Memoised probes of one gain search: each `gg` is quantised at most once.
struct Prober<'a> {
    an: &'a Analysed,
    sfc: &'a Scalefac,
    row: usize,
    budget: u32,
    /// `part2 + part3` per probed gain.
    bits: [Probe; 256],
    /// Measured `(gg, bits)` in probe order, valid ones only, last two kept.
    last: [Option<(i32, u32)>; 2],
    count: u32,
    /// Smallest fitting gain probed so far, with its values.
    best: Option<(i32, [i32; 576], HuffPlan)>,
    ix: [i32; 576],
}

impl<'a> Prober<'a> {
    fn new(an: &'a Analysed, sfc: &'a Scalefac, row: usize, budget: u32) -> Self {
        Self {
            an,
            sfc,
            row,
            budget,
            bits: [Probe::Unknown; 256],
            last: [None; 2],
            count: 0,
            best: None,
            ix: [0; 576],
        }
    }

    /// `R(gg) = part2 + count_bits(ix(gg), Simple)` or `None` above 8206 (09 §5.3).
    #[allow(clippy::cast_sign_loss)] // 0 ≤ gg ≤ 255
    fn rate(&mut self, gg: i32) -> Option<u32> {
        let known = self.bits[gg as usize];
        if known != Probe::Unknown {
            return known.bits();
        }
        self.count += 1;
        let r = if quantize(self.an, gg, self.sfc, self.row, &mut self.ix) {
            huffman::plan_block(&self.ix, self.row, self.an.lay.block).map(|p| {
                // Task E-94: the region search only where the fixed rule misses the budget by
                // at most 1/64 of its bits — the near misses that decide the step (a fit stays a
                // fit with fewer bits; the fitted plan is searched at the end, and what it frees
                // reaches the next granules through the reservoir).
                let p = if self.an.lay.region_search
                    && p.block == BlockType::Normal
                    && self.sfc.part2 + p.bits > self.budget
                    && self.sfc.part2 + p.bits - self.budget <= p.bits / 64
                {
                    huffman::refine_regions(&self.ix, self.row, p)
                } else {
                    p
                };
                (p, self.sfc.part2 + p.bits)
            })
        } else {
            None
        };
        let out = r.map(|(_, bits)| bits);
        self.bits[gg as usize] = out.map_or(Probe::Over, Probe::Bits);
        if let Some((p, bits)) = r {
            if self.last[1].is_none_or(|(g, _)| g != gg) {
                self.last = [self.last[1], Some((gg, bits))];
            }
            if bits <= self.budget && self.best.as_ref().is_none_or(|(g, _, _)| gg < *g) {
                self.best = Some((gg, self.ix, p));
            }
        }
        out
    }

    fn fits(&mut self, gg: i32) -> bool {
        self.rate(gg).is_some_and(|r| r <= self.budget)
    }

    /// Measured `(gg, bits)` points in gain order.
    #[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)] // g < 256
    fn measured(&self) -> impl Iterator<Item = (i32, u32)> + '_ {
        self.bits
            .iter()
            .enumerate()
            .filter_map(|(g, b)| b.bits().map(|r| (g as i32, r)))
    }

    /// `(largest failing gain below the smallest fitting one or −1, smallest fitting gain)`
    /// among the probes; a failing probe is one over 8206 or over the budget.
    #[allow(
        clippy::cast_possible_wrap,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )] // 0 ≤ g < 256
    fn bracket(&self) -> (i32, Option<i32>) {
        let hi = self.best.as_ref().map(|b| b.0);
        let lo = (0..hi.unwrap_or(256))
            .rev()
            .find(|&g| match self.bits[g as usize] {
                Probe::Unknown => false,
                Probe::Over => true,
                Probe::Bits(r) => r > self.budget,
            })
            .unwrap_or(-1);
        (lo, hi)
    }

    /// R-14 §5 `gg2`: the rate model through the measured points around the budget
    /// (largest gain over `B`, smallest gain within it), or through the two points nearest
    /// to `B` in bits when all lie on one side. `None` with fewer than two points or when
    /// the result was probed already.
    fn interpolate(&self, log: bool) -> Option<i32> {
        let b = self.budget;
        let over = self
            .measured()
            .filter(|&(_, r)| r > b)
            .max_by_key(|&(g, _)| g);
        let under = self
            .measured()
            .filter(|&(_, r)| r <= b)
            .min_by_key(|&(g, _)| g);
        let (a, c) = match (over, under) {
            (Some(a), Some(c)) if a.0 < c.0 => (a, c),
            _ => {
                let mut pts: alloc::vec::Vec<(i32, u32)> = self.measured().collect();
                pts.sort_by_key(|&(g, r)| (r.abs_diff(b), g));
                let (&x, &y) = (pts.first()?, pts.get(1)?);
                if x.0 < y.0 {
                    (x, y)
                } else {
                    (y, x)
                }
            }
        };
        let beta = model_slope(a, c, a.1, log);
        let g = a.0 + model_steps(a.1, b, beta, log);
        #[allow(clippy::cast_sign_loss)] // clamped
        let probed = self.bits[g.clamp(0, 255) as usize] != Probe::Unknown;
        (!probed).then_some(g)
    }

    /// Two measured points at least `span` steps apart for the next granule's slope: the
    /// result gain and the nearest such other point (R-14 §5 `done`).
    fn span_pair(&self, span: i32) -> Option<[(i32, u32); 2]> {
        let g = self.best.as_ref()?.0;
        #[allow(clippy::cast_sign_loss)] // 0..=255
        let r = self.bits[g as usize].bits()?;
        let other = self
            .measured()
            .filter(|&(h, _)| (h - g).abs() >= span)
            .min_by_key(|&(h, _)| ((h - g).abs(), h))?;
        Some(if other.0 < g {
            [other, (g, r)]
        } else {
            [(g, r), other]
        })
    }
}

/// `global_gain` search with fixed scalefactors (09 §5.3): linear rate model
/// `R ≈ α + β·gg` from `R(gg0)` and either the previous granule's slope `b_prev` or
/// `R(gg0 + 4)` (`β ≤ −0.5`), start `gg1 = gg0 + ⌈(B − R0)/β⌉`, then gallop and bisect for
/// the smallest fitting gain. The result fits and `gg − 1` does not (or is −1). If no gain
/// up to 255 fits, `fallback` is set and the caller re-fits with scalefactors 0 (E-01 path).
/// Only `quantize` and the bit count run inside the loops — the scalefactors never change
/// here (09 §7 ②).
pub fn search_gg(
    an: &Analysed,
    sfc: &Scalefac,
    gg0: u8,
    budget: u32,
    b_prev: Option<f32>,
    row: usize,
) -> Fitted {
    let mut p = Prober::new(an, sfc, row, budget);
    let gg0 = i32::from(gg0);
    let gg1 = match p.rate(gg0) {
        None => gg0, // the model needs R0; gallop from gg0
        Some(r0) => {
            let beta = match b_prev {
                Some(bp) => bp,
                None if gg0 < 252 => {
                    // gg0 + 4 is coarser, so it is measurable whenever R0 is.
                    let r4 = p.rate(gg0 + 4).unwrap_or(r0);
                    #[allow(clippy::cast_precision_loss)] // bits < 2^13
                    let d = (r4 as f32 - r0 as f32) / 4.0;
                    d
                }
                None => -0.5,
            }
            .min(-0.5);
            #[allow(clippy::cast_precision_loss)] // bits < 2^13
            let steps = ((budget as f32 - r0 as f32) / beta).clamp(-512.0, 512.0);
            // ⌈steps⌉ without libm: truncate, then step up if that went down.
            #[allow(clippy::cast_possible_truncation)] // |steps| ≤ 512
            let t = steps as i32;
            #[allow(clippy::cast_precision_loss)] // |t| ≤ 512
            let s = if (t as f32) < steps { t + 1 } else { t };
            (gg0 + s).clamp(0, 255)
        }
    };
    let (mut lo, mut hi);
    if p.fits(gg1) {
        hi = gg1;
        let mut d = 1;
        while hi - d >= 0 && p.fits(hi - d) {
            hi -= d;
            d *= 2;
        }
        lo = (hi - d).max(-1);
    } else {
        lo = gg1;
        let mut d = 1;
        while lo + d <= 255 && !p.fits(lo + d) {
            lo += d;
            d *= 2;
        }
        hi = (lo + d).min(255);
    }
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if p.fits(mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let ok = p.fits(hi); // memoised unless hi = 255 was never probed
    let slope = match p.last {
        #[allow(clippy::cast_precision_loss)] // small integers
        [Some((g1, r1)), Some((g2, r2))] => Some((r2 as f32 - r1 as f32) / (g2 - g1) as f32),
        _ => None,
    };
    #[allow(clippy::cast_sign_loss)] // 0 ≤ gg1 ≤ 255
    let r_at_gg1 = p.bits[gg1 as usize].bits();
    // E-54 ③: the final values first, then one `Fitted` (no zeroed `ix` overwritten).
    let (ix, plan, sfc) = if ok {
        fitted_at(&mut p, an, hi, sfc, row)
    } else {
        ([0; 576], HuffPlan::ZERO, *sfc)
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0..=255
    Fitted {
        ix,
        gg: hi as u8,
        sfc,
        plan,
        quantizations: p.count,
        slope,
        r_at_gg1,
        fallback: !ok,
    }
}

/// The values of a fitting `hi` (the tail of [`search_gg`] and [`search_gg_vbr`]): the
/// probe's own `ix` when `hi` was the last smallest probe, otherwise `hi` quantised again
/// (rate is not monotone in gg — a smaller R0/R4 probe fitted while `hi` did not come out
/// smallest; deterministic, rare). Nothing coded sends no scalefactors (02 §6.5; the values
/// cannot change).
fn fitted_at(
    p: &mut Prober<'_>,
    an: &Analysed,
    hi: i32,
    sfc: &Scalefac,
    row: usize,
) -> ([i32; 576], HuffPlan, Scalefac) {
    let (ix, plan) = match p.best {
        Some((g, ix, plan)) if g == hi => (ix, plan),
        _ => {
            p.count += 1;
            let mut ix = [0; 576];
            let ok = quantize(an, hi, sfc, row, &mut ix);
            debug_assert!(ok);
            let plan = huffman::plan_block(&ix, row, an.lay.block).unwrap_or(HuffPlan::ZERO);
            (ix, plan)
        }
    };
    let sfc = if ix.iter().all(|&v| v == 0) {
        Scalefac::ZERO
    } else {
        *sfc
    };
    (ix, plan, sfc)
}

/// VBR gain (design 17 §10.5, task E-11a): `gg0` itself when it fits `budget` (no search
/// — the noise target sets the step), otherwise the smallest fitting gain above it (gallop
/// and bisect as [`search_gg`]). `fallback` as in [`search_gg`].
pub fn search_gg_vbr(an: &Analysed, sfc: &Scalefac, gg0: u8, budget: u32, row: usize) -> Fitted {
    let mut p = Prober::new(an, sfc, row, budget);
    let gg0 = i32::from(gg0);
    let mut hi = gg0;
    if !p.fits(gg0) {
        let mut lo = gg0;
        let mut d = 1;
        while lo + d <= 255 && !p.fits(lo + d) {
            lo += d;
            d *= 2;
        }
        hi = (lo + d).min(255);
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if p.fits(mid) {
                hi = mid;
            } else {
                lo = mid;
            }
        }
    }
    let ok = p.fits(hi);
    // E-54 ③: the final values first, then one `Fitted` (no zeroed `ix` overwritten).
    let (ix, plan, sfc) = if ok {
        fitted_at(&mut p, an, hi, sfc, row)
    } else {
        ([0; 576], HuffPlan::ZERO, *sfc)
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0..=255
    Fitted {
        ix,
        gg: hi as u8,
        sfc,
        plan,
        quantizations: p.count,
        slope: None,
        r_at_gg1: None,
        fallback: !ok,
    }
}

/// `R(gg)` (part 2 + part 3, `Simple` count) of one granule/channel, `None` over 8206
/// (E-05a experiment ② evaluates start points offline; the E-05 start point `gg1`).
pub fn rate_at(an: &Analysed, sfc: &Scalefac, gg: i32, row: usize) -> Option<u32> {
    Prober::new(an, sfc, row, 0).rate(gg)
}

/// Most quantisations of one `search_gg_fast` call (R-14 §5 `NMAX`, fixed by E-05a).
pub const NMAX: u32 = 12;

/// Which `global_gain` search the `Iso` quantiser runs (task E-05a).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GgSearch {
    /// 09 §5.3 `search_gg`: the smallest fitting gain (the default until the 2f check of
    /// D-0088 ②).
    #[default]
    Smallest,
    /// R-14 §5 `search_gg_fast` — tolerance stop, two-point interpolation, slope reuse
    /// with a span condition, extrapolation limit.
    Fast(FastGg),
}

/// Where the rate model's slope comes from when no `R(gg0 + 4)` is measured (R-14 §4 B (i)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlopeReuse {
    /// Always measure `R(gg0 + 4)`.
    Never,
    /// The previous granule's last two measured points, any span (09 §5.3 as it is).
    LastTwo,
    /// Two points of the previous granule at least 4 steps apart, same `block_type` (R-14
    /// H3, (i)).
    Span4,
}

/// Knobs of `search_gg_fast` (R-14 §4–§5). All integers or flags (deterministic, D-0012).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FastGg {
    /// Tolerance `τ` in permille of the budget: a fitting gain with `B − R ≤ τ·B` ends the
    /// search (R-14 §4 A). 0 = only an exact fit stops early.
    pub tau_permille: u16,
    /// Extrapolation limit `Dmax` in gain steps around `gg0` (interpolation: `2·Dmax`);
    /// `None` = no limit (R-14 §4 B (iii)).
    pub d_max: Option<u8>,
    /// Slope source of the start point.
    pub slope: SlopeReuse,
    /// Rate model linear in `ln R` instead of `R` (R-14 §4 B (ii)).
    pub log_rate: bool,
    /// Use what is known without quantising (E-05a): gains below the 8206 floor
    /// (`over_floor`) count as over without a probe, and a granule with no energy ends
    /// at `gg0`.
    pub floor: bool,
}

impl Default for FastGg {
    /// E-05a candidate from R-14 §7 ③④ (task `## 결과`): `τ` = 5 %, no `Dmax` (it only added
    /// probes), span-4 slope reuse (i), linear model (the log model (ii) started worse),
    /// `floor` on. R-14 §4's initial values were `τ` 3 %, `Dmax` 12.
    fn default() -> Self {
        Self {
            tau_permille: 50,
            d_max: None,
            slope: SlopeReuse::Span4,
            log_rate: false,
            floor: true,
        }
    }
}

/// Smallest `global_gain` at which no line exceeds 8206 (09 §2.4), from each band's
/// largest `a_i` alone — `quant` is monotone in `a`, so this is exactly where
/// [`quantize`] starts to succeed. 256 if even 255 is over.
pub fn over_floor(an: &Analysed, sfc: &Scalefac) -> i32 {
    let lay = &an.lay;
    let mut floor = 0;
    for b in 0..lay.bands() {
        let m = an.a[lay.band(b)].iter().fold(0.0f32, |m, &v| m.max(v));
        let ok = |g: i32| quant(m, step34(sfc.exponent(g, b))).is_some();
        if ok(floor) {
            continue;
        }
        if !ok(255) {
            return 256;
        }
        // ok(floor) false, ok(255) true: bisect the first good gain.
        let (mut lo, mut hi) = (floor, 255);
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if ok(mid) {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        floor = hi;
    }
    floor
}

/// Measured rate points a granule hands to the next one of the same channel (R-14 §5
/// `hist`): two `(gg, bits)` points and the block type they were measured on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateHist {
    /// Two measured points, distinct gains.
    pub pts: [(i32, u32); 2],
    /// Block type of the granule they come from.
    pub block: BlockType,
}

/// `⌈v⌉` for `|v| ≤ 512` without libm.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)] // |v| ≤ 512
fn ceil_small(v: f32) -> i32 {
    let v = v.clamp(-512.0, 512.0);
    let t = v as i32;
    if (t as f32) < v {
        t + 1
    } else {
        t
    }
}

/// The rate model coordinate of `r` bits: `r` or `ln max(r, 1)`.
#[allow(clippy::cast_precision_loss)] // bits < 2^13
fn coord(r: u32, log: bool) -> f32 {
    if log {
        sori_mp3_core::fmath::ln_f32(r.max(1) as f32)
    } else {
        r as f32
    }
}

/// Slope `Δcoord/Δgg` through two points, held at or below the minimum steepness
/// (`−0.5` bit/step linear, `−0.5/R_ref` in the log domain, `d ln R = dR/R`).
#[allow(clippy::cast_precision_loss)] // small integers
fn model_slope(a: (i32, u32), b: (i32, u32), r_ref: u32, log: bool) -> f32 {
    let s = (coord(b.1, log) - coord(a.1, log)) / (b.0 - a.0) as f32;
    let cap = if log {
        -0.5 / r_ref.max(1) as f32
    } else {
        -0.5
    };
    s.min(cap)
}

/// Gain steps from a point with `r` bits to the budget along slope `beta`:
/// `⌈(coord(B) − coord(r))/β⌉`.
fn model_steps(r: u32, budget: u32, beta: f32, log: bool) -> i32 {
    ceil_small((coord(budget, log) - coord(r, log)) / beta)
}

/// Start point `gg1` of the two-point model through `(gg0, R0)`, `(gg0 + 4, R4)`, no
/// `Dmax` (E-05a experiment ② compares the linear and log models offline; the E-05 start
/// point `gg1`, 09 §6.1).
pub fn start_point(gg0: i32, r0: u32, r4: u32, budget: u32, log: bool) -> i32 {
    let beta = model_slope((gg0, r0), (gg0 + 4, r4), r0, log);
    (gg0 + model_steps(r0, budget, beta, log)).clamp(0, 255)
}

/// R-14 §5 `search_gg_fast` — the fast preset's gain search with the scalefactors fixed:
///
/// 1. `R0 = R(gg0)`; a fitting `R0` within `τ` ends the search.
/// 2. Slope from `hist` (per [`FastGg::slope`]) or `R(gg0 + 4)`; start
///    `gg1 = gg0 + ⌈(B − R0)/β⌉` held within `gg0 ± Dmax`; `R1`; within `τ` → end.
/// 3. `gg2` interpolated between the measured points around `B` (or extrapolated from the
///    two nearest), held within `gg0 ± 2·Dmax`; `R2`; within `τ` → end.
/// 4. Bracket (gallop) and bisect, each fitting probe within `τ` ending it, at most
///    [`NMAX`] quantisations in all (the last one spent on `gg = 255` if nothing fitted).
///
/// The result is the smallest fitting gain probed (so `B − R` can be up to `τ·B` or, when
/// `NMAX` cuts the bisection, the bracket's fitting end); the unused bits go to the
/// reservoir. Returns the next granule's [`RateHist`]. No perceptual entropy and no
/// scalefactor change inside (09 §7 ①②): only `quantize` and the bit count run here.
#[allow(clippy::too_many_lines)] // one search, four phases
pub fn search_gg_fast(
    an: &Analysed,
    sfc: &Scalefac,
    gg0: u8,
    budget: u32,
    hist: Option<RateHist>,
    k: FastGg,
    row: usize,
) -> (Fitted, Option<RateHist>) {
    let mut p = Prober::new(an, sfc, row, budget);
    let log = k.log_rate;
    if k.floor {
        let f = over_floor(an, sfc);
        #[allow(clippy::cast_sign_loss)] // clamped to 0..=256
        let f = f.clamp(0, 256) as usize;
        for b in p.bits.iter_mut().take(f) {
            *b = Probe::Over;
        }
    }
    let silent = k.floor && an.a.iter().all(|&v| v == 0.0);
    let within = |r: u32| {
        r <= budget && u64::from(budget - r) * 1000 <= u64::from(k.tau_permille) * u64::from(budget)
    };
    let gg0 = i32::from(gg0);
    let dmax = k.d_max.map_or(255, i32::from);
    let mut r_start = None;
    let mut done = false;
    if let Some(r0) = p.rate(gg0) {
        r_start = Some(r0);
        done = within(r0) || (silent && r0 <= budget);
        if !done {
            // 2. start point.
            let reuse = hist.filter(|h| match k.slope {
                SlopeReuse::Never => false,
                SlopeReuse::LastTwo => true,
                SlopeReuse::Span4 => {
                    h.block == an.lay.block && (h.pts[1].0 - h.pts[0].0).abs() >= 4
                }
            });
            let beta = match reuse {
                Some(h) => model_slope(h.pts[0], h.pts[1], r0, log),
                None if gg0 <= 251 => {
                    // gg0 + 4 is coarser, so it is measurable whenever R0 is.
                    let r4 = p.rate(gg0 + 4).unwrap_or(r0);
                    model_slope((gg0, r0), (gg0 + 4, r4), r0, log)
                }
                None => model_slope((gg0, r0), (gg0 + 1, r0), r0, log),
            };
            let gg1 = (gg0 + model_steps(r0, budget, beta, log).clamp(-dmax, dmax)).clamp(0, 255);
            let r1 = p.rate(gg1);
            r_start = r1;
            done = r1.is_some_and(within);
            if !done {
                // 3. interpolation between measured points around B.
                if let Some(gg2) = p
                    .interpolate(log)
                    .map(|g| g.clamp(gg0 - 2 * dmax, gg0 + 2 * dmax).clamp(0, 255))
                {
                    done = p.rate(gg2).is_some_and(within);
                }
            }
        }
    }
    if !done {
        // 4. bracket and bisect.
        let (mut lo, mut hi) = p.bracket();
        if hi.is_none() {
            // Gallop coarser from the largest failing gain; the last allowed probe is 255.
            let mut d = 1;
            loop {
                let g = if p.count + 1 >= NMAX {
                    255
                } else {
                    (lo + d).min(255)
                };
                if p.fits(g) {
                    hi = Some(g);
                    break;
                }
                lo = g;
                d *= 2;
                if g == 255 || p.count >= NMAX {
                    break;
                }
            }
        }
        if let Some(mut h) = hi {
            if lo < 0 {
                // Nothing fails below the smallest fitting gain: gallop finer.
                let mut d = 1;
                while !done && p.count < NMAX {
                    let g = (h - d).max(0);
                    if g == h {
                        break;
                    }
                    if p.fits(g) {
                        h = g;
                        done = p.rate(g).is_some_and(within);
                        d *= 2;
                    } else {
                        lo = g;
                        break;
                    }
                }
            }
            while !done && h - lo > 1 && p.count < NMAX {
                let mid = lo + (h - lo) / 2;
                if p.fits(mid) {
                    h = mid;
                    done = p.rate(mid).is_some_and(within);
                } else {
                    lo = mid;
                }
            }
        }
    }
    let next = match k.slope {
        SlopeReuse::Never => None,
        SlopeReuse::LastTwo => match p.last {
            [Some(a), Some(b)] => Some(RateHist {
                pts: [a, b],
                block: an.lay.block,
            }),
            _ => None,
        },
        SlopeReuse::Span4 => p.span_pair(4).map(|pts| RateHist {
            pts,
            block: an.lay.block,
        }),
    };
    let mut out = Fitted {
        ix: [0; 576],
        gg: 255,
        sfc: *sfc,
        plan: HuffPlan::ZERO,
        quantizations: p.count,
        slope: None,
        r_at_gg1: r_start,
        fallback: true,
    };
    if let Some((g, ix, plan)) = p.best {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0..=255
        {
            out.gg = g as u8;
        }
        out.ix = ix;
        out.plan = plan;
        out.fallback = false;
        if ix.iter().all(|&v| v == 0) {
            // Nothing coded: send no scalefactors (02 §6.5; the values cannot change).
            out.sfc = Scalefac::ZERO;
        }
    }
    (out, next)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod e24_band_energies {
    use super::{Analysed, Layout};
    use sori_mp3_core::BlockType;

    #[allow(clippy::cast_possible_truncation)] // test noise
    /// `band_energies` = `Analysed::with_layout(..).energy` bit for bit (long and short,
    /// LSF and MPEG-1 rows, a non-finite line).
    #[test]
    fn same_as_analysed() {
        let mut s = 0x0E24_u32;
        let mut x = [0f32; 576];
        for v in &mut x {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *v = (f64::from(s >> 8) / f64::from(1u32 << 24) - 0.5) as f32 * 3.0e3;
        }
        x[100] = f32::NAN;
        for row in [0usize, 1, 3, 4] {
            for (bt, sbg) in [(BlockType::Normal, [0; 3]), (BlockType::Short, [1, 0, 2])] {
                let lay = Layout::new(row, bt, sbg);
                let want = Analysed::with_layout(&x, lay).energy;
                let got = super::band_energies(&x, &lay);
                assert_eq!(
                    got.map(f32::to_bits),
                    want.map(f32::to_bits),
                    "{row} {bt:?}"
                );
            }
        }
    }
}
