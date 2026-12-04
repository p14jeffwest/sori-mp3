//! D-08: ISO/IEC 11172-4 / 13818-4 Layer III conformance streams, full-accuracy judgement
//! (DECISIONS D-0017) against the reference outputs of the D-0043 vector set.
//!
//! Vectors: `SORI_VECTOR_DIR`, else `<repo>/refs/mp3_vectors` (fetched by
//! `crates/conformance/scripts/fetch-vectors.sh`, never committed — D-0031, D-0043).
//! Without the directory every test here only reports that it was skipped.
//!
//! Reference format: every `.pcm` of the set is 16-bit signed little-endian, channels
//! interleaved, in the channel count of each frame (`he_mode` switches mono ↔ stereo), and
//! clipped to the 16-bit range. Our `f32` output is put in the same format — scaled by
//! 2¹⁵, rounded to nearest (ties to even), clamped to i16 by `core::pcm::f32_to_i16` (D-0057 ③) — and the difference is taken in that format,
//! on the [-1, 1) scale (Δ = (ours − ref)/2¹⁵). Judgement per file (D-0017): RMS(Δ) <
//! 2⁻¹⁵/√12 and max |Δ| ≤ 2⁻¹⁴. The un-rounded `f32` vs reference RMS is printed as well;
//! it is dominated by the reference's own rounding (≈ 2⁻¹⁵/√12, the limit itself), so it
//! cannot decide the test — see the D-08 task result.
//!
//! Alignment is 0 (no delay trimming): the reference is the decoder output as is. Two
//! length rules, per file in [`STANDARD`], each checked exactly:
//! - `lead_undecoded`: leading frames whose main data is not available (`main_data_begin`
//!   reaching before the stream start) produce no output in the reference; ours outputs
//!   them as silence (D-0050 ②), so they are dropped before comparing.
//! - `ref_short_last`: the reference ends one frame early (it lacks the last frame); the
//!   comparison covers the reference length and the extra frame must be exactly the last
//!   frame's samples.

// Uses the heap API (`decode_all`, `Decoder::push`, …); the heap-free build is covered by
// `tests/noalloc_identity.rs` (task D-13).
#![cfg(feature = "alloc")]
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::too_many_lines
)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use sori_mp3_core::requant::Layout;
use sori_mp3_core::sideinfo::BlockType;
use sori_mp3_core::tables::{sfb_table_index, ISO_BIG_VALUE_TABLES};
use sori_mp3_core::{FrameIter, InfoTag, SideInfo, Version};
use sori_mp3_dec::decode::{decode_stream, FrameDecoder};
use sori_mp3_dec::granule::decode_main_data;
use sori_mp3_dec::reservoir::{Assembled, BitReservoir};
use sori_mp3_dec::spectrum::{intensity_bounds, RightChannel};

/// One standard Layer III stream of the set and its length rule.
struct Vector {
    name: &'static str,
    /// Conformance suite: 11172-4 (MPEG-1) or 13818-4 (MPEG-2 LSF).
    suite: &'static str,
    lead_undecoded: bool,
    ref_short_last: bool,
}

const fn v(name: &'static str, suite: &'static str, lead: bool, short_last: bool) -> Vector {
    Vector {
        name,
        suite,
        lead_undecoded: lead,
        ref_short_last: short_last,
    }
}

/// The ISO/IEC 11172-4 and 13818-4 Layer III bitstreams of the set (D-0043).
const STANDARD: &[Vector] = &[
    v("l3-compl", "11172-4", false, false),
    v("l3-he_32khz", "11172-4", false, true),
    v("l3-he_44khz", "11172-4", false, true),
    v("l3-he_48khz", "11172-4", false, true),
    v("l3-he_free", "11172-4", false, true),
    v("l3-he_mode", "11172-4", false, false),
    v("l3-hecommon", "11172-4", false, false),
    v("l3-si", "11172-4", false, true),
    v("l3-si_block", "11172-4", false, true),
    v("l3-si_huff", "11172-4", false, true),
    v("l3-sin1k0db", "11172-4", true, false),
    v("M2L3_bitrate_16_all", "13818-4", false, false),
    v("M2L3_bitrate_22_all", "13818-4", false, false),
    v("M2L3_bitrate_24_all", "13818-4", false, false),
    v("M2L3_compl24", "13818-4", false, false),
    v("M2L3_noise", "13818-4", false, false),
];

/// Other Layer III streams of the set that have a reference output (not part of the
/// pass requirement; reported and judged the same way).
const OTHER: &[Vector] = &[
    v("ILL2_layer3", "13818-4 ILL2", false, false),
    v("l3-test45", "unknown origin", false, false),
    v("l3-test46", "unknown origin", false, false),
];

/// Streams of [`OTHER`] whose difference is known and accepted (D-0057 ②): LSF intensity
/// last band when the band below lies outside the intensity region — D-0041 ① is kept,
/// these non-standard references differ there. Reported, never counted as failures.
const KNOWN_DIFFERENCE: &[&str] = &["l3-test45", "l3-test46"];

fn vector_dir() -> Option<PathBuf> {
    let dir = std::env::var_os("SORI_VECTOR_DIR").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../refs/mp3_vectors"),
        PathBuf::from,
    );
    dir.is_dir().then_some(dir)
}

/// Native-channel decode of a whole stream, frame by frame.
struct Native {
    pcm: Vec<f32>,
    /// `(start sample index, samples, decoded)` of each audio frame in `pcm`.
    frames: Vec<(usize, usize, bool)>,
}

fn decode_native(data: &[u8]) -> Native {
    let mut dec = FrameDecoder::new();
    let mut out = Native {
        pcm: Vec::new(),
        frames: Vec::new(),
    };
    for (n, frame) in FrameIter::new(data).enumerate() {
        if n == 0
            && frame.is_info_tag()
            && InfoTag::parse_with_header(frame.bytes, &frame.header).is_ok()
        {
            continue;
        }
        let start = out.pcm.len();
        let (_, _, decoded) = dec.decode_frame_native(&frame.header, frame.bytes, &mut out.pcm);
        out.frames.push((start, out.pcm.len() - start, decoded));
    }
    out
}

fn read_ref(path: &Path) -> Option<Vec<i16>> {
    let b = std::fs::read(path).ok()?;
    Some(
        b.chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect(),
    )
}

/// Our sample in the reference's 16-bit format: the library's fixed conversion
/// (`core::pcm::f32_to_i16`, ×2¹⁵, nearest with ties to even, clipped; D-0015, D-0057 ③).
fn to_i16(x: f32) -> i16 {
    sori_mp3_core::pcm::f32_to_i16(x)
}

struct Cmp {
    rms: f64,
    max: f64,
    rms_float: f64,
    n: usize,
}

fn compare(ours: &[f32], reference: &[i16]) -> Cmp {
    let n = ours.len().min(reference.len());
    let (mut e2, mut mx, mut f2) = (0.0f64, 0.0f64, 0.0f64);
    for (&x, &r) in ours[..n].iter().zip(&reference[..n]) {
        let d = (f64::from(to_i16(x)) - f64::from(r)) / 32768.0;
        e2 += d * d;
        mx = mx.max(d.abs());
        let df = f64::from(x).clamp(-1.0, 32767.0 / 32768.0) - f64::from(r) / 32768.0;
        f2 += df * df;
    }
    let nn = n.max(1) as f64;
    Cmp {
        rms: (e2 / nn).sqrt(),
        max: mx,
        rms_float: (f2 / nn).sqrt(),
        n,
    }
}

/// Judge one file; `Err` = why it fails.
fn judge(dir: &Path, vec: &Vector) -> Result<String, String> {
    let data = std::fs::read(dir.join(format!("{}.bit", vec.name)))
        .map_err(|e| format!("{}: {e}", vec.name))?;
    let reference = read_ref(&dir.join(format!("{}.pcm", vec.name)))
        .ok_or_else(|| format!("{}: no .pcm", vec.name))?;
    let d = decode_native(&data);
    if d.frames.is_empty() {
        return Err(format!("{}: no audio frames", vec.name));
    }
    if !d.pcm.iter().all(|v| v.is_finite()) {
        return Err(format!("{}: non-finite PCM", vec.name));
    }
    let lead = if vec.lead_undecoded {
        d.frames.iter().take_while(|f| !f.2).count()
    } else {
        0
    };
    let start = d.frames.get(lead).map_or(d.pcm.len(), |f| f.0);
    let ours = &d.pcm[start..];
    let last = d.frames.last().map_or(0, |f| f.1);
    let expect = if vec.ref_short_last {
        ours.len() - last
    } else {
        ours.len()
    };
    let mut why = Vec::new();
    if vec.lead_undecoded && lead == 0 {
        why.push("expected leading frames without main data, found none".to_string());
    }
    if reference.len() != expect {
        why.push(format!(
            "length: ref {} vs ours {} (rule expects {expect})",
            reference.len(),
            ours.len()
        ));
    }
    let c = compare(ours, &reference);
    let rms_limit = 2f64.powi(-15) / 12f64.sqrt();
    let max_limit = 2f64.powi(-14);
    if c.rms.is_nan() || c.rms >= rms_limit {
        why.push(format!("RMS {:.3e} ≥ 2^-15/√12", c.rms));
    }
    if c.max > max_limit {
        why.push(format!("max |Δ| {:.3e} > 2^-14", c.max));
    }
    let row = format!(
        "| {} | {} | {} | {} | {} | {:.3e} | {:.3e} | {:.3e} | {} |",
        vec.name,
        vec.suite,
        d.frames.len(),
        lead,
        c.n,
        c.rms,
        c.max,
        c.rms_float,
        if why.is_empty() { "PASS" } else { "FAIL" }
    );
    if why.is_empty() {
        Ok(row)
    } else {
        println!("{row}");
        Err(format!("{}: {}", vec.name, why.join("; ")))
    }
}

#[test]
fn conformance_layer3_full_accuracy() {
    let Some(dir) = vector_dir() else {
        println!("refs/mp3_vectors (SORI_VECTOR_DIR) not found — skipped");
        return;
    };
    println!(
        "| file | suite | frames | lead dropped | samples compared | RMS(Δ) 16-bit | max |Δ| | RMS f32 vs ref | |"
    );
    println!("|---|---|---|---|---|---|---|---|---|");
    let mut failures = Vec::new();
    for vec in STANDARD {
        match judge(&dir, vec) {
            Ok(row) => println!("{row}"),
            Err(e) => failures.push(e),
        }
    }
    println!("-- other Layer III streams with a reference (not required) --");
    for vec in OTHER {
        match judge(&dir, vec) {
            Ok(row) => println!("{row}"),
            Err(e) if KNOWN_DIFFERENCE.contains(&vec.name) => {
                println!("  known difference (non-standard, D-0057 ②): {e}");
            }
            Err(e) => println!("  not passing: {e}"),
        }
    }
    // Each version must be covered by the required set.
    let has = |v: Version| {
        STANDARD.iter().any(|s| {
            std::fs::read(dir.join(format!("{}.bit", s.name)))
                .ok()
                .and_then(|d| FrameIter::new(&d).next().map(|f| f.header.version == v))
                .unwrap_or(false)
        })
    };
    assert!(has(Version::Mpeg1), "no MPEG-1 stream");
    assert!(has(Version::Mpeg2), "no MPEG-2 LSF stream");
    if !has(Version::Mpeg25) {
        println!("  note: the set has no standard MPEG-2.5 stream with a reference output");
    }
    assert_eq!(failures.len(), 0, "{failures:#?}");
}

/// Per-file counts of the cases behind the interpretation items (D-0045 04 ①③,
/// D-0041 ①③④, LSF intensity, free format, mixed + start/stop).
#[derive(Default)]
struct Usage {
    /// Granule-channels with `block_type` 2 + mixed (D-0045 ① alias boundary sb = 1).
    mixed: usize,
    /// Granule-channels with `block_type` 2 (any): short overlap windows (D-0045 ③).
    short: usize,
    /// Granule-channels with `block_type` 1/3 and `mixed_block_flag` set.
    mixed_start_stop: usize,
    /// Joint-stereo granules (M/S or intensity on) whose channels differ in block kind
    /// (D-0041 ③).
    joint_mismatch: usize,
    /// Intensity granules whose right channel is a mixed block (D-0041 ④).
    is_mixed: usize,
    /// MPEG-1 intensity granules.
    is_mpeg1: usize,
    /// LSF intensity granules.
    is_lsf: usize,
    /// Intensity granules where the last band (long 21 / short 12) is in the intensity
    /// zone (D-0041 ①), and of those, how many have the band below outside the zone.
    last_band: usize,
    last_band_below_outside: usize,
    /// Free-format frames.
    free: usize,
}

const fn kind(gc: &sori_mp3_core::sideinfo::GranuleChannel) -> (u8, bool) {
    if gc.window_switching_flag {
        (gc.block_type.code(), gc.mixed_block_flag)
    } else {
        (0, false)
    }
}

fn usage(data: &[u8]) -> Usage {
    let mut u = Usage::default();
    let mut res = BitReservoir::new();
    for frame in FrameIter::new(data) {
        let h = &frame.header;
        if h.bitrate_index == 0 {
            u.free += 1;
        }
        let Ok(si) = SideInfo::parse_frame(h, frame.bytes) else {
            let _ = res.push_slots_only(h, frame.bytes);
            continue;
        };
        let nch = usize::from(si.channels());
        let ngr = usize::from(si.granules());
        for gr in 0..ngr {
            for ch in 0..nch {
                let gc = &si.gr[gr][ch];
                let (bt, mixed) = kind(gc);
                if bt == 2 {
                    u.short += 1;
                    if mixed {
                        u.mixed += 1;
                    }
                } else if mixed && gc.window_switching_flag {
                    u.mixed_start_stop += 1;
                }
            }
            if nch == 2
                && (h.ms_stereo() || h.intensity_stereo())
                && kind(&si.gr[gr][0]) != kind(&si.gr[gr][1])
            {
                u.joint_mismatch += 1;
            }
            if nch == 2 && h.intensity_stereo() {
                if h.version.is_lsf() {
                    u.is_lsf += 1;
                } else {
                    u.is_mpeg1 += 1;
                }
                if kind(&si.gr[gr][1]) == (BlockType::Short.code(), true) {
                    u.is_mixed += 1;
                }
            }
        }
        let Ok(Assembled::Ready(main)) = res.push(h, frame.bytes, &si) else {
            continue;
        };
        if nch != 2 || !h.intensity_stereo() {
            continue;
        }
        let md = decode_main_data(h, &si, &main, &ISO_BIG_VALUE_TABLES);
        for gr in 0..ngr {
            let g = &md.granules[gr][1];
            let layout = Layout::of(&si.gr[gr][1], h);
            let right = RightChannel {
                is: &g.is,
                sf: &g.scalefac,
                layout,
            };
            let (bl, bs) = intensity_bounds(&right, sfb_table_index(h));
            let (in_zone, below_out) = match layout {
                Layout::Long => (bl <= 21, bl == 21),
                _ => (bs.iter().any(|&b| b <= 12), bs.contains(&12)),
            };
            if in_zone {
                u.last_band += 1;
                if below_out {
                    u.last_band_below_outside += 1;
                }
            }
        }
    }
    u
}

#[test]
fn conformance_interpretation_usage() {
    let Some(dir) = vector_dir() else {
        println!("refs/mp3_vectors (SORI_VECTOR_DIR) not found — skipped");
        return;
    };
    println!(
        "| file | short | mixed | mixed+start/stop | joint mismatch | IS MPEG-1 | IS LSF | IS mixed | last band in IS zone (below outside) | free format frames |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|");
    let mut total: BTreeMap<&str, usize> = BTreeMap::new();
    for vec in STANDARD.iter().chain(OTHER) {
        let Ok(data) = std::fs::read(dir.join(format!("{}.bit", vec.name))) else {
            continue;
        };
        let u = usage(&data);
        println!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} ({}) | {} |",
            vec.name,
            u.short,
            u.mixed,
            u.mixed_start_stop,
            u.joint_mismatch,
            u.is_mpeg1,
            u.is_lsf,
            u.is_mixed,
            u.last_band,
            u.last_band_below_outside,
            u.free
        );
        *total.entry("mixed").or_default() += u.mixed;
        *total.entry("free").or_default() += u.free;
    }
    // The set must exercise the items it is used to confirm.
    assert_ne!(total["mixed"], 0, "no mixed block in the set");
    assert_ne!(total["free"], 0, "no free-format frame in the set");
}

/// Every `.bit` / `.mp3` of the set (Layer I/II, non-standard, damaged, fuzz,
/// performance): decoding never panics and never yields NaN/∞. Layer I/II streams are not
/// decoded (no Layer III frame) — counted and reported (policy: S-07 → D-09).
#[test]
fn conformance_all_streams_no_panic() {
    let Some(dir) = vector_dir() else {
        println!("refs/mp3_vectors (SORI_VECTOR_DIR) not found — skipped");
        return;
    };
    let mut files = Vec::new();
    for sub in ["", "fuzz", "performance"] {
        let Ok(rd) = std::fs::read_dir(dir.join(sub)) else {
            continue;
        };
        files.extend(
            rd.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "bit" || x == "mp3")),
        );
    }
    files.sort();
    let mut bad = Vec::new();
    let mut layer12_with_frames = Vec::new();
    for p in &files {
        let data = std::fs::read(p).unwrap();
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        let d = decode_stream(&data);
        let n = decode_native(&data);
        if !d.pcm.iter().chain(&n.pcm).all(|v| v.is_finite()) {
            bad.push(name.clone());
        }
        let layer12 = name.starts_with("l1-")
            || name.starts_with("l2-")
            || (name.starts_with("ILL") && name != "ILL2_layer3.bit");
        if layer12 && d.frames != 0 {
            layer12_with_frames.push(format!("{name}: {} Layer III frame(s)", d.frames));
        }
    }
    println!("{} streams decoded without panic", files.len());
    for l in &layer12_with_frames {
        println!("  Layer I/II stream yielded Layer III frames: {l}");
    }
    assert_ne!(files.len(), 0);
    assert_eq!(bad.len(), 0, "non-finite PCM: {bad:?}");
}
