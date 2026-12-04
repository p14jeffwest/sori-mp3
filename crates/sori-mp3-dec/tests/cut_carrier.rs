//! D-10b (DECISIONS D-0087): `CutPolicy::Carrier` cut files checked by decoding them with
//! sori and with ffmpeg.
//!
//! The cut file is `write_info_frame` + `write_carrier_frame` + the planned source bytes.
//! For every source and pseudo-random ranges:
//! - the plan is `exact` (`start_error == 0`, `unclean_lead == 0`);
//! - sori (`Trim::Gapless`): the output is the source decode's `[s_start, s_end)`, bit for bit;
//! - ffmpeg (`-f f32le`, its own gapless trimming from our tag): the output is ffmpeg's
//!   decode of the source over `[s_start, s_end)`, bit for bit — except ranges whose output
//!   starts and ends in one frame of the cut file (`single_frame_span`, ffmpeg 6.1 trimming
//!   quirk, D-0021/D-0026), which are only counted;
//! - when the default plan is exact, the Carrier plan is the same plan (no carrier).
//!
//! Sources: Gopang's case (48 kHz mono low-bitrate VBR sine, LAME V9 and V6 — every range
//! needs a carrier, D-0080), generated with ffmpeg + libmp3lame into a temp dir exactly as
//! `crates/sori-mp3-dec/scripts/make-carrier-fixtures.sh` does, plus every `.mp3` of
//! `SORI_FIXTURE_DIR` when set (e.g. the T-08 grid from `make-huffman-fixtures.sh`).
//! Without ffmpeg the test reports that it was skipped (and fails under `CI`).

// Uses the heap API (`decode_all`, `Decoder::push`, …); the heap-free build is covered by
// `tests/noalloc_identity.rs` (task D-13).
#![cfg(feature = "alloc")]
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap
)]

use std::path::{Path, PathBuf};
use std::process::Command;

use sori_mp3_core::crc::layer3_crc_ok;
use sori_mp3_core::cut::{
    carrier_frame_header, plan_cut, plan_cut_with, write_carrier_frame, CutPlan, CutPolicy,
};
use sori_mp3_core::info::write_info_frame;
use sori_mp3_core::{analyze_stream, FrameHeader, StreamInfo};
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};

fn have_ffmpeg_lame() -> bool {
    Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("libmp3lame"))
}

/// Gopang-like fixtures (same commands as `scripts/make-carrier-fixtures.sh`).
fn gopang_fixtures(dir: &Path) -> Vec<PathBuf> {
    let src = "aevalsrc=exprs='0.5*sin(2*PI*(220+110*sin(2*PI*0.5*t))*t)':\
               sample_rate=48000:duration=8";
    let mut out = Vec::new();
    for q in ["9", "6"] {
        let p = dir.join(format!("gopang-48k-mono-v{q}.mp3"));
        let st = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                src,
            ])
            .args(["-ac", "1", "-c:a", "libmp3lame", "-q:a", q])
            .arg(&p)
            .status()
            .expect("run ffmpeg");
        assert!(st.success(), "ffmpeg encode {}", p.display());
        out.push(p);
    }
    out
}

fn ffmpeg_decode(bytes: &[u8], dir: &Path, name: &str) -> Vec<f32> {
    let inp = dir.join(format!("{name}.mp3"));
    std::fs::write(&inp, bytes).unwrap();
    let o = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-err_detect",
            "crccheck",
            "-i",
        ])
        .arg(&inp)
        .args(["-f", "f32le", "-"])
        .output()
        .expect("run ffmpeg");
    assert!(o.status.success(), "ffmpeg decode {name}");
    o.stdout
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

/// Tag frame + carrier frame + planned source bytes.
fn cut_file(src: &[u8], info: &StreamInfo, plan: &CutPlan) -> Vec<u8> {
    let mut out = vec![0u8; 4096];
    let n = write_info_frame(&info.template, plan, info.vbr, Some(&info.frames), &mut out)
        .expect("tag frame");
    let mut carrier = vec![0u8; 2048];
    let c = write_carrier_frame(&info.template, plan, &info.frames, src, 0, &mut carrier)
        .expect("carrier frame");
    assert_eq!(c > 0, plan.carrier.is_some());
    if c > 0 {
        let h = FrameHeader::parse_bytes(&carrier).unwrap();
        assert_eq!(h.crc_protected, info.template.crc_protected);
        if h.crc_protected {
            assert_eq!(layer3_crc_ok(&h, &carrier[..c]), Some(true));
        }
    }
    out.truncate(n);
    out.extend_from_slice(&carrier[..c]);
    out.extend_from_slice(&src[plan.byte_start as usize..plan.byte_end as usize]);
    out
}

fn bits_eq(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

#[derive(Default, Debug)]
struct Count {
    ranges: usize,
    with_carrier: usize,
    ffmpeg_checked: usize,
    single_frame_span: usize,
    crc_protected: usize,
}

/// Check `n` pseudo-random ranges of `path`. `all_need_carrier`: Gopang's case.
fn check_file(path: &Path, tmp: &Path, n: usize, seed: &mut u64, all_need_carrier: bool) -> Count {
    let mut rnd = |m: u64| {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        *seed % m.max(1)
    };
    let mut cnt = Count::default();
    let src = std::fs::read(path).unwrap();
    let Some(info) = analyze_stream(&src) else {
        return cnt;
    };
    if info.mixed_format || info.frames.len() < 4 {
        return cnt;
    }
    let opts = DecoderOptions {
        trim: Trim::Gapless,
        ..DecoderOptions::default()
    };
    let full = decode_all(&src, opts);
    let ch = usize::from(full.format.unwrap().channels);
    let total = (full.pcm.len() / ch) as u64;
    assert_eq!(total, info.total_samples(), "{}", path.display());
    let ff_full = ffmpeg_decode(&src, tmp, "src");
    // ffmpeg and sori agree on the source length (gapless, LAME tag); otherwise the ffmpeg
    // comparison below is meaningless for this file.
    let ff_ok = ff_full.len() == full.pcm.len();
    let spf = info.samples_per_frame();
    for i in 0..n {
        let a = rnd(total);
        // Mostly ranges longer than one frame (ffmpeg quirk), some short ones.
        let len = if i % 5 == 0 {
            1 + rnd(1500)
        } else {
            1 + rnd(total / 3)
        };
        let b = (a + len).min(total);
        let plan = plan_cut_with(
            &info.frames,
            spf,
            info.tag.as_ref(),
            a..b,
            CutPolicy::Carrier,
        )
        .unwrap_or_else(|e| panic!("{} {a}..{b}: {e}", path.display()));
        let ctx = format!("{} {a}..{b} {plan:?}", path.display());
        assert!(
            plan.exact && plan.start_error == 0 && plan.unclean_lead == 0,
            "{ctx}"
        );
        let early = plan_cut(&info.frames, spf, info.tag.as_ref(), a..b).unwrap();
        if early.exact {
            assert_eq!(plan, early, "{ctx}");
        } else {
            assert!(plan.carrier.is_some(), "{ctx}");
        }
        if all_need_carrier {
            assert!(plan.carrier.is_some(), "{ctx}");
        }
        cnt.ranges += 1;
        cnt.with_carrier += usize::from(plan.carrier.is_some());
        cnt.crc_protected += usize::from(info.template.crc_protected && plan.carrier.is_some());
        let bytes = cut_file(&src, &info, &plan);
        if let (Some(c), Some(_)) = (plan.carrier, std::env::var_os("SORI_CUT_VERBOSE")) {
            let (h, len) = carrier_frame_header(&info.template, c.bytes).unwrap();
            println!(
                "carrier {} bytes: {} kbps, {len} B frame, {} slots",
                c.bytes,
                h.bitrate_kbps().unwrap_or(0),
                len - h.main_data_offset()
            );
        }
        // The cut file analyses as planned: tag counts, frame count, delay/padding.
        let back = analyze_stream(&bytes).expect("cut file analyses");
        assert_eq!(back.frames.len() as u32, plan.output_frames(), "{ctx}");
        assert_eq!(back.total_samples(), b - a, "{ctx}");
        let tag = back.tag.expect("tag");
        assert_eq!(tag.frames, Some(plan.output_frames()), "{ctx}");
        assert_eq!(tag.bytes, Some(bytes.len() as u32), "{ctx}");
        assert!(tag.lame.is_some_and(|l| l.crc_ok), "{ctx}");
        // sori.
        let out = decode_all(&bytes, opts);
        let want = &full.pcm[a as usize * ch..b as usize * ch];
        assert!(bits_eq(&out.pcm, want), "sori: {ctx}");
        // ffmpeg.
        if ff_ok {
            let got = ffmpeg_decode(&bytes, tmp, "cut");
            let want = &ff_full[a as usize * ch..b as usize * ch];
            if plan.single_frame_span {
                cnt.single_frame_span += 1;
            } else {
                assert!(
                    bits_eq(&got, want),
                    "ffmpeg: {ctx}: got {} want {}",
                    got.len(),
                    want.len()
                );
                cnt.ffmpeg_checked += 1;
            }
        }
    }
    cnt
}

#[test]
fn carrier_cuts_decode_exactly() {
    if !have_ffmpeg_lame() {
        assert!(
            std::env::var_os("CI").is_none(),
            "ffmpeg with libmp3lame is required in CI"
        );
        println!("ffmpeg with libmp3lame not found — skipped");
        return;
    }
    let tmp = std::env::temp_dir().join(format!("sori-d10b-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    for path in gopang_fixtures(&tmp) {
        let c = check_file(&path, &tmp, 40, &mut seed, true);
        println!("{}: {c:?}", path.display());
        assert!(c.ranges == 40 && c.with_carrier == 40, "{c:?}");
        assert!(c.ffmpeg_checked >= 30, "{c:?}");
    }
    if let Some(dir) = std::env::var_os("SORI_FIXTURE_DIR").map(PathBuf::from) {
        let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
            .expect("SORI_FIXTURE_DIR readable")
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "mp3"))
            .collect();
        paths.sort();
        let mut sum = Count::default();
        for path in &paths {
            let c = check_file(path, &tmp, 12, &mut seed, false);
            if std::env::var_os("SORI_CUT_VERBOSE").is_some() {
                println!("{}: {c:?}", path.display());
            }
            sum.ranges += c.ranges;
            sum.with_carrier += c.with_carrier;
            sum.ffmpeg_checked += c.ffmpeg_checked;
            sum.single_frame_span += c.single_frame_span;
            sum.crc_protected += c.crc_protected;
        }
        println!("SORI_FIXTURE_DIR: {} files, {sum:?}", paths.len());
    }
    let _ = std::fs::remove_dir_all(&tmp);
}
