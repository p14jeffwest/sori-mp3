//! D-12 (D-0118 ①): a `CutPolicy::Carrier` cut planned and written through `sori_mp3_dec::info`
//! paths only — no `sori_mp3_core` import.
//!
//! The source is hand-made: MPEG-1 Layer III 44.1 kHz stereo 32 kbps frames (104 bytes, 68
//! slots, no CRC), silent side info (`part2_3_length = 0`) and `main_data_begin = 511` from
//! frame 8 on. The reservoir reaches 8 frames back, the default (`EarlyStart`) plan of the
//! range is not exact, and the Carrier plan adds a carrier of 511 bytes.

// Uses the heap API (`decode_all`, `Decoder::push`, …); the heap-free build is covered by
// `tests/noalloc_identity.rs` (task D-13).
#![cfg(feature = "alloc")]
#![allow(clippy::cast_possible_truncation)] // small test indices and offsets

use sori_mp3_dec::info::{
    carrier_frame_header, plan_cut_with, write_carrier_frame, CutPolicy, FrameIter, FrameSummary,
};
use sori_mp3_dec::stream::{decode_all, DecoderOptions};

const FRAME: usize = 104;
const SLOTS: usize = 68;

fn source(n: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(n * FRAME);
    for i in 0..n {
        let mut f = vec![0u8; FRAME];
        // sync, MPEG-1, Layer III, no CRC; 32 kbps, 44.1 kHz, no padding; stereo
        f[..4].copy_from_slice(&[0xFF, 0xFB, 0x10, 0x04]);
        // main_data_begin (9 bits) = 511 once 8 frames of slots precede
        if i >= 8 {
            f[4] = 0xFF;
            f[5] = 0x80;
        }
        // recognisable reservoir bytes in the slots
        for (k, b) in f[FRAME - SLOTS..].iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(31).wrapping_add(k as u8);
        }
        out.extend_from_slice(&f);
    }
    out
}

#[test]
fn carrier_cut_through_dec_paths() {
    let src = source(40);
    let frames: Vec<_> = FrameIter::new(&src).collect();
    assert_eq!(frames.len(), 40);
    let summaries: Vec<FrameSummary> = frames
        .iter()
        .map(|f| FrameSummary::new(f.offset as u64, &f.header, f.bytes).unwrap())
        .collect();
    assert!(summaries[8..].iter().all(|s| s.main_data_begin == 511));
    let template = frames[0].header;

    let range = 20_000..30_000;
    let default =
        plan_cut_with(&summaries, 1152, None, range.clone(), CutPolicy::EarlyStart).unwrap();
    assert!(!default.exact);
    let plan = plan_cut_with(&summaries, 1152, None, range, CutPolicy::Carrier).unwrap();
    assert!(plan.exact);
    let carrier = plan.carrier.expect("a carrier");
    assert_eq!(carrier.bytes, 511);

    let (_, len) = carrier_frame_header(&template, carrier.bytes).unwrap();
    let mut out = vec![0u8; len];
    assert_eq!(
        write_carrier_frame(&template, &plan, &summaries, &src, 0, &mut out),
        Ok(len)
    );
    // the carried bytes end with the slots of the source frame before the first kept one
    let before = plan.byte_start as usize;
    assert_eq!(&out[len - SLOTS..], &src[before - SLOTS..before]);

    // carrier + kept frames decode (silence) without errors
    out.extend_from_slice(&src[plan.byte_start as usize..plan.byte_end as usize]);
    let d = decode_all(&out, DecoderOptions::default());
    assert!(!d.pcm.is_empty());
    assert!(d.pcm.iter().all(|&x| x == 0.0));
}
