//! D-04: run real MP3 files through frame sync → side info → reservoir → Huffman →
//! requantise / stereo / reorder and check that every spectral value is finite.
//!
//! The files come from the T-08 fixture script (`crates/conformance/scripts/
//! make-huffman-fixtures.sh`, needs ffmpeg) and are not committed. Point
//! `SORI_FIXTURE_DIR` at the output directory to run this test; without it the test only
//! reports that it was skipped. It prints granule, stereo-mode and `stereo_mismatch`
//! counts.

// Uses the heap API (`decode_all`, `Decoder::push`, …); the heap-free build is covered by
// `tests/noalloc_identity.rs` (task D-13).
#![cfg(feature = "alloc")]

use std::path::PathBuf;

use sori_mp3_core::tables::ISO_BIG_VALUE_TABLES;
use sori_mp3_core::{FrameIter, SideInfo};
use sori_mp3_dec::granule::decode_main_data;
use sori_mp3_dec::reservoir::{Assembled, BitReservoir};
use sori_mp3_dec::spectrum::decode_granule;

#[derive(Debug, Default)]
struct Tally {
    files: usize,
    granules: u64,
    corrupt_frames: u64,
    ms: u64,
    intensity: u64,
    short_or_mixed: u64,
    stereo_mismatch: u64,
    max_abs: f32,
}

#[test]
fn fixtures_spectrum_finite() {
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
    let mut t = Tally::default();
    for path in &paths {
        let data = std::fs::read(path).unwrap();
        let mut res = BitReservoir::new();
        let mut file_mismatch = 0u64;
        for frame in FrameIter::new(&data) {
            let Ok(si) = SideInfo::parse_frame(&frame.header, frame.bytes) else {
                let _ = res.push_slots_only(&frame.header, frame.bytes);
                continue;
            };
            let Ok(Assembled::Ready(main)) = res.push(&frame.header, frame.bytes, &si) else {
                continue;
            };
            let md = decode_main_data(&frame.header, &si, &main, &ISO_BIG_VALUE_TABLES);
            t.corrupt_frames += u64::from(md.corrupt);
            for gr in 0..usize::from(md.num_granules) {
                let s = decode_granule(&frame.header, &si, &md, gr);
                t.granules += 1;
                if s.channels == 2 {
                    t.ms += u64::from(frame.header.ms_stereo());
                    t.intensity += u64::from(frame.header.intensity_stereo());
                }
                t.short_or_mixed += u64::from(s.layout.iter().any(|l| l.has_short()));
                if s.stereo_mismatch {
                    t.stereo_mismatch += 1;
                    file_mismatch += 1;
                }
                for ch in 0..usize::from(s.channels) {
                    for (j, &v) in s.xr[ch].iter().enumerate() {
                        assert!(
                            v.is_finite(),
                            "{}: gr {gr} ch {ch} line {j}",
                            path.display()
                        );
                        t.max_abs = t.max_abs.max(v.abs());
                    }
                }
            }
        }
        if file_mismatch > 0 {
            println!("{}: stereo_mismatch {file_mismatch}", path.display());
        }
        t.files += 1;
    }
    println!("{t:?}");
    assert!(t.files > 0, "no .mp3 files in {}", dir.display());
}
