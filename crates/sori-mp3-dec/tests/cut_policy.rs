//! D-10 (DECISIONS D-0076): cut plans checked by decoding the cut file.
//!
//! For every fixture of `SORI_FIXTURE_DIR` (`.mp3`) and pseudo-random ranges, the cut file
//! (`write_info_frame` + the planned bytes) is decoded with `Trim::Gapless` and compared
//! with the source's decode:
//! - `CutPolicy::CleanStart`: the output is exactly the source's samples
//!   `[s_start + start_error, s_end)`, bit for bit (`start_error >= 0`, nothing unclean).
//! - `CutPolicy::EarlyStart`: the output is `[s_start + start_error, s_end)` long and equal
//!   to the source after the first `unclean_lead` samples.
//!
//! The ranges include starts where the early plan is not exact (the 4095 delay limit
//! together with a reservoir preroll), Gopang's case (48 kHz mono VBR). Without
//! `SORI_FIXTURE_DIR` the test only reports that it was skipped; the hand-computed cases
//! are in `sori_mp3_core::cut`.

// Uses the heap API (`decode_all`, `Decoder::push`, …); the heap-free build is covered by
// `tests/noalloc_identity.rs` (task D-13).
#![cfg(feature = "alloc")]
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap
)]

use std::path::PathBuf;

use sori_mp3_core::cut::{plan_cut_with, CutError, CutPlan, CutPolicy};
use sori_mp3_core::info::write_info_frame;
use sori_mp3_core::{analyze_stream, StreamInfo};
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};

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
    Some(paths)
}

fn cut_file(src: &[u8], info: &StreamInfo, plan: &CutPlan) -> Vec<u8> {
    let mut out = vec![0u8; 4096];
    let n = write_info_frame(&info.template, plan, info.vbr, Some(&info.frames), &mut out)
        .expect("tag frame");
    out.truncate(n);
    out.extend_from_slice(&src[plan.byte_start as usize..plan.byte_end as usize]);
    out
}

#[test]
fn cut_files_decode_as_planned() {
    let Some(paths) = fixtures() else { return };
    let opts = DecoderOptions {
        trim: Trim::Gapless,
        ..DecoderOptions::default()
    };
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = |m: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % m.max(1)
    };
    let (mut n_clean, mut n_moved, mut n_none, mut n_early_unclean) = (0, 0, 0, 0);
    for path in &paths {
        let src = std::fs::read(path).unwrap();
        let Some(info) = analyze_stream(&src) else {
            continue;
        };
        if info.mixed_format || info.frames.len() < 4 {
            continue;
        }
        let full = decode_all(&src, opts);
        let ch = usize::from(full.format.unwrap().channels);
        let total = (full.pcm.len() / ch) as u64;
        assert_eq!(total, info.total_samples(), "{}", path.display());
        let spf = info.samples_per_frame();
        for _ in 0..40 {
            let a = rnd(total);
            let b = (a + 1 + rnd(total / 3)).min(total);
            for policy in [CutPolicy::EarlyStart, CutPolicy::CleanStart] {
                let plan = match plan_cut_with(&info.frames, spf, info.tag.as_ref(), a..b, policy) {
                    Ok(p) => p,
                    Err(CutError::NoCleanStart) => {
                        if std::env::var_os("SORI_CUT_VERBOSE").is_some() {
                            println!("no clean start: {} {a}..{b}", path.display());
                        }
                        n_none += 1;
                        continue;
                    }
                    Err(e) => panic!("{}: {a}..{b}: {e}", path.display()),
                };
                let out = decode_all(&cut_file(&src, &info, &plan), opts);
                let start = (a as i64 + i64::from(plan.start_error)) as u64;
                let want = &full.pcm[start as usize * ch..b as usize * ch];
                let ctx = format!("{} {a}..{b} {policy:?} {plan:?}", path.display());
                assert_eq!(out.pcm.len(), want.len(), "{ctx}");
                let skip = plan.unclean_lead as usize * ch;
                let same = out.pcm[skip..]
                    .iter()
                    .zip(&want[skip..])
                    .all(|(x, y)| x.to_bits() == y.to_bits());
                assert!(same, "{ctx}");
                if policy == CutPolicy::CleanStart {
                    assert!(plan.start_error >= 0 && plan.unclean_lead == 0, "{ctx}");
                    n_clean += 1;
                    if plan.start_error > 0 && plan.first_frame > 0 {
                        n_moved += 1;
                    }
                } else if plan.unclean_lead > 0 {
                    n_early_unclean += 1;
                }
            }
        }
    }
    println!(
        "clean plans {n_clean} (moved {n_moved}), no clean start {n_none}, \
         early plans with an unclean lead {n_early_unclean}"
    );
}
