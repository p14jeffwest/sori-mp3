//! Tasks E-94·E-94b (D-0484, D-0487, R-57 ②): the Huffman region split search
//! ([`huffman::plan_search`], on by default — `Overrides::no_region_search` off) — lossless:
//! the same values coded in fewer (never more) bits.
//!
//! - On the gain path's own granules (the same `gg`, scalefactors and values — taken from a
//!   stream coded without the search), the search's plan of each long granule costs no more
//!   than the written one, keeps `big_values`, the count1 part and the values (the writer
//!   puts out exactly its bits), and saves bits on music-like input.
//! - With the search on, every long granule is coded with the search's plan, every
//!   window-switching granule with the fixed regions, and the stream decodes.
//! - Off (`no_region_search`) the bytes are main's before E-94b (`e94b_tests`).

// Test arithmetic on sample counts (small, positive) and short loop names.
#![allow(clippy::many_single_char_names)]

use alloc::vec::Vec;

use sori_mp3_core::{BitWriter, BlockType};
use sori_mp3_dec::decode::decode_stream;

use crate::huffman::{self, HuffPlan};
use crate::stream::{encode_to_vec, EncoderConfig, InfoTagMode, Overrides, RateMode};
use crate::Encoder;

/// Two seconds of tones (330/440 Hz and a 5 kHz partial), a decaying click every 0.25 s and
/// white noise at `nz`/100 — an LCG, interleaved.
#[allow(clippy::cast_precision_loss)]
fn signal(fs: u32, ch: u8, nz: u8) -> Vec<f32> {
    let n = 2 * fs as usize;
    let mut s = 0x0e94_0e94_u32;
    let mut v = Vec::with_capacity(n * usize::from(ch));
    let tau = core::f32::consts::TAU;
    let z = f32::from(nz) * 0.01;
    for t in 0..n {
        let x = t as f32 / fs as f32;
        let ph = (t % (fs as usize / 4)) as f32 / fs as f32;
        let click = 0.4 * (-ph * 300.0).exp2();
        for c in 0..ch {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = ((s >> 8) as f32 / 16_777_216.0 - 0.5) * z;
            let f = 330.0 + 110.0 * f32::from(c);
            let tone = 0.3 * sin(tau * f * x) + 0.05 * sin(tau * 5_000.0 * x);
            v.push(tone + noise + click * sin(tau * 2_000.0 * x));
        }
    }
    v
}

/// A deterministic sine without `std` (Taylor series on the reduced argument).
fn sin(x: f32) -> f32 {
    let tau = core::f32::consts::TAU;
    let mut r = x - tau * (x / tau).floor();
    if r > core::f32::consts::PI {
        r -= tau;
    }
    let r2 = r * r;
    r * (1.0 - r2 / 6.0 * (1.0 - r2 / 20.0 * (1.0 - r2 / 42.0 * (1.0 - r2 / 72.0))))
}

/// The cells: (rate, channels, mode, noise).
const CELLS: [(u32, u8, RateMode, u8); 6] = [
    (44_100, 2, RateMode::Cbr { kbps: 128 }, 4),
    (48_000, 1, RateMode::Cbr { kbps: 320 }, 8),
    (44_100, 2, RateMode::Vbr { quality: 2 }, 4),
    (48_000, 2, RateMode::Vbr { quality: 6 }, 2),
    (44_100, 1, RateMode::Abr { kbps: 160 }, 4),
    (32_000, 2, RateMode::Cbr { kbps: 192 }, 4),
];

fn config(fs: u32, ch: u8, mode: RateMode, on: bool) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = mode;
    c.info_tag = InfoTagMode::None;
    c.overrides.no_region_search = !on;
    c
}

/// The gain path's granules: values and plan.
type Plans = Vec<([i32; 576], HuffPlan)>;

/// The stream and the gain path's granules with the stream's `sfb_row`.
fn coded(c: EncoderConfig, pcm: &[f32]) -> (Vec<u8>, Plans, usize) {
    let mut e = Encoder::new(c).unwrap();
    e.log_plans();
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    let (plans, row) = e.take_plans();
    (out, plans, row)
}

/// Task E-94b (D-0487): on by default, one switch away from off.
#[test]
fn e94_on_by_default() {
    const { assert!(!Overrides::DEFAULT.no_region_search) };
}

/// The same `gg`, scalefactors and values (the granules of a stream coded without the
/// search): the search's plan is never dearer, moves only the region edges and tables, and
/// writes exactly its bits; it saves on every cell.
#[test]
fn e94_same_values_fewer_bits() {
    for &(fs, ch, mode, nz) in &CELLS {
        let pcm = signal(fs, ch, nz);
        let (_, plans, row) = coded(config(fs, ch, mode, false), &pcm);
        assert!(!plans.is_empty());
        let (mut long, mut saved, mut total) = (0u32, 0u64, 0u64);
        for (k, (ix, p)) in plans.iter().enumerate() {
            if p.block != BlockType::Normal {
                continue;
            }
            long += 1;
            let s = huffman::plan_search(ix, row).unwrap();
            assert_eq!(*p, huffman::plan_block(ix, row, BlockType::Normal).unwrap());
            assert!(s.bits <= p.bits, "{fs} {ch} {mode:?} granule {k}");
            assert_eq!(
                (s.big_values, s.top, s.count1table_select, s.block),
                (p.big_values, p.top, p.count1table_select, p.block),
                "{fs} {ch} {mode:?} granule {k}"
            );
            let mut w = BitWriter::new();
            huffman::write(&mut w, ix, &s, row);
            assert_eq!(w.bit_len() as u64, u64::from(s.bits), "granule {k}");
            saved += u64::from(p.bits - s.bits);
            total += u64::from(p.bits);
        }
        assert!(long > 0 && saved > 0, "{fs} {ch} {mode:?}: {saved}/{total}");
    }
}

/// With the search on: the long granules carry the search's plan, the window-switching ones
/// the fixed regions; the stream decodes to as many samples as the stream without it.
#[test]
fn e94_on_codes_with_the_search() {
    for &(fs, ch, mode, nz) in &CELLS {
        let pcm = signal(fs, ch, nz);
        let (on, plans, row) = coded(config(fs, ch, mode, true), &pcm);
        let off = encode_to_vec(config(fs, ch, mode, false), &pcm).unwrap();
        for (k, (ix, p)) in plans.iter().enumerate() {
            let want = if p.block == BlockType::Normal {
                huffman::plan_search(ix, row)
            } else {
                huffman::plan_block(ix, row, p.block)
            };
            assert_eq!(Some(*p), want, "{fs} {ch} {mode:?} granule {k}");
        }
        let (a, b) = (decode_stream(&on), decode_stream(&off));
        assert_eq!(a.pcm.len(), b.pcm.len(), "{fs} {ch} {mode:?}");
        assert_ne!(on, off, "{fs} {ch} {mode:?}: the bits go somewhere");
        if matches!(mode, RateMode::Cbr { .. }) {
            assert_eq!(
                on.len(),
                off.len(),
                "{fs} {ch} {mode:?}: CBR keeps its size"
            );
        }
    }
}
