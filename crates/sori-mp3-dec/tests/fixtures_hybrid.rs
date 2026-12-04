//! D-05: run real MP3 files through D-01..D-04 and the hybrid stage (alias reduction,
//! IMDCT, windows, overlap, frequency inversion) and check that every subband sample is
//! finite (design 04 §9.3: first granule, `stereo_mismatch`, LSF, mixed / short blocks).
//!
//! Files: the T-08 fixture script (`crates/conformance/scripts/make-huffman-fixtures.sh`,
//! needs ffmpeg), not committed. Set `SORI_FIXTURE_DIR` to its output directory; without
//! it the test only reports that it was skipped.

// Uses the heap API (`decode_all`, `Decoder::push`, …); the heap-free build is covered by
// `tests/noalloc_identity.rs` (task D-13).
#![cfg(feature = "alloc")]
#![allow(clippy::needless_range_loop)]

use std::path::PathBuf;

use sori_mp3_core::tables::ISO_BIG_VALUE_TABLES;
use sori_mp3_core::{FrameIter, SideInfo};
use sori_mp3_dec::granule::decode_main_data;
use sori_mp3_dec::hybrid::{HybridBlock, HybridState};
use sori_mp3_dec::reservoir::{Assembled, BitReservoir};
use sori_mp3_dec::spectrum::decode_granule;

#[derive(Debug, Default)]
struct Tally {
    files: usize,
    lsf_files: usize,
    granules: u64,
    /// Channel-granules per hybrid block: long 0, start, stop, short, mixed, mixed start/stop.
    blocks: [u64; 6],
    stereo_mismatch: u64,
    max_abs: f32,
}

#[test]
fn fixtures_hybrid_finite() {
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
        let mut hybrid = HybridState::new();
        let mut lsf = false;
        for frame in FrameIter::new(&data) {
            lsf |= frame.header.version.is_lsf();
            let Ok(si) = SideInfo::parse_frame(&frame.header, frame.bytes) else {
                let _ = res.push_slots_only(&frame.header, frame.bytes);
                continue;
            };
            let Ok(Assembled::Ready(main)) = res.push(&frame.header, frame.bytes, &si) else {
                continue;
            };
            let md = decode_main_data(&frame.header, &si, &main, &ISO_BIG_VALUE_TABLES);
            for gr in 0..usize::from(md.num_granules) {
                let mut spec = decode_granule(&frame.header, &si, &md, gr);
                t.granules += 1;
                t.stereo_mismatch += u64::from(spec.stereo_mismatch);
                let sbs = hybrid.granule_spectrum(&si, gr, &mut spec);
                for ch in 0..usize::from(spec.channels) {
                    let idx = match HybridBlock::of(&si.gr[gr][ch]) {
                        HybridBlock::Long(0) => 0,
                        HybridBlock::Long(1) => 1,
                        HybridBlock::Long(_) => 2,
                        HybridBlock::Short => 3,
                        HybridBlock::Mixed => 4,
                        HybridBlock::MixedLong(_) => 5,
                    };
                    t.blocks[idx] += 1;
                    for (sb, row) in sbs[ch].iter().enumerate() {
                        for (k, &v) in row.iter().enumerate() {
                            assert!(
                                v.is_finite(),
                                "{}: gr {gr} ch {ch} sb {sb} t {k}",
                                path.display()
                            );
                            t.max_abs = t.max_abs.max(v.abs());
                        }
                    }
                }
            }
        }
        t.files += 1;
        t.lsf_files += usize::from(lsf);
    }
    println!("{t:?}");
    assert!(t.files > 0, "no .mp3 files in {}", dir.display());
}
