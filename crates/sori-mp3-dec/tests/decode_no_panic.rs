//! D-06 (design 05 §6): the whole-stream decode path (`decode::decode_stream`, since D-09 on
//! the public stream API) never panics and
//! never outputs NaN / ±∞ on random and damaged streams — corrupt granules, rejected side
//! info, missing main data, channel count changes, `stereo_mismatch` — and always emits
//! `samples_per_frame` samples per channel for every audio frame.
//!
//! With `SORI_FIXTURE_DIR` set, damaged copies of the real fixture files are run too.

// Uses the heap API (`decode_all`, `Decoder::push`, …); the heap-free build is covered by
// `tests/noalloc_identity.rs` (task D-13).
#![cfg(feature = "alloc")]

use std::path::PathBuf;

use sori_mp3_core::{FrameHeader, FrameIter};
use sori_mp3_dec::decode::decode_stream;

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

/// MPEG-1 / 2 / 2.5, mono / stereo / joint stereo (M/S and intensity bits), CRC.
const HEADERS: [u32; 9] = [
    0xFFFB_9064, // MPEG-1 128k 44.1k joint (mode ext 2: M/S)
    0xFFFB_9074, // MPEG-1 128k 44.1k joint (mode ext 3: M/S + intensity)
    0xFFFA_9004, // MPEG-1 128k stereo, CRC
    0xFFFB_50C4, // MPEG-1 64k mono
    0xFFF3_8064, // MPEG-2 64k 22.05k joint
    0xFFF3_8074, // MPEG-2 64k 22.05k joint M/S + intensity
    0xFFF3_40C4, // MPEG-2 32k mono
    0xFFE3_40C4, // MPEG-2.5 32k 11.025k mono
    0xFFE3_8074, // MPEG-2.5 64k 11.025k joint M/S + intensity
];

/// Frames with valid headers (mixing channel counts) and random bodies.
fn stream(rng: &mut Rng) -> Vec<u8> {
    let mut v = Vec::new();
    let same = rng.below(2) == 0;
    let first = HEADERS[rng.below(HEADERS.len())];
    for _ in 0..(2 + rng.below(10)) {
        let h = if same {
            first
        } else {
            HEADERS[rng.below(HEADERS.len())]
        };
        let header = FrameHeader::parse(h).unwrap();
        let len = header.frame_len().unwrap();
        v.extend_from_slice(&h.to_be_bytes());
        // Small main_data_begin often, so that main data is found.
        let sparse = rng.below(3) == 0;
        for i in 4..len {
            v.push(if sparse && i < 8 { 0 } else { rng.byte() });
        }
    }
    v
}

fn check(data: &[u8]) {
    let d = decode_stream(data);
    assert!(d.pcm.iter().all(|x| x.is_finite()), "non-finite PCM");
    if d.frames == 0 {
        assert_eq!(d.pcm.len(), 0);
        return;
    }
    // Every audio frame contributes spf × channels samples, `channels` being those of its
    // segment's first frame (D-09: a version or sample-rate change starts a new segment,
    // whose first frame may be a tag frame; design 07 §2.3).
    let ch = usize::from(d.channels);
    assert!(ch == 1 || ch == 2);
    let mut want = 0;
    let mut seg: Option<(sori_mp3_core::Version, u32, usize)> = None;
    for f in FrameIter::new(data) {
        let h = f.header;
        let new = seg.is_none_or(|(v, sr, _)| v != h.version || sr != h.sample_rate_hz());
        if new {
            seg = Some((h.version, h.sample_rate_hz(), usize::from(h.channels())));
            if f.is_info_tag() && sori_mp3_core::InfoTag::parse(f.bytes).is_ok() {
                continue;
            }
        }
        want += usize::from(h.samples_per_frame()) * seg.map_or(1, |s| s.2);
    }
    assert_eq!(d.pcm.len(), want);
}

#[test]
fn random_streams_never_panic_or_go_non_finite() {
    let mut rng = Rng(0xD06D_06D0_6D06_D06D);
    for i in 0..1500 {
        let mut data = stream(&mut rng);
        for _ in 0..rng.below(10) {
            let at = rng.below(data.len());
            data[at] = rng.byte();
        }
        if i % 4 == 0 {
            let cut = rng.below(data.len());
            data.truncate(cut);
        }
        check(&data);
    }
}

#[test]
fn damaged_fixtures_never_panic_or_go_non_finite() {
    let Some(dir) = std::env::var_os("SORI_FIXTURE_DIR").map(PathBuf::from) else {
        println!("SORI_FIXTURE_DIR not set — skipped");
        return;
    };
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("SORI_FIXTURE_DIR readable")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "mp3"))
        .collect();
    paths.sort();
    let mut rng = Rng(0x0123_4567_89AB_CDEF);
    for path in &paths {
        let clean = std::fs::read(path).unwrap();
        check(&clean);
        for _ in 0..3 {
            let mut data = clean.clone();
            for _ in 0..=rng.below(40) {
                let at = rng.below(data.len());
                data[at] = rng.byte();
            }
            check(&data);
        }
    }
    assert_ne!(paths.len(), 0, "no .mp3 files in {}", dir.display());
}
