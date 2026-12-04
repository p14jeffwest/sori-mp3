//! D-09 (D-0014, design 07 §7): the public stream API never panics, never outputs NaN / ±∞
//! and does a bounded amount of work on random and damaged input, pushed in random pieces,
//! with seeks to arbitrary (not frame-aligned) byte offsets. Every event count is bounded
//! by the input size.
//!
//! With `SORI_FIXTURE_DIR` set, damaged copies of the real fixture files are run too.

// Uses the heap API (`decode_all`, `Decoder::push`, …); the heap-free build is covered by
// `tests/noalloc_identity.rs` (task D-13).
#![cfg(feature = "alloc")]

use std::path::PathBuf;

use sori_mp3_core::FrameHeader;
use sori_mp3_dec::stream::{Decoder, DecoderOptions, Event, SeekTarget, Trim};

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

/// Push `data` in random pieces (seeking once at a random byte when `seek`), draining
/// after every push; checks finiteness and the event bound.
fn check(data: &[u8], rng: &mut Rng, opts: DecoderOptions, seek: bool) {
    let mut dec = Decoder::new(opts);
    let mut events = 0usize;
    let mut ended = false;
    let drain = |dec: &mut Decoder, events: &mut usize, ended: &mut bool| {
        while let Some(ev) = dec.next_event() {
            *events += 1;
            match ev {
                Event::Pcm(a) => {
                    assert!(a.frames > 0 && a.pcm.len() == a.frames * usize::from(a.channels));
                    assert!(a.pcm.iter().all(|v| v.is_finite()), "non-finite PCM");
                }
                Event::End { .. } => {
                    assert!(!*ended, "End twice");
                    *ended = true;
                }
                _ => {}
            }
        }
    };
    let mut pos = 0;
    let seek_at = if seek && !data.is_empty() {
        Some(rng.below(data.len()))
    } else {
        None
    };
    let mut seeked = false;
    while pos < data.len() {
        if let (Some(at), false) = (seek_at, seeked) {
            if pos >= at / 2 {
                seeked = true;
                dec.seek(
                    at as u64,
                    SeekTarget::Sample {
                        frame: rng.below(1000) as u64,
                        sample: rng.below(1_000_000) as u64,
                    },
                );
                pos = at;
                continue;
            }
        }
        let n = (1 + rng.below(3000)).min(data.len() - pos);
        dec.push(&data[pos..pos + n]).unwrap();
        pos += n;
        drain(&mut dec, &mut events, &mut ended);
    }
    dec.finish();
    drain(&mut dec, &mut events, &mut ended);
    assert!(ended, "no End event");
    assert!(dec.next_event().is_none());
    assert!(
        events <= data.len() + 8,
        "{events} events for {} bytes",
        data.len()
    );
}

/// Frames with valid headers (mixed versions and channel counts) and random bodies.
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
        let sparse = rng.below(3) == 0;
        for i in 4..len {
            v.push(if sparse && i < 8 { 0 } else { rng.byte() });
        }
        if rng.below(5) == 0 {
            // Junk between frames.
            for _ in 0..rng.below(40) {
                v.push(rng.byte());
            }
        }
    }
    v
}

const OPTS: [DecoderOptions; 3] = [
    DecoderOptions {
        trim: Trim::Gapless,
        output_channels: None,
    },
    DecoderOptions {
        trim: Trim::Raw,
        output_channels: Some(2),
    },
    DecoderOptions {
        trim: Trim::Raw,
        output_channels: Some(1),
    },
];

#[test]
fn random_streams_in_random_pieces() {
    let mut rng = Rng(0xD09D_09D0_9D09_D09D);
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
        let opts = OPTS[i % 3];
        check(&data, &mut rng, opts, i % 5 == 0);
    }
    // Pure noise and empty input.
    for _ in 0..50 {
        let data: Vec<u8> = (0..rng.below(20_000)).map(|_| rng.byte()).collect();
        check(&data, &mut rng, OPTS[0], false);
    }
    check(&[], &mut rng, OPTS[0], false);
}

#[test]
fn damaged_fixtures_in_random_pieces() {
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
    let mut rng = Rng(0x0D09_0D09_0D09_0D09);
    for (i, path) in paths.iter().enumerate() {
        let clean = std::fs::read(path).unwrap();
        check(&clean, &mut rng, OPTS[i % 3], false);
        for k in 0..3 {
            let mut data = clean.clone();
            for _ in 0..=rng.below(40) {
                let at = rng.below(data.len());
                data[at] = rng.byte();
            }
            check(&data, &mut rng, OPTS[(i + k) % 3], k == 1);
        }
    }
    assert_ne!(paths.len(), 0, "no .mp3 files in {}", dir.display());
}
