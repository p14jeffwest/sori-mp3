//! D-02: `FrameIter → SideInfo → BitReservoir` never panics on corrupted input, and every
//! `Ready` result stays inside its own buffer. D-02b: frames whose side info is rejected
//! still feed their slots through `push_slots_only` (D-0035).

// Uses the heap API (`decode_all`, `Decoder::push`, …); the heap-free build is covered by
// `tests/noalloc_identity.rs` (task D-13).
#![cfg(feature = "alloc")]

use sori_mp3_core::{FrameIter, SideInfo};
use sori_mp3_dec::reservoir::{Assembled, BitReservoir};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n as u64).unwrap()
    }
    fn byte(&mut self) -> u8 {
        self.next().to_le_bytes()[3]
    }
}

/// Valid headers (no CRC and CRC; MPEG-1 / 2 / 2.5; mono / stereo; free format).
const HEADERS: [u32; 7] = [
    0xFFFB_9064, // MPEG-1 128k 44.1k joint
    0xFFFA_9064, // same with CRC
    0xFFFB_50C4, // MPEG-1 64k mono
    0xFFF3_8064, // MPEG-2 64k 22.05k joint
    0xFFF3_40C4, // MPEG-2 32k mono
    0xFFE3_40C4, // MPEG-2.5 32k 11.025k mono
    0xFFFB_0064, // MPEG-1 free format
];

/// A stream of frames with valid headers and random side info / slots.
fn stream(rng: &mut Rng) -> Vec<u8> {
    let h = HEADERS[rng.below(HEADERS.len())];
    let header = sori_mp3_core::FrameHeader::parse(h).unwrap();
    let len = header.frame_len().unwrap_or(300 + rng.below(400));
    let mut v = Vec::new();
    for _ in 0..(3 + rng.below(12)) {
        v.extend_from_slice(&h.to_be_bytes());
        for _ in 4..len {
            v.push(rng.byte());
        }
    }
    v
}

/// Returns (`Ready` frames, frames kept slots-only).
fn run(data: &[u8], res: &mut BitReservoir) -> (usize, usize) {
    let mut ready = 0;
    let mut slots_only = 0;
    for frame in FrameIter::new(data) {
        let Ok(si) = SideInfo::parse_frame(&frame.header, frame.bytes) else {
            let before = res.available();
            if let Ok(kept) = res.push_slots_only(&frame.header, frame.bytes) {
                assert_eq!(
                    kept.slots,
                    frame.bytes.len() - frame.header.main_data_offset()
                );
                assert!(res.available() >= kept.slots && res.available() <= before + kept.slots);
                slots_only += 1;
            }
            assert!(res.available() <= 511 + sori_mp3_dec::reservoir::MAX_SLOTS);
            continue;
        };
        if let Ok(Assembled::Ready(md)) = res.push(&frame.header, frame.bytes, &si) {
            for gr in 0..usize::from(md.granules) {
                for ch in 0..usize::from(md.channels) {
                    let s = md.segment(gr, ch).unwrap();
                    assert!(s.bit_end() as usize <= md.bytes.len() * 8);
                }
            }
            ready += 1;
        }
        assert!(res.available() <= 511 + sori_mp3_dec::reservoir::MAX_SLOTS);
    }
    (ready, slots_only)
}

#[test]
fn random_and_mutated_streams_never_panic() {
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    let mut ready = 0;
    let mut slots_only = 0;
    let mut res = BitReservoir::new();
    for i in 0..3000 {
        let mut data = stream(&mut rng);
        // Flip some bytes, sometimes truncate, sometimes splice in pure noise.
        for _ in 0..rng.below(20) {
            let at = rng.below(data.len());
            data[at] = rng.byte();
        }
        if i % 3 == 0 {
            let cut = rng.below(data.len());
            data.truncate(cut);
        }
        if i % 5 == 0 {
            let at = rng.below(data.len() + 1);
            let noise: Vec<u8> = (0..rng.below(600)).map(|_| rng.byte()).collect();
            data.splice(at..at, noise);
        }
        if i % 7 == 0 {
            res.reset();
        }
        let (r, k) = run(&data, &mut res);
        ready += r;
        slots_only += k;
    }
    // Random side info is mostly rejected or overruns, but some frames must get through,
    // and rejected frames must exercise the slots-only path.
    assert!(ready > 0);
    assert!(slots_only > 0);
}
