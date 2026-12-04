//! D-13, D-14: every feature build of the decoder gives the same events and the same PCM,
//! bit for bit — `alloc` on/off (heap or fixed buffers) × `huffman-lut` on/off (lookup
//! tables or bit-by-bit trees).
//!
//! One process holds only one build, so builds are compared through digests. Every test
//! here feeds the decoder with [`Decoder::push_some`], which exists in all builds, and
//! digests the whole event stream (formats, tags, every PCM event with its sample numbers,
//! flags and sample bits, the end event):
//!
//! - **Always**: hand-built silent streams against constants in this file.
//! - **ISO vectors** (`SORI_VECTOR_DIR`, else `<repo>/refs/mp3_vectors`): every `.bit` of
//!   the D-0043 set against the committed `tests/data/d13-vectors.digest`, and damaged
//!   copies of each (bit flips, zeroed and repeated ranges, truncation — the decoder's
//!   error paths) against `tests/data/d14-vectors-damaged.digest`. Both files were written
//!   by the reference build — `alloc`, trees: `--no-default-features --features alloc` with
//!   `SORI_D13_WRITE_GOLDEN=1`.
//! - **Fixtures** (`SORI_FIXTURE_DIR`, the T-02 and T-08 sets — generated files, so no
//!   committed digests), intact and damaged: with `SORI_D13_DIGESTS=<file>` the first
//!   build to run writes its digests to that file and every later build compares against
//!   it. `tests/noalloc-identity.sh` runs the four builds in turn.
//!
//! In builds with `alloc` each intact stream is also decoded with `decode_all` (the path
//! every other test uses) and must give the same PCM and flags as the `push_some` path, so
//! the digests stand for the PCM all other tests check.
//!
//! Each intact stream is decoded with [`Trim::Gapless`] and [`Trim::Raw`], pushed whole
//! and in pieces of 1, 7, 413 and 4096 bytes, and pulled through [`PullDecoder`].
//!
//! Also here: `memory_table` prints `size_of::<Decoder>()` and the input buffer sizes of
//! the build under test, and the ignored `speed` test measures decode speed.

#![allow(clippy::cast_precision_loss)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use sori_mp3_dec::stream::{Decoder, DecoderOptions, Event, PullDecoder, Trim};

/// FNV-1a, 64 bit.
struct Digest(u64);

impl Digest {
    const fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn bytes(&mut self, b: &[u8]) {
        for &x in b {
            self.0 = (self.0 ^ u64::from(x)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }

    fn event(&mut self, ev: &Event<'_>) {
        match ev {
            Event::Format(f) => {
                self.bytes(b"F");
                self.bytes(format!("{f:?}").as_bytes());
            }
            Event::Tag(t) => {
                self.bytes(b"T");
                self.bytes(format!("{t:?}").as_bytes());
            }
            Event::Pcm(a) => {
                self.bytes(b"P");
                self.u64(a.frames as u64);
                self.u64(u64::from(a.channels));
                self.u64(a.first_sample);
                self.u64(a.source_frame);
                self.u64(a.byte_offset);
                self.bytes(format!("{:?}", a.flags).as_bytes());
                for s in a.pcm {
                    self.bytes(&s.to_bits().to_le_bytes());
                }
            }
            Event::End {
                audio_frames,
                junk_bytes,
            } => {
                self.bytes(b"E");
                self.u64(*audio_frames);
                self.u64(*junk_bytes);
            }
        }
    }
}

/// What one decode of a stream gave: digest of all events and the PCM sample count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Outcome {
    digest: u64,
    samples: u64,
}

fn drain(dec: &mut Decoder, d: &mut Digest, samples: &mut u64) {
    while let Some(ev) = dec.next_event() {
        if let Event::Pcm(a) = &ev {
            *samples += a.pcm.len() as u64;
        }
        d.event(&ev);
    }
}

/// Decode `data` pushed in pieces of `chunk` bytes through `push_some`.
fn decode_push(data: &[u8], chunk: usize, opts: DecoderOptions) -> Outcome {
    let mut dec = Decoder::new(opts);
    let mut d = Digest::new();
    let mut samples = 0;
    for mut piece in data.chunks(chunk.max(1)) {
        let mut stalled = 0;
        while !piece.is_empty() {
            let n = dec.push_some(piece).unwrap();
            piece = &piece[n..];
            drain(&mut dec, &mut d, &mut samples);
            stalled = if n == 0 { stalled + 1 } else { 0 };
            assert!(stalled < 2, "push_some made no progress after a drain");
        }
    }
    dec.finish();
    drain(&mut dec, &mut d, &mut samples);
    assert!(!dec.misused());
    Outcome {
        digest: d.0,
        samples,
    }
}

fn decode_pull(data: &[u8], opts: DecoderOptions) -> Outcome {
    let mut pull = PullDecoder::new(data, opts);
    let mut d = Digest::new();
    let mut samples = 0;
    while let Ok(Some(ev)) = pull.next_event() {
        if let Event::Pcm(a) = &ev {
            samples += a.pcm.len() as u64;
        }
        d.event(&ev);
    }
    Outcome {
        digest: d.0,
        samples,
    }
}

const fn opts(trim: Trim) -> DecoderOptions {
    DecoderOptions {
        trim,
        output_channels: None,
    }
}

/// Decode `data` every way (splits, pull) and check they agree; in the default build also
/// against `decode_all`. Returns the `(gapless, raw)` outcomes.
fn outcomes(name: &str, data: &[u8]) -> (Outcome, Outcome) {
    let mut both = [Outcome {
        digest: 0,
        samples: 0,
    }; 2];
    for (slot, trim) in both.iter_mut().zip([Trim::Gapless, Trim::Raw]) {
        let o = opts(trim);
        let whole = decode_push(data, data.len(), o);
        for chunk in [1, 7, 413, 4096] {
            // One byte at a time is slow on big files; the other splits cover those.
            if chunk == 1 && data.len() > 300_000 {
                continue;
            }
            assert_eq!(
                decode_push(data, chunk, o),
                whole,
                "{name} {trim:?}: pieces of {chunk}"
            );
        }
        assert_eq!(decode_pull(data, o), whole, "{name} {trim:?}: pull");
        #[cfg(feature = "alloc")]
        same_as_decode_all(name, data, o);
        *slot = whole;
    }
    (both[0], both[1])
}

/// Default build: the `push_some` path gives the PCM and flags of `decode_all`.
#[cfg(feature = "alloc")]
fn same_as_decode_all(name: &str, data: &[u8], o: DecoderOptions) {
    let all = sori_mp3_dec::stream::decode_all(data, o);
    let mut dec = Decoder::new(o);
    let mut pcm: Vec<u32> = Vec::with_capacity(all.pcm.len());
    let mut flags = Vec::new();
    let mut rest = data;
    loop {
        if rest.is_empty() {
            dec.finish();
        } else {
            let n = dec.push_some(&rest[..rest.len().min(1000)]).unwrap();
            rest = &rest[n..];
        }
        let mut ended = false;
        while let Some(ev) = dec.next_event() {
            match ev {
                Event::Pcm(a) => {
                    pcm.extend(a.pcm.iter().map(|s| s.to_bits()));
                    flags.push((a.frames, a.flags));
                }
                Event::End { .. } => ended = true,
                _ => {}
            }
        }
        if ended {
            break;
        }
    }
    let want: Vec<u32> = all.pcm.iter().map(|s| s.to_bits()).collect();
    assert!(
        pcm == want,
        "{name} {:?}: PCM differs from decode_all",
        o.trim
    );
    assert!(flags == all.flags, "{name} {:?}: flags differ", o.trim);
}

fn silent_stream(word: u32, len: usize, n: usize) -> Vec<u8> {
    let mut v = Vec::new();
    for _ in 0..n {
        let mut f = vec![0u8; len];
        f[..4].copy_from_slice(&word.to_be_bytes());
        v.extend(f);
    }
    v
}

/// Hand-built streams: silent frames (zero side info and main data) with tags and junk.
fn hand_built() -> Vec<(&'static str, Vec<u8>)> {
    let mut mixed = b"ID3\x04\x00\x00\x00\x00\x00\x14".to_vec();
    mixed.extend([0u8; 20]);
    mixed.extend(silent_stream(0xFFFB_9064, 417, 12)); // MPEG-1 joint stereo 128 kbps
    mixed.extend([0x12, 0xFF, 0xFB, 0x90, 0x64, 0x00, 0x55, 0xAA, 0xFF]); // junk: lost sync
    mixed.extend(silent_stream(0xFFFB_90C4, 417, 12)); // mono: channel count changes
    mixed.extend(silent_stream(0xFFF3_80C4, 208, 12)); // MPEG-2 22.05 kHz: new segment
    mixed.extend([1, 2, 3]); // truncated tail
    vec![
        ("mono 128k", silent_stream(0xFFFB_90C4, 417, 60)),
        ("joint 128k", silent_stream(0xFFFB_9064, 417, 60)),
        ("lsf 64k", silent_stream(0xFFF3_80C4, 208, 60)),
        ("mixed", mixed),
    ]
}

/// `(name, digest, samples)` of the hand-built streams, from the default build.
const HAND_BUILT: &[(&str, u64, u64)] = &[
    ("mono 128k", 0xd2df_512a_98c1_8cf3, 69_120),
    ("joint 128k", 0x9915_bc5f_4840_d62a, 138_240),
    ("lsf 64k", 0x315d_3ccb_7e7e_f8ee, 34_560),
    ("mixed", 0x2319_0364_d059_4a8d, 62_208),
];

#[test]
fn hand_built_streams_match_default_build() {
    let mut got = Vec::new();
    for (name, data) in &hand_built() {
        let (g, r) = outcomes(name, data);
        // No LAME tag in these streams: nothing is trimmed, so both trims agree.
        assert_eq!(g, r, "{name}");
        println!("    (\"{name}\", {:#018x}, {}),", g.digest, g.samples);
        got.push((*name, g.digest, g.samples));
    }
    assert_eq!(got, HAND_BUILT);
}

fn files_with_ext(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == ext))
        .collect();
    v.sort();
    v
}

fn file_name(p: &Path) -> String {
    p.file_name().unwrap().to_string_lossy().into_owned()
}

/// xorshift64 for the damage patterns (fixed seeds: the same damage in every build).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// Uniform-ish in `0..n` (`n > 0`).
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % (n as u64)).unwrap_or(0)
    }
}

/// Damaged copies of a stream per source file.
const DAMAGED_COPIES: u64 = 12;

/// Copy `k` of `data` with damage of kind `k % 6`: single bit flips (few or many), a
/// zeroed range, a range overwritten with `0xFF`, a repeated range, or a truncated tail.
fn damaged(data: &[u8], name: &str, k: u64) -> Vec<u8> {
    let mut seed = 0x0D14_5EED_0000_0000 ^ k;
    for b in name.bytes() {
        seed = (seed ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut rng = Rng(seed | 1);
    let mut d = data.to_vec();
    if d.is_empty() {
        return d;
    }
    let n = d.len();
    match k % 6 {
        0 | 1 => {
            let flips = if k % 6 == 0 {
                1 + n / 2000
            } else {
                4 + n / 200
            };
            for _ in 0..flips {
                let i = rng.below(n);
                d[i] ^= 1 << rng.below(8);
            }
        }
        2 | 3 => {
            let start = rng.below(n);
            let len = (1 + rng.below(300)).min(n - start);
            let fill = if k % 6 == 2 { 0 } else { 0xFF };
            d[start..start + len].fill(fill);
        }
        4 => {
            let start = rng.below(n);
            let len = (1 + rng.below(600)).min(n - start);
            let piece = d[start..start + len].to_vec();
            let at = rng.below(n);
            d.splice(at..at, piece);
        }
        _ => d.truncate(rng.below(n)),
    }
    d
}

/// One digest over the damaged copies of each file: `name digest samples` lines.
fn damaged_lines(paths: &[PathBuf]) -> String {
    let mut out = String::new();
    for p in paths {
        let name = file_name(p);
        let data = std::fs::read(p).unwrap();
        let mut all = Digest::new();
        let mut samples = 0;
        for k in 0..DAMAGED_COPIES {
            let d = damaged(&data, &name, k);
            // Raw (every frame output) and gapless in turn; two splits must agree.
            let trim = if k % 2 == 0 { Trim::Raw } else { Trim::Gapless };
            let o = decode_push(&d, d.len(), opts(trim));
            assert_eq!(decode_push(&d, 997, opts(trim)), o, "{name} damaged #{k}");
            all.u64(o.digest);
            samples += o.samples;
        }
        writeln!(out, "{name} {:016x} {samples}", all.0).unwrap();
    }
    out
}

fn digest_lines(paths: &[PathBuf]) -> String {
    let mut out = String::new();
    for p in paths {
        let name = file_name(p);
        let data = std::fs::read(p).unwrap();
        let (g, r) = outcomes(&name, &data);
        writeln!(
            out,
            "{name} {:016x} {} {:016x} {}",
            g.digest, g.samples, r.digest, r.samples
        )
        .unwrap();
    }
    out
}

fn parse_lines(text: &str) -> BTreeMap<&str, &str> {
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| l.split_once(' '))
        .collect()
}

/// Compare freshly computed digest lines with stored ones, file by file.
fn compare(got: &str, want: &str, what: &str) {
    let got = parse_lines(got);
    let want = parse_lines(want);
    let mut bad = Vec::new();
    for (name, g) in &got {
        match want.get(name) {
            Some(w) if w == g => {}
            Some(w) => bad.push(format!("{name}: got {g}, default build {w}")),
            None => bad.push(format!("{name}: no digest from the default build")),
        }
    }
    for name in want.keys() {
        if !got.contains_key(name) {
            bad.push(format!("{name}: file missing here"));
        }
    }
    assert!(bad.is_empty(), "{what}:\n{}", bad.join("\n"));
    println!("{what}: {} streams identical", got.len());
}

#[test]
fn iso_vectors_match_default_build() {
    let dir = std::env::var_os("SORI_VECTOR_DIR").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../refs/mp3_vectors"),
        PathBuf::from,
    );
    if !dir.is_dir() {
        println!("refs/mp3_vectors (SORI_VECTOR_DIR) not found — skipped");
        return;
    }
    let data_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let golden = data_dir.join("d13-vectors.digest");
    let golden_damaged = data_dir.join("d14-vectors-damaged.digest");
    let files = files_with_ext(&dir, "bit");
    let got = digest_lines(&files);
    let got_damaged = damaged_lines(&files);
    if std::env::var_os("SORI_D13_WRITE_GOLDEN").is_some() {
        // The reference build: heap buffers and decoding trees.
        let features = [cfg!(feature = "alloc"), cfg!(feature = "huffman-lut")];
        assert_eq!(
            features,
            [true, false],
            "write the golden digests with --no-default-features --features alloc"
        );
        let head = "# D-13: event/PCM digests of the D-0043 vector set from the reference \
                    build (alloc, trees).\n# name, gapless digest, samples, raw digest, \
                    samples. Written by tests/noalloc_identity.rs\n# with \
                    SORI_D13_WRITE_GOLDEN=1.\n";
        std::fs::write(&golden, format!("{head}{got}")).unwrap();
        let head = "# D-14: digests of 12 damaged copies of each D-0043 vector from the \
                    reference build (alloc, trees).\n# name, digest, samples. Written by \
                    tests/noalloc_identity.rs with SORI_D13_WRITE_GOLDEN=1.\n";
        std::fs::write(&golden_damaged, format!("{head}{got_damaged}")).unwrap();
        println!(
            "wrote {} and {}",
            golden.display(),
            golden_damaged.display()
        );
        return;
    }
    let want = std::fs::read_to_string(&golden).expect("tests/data/d13-vectors.digest");
    compare(&got, &want, "ISO vectors");
    let want =
        std::fs::read_to_string(&golden_damaged).expect("tests/data/d14-vectors-damaged.digest");
    compare(&got_damaged, &want, "ISO vectors, damaged");
}

#[test]
fn fixtures_match_default_build() {
    let Some(dir) = std::env::var_os("SORI_FIXTURE_DIR").map(PathBuf::from) else {
        println!("SORI_FIXTURE_DIR not set — skipped");
        return;
    };
    let files = files_with_ext(&dir, "mp3");
    assert!(!files.is_empty(), "no .mp3 in {}", dir.display());
    // Intact lines are `name …`, damaged ones `name#damaged …`: one file holds both.
    let mut got = digest_lines(&files);
    for line in damaged_lines(&files).lines() {
        let (name, rest) = line.split_once(' ').unwrap();
        writeln!(got, "{name}#damaged {rest}").unwrap();
    }
    let Some(file) = std::env::var_os("SORI_D13_DIGESTS").map(PathBuf::from) else {
        println!(
            "{} fixtures decoded, intact and damaged (all splits agree); \
             SORI_D13_DIGESTS not set — no cross-build comparison",
            files.len()
        );
        return;
    };
    // The first build to run writes the digests; every later build must reproduce them.
    if file.exists() {
        let want = std::fs::read_to_string(&file).unwrap();
        compare(&got, &want, "fixtures (intact + damaged)");
    } else {
        std::fs::write(&file, &got).unwrap();
        println!("wrote {} ({} lines)", file.display(), got.lines().count());
    }
}

/// Memory of the build under test (task D-13 memory table).
#[test]
fn memory_table() {
    let build = format!(
        "{}, {}",
        if cfg!(feature = "alloc") {
            "alloc"
        } else {
            "no alloc"
        },
        if cfg!(feature = "huffman-lut") {
            "lookup tables"
        } else {
            "trees"
        }
    );
    let dec = std::mem::size_of::<Decoder>();
    println!("build: {build}");
    println!("size_of::<Decoder>() = {dec} B");
    println!(
        "size_of::<PullDecoder<&[u8]>>() = {} B",
        std::mem::size_of::<PullDecoder<&[u8]>>()
    );
    println!(
        "size_of::<FrameSync>() = {} B (SYNC_CAPACITY {})",
        std::mem::size_of::<sori_mp3_dec::info::FrameSync>(),
        sori_mp3_core::sync::SYNC_CAPACITY
    );
    // State inside the decoder; since D-16 that includes the work areas of one frame,
    // which used to be stack temporaries.
    println!(
        "state: BitReservoir {} B, HybridState {} B, SynthState {} B",
        std::mem::size_of::<sori_mp3_dec::reservoir::BitReservoir>(),
        std::mem::size_of::<sori_mp3_dec::hybrid::HybridState>(),
        std::mem::size_of::<sori_mp3_dec::synth::SynthState>()
    );
    println!(
        "work areas (in the decoder): FrameMainData {} B, GranuleSpectrum {} B, \
         2 × SubbandSamples {} B; frame PCM 2 × 2 × 576 samples {} B",
        std::mem::size_of::<sori_mp3_dec::granule::FrameMainData>(),
        std::mem::size_of::<sori_mp3_dec::spectrum::GranuleSpectrum>(),
        2 * std::mem::size_of::<sori_mp3_dec::hybrid::SubbandSamples>(),
        2 * 2 * 576 * std::mem::size_of::<f32>()
    );
    if cfg!(feature = "alloc") {
        // The buffers are on the heap: the value itself stays small.
        assert!(dec < 32 * 1024, "{dec}");
    } else {
        // Everything inside: must fit an MCU with 256 KB of RAM with a wide margin.
        assert!(dec < 88 * 1024, "{dec}");
    }
}

/// Decode speed through `push_some` (same harness in both builds). Run in release:
///
/// ```text
/// SORI_FIXTURE_DIR=target/huff-fixtures cargo test --release -p sori-mp3-dec \
///   [--no-default-features] --test noalloc_identity -- --ignored --nocapture speed
/// ```
#[test]
#[ignore = "speed measurement; run explicitly in release"]
fn speed() {
    let Some(dir) = std::env::var_os("SORI_FIXTURE_DIR").map(PathBuf::from) else {
        println!("SORI_FIXTURE_DIR not set — skipped");
        return;
    };
    let mut total_audio = 0.0;
    let mut total_best = 0.0;
    for p in files_with_ext(&dir, "mp3") {
        let name = file_name(&p);
        if !name.contains("-44100-") || name.contains("-mono-") {
            continue;
        }
        let data = std::fs::read(&p).unwrap();
        let mut best = f64::INFINITY;
        let mut samples = 0;
        for _ in 0..30 {
            let t = std::time::Instant::now();
            let mut dec = Decoder::new(opts(Trim::Raw));
            let mut rest = &data[..];
            samples = 0u64;
            let mut sum = 0.0f32;
            loop {
                if rest.is_empty() {
                    dec.finish();
                } else {
                    let n = dec.push_some(&rest[..rest.len().min(4096)]).unwrap();
                    rest = &rest[n..];
                }
                let mut ended = false;
                while let Some(ev) = dec.next_event() {
                    match ev {
                        Event::Pcm(a) => {
                            samples += a.frames as u64;
                            sum += a.pcm[0];
                        }
                        Event::End { .. } => ended = true,
                        _ => {}
                    }
                }
                if ended {
                    break;
                }
            }
            std::hint::black_box(sum);
            best = best.min(t.elapsed().as_secs_f64());
        }
        total_audio += samples as f64 / 44100.0;
        total_best += best;
    }
    println!(
        "{:.1} s of 44.1 kHz stereo in {:.2} ms → {:.0}× real time",
        total_audio,
        total_best * 1e3,
        total_audio / total_best
    );
}

/// Decoder for [`stack_probe`], kept off the probed stack: a `static` in the heap-free
/// build (`Decoder::new` is `const` there), a box otherwise.
#[cfg(not(feature = "alloc"))]
static PROBE_DECODER: std::sync::Mutex<Decoder> =
    std::sync::Mutex::new(Decoder::new(DecoderOptions {
        trim: Trim::Gapless,
        output_channels: None,
    }));

/// Decode with a small thread stack (task D-13 memory table: how deep does decoding go).
/// `SORI_STACK_KB` is the thread's stack size; the process dies with a stack overflow when
/// it is too small, so the smallest size that passes bounds the decoder's stack use (plus
/// the thread's own start-up frames) on this target. `SORI_STACK_FILTER`: substring of the
/// fixture names to decode (default: all of `SORI_FIXTURE_DIR`).
// Not with `inspect`: its spectrum hook (a boxed closure) makes the decoder `!Send`, and
// this test moves one into a thread.
#[cfg(not(feature = "inspect"))]
#[test]
#[ignore = "stack measurement; run explicitly in release with SORI_STACK_KB"]
fn stack_probe() {
    let (Some(dir), Some(kb)) = (
        std::env::var_os("SORI_FIXTURE_DIR").map(PathBuf::from),
        std::env::var("SORI_STACK_KB")
            .ok()
            .and_then(|s| s.parse::<usize>().ok()),
    ) else {
        println!("SORI_FIXTURE_DIR / SORI_STACK_KB not set — skipped");
        return;
    };
    let filter = std::env::var("SORI_STACK_FILTER").unwrap_or_default();
    let files: Vec<Vec<u8>> = files_with_ext(&dir, "mp3")
        .iter()
        .filter(|p| file_name(p).contains(&filter))
        .map(|p| std::fs::read(p).unwrap())
        .collect();
    assert!(!files.is_empty(), "no fixture matches {filter:?}");
    #[cfg(feature = "alloc")]
    let mut boxed = Box::new(Decoder::new(opts(Trim::Gapless)));
    let frames = std::thread::Builder::new()
        .stack_size(kb * 1024)
        .spawn(move || {
            #[cfg(not(feature = "alloc"))]
            let mut guard = PROBE_DECODER.lock().unwrap();
            #[cfg(not(feature = "alloc"))]
            let dec: &mut Decoder = &mut guard;
            #[cfg(feature = "alloc")]
            let dec: &mut Decoder = &mut boxed;
            let mut frames = 0u64;
            for data in &files {
                dec.seek(
                    0,
                    sori_mp3_dec::SeekTarget::Sample {
                        frame: 0,
                        sample: 0,
                    },
                );
                let mut rest = &data[..];
                loop {
                    if rest.is_empty() {
                        dec.finish();
                    } else {
                        let n = dec.push_some(&rest[..rest.len().min(512)]).unwrap();
                        rest = &rest[n..];
                    }
                    let mut ended = false;
                    while let Some(ev) = dec.next_event() {
                        match ev {
                            Event::Pcm(a) => frames += a.frames as u64,
                            Event::End { .. } => ended = true,
                            _ => {}
                        }
                    }
                    if ended {
                        break;
                    }
                }
            }
            frames
        })
        .unwrap()
        .join()
        .unwrap();
    println!("{frames} samples per channel decoded with a {kb} KB stack");
    assert!(frames > 0);
}
