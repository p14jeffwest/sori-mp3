//! D-09 (design 07 §3.2, §6, D-0050 ⑤): the public stream API on the real fixture files.
//!
//! - Split independence: every fixture of `SORI_FIXTURE_DIR` (the T-08 set) and a copy
//!   wrapped in tags (`ID3v2` with a body in front, APE + `ID3v1` at the end) give the same
//!   events and bit-identical PCM for pieces of {1, 7, 417, 4096, whole} bytes, pushed and
//!   pulled; the tagged copy gives the same PCM as the original.
//! - Seeking: 100 pseudo-random targets over the fixtures. Starting `preroll_first` frames
//!   early, every sample not flagged `unclean` equals the decode from the start (D-0017
//!   criteria; in practice bit-identical).
//!
//! Without `SORI_FIXTURE_DIR` the tests only report that they were skipped.

// Uses the heap API (`decode_all`, `Decoder::push`, …); the heap-free build is covered by
// `tests/noalloc_identity.rs` (task D-13).
#![cfg(feature = "alloc")]
#![allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]

use std::path::PathBuf;

use sori_mp3_core::cut::{preroll_first, FrameSummary};
use sori_mp3_core::FrameIter;
use sori_mp3_dec::stream::{
    decode_all, Decoder, DecoderOptions, Event, PullDecoder, SeekTarget, Trim,
};

fn fixtures() -> Option<Vec<PathBuf>> {
    let Some(dir) = std::env::var_os("SORI_FIXTURE_DIR").map(PathBuf::from) else {
        println!("SORI_FIXTURE_DIR not set — skipped");
        return None;
    };
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("SORI_FIXTURE_DIR readable")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "mp3"))
        .collect();
    paths.sort();
    assert_ne!(paths.len(), 0, "no .mp3 files in {}", dir.display());
    Some(paths)
}

/// Event log: a compact record of every event (formats, tag delay, batch metadata, end).
#[derive(Debug, PartialEq, Default)]
struct Log {
    events: Vec<String>,
    pcm: Vec<u32>,
}

fn record(ev: &Event<'_>, log: &mut Log) {
    match ev {
        Event::Format(f) => log.events.push(format!("{f:?}")),
        Event::Tag(t) => log
            .events
            .push(format!("tag {:?}", t.lame.map(|l| l.enc_delay))),
        Event::Pcm(a) => {
            log.pcm.extend(a.pcm.iter().map(|v| v.to_bits()));
            log.events.push(format!(
                "pcm {} {} {} {:?}",
                a.first_sample, a.source_frame, a.byte_offset, a.flags
            ));
        }
        Event::End {
            audio_frames,
            junk_bytes,
        } => log.events.push(format!("end {audio_frames} {junk_bytes}")),
    }
}

fn push_log(data: &[u8], opts: DecoderOptions, chunk: usize) -> Log {
    let mut dec = Decoder::new(opts);
    let mut log = Log::default();
    for piece in data.chunks(chunk.max(1)) {
        dec.push(piece).unwrap();
        while let Some(ev) = dec.next_event() {
            record(&ev, &mut log);
        }
    }
    dec.finish();
    while let Some(ev) = dec.next_event() {
        record(&ev, &mut log);
    }
    log
}

fn pull_log(data: &[u8], opts: DecoderOptions) -> Log {
    let mut dec = PullDecoder::new(data, opts);
    let mut log = Log::default();
    while let Some(ev) = dec.next_event().unwrap() {
        record(&ev, &mut log);
    }
    log
}

/// The file with an `ID3v2.4` tag (with a 300-byte body) in front and an `APEv2` tag plus an
/// `ID3v1` tag at the end.
fn wrap_in_tags(data: &[u8]) -> Vec<u8> {
    let mut v = b"ID3\x04\x00\x00\x00\x00\x02\x2C".to_vec(); // syncsafe 300
    v.extend(std::iter::repeat_n(0x41u8, 300));
    v.extend_from_slice(data);
    // APEv2 footer only (no header): items of 16 bytes + 32-byte footer.
    v.extend(std::iter::repeat_n(0x20u8, 16));
    v.extend_from_slice(b"APETAGEX");
    v.extend_from_slice(&2000u32.to_le_bytes());
    v.extend_from_slice(&48u32.to_le_bytes());
    v.extend_from_slice(&1u32.to_le_bytes());
    v.extend_from_slice(&0u32.to_le_bytes());
    v.extend_from_slice(&[0; 8]);
    let mut id3v1 = b"TAG".to_vec();
    id3v1.resize(128, b' ');
    v.extend(id3v1);
    v
}

#[test]
fn fixtures_split_independent() {
    let Some(paths) = fixtures() else { return };
    for path in &paths {
        let data = std::fs::read(path).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let tagged = wrap_in_tags(&data);
        for opts in [
            DecoderOptions::default(),
            DecoderOptions {
                trim: Trim::Raw,
                output_channels: None,
            },
        ] {
            let whole = push_log(&data, opts, data.len());
            assert!(!whole.pcm.is_empty(), "{name}");
            for chunk in [1, 7, 417, 4096] {
                assert!(
                    push_log(&data, opts, chunk).pcm == whole.pcm,
                    "{name} chunk {chunk}"
                );
            }
            assert!(pull_log(&data, opts).pcm == whole.pcm, "{name} pull");
            let t_whole = push_log(&tagged, opts, tagged.len());
            assert!(t_whole.pcm == whole.pcm, "{name}: tags changed the PCM");
            for chunk in [1, 7, 417, 4096] {
                let t = push_log(&tagged, opts, chunk);
                assert_eq!(t.events, t_whole.events, "{name} tagged chunk {chunk}");
                assert!(t.pcm == t_whole.pcm, "{name} tagged chunk {chunk}");
            }
            assert_eq!(pull_log(&tagged, opts), t_whole, "{name} tagged pull");
        }
    }
    println!(
        "{} fixtures × (original, tagged) × 5 splits + pull: identical",
        paths.len()
    );
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

#[test]
fn fixtures_seek_matches_decode_from_start() {
    let Some(paths) = fixtures() else { return };
    let mut rng = Rng(0x5EE4_D09D_09D0_9D09);
    let (mut points, mut unclean_points, mut exact, mut max_unclean) = (0, 0, 0usize, 0usize);
    while points < 100 {
        let path = &paths[usize::try_from(rng.next() % paths.len() as u64).unwrap()];
        let data = std::fs::read(path).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let full = decode_all(&data, DecoderOptions::default());
        let fmt = full.format.unwrap();
        let ch = usize::from(fmt.channels);
        let spf = u64::from(fmt.samples_per_frame);
        let mut frames: Vec<(u64, FrameSummary)> = Vec::new();
        for (n, f) in FrameIter::new(&data).enumerate() {
            if n == 0 && f.is_info_tag() {
                continue;
            }
            frames.push((f.offset as u64, FrameSummary::from(&f)));
        }
        let summaries: Vec<FrameSummary> = frames.iter().map(|f| f.1).collect();
        let d = full
            .tag
            .and_then(|t| t.lame)
            .map_or(0, |l| u64::from(l.enc_delay) + 529);
        let total = (full.pcm.len() / ch) as u64;
        let target = rng.next() % total;
        let r = target + d;
        let k = usize::try_from(r / spf).unwrap();
        let first = preroll_first(&summaries, k, r % spf, spf);

        for (start, preroll) in [(first, true), (k, false)] {
            let (c, bit_exact) = seek_once(&data, &frames, &full.pcm, ch, start, target, &name);
            if preroll {
                assert_eq!(c, 0, "{name} target {target}: unclean after preroll_first");
                exact += usize::from(bit_exact);
            } else if c > 0 {
                unclean_points += 1;
                max_unclean = max_unclean.max(c);
            }
        }
        points += 1;
    }
    println!(
        "seek: {points} points from preroll_first: {exact} bit-exact, none unclean; \
         from the target frame itself: {unclean_points} with an unclean lead \
         (max {max_unclean} samples), clean parts equal"
    );
    assert_eq!(exact, points);
    assert!(
        unclean_points > 0,
        "the no-preroll seeks should show unclean leads"
    );
}

/// Seek to `target` starting at audio frame `start`; returns the samples per channel
/// flagged `unclean` at the start of the output and whether the rest is bit-identical to
/// `full`. Panics if the clean part misses the D-0017 criteria.
fn seek_once(
    data: &[u8],
    frames: &[(u64, FrameSummary)],
    full: &[f32],
    ch: usize,
    start: usize,
    target: u64,
    name: &str,
) -> (usize, bool) {
    let tol_rms = 2f64.powi(-15) / 12f64.sqrt();
    let tol_max = 2f64.powi(-14);
    // The caller has read the stream head (tag frame) before seeking.
    let mut dec = Decoder::new(DecoderOptions::default());
    let head = usize::try_from(frames[0].0).unwrap();
    dec.push(&data[..head + 4]).unwrap();
    while dec.next_event().is_some() {}
    let off = frames[start].0;
    dec.seek(
        off,
        SeekTarget::Sample {
            frame: start as u64,
            sample: target,
        },
    );
    dec.push(&data[usize::try_from(off).unwrap()..]).unwrap();
    dec.finish();
    let mut out = Vec::new();
    let mut first_sample = None;
    let mut clean_from = None;
    while let Some(ev) = dec.next_event() {
        if let Event::Pcm(a) = ev {
            first_sample.get_or_insert(a.first_sample);
            if !a.flags.unclean && clean_from.is_none() {
                clean_from = Some(out.len() / ch);
            }
            assert!(
                !(a.flags.unclean && clean_from.is_some()),
                "{name}: unclean after clean"
            );
            out.extend_from_slice(a.pcm);
        }
    }
    assert_eq!(first_sample, Some(target), "{name} target {target}");
    let t = usize::try_from(target).unwrap() * ch;
    assert_eq!(out.len(), full.len() - t, "{name} target {target}");
    let c = clean_from.unwrap_or(out.len() / ch);
    let ours = &out[c * ch..];
    let refr = &full[t + c * ch..];
    let (mut e2, mut mx) = (0f64, 0f64);
    for (a, b) in ours.iter().zip(refr) {
        let dlt = f64::from(*a) - f64::from(*b);
        e2 += dlt * dlt;
        mx = mx.max(dlt.abs());
    }
    let rms = (e2 / ours.len().max(1) as f64).sqrt();
    assert!(
        rms < tol_rms && mx <= tol_max,
        "{name} target {target} start {start}: rms {rms:e} max {mx:e}"
    );
    (
        c,
        ours.iter()
            .zip(refr)
            .all(|(a, b)| a.to_bits() == b.to_bits()),
    )
}

#[test]
fn ill2_prediction_layer2_false_sync() {
    // D-08: a Layer II stream in which one Layer III frame is found
    // by chance. Design 07 §5: it is an audio frame (a Format, its samples), the rest is
    // junk, and `End` tells the caller how much was junk.
    let dir = std::env::var_os("SORI_VECTOR_DIR").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../refs/mp3_vectors"),
        PathBuf::from,
    );
    let Ok(data) = std::fs::read(dir.join("ILL2_prediction.bit")) else {
        println!("refs/mp3_vectors (SORI_VECTOR_DIR) not found — skipped");
        return;
    };
    let d = decode_all(&data, DecoderOptions::default());
    println!(
        "ILL2_prediction: {} bytes, audio_frames {}, junk_bytes {}, pcm {} samples, flags {:?}",
        data.len(),
        d.audio_frames,
        d.junk_bytes,
        d.pcm.len(),
        d.flags
    );
    // 1152 bytes: one false Layer III frame of 1044 bytes, rejected side info → silence.
    assert!(d.audio_frames <= 1);
    assert!(d.flags.iter().all(|f| f.1.concealed));
    assert!(d.pcm.iter().all(|&v| v == 0.0));
}

#[test]
fn layer3_vectors_crc_check() {
    // D-0016 / D-0053 ⑦: the decoder checks the CRC of protected frames with
    // `core::crc`. Every protected frame of the standard Layer III vectors must pass; the
    // `l3-nonstandard-*` streams (D-0043) are only counted.
    let dir = std::env::var_os("SORI_VECTOR_DIR").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../refs/mp3_vectors"),
        PathBuf::from,
    );
    let Ok(rd) = std::fs::read_dir(&dir) else {
        println!("refs/mp3_vectors (SORI_VECTOR_DIR) not found — skipped");
        return;
    };
    let mut paths: Vec<PathBuf> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension().is_some_and(|x| x == "bit")
                && p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("l3-"))
        })
        .collect();
    paths.sort();
    let (mut protected, mut failed, mut nonstd) = (0usize, 0usize, 0usize);
    for p in &paths {
        let data = std::fs::read(p).unwrap();
        let standard = !p.to_string_lossy().contains("nonstandard");
        for f in FrameIter::new(&data) {
            if let Some(ok) = sori_mp3_core::crc::layer3_crc_ok(&f.header, f.bytes) {
                if !standard {
                    nonstd += usize::from(!ok);
                    continue;
                }
                protected += 1;
                if !ok {
                    failed += 1;
                    println!("{}: CRC mismatch at {}", p.display(), f.offset);
                }
            }
        }
    }
    println!(
        "{} Layer III vectors: {protected} protected frames in the standard ones, {failed} \
         CRC mismatches; nonstandard streams: {nonstd} mismatches (not judged)",
        paths.len()
    );
    assert_eq!(failed, 0);
    assert!(protected > 0);
}
