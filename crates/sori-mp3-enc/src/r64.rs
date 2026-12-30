//! R-64 (D-0536): analysis-only hooks for the attack granule's SHORT quantisation and mask.
//!
//! * Arms (each one a fixed change on **every SHORT unit**, nothing read from a metric):
//!   [`set_sbg_zero`] — `subblock_gain` 0 in every window; [`set_scale0`] — `scalefac_scale`
//!   0 (a band whose scale-1 scalefactor would need `sf > SFMAX` at `g = 2` keeps
//!   `SFMAX_b`, i.e. a coarser step, as a scale-0 coder must); [`set_pre_boost`] — the
//!   windows before the loudest one `k` window steps (12k dB) finer (C30 ②b's
//!   `boost_pre_windows`, fixed `k`).
//! * Capture: per unit (granule · channel) the block's band energies `E_b`, the mask `M_b`
//!   the rate control starts from (after R-62's offsets, none in R-64) and the window gains —
//!   read back by the probe after the encode.
//! * [`analyse`]: the encoder's own analysis filterbank + hybrid transform of one channel
//!   for a given block-type sequence (the original's spectrum in the decoder's scale, to set
//!   against a decoded stream's requantised `xr`).
//!
//! Unit numbering comes from R-62's counters ([`crate::r62::begin`] with an empty plan:
//! every R-62 hook passes its input through). Process-wide atomics, one encode at a time.
//! With nothing set every hook returns its input: the bytes are main's. Not for the default
//! path. Compiled only with `experiments`.

extern crate alloc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::Relaxed};

use crate::analysis::Analysis;
use crate::hybrid::Hybrid;
use crate::rate::{Layout, MAX_BANDS};
use crate::xform::Transform;
use sori_mp3_core::BlockType;

/// Largest granule index the capture holds (≈ 53 s at 44.1 kHz).
pub const MAX_GRANULES: usize = 4096;
const NB: usize = MAX_BANDS;

static SBG_ZERO: AtomicBool = AtomicBool::new(false);
static SCALE0: AtomicBool = AtomicBool::new(false);
static PRE_BOOST: AtomicI32 = AtomicI32::new(0);
static CAPTURE: AtomicBool = AtomicBool::new(false);
/// Per unit: 0 = not seen, else `1 + block type` (0 Normal … 3 Short).
static BT: [AtomicU32; 2 * MAX_GRANULES] = [const { AtomicU32::new(0) }; 2 * MAX_GRANULES];
/// Per unit: the window gains packed `sbg0 | sbg1 << 4 | sbg2 << 8 | scale << 12`.
static SBG: [AtomicU32; 2 * MAX_GRANULES] = [const { AtomicU32::new(0) }; 2 * MAX_GRANULES];
static ENERGY: [AtomicU32; 2 * MAX_GRANULES * NB] =
    [const { AtomicU32::new(0) }; 2 * MAX_GRANULES * NB];
static MASK: [AtomicU32; 2 * MAX_GRANULES * NB] =
    [const { AtomicU32::new(0) }; 2 * MAX_GRANULES * NB];
/// Arm counters: units the sbg hook changed, units the scale hook changed.
static COUNT: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];

/// Reset every arm and the capture.
pub fn clear() {
    SBG_ZERO.store(false, Relaxed);
    SCALE0.store(false, Relaxed);
    PRE_BOOST.store(0, Relaxed);
    CAPTURE.store(false, Relaxed);
    for a in BT.iter().chain(SBG.iter()) {
        a.store(0, Relaxed);
    }
    for a in ENERGY.iter().chain(MASK.iter()) {
        a.store(0, Relaxed);
    }
    for c in &COUNT {
        c.store(0, Relaxed);
    }
}

/// Arm (a): `subblock_gain` 0 in every SHORT window.
pub fn set_sbg_zero(on: bool) {
    SBG_ZERO.store(on, Relaxed);
}

/// Arm (b): `scalefac_scale` 0 in every SHORT unit.
pub fn set_scale0(on: bool) {
    SCALE0.store(on, Relaxed);
}

/// Arm (d): the windows before the loudest `k` steps finer (`k` in −2..=3, 0 = off).
pub fn set_pre_boost(k: i8) {
    PRE_BOOST.store(i32::from(k), Relaxed);
}

/// Record every unit's energies and mask during the next encode.
pub fn set_capture(on: bool) {
    CAPTURE.store(on, Relaxed);
}

/// Arm counters of the last encode: units whose `sbg` changed, units forced to scale 0.
pub fn counts() -> [u32; 2] {
    COUNT.each_ref().map(|c| c.load(Relaxed))
}

/// Captured unit `(g, ch)`: block type, window gains, `scalefac_scale`, `E_b`, `M_b`
/// (`None` if the unit was not seen).
#[allow(clippy::type_complexity, clippy::many_single_char_names)]
pub fn unit(g: usize, ch: usize) -> Option<(BlockType, [u8; 3], bool, [f32; NB], [f32; NB])> {
    let u = 2 * g + (ch & 1);
    let bt = match BT.get(u)?.load(Relaxed) {
        1 => BlockType::Normal,
        2 => BlockType::Start,
        3 => BlockType::Stop,
        4 => BlockType::Short,
        _ => return None,
    };
    let p = SBG[u].load(Relaxed);
    #[allow(clippy::cast_possible_truncation)] // 4-bit fields
    let sbg = [(p & 15) as u8, ((p >> 4) & 15) as u8, ((p >> 8) & 15) as u8];
    let e = core::array::from_fn(|b| f32::from_bits(ENERGY[u * NB + b].load(Relaxed)));
    let m = core::array::from_fn(|b| f32::from_bits(MASK[u * NB + b].load(Relaxed)));
    Some((bt, sbg, (p >> 12) & 1 == 1, e, m))
}

/// Hook ①: the SHORT window gains of the arms (`x` in subband order).
pub(crate) fn sbg_adj(sbg: &mut [u8; 3], x: &[f32; 576]) {
    let before = *sbg;
    if SBG_ZERO.load(Relaxed) {
        *sbg = [0; 3];
    } else {
        let k = PRE_BOOST.load(Relaxed);
        if k != 0 {
            #[allow(clippy::cast_possible_truncation)] // −2..=3
            crate::rate::boost_pre_windows(sbg, x, k as i8);
        }
    }
    if *sbg != before {
        COUNT[0].fetch_add(1, Relaxed);
    }
}

/// Hook ②: arm (b) on a SHORT unit's closed-form start — a scale-1 start re-expressed with
/// `g = 2` (`sf ← min(2·sf, SFMAX_b)`).
pub(crate) fn init_adj(lay: &Layout, init: &mut crate::rate::Init) {
    if !SCALE0.load(Relaxed) || !lay.is_short() || !init.scale {
        return;
    }
    init.scale = false;
    for b in 0..lay.sf_bands() {
        let v = (2 * u16::from(init.sf[b])).min(u16::from(lay.sfmax(b)));
        #[allow(clippy::cast_possible_truncation)] // ≤ 15
        {
            init.sf[b] = v as u8;
        }
    }
    COUNT[1].fetch_add(1, Relaxed);
}

/// Hook ③: whether the scalefactor representation search may try `scalefac_scale = 1`.
pub(crate) fn scale1_allowed(lay: &Layout) -> bool {
    !(SCALE0.load(Relaxed) && lay.is_short())
}

/// Hook ④: record the armed unit (R-62's unit counter) — block type, window gains, scale,
/// `E_b` and `M_b`.
pub(crate) fn capture(lay: &Layout, scale: bool, energy: &[f32; NB], mask: &[f32; NB]) {
    if !CAPTURE.load(Relaxed) {
        return;
    }
    let Some(u) = crate::r62::current_unit() else {
        return;
    };
    if u >= BT.len() {
        return;
    }
    let bt = match lay.block {
        BlockType::Normal => 1,
        BlockType::Start => 2,
        BlockType::Stop => 3,
        BlockType::Short => 4,
    };
    BT[u].store(bt, Relaxed);
    let s = lay.sbg;
    SBG[u].store(
        u32::from(s[0]) | u32::from(s[1]) << 4 | u32::from(s[2]) << 8 | u32::from(scale) << 12,
        Relaxed,
    );
    for b in 0..NB {
        ENERGY[u * NB + b].store(energy[b].to_bits(), Relaxed);
        MASK[u * NB + b].store(mask[b].to_bits(), Relaxed);
    }
}

/// The encoder's analysis filterbank and hybrid transform of one channel (`pcm` on the
/// ±1 scale, `pad` zeros first) coded with block types `bts`: one `xr[576]` per granule in
/// subband order (long-window blocks after the alias butterflies, SHORT `18·sb + 6w + j`).
#[must_use]
pub fn analyse(pcm: &[f32], pad: usize, bts: &[BlockType]) -> Vec<[f32; 576]> {
    let mut an = Analysis::with(Transform::Reference);
    let mut hy = Hybrid::with(Transform::Reference);
    let at = |i: usize| -> f32 {
        if i < pad {
            0.0
        } else {
            pcm.get(i - pad).copied().unwrap_or(0.0)
        }
    };
    let mut out = Vec::with_capacity(bts.len());
    for (g, &bt) in bts.iter().enumerate() {
        let sub: [[f32; 32]; 18] = core::array::from_fn(|t| {
            let slot: [f32; 32] = core::array::from_fn(|j| at(576 * g + 32 * t + j));
            an.slot(&slot)
        });
        out.push(hy.granule(&sub, bt));
    }
    out
}
