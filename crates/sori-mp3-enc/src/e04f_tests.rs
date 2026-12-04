//! E-04f tests: the injected block sequence (`Overrides::block_sequence`, R-15 §3 ①) — the
//! fix-up into a valid window sequence (11 §4.1), the side info it produces, the gapless
//! round trip, the detector's own sequence re-injected (oracle branch `on`) and push-size
//! independence.

#![allow(
    clippy::manual_assert_eq, // whole streams: no 100 kB byte dumps on failure
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::too_many_lines
)]

extern crate std;

use alloc::format;
use alloc::vec;
use alloc::vec::Vec;
use std::println;

use sori_mp3_core::BlockType;
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};

use crate::blocks::{coded_block_types, fixed_block, fixed_sequence};
use crate::e04_tests::{
    burst, coded_blocks, ffmpeg_decode, music_with_clicks, valid_sequence, Rng, FORCED,
};
use crate::encoder::CODEC_DELAY;
use crate::stream::{encode_to_vec, Encoder, EncoderConfig, InfoTagMode};

use BlockType::{Normal as N, Short as S, Start as A, Stop as P};

/// Interleave a mono signal into `nch` channels (the second one a delayed, scaled copy).
fn channels(mono: &[f32], nch: u8) -> Vec<f32> {
    if nch == 1 {
        return mono.to_vec();
    }
    let n = mono.len();
    mono.iter()
        .enumerate()
        .flat_map(|(i, &v)| [v, 0.7 * mono[(i + 211) % n]])
        .collect()
}

/// Music with clicks plus castanet-like bursts (so the detector picks SHORT blocks).
fn attacks(n: usize, fs: u32, seed: u64) -> Vec<f32> {
    let mut x = music_with_clicks(n, fs, seed);
    for k in 0..10 {
        burst(&mut x, fs as usize / 9 + k * fs as usize / 6, 0.9, fs);
    }
    x
}

/// Leak a sequence for `Overrides::block_sequence` (`'static`, test only).
fn leak(v: Vec<BlockType>) -> &'static [BlockType] {
    Vec::leak(v)
}

fn forced_cfg(fs: u32, nch: u8, kbps: u16, seq: &'static [BlockType]) -> EncoderConfig {
    let mut cfg = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
    cfg.overrides.block_sequence = Some(seq);
    cfg
}

/// The fix-up table of `fixed_block` on hand-made cases, and on 10⁵ random sequences of
/// all four types: the result is valid (06 E10), keeps every `Short`, changes nothing that
/// is already valid, and is idempotent.
#[test]
fn fix_up_rule() {
    let cases: [(&[BlockType], &[BlockType]); 9] = [
        (&[], &[]),
        (&[N, N, S, N, N], &[N, A, S, P, N]),
        (&[S, N], &[S, P]),
        (&[S], &[S, P]),
        (&[N, S, N, S, N], &[A, S, S, S, P]),
        (&[N, S, N, N, S], &[A, S, P, A, S, P]),
        // Start/Stop entries are hints only: re-derived from the shorts.
        (&[A, N, P, S, A], &[N, N, A, S, P]),
        (&[P, P, P], &[N, N, N]),
        (&[N, S, S, S], &[A, S, S, S, P]),
    ];
    for (input, want) in cases {
        assert_eq!(fixed_sequence(input), want, "{input:?}");
    }
    let f = fixed_sequence(&FORCED);
    assert_eq!(f[..40], FORCED, "a valid sequence is unchanged");
    assert_eq!(f[40..], [P], "closing Stop after a final Short");
    assert_eq!(fixed_block(&[S], 7), N, "past the end: long");
    let mut rng = Rng(0x0e04_f001);
    let types = [N, S, A, P];
    for _ in 0..100_000 {
        let len = (rng.next() % 24) as usize;
        let seq: Vec<BlockType> = (0..len).map(|_| types[(rng.next() % 4) as usize]).collect();
        let fixed = fixed_sequence(&seq);
        valid_sequence(&fixed).unwrap_or_else(|e| panic!("{seq:?} → {fixed:?}: {e}"));
        for (b, &t) in seq.iter().enumerate() {
            if t == S {
                assert_eq!(fixed[b], S, "{seq:?}: short {b} kept");
            }
        }
        assert_eq!(fixed_sequence(&fixed), fixed, "{seq:?}: idempotent");
        if valid_sequence(&seq).is_ok() && seq.last() != Some(&S) {
            assert_eq!(fixed, seq, "valid input unchanged");
        }
    }
}

/// (a) Only `Normal`/`Short` given: the side info carries the fixed-up sequence (read by our
/// decoder's side-info parser, both channels equal), long after the end; MPEG-1 and LSF,
/// mono and stereo.
#[test]
fn long_short_only_sequence_is_fixed_up_in_the_side_info() {
    for (fs, nch, kbps) in [(44_100u32, 2u8, 128u16), (48_000, 1, 96), (22_050, 2, 64)] {
        let mut rng = Rng(0x0e04_f00a + u64::from(fs));
        let given: Vec<BlockType> = (0..30)
            .map(|_| if rng.next() % 3 == 0 { S } else { N })
            .collect();
        let n = fs as usize; // 1 s: more granules than the sequence
        let pcm = channels(&music_with_clicks(n, fs, 3), nch);
        let mp3 = encode_to_vec(forced_cfg(fs, nch, kbps, leak(given.clone())), &pcm).unwrap();
        let coded = coded_blocks(&mp3);
        let fixed = fixed_sequence(&given);
        assert_eq!(
            &coded[..fixed.len()],
            &fixed[..],
            "{fs} {nch}: fixed-up types"
        );
        assert!(
            coded[fixed.len()..].iter().all(|&t| t == N),
            "{fs}: long after"
        );
        valid_sequence(&coded).unwrap();
        assert_eq!(coded_block_types(&mp3), coded, "public reader agrees");
    }
}

/// (b) The E-04 ⑤ 40-block sequence (already valid) through the public flag: coded as is,
/// our decoder and ffmpeg (when installed) decode N samples gapless.
#[test]
fn valid_sequence_passes_unchanged_gapless() {
    for (fs, nch, kbps) in [(44_100u32, 2u8, 192u16), (32_000, 1, 128), (24_000, 2, 96)] {
        let spf = if fs >= 32_000 { 1152 } else { 576 };
        let frames = FORCED.len() / (spf / 576);
        let n = frames * spf - CODEC_DELAY - 37;
        let pcm = channels(&music_with_clicks(n, fs, u64::from(fs)), nch);
        let mp3 = encode_to_vec(forced_cfg(fs, nch, kbps, &FORCED), &pcm).unwrap();
        assert_eq!(coded_blocks(&mp3), FORCED, "{fs} {nch}");
        let opts = DecoderOptions {
            trim: Trim::Gapless,
            output_channels: None,
        };
        assert_eq!(
            decode_all(&mp3, opts).pcm.len(),
            pcm.len(),
            "{fs}: our decoder"
        );
        match ffmpeg_decode(&mp3, &format!("e04f_valid_{fs}_{nch}.mp3")) {
            Some(y) => assert_eq!(y.len(), pcm.len(), "{fs}: ffmpeg"),
            None => println!("E-04f (b) {fs} Hz: ffmpeg not found, skipped"),
        }
    }
}

/// (c) Oracle branch `on`: the detector's sequence of a block-switching encode, read back
/// with `coded_block_types` and injected, gives the same bytes; (d) any push sizes give the
/// same bytes with an injected sequence.
#[test]
fn detector_sequence_reinjected_is_byte_identical() {
    for (fs, nch, kbps) in [
        (44_100u32, 2u8, 128u16),
        (44_100, 2, 64),
        (48_000, 1, 96),
        (22_050, 2, 64),
    ] {
        let pcm = channels(&attacks(fs as usize * 2, fs, 0x0e04_f00c), nch);
        let mut on = EncoderConfig::cbr(fs, nch, kbps).with_output_rate(crate::RateSelect::Input);
        on.overrides.block_switching = true;
        on.overrides.attack_pre_gate_db = None; // E-04g: the gate predating D-0126
        let a = encode_to_vec(on, &pcm).unwrap();
        let seq = coded_block_types(&a);
        let shorts = seq.iter().filter(|&&t| t == S).count();
        assert!(
            shorts >= 8,
            "{fs} {nch} {kbps}: SHORT blocks in use ({shorts})"
        );
        let cfg = forced_cfg(fs, nch, kbps, leak(seq.clone()));
        let b = encode_to_vec(cfg, &pcm).unwrap();
        assert!(a == b, "{fs} {nch} {kbps}: re-injected sequence differs");
        println!(
            "E-04f (c) {fs} Hz {nch} ch {kbps} kbps: {shorts} SHORT of {} blocks, identical",
            seq.len()
        );
        // (d) three push sizes.
        for piece in [1usize, 577 * usize::from(nch), 4093] {
            let mut c = cfg;
            c.info_tag = InfoTagMode::Placeholder;
            let mut enc = Encoder::new(c).unwrap();
            let mut out = Vec::new();
            for chunk in pcm.chunks(piece) {
                enc.push(chunk).unwrap();
                enc.drain_into(&mut out);
            }
            enc.flush().unwrap();
            enc.drain_into(&mut out);
            let tag = enc.info_frame().unwrap();
            out[..tag.len()].copy_from_slice(tag);
            assert!(out == b, "{fs} {nch} {kbps}: piece {piece}");
        }
    }
}

/// `long_blocks_only` wins over an injected sequence; an empty sequence is all long (the
/// default output).
#[test]
fn precedence() {
    let fs = 44_100;
    let pcm = channels(&attacks(fs as usize, fs, 5), 2);
    let mut long = EncoderConfig::cbr(fs, 2, 128).with_output_rate(crate::RateSelect::Input);
    long.overrides.block_switching = false; // E-04g: the all-long default before D-0126
    let default = encode_to_vec(long, &pcm).unwrap();
    let mut c = forced_cfg(fs, 2, 128, &FORCED);
    c.overrides.long_blocks_only = true;
    assert!(encode_to_vec(c, &pcm).unwrap() == default);
    let empty: &'static [BlockType] = &[];
    assert!(encode_to_vec(forced_cfg(fs, 2, 128, empty), &pcm).unwrap() == default);
    let mut c = forced_cfg(fs, 2, 128, leak(vec![N; 10]));
    c.overrides.block_switching = true;
    assert!(
        encode_to_vec(c, &pcm).unwrap() == default,
        "sequence before switching"
    );
}
