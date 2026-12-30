//! Task E-83 (D-0437, T-177 Ⓖ — design 17 §10.19–§10.21): VBR V4's default is one-pass G-k
//! (`GK_V4`) + the C68 high-band keep (`V4_EL`) at `L′` −3933. The one-shot paths decide C68
//! on the whole input, the streaming encoder on its first 10 s (`V4_LOOK_S`); other cells
//! keep their bytes.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]

use alloc::vec::Vec;

use crate::elastic::{item_features, FeatAcc, ItemFeat, HOP, N, V4_EL, V4_LOOK_S};
use crate::{
    encode, encode_source, encode_to_vec, encode_with_progress, Encoder, EncoderConfig,
    InfoTagMode, PcmSlice, Quality, RateMode, Settings,
};

const TAU: f32 = core::f32::consts::TAU;

/// Deterministic noise in `[-1, 1)`.
fn lcg(seed: &mut u32) -> f32 {
    *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    (*seed >> 8) as f32 / 8_388_608.0 - 1.0
}

/// One sample per channel of a part kind at `t` s: 0 sparse (1 kHz + a faint 10 kHz — few
/// bands, a wide level spread), 1 dense (one tone per 1/3-octave centre, equal levels),
/// 2 silence.
fn part(kind: u8, t: f32, c: f32, seed: &mut u32) -> f32 {
    match kind {
        0 => 0.3 * (TAU * 1_000.0 * t).sin() + 0.01 * (TAU * (10_000.0 + 50.0 * c) * t).sin(),
        1 => {
            let mut s = 0.0;
            for k in 0..15 {
                let f = 1_000.0 * libm_pow2((k as f32 - 10.0) / 3.0);
                s += 0.045 * (TAU * f * t + k as f32 + c).sin();
            }
            s + 0.002 * lcg(seed)
        }
        _ => 0.0,
    }
}

fn libm_pow2(x: f32) -> f32 {
    sori_mp3_core::fmath::exp10_f32(x * core::f32::consts::LOG10_2)
}

/// Interleaved PCM of `parts` (kind, milliseconds) in order.
fn item(rate: u32, ch: u8, parts: &[(u8, u32)]) -> Vec<f32> {
    let mut out = Vec::new();
    let mut seed = 0x0E83_0001u32;
    let mut i = 0usize;
    for &(kind, ms) in parts {
        let n = (u64::from(rate) * u64::from(ms) / 1000) as usize;
        for _ in 0..n {
            let t = i as f32 / rate as f32;
            for c in 0..ch {
                out.push(part(kind, t, f32::from(c), &mut seed));
            }
            i += 1;
        }
    }
    out
}

fn v4(rate: u32, ch: u8) -> Settings {
    Settings::new(rate, ch, Quality::Vbr(4))
}

/// The streaming encoder with the tag written back, input in pieces of `sizes` (cycled).
fn stream(s: &Settings, pcm: &[f32], sizes: &[usize]) -> Vec<u8> {
    let mut e = Encoder::from_settings_with_tag(s).unwrap();
    let mut out = Vec::new();
    let (mut i, mut k) = (0, 0);
    while i < pcm.len() {
        let j = (i + sizes[k % sizes.len()]).min(pcm.len());
        e.push(&pcm[i..j]).unwrap();
        e.drain_into(&mut out);
        i = j;
        k += 1;
    }
    let fin = e.finish_with_tag(&mut out).unwrap();
    if let Some(tag) = fin.tag {
        out[..tag.len()].copy_from_slice(&tag);
    }
    out
}

/// The off path: V4 before E-83 (`no_vbr_v4_gk`).
fn off(rate: u32, ch: u8) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(rate, ch, 128);
    c.mode = RateMode::Vbr { quality: 4 };
    c.overrides.no_vbr_v4_gk = true;
    c
}

#[test]
fn e83_feat_acc_matches_reference() {
    // Lengths around the frame edges, both channel counts, pieces of odd sizes, a limit.
    for ch in [1u8, 2] {
        for ms in [10u32, 23, 35, 1_200] {
            let pcm = item(
                44_100,
                ch,
                &[(0, ms / 2), (2, ms / 4), (1, ms - ms / 2 - ms / 4)],
            );
            let chs = usize::from(ch);
            for limit in [None, Some(N + HOP + 7), Some(20_000)] {
                let want = item_features(&pcm, chs, 44_100, limit);
                for piece in [1usize, 3, 777, 4096, usize::MAX] {
                    let mut a = FeatAcc::new(chs, 44_100, limit);
                    for p in pcm.chunks(piece.min(pcm.len().max(1))) {
                        a.push(p);
                    }
                    let got = a.finish();
                    assert_eq!(
                        got.spread_db.to_bits(),
                        want.spread_db.to_bits(),
                        "{ch} {ms} {limit:?} {piece}"
                    );
                    assert_eq!(got.active.to_bits(), want.active.to_bits());
                    assert_eq!(got.frames, want.frames);
                }
            }
        }
    }
    // Non-finite values count as 0.
    let mut pcm = item(48_000, 2, &[(0, 200)]);
    let clean = pcm.clone();
    pcm[1001] = f32::NAN;
    pcm[3000] = f32::INFINITY;
    let mut zeroed = clean;
    zeroed[1001] = 0.0;
    zeroed[3000] = 0.0;
    let mut a = FeatAcc::new(2, 48_000, None);
    a.push(&pcm);
    assert_eq!(a.finish(), item_features(&zeroed, 2, 48_000, None));
    assert_eq!(FeatAcc::new(1, 44_100, None).finish(), ItemFeat::default());
}

#[test]
fn e83_median_sel() {
    // The heap selection gives the sorted median (numpy's linear form), ties and all.
    let mut seed = 0x0E83_0303u32;
    for n in [1usize, 2, 3, 4, 5, 16, 17, 999, 1000] {
        let v: Vec<f32> = (0..n)
            .map(|i| {
                if i % 7 == 3 {
                    2.5
                } else {
                    20.0 * lcg(&mut seed)
                }
            })
            .collect();
        let mut sorted = v.clone();
        sorted.sort_by(f32::total_cmp);
        let k = (n - 1) as f32 * 0.5;
        let i = k as usize;
        let want = if i + 1 >= n {
            sorted[n - 1]
        } else {
            sorted[i] + (sorted[i + 1] - sorted[i]) * (k - i as f32)
        };
        let mut w = v.clone();
        assert_eq!(
            crate::elastic::median_sel(&mut w).to_bits(),
            want.to_bits(),
            "{n}"
        );
    }
}

#[test]
fn e83_fft_tables() {
    // The looked-up twiddles and window give the S-76 FFT's bits (D-0006 reference).
    let mut seed = 0x0E83_0F0Fu32;
    for _ in 0..8 {
        let mut re = [0f32; N];
        let mut im = [0f32; N];
        for (r, i) in re.iter_mut().zip(im.iter_mut()) {
            *r = lcg(&mut seed);
            *i = 0.5 * lcg(&mut seed);
        }
        let (mut r2, mut i2) = (re, im);
        crate::elastic::fft(&mut re, &mut im);
        crate::elastic::fft_ref_grid(&mut r2, &mut i2);
        assert!(re
            .iter()
            .zip(r2.iter())
            .all(|(a, b)| a.to_bits() == b.to_bits()));
        assert!(im
            .iter()
            .zip(i2.iter())
            .all(|(a, b)| a.to_bits() == b.to_bits()));
    }
}

#[test]
fn e83_signals_take_both_branches() {
    // The test items: sparse keeps the high bands, dense does not, and the flip item is
    // decided one way on its first 10 s and the other on the whole.
    let rate = 44_100;
    let plan =
        |pcm: &[f32], look: Option<usize>| V4_EL.plan_of(item_features(pcm, 1, rate, look)).h;
    assert_eq!(plan(&item(rate, 1, &[(0, 2_000)]), None), 1024);
    assert_eq!(plan(&item(rate, 1, &[(1, 2_000)]), None), 0);
    let flip = flip_item(rate, 1);
    let look = Some(V4_LOOK_S as usize * rate as usize);
    assert_eq!(plan(&flip, look), 1024);
    assert_eq!(plan(&flip, None), 0);
}

/// 1 s sparse, 9.5 s silence, 2 s dense: the first 10 s are sparse (silence is not active),
/// the whole is dense.
fn flip_item(rate: u32, ch: u8) -> Vec<f32> {
    item(rate, ch, &[(0, 1_000), (2, 9_500), (1, 2_000)])
}

#[cfg(feature = "experiments")]
#[test]
fn e83_default_is_the_t177_arm() {
    // The T-177 Ⓖ arm through the experiment knobs on the off path (conformance's
    // `--vbr-gk 1000:115.91:32:3840 --vbr-el 0:0:0:1024:8000:-0.3 --vbr-l v4:-3933`, the
    // streaming encoder with the plan of the whole input) = the new default's bytes.
    for (rate, ch, parts) in [
        (44_100u32, 2u8, &[(0u8, 1_500u32)][..]),
        (48_000, 1, &[(1, 1_500)][..]),
        (44_100, 1, &[(0, 1_000), (2, 9_500), (1, 2_000)][..]),
    ] {
        let pcm = item(rate, ch, parts);
        let mut cfg = off(rate, ch);
        cfg.overrides.vbr_l = Some(crate::vbr::GK_V4_L_PRIME);
        cfg.info_tag = InfoTagMode::Placeholder;
        let mut e = Encoder::new(cfg).unwrap();
        e.set_vbr_gk(crate::vbr::GK_V4).unwrap();
        let p = V4_EL.plan(&pcm, usize::from(ch), rate);
        if p.h > 0 {
            e.set_vbr_hf_keep(p.h, u32::from(V4_EL.hf_hz)).unwrap();
        }
        let mut arm = Vec::new();
        e.push(&pcm).unwrap();
        e.flush().unwrap();
        e.drain_into(&mut arm);
        let tag = e.info_frame().unwrap().to_vec();
        arm[..tag.len()].copy_from_slice(&tag);
        let def = encode(&v4(rate, ch), &pcm).unwrap();
        assert_eq!(def, arm, "{rate} {ch} {parts:?}");
        // The same knobs on top of the default change nothing (the flags agree with it).
        let mut cfg = EncoderConfig::cbr(rate, ch, 128);
        cfg.mode = RateMode::Vbr { quality: 4 };
        cfg.overrides.vbr_l = Some(crate::vbr::GK_V4_L_PRIME);
        cfg.info_tag = InfoTagMode::Placeholder;
        let mut e = Encoder::new(cfg).unwrap();
        e.set_vbr_gk(crate::vbr::GK_V4).unwrap();
        if p.h > 0 {
            e.set_vbr_hf_keep(p.h, u32::from(V4_EL.hf_hz)).unwrap();
        }
        let mut both = Vec::new();
        e.push(&pcm).unwrap();
        e.flush().unwrap();
        e.drain_into(&mut both);
        both[..tag.len()].copy_from_slice(e.info_frame().unwrap());
        assert_eq!(both, def, "flags on default {rate} {ch}");
        // And the bundle does move the bytes.
        assert_ne!(encode_to_vec(off(rate, ch), &pcm).unwrap(), def);
    }
}

#[test]
fn e83_stream_short_is_one_shot() {
    // At most 10 s: the look-ahead sees the whole input — the bytes of `encode`, however
    // the input is split, `f32` or `i16`.
    for (rate, ch, parts) in [
        (44_100u32, 2u8, &[(0u8, 1_200u32)][..]),
        (48_000, 1, &[(1, 900), (0, 600)][..]),
        (32_000, 2, &[(0, 300)][..]),
    ] {
        let pcm = item(rate, ch, parts);
        let s = v4(rate, ch);
        let one = encode(&s, &pcm).unwrap();
        for sizes in [&[usize::MAX][..], &[1, 4097, 33], &[1152 * 2 + 1]] {
            assert_eq!(stream(&s, &pcm, sizes), one, "{rate} {ch} {sizes:?}");
        }
        let q: Vec<i16> = pcm.iter().map(|&x| (x * 32_767.0) as i16).collect();
        let back: Vec<f32> = q.iter().map(|&v| f32::from(v) / 32_768.0).collect();
        let mut e = Encoder::from_settings_with_tag(&s).unwrap();
        let mut out = Vec::new();
        for p in q.chunks(3_001) {
            e.push_i16(p).unwrap();
        }
        let fin = e.finish_with_tag(&mut out).unwrap();
        let tag = fin.tag.unwrap();
        out[..tag.len()].copy_from_slice(&tag);
        assert_eq!(out, encode(&s, &back).unwrap(), "i16 {rate} {ch}");
    }
}

#[test]
fn e83_stream_long_looks_ahead() {
    // Over 10 s: the streaming encoder decides C68 on the first 10 s — split-independent;
    // where that differs from the whole (the flip item) it is not `encode`'s bytes, and
    // `encode_source` (which can read the input twice) is.
    let rate = 44_100;
    let s = v4(rate, 1);
    let flip = flip_item(rate, 1);
    let one = encode(&s, &flip).unwrap();
    let a = stream(&s, &flip, &[usize::MAX]);
    let b = stream(&s, &flip, &[441_000 - 1, 2, 1_000]);
    let c = stream(&s, &flip, &[4_096]);
    assert_eq!(a, b);
    assert_eq!(a, c);
    assert_ne!(a, one, "the flip item is decided differently on 10 s");
    let src = encode_source(&s, &mut PcmSlice::new(&flip, 1), &mut |_| {}).unwrap();
    assert_eq!(src, one);
    // A long item decided the same way: streaming = `encode`.
    let same = item(rate, 1, &[(0, 10_400)]);
    assert_eq!(stream(&s, &same, &[10_007]), encode(&s, &same).unwrap());
}

#[test]
fn e83_progress_and_scope() {
    // Progress spans the statistics pass and the output pass; same bytes.
    let pcm = item(48_000, 2, &[(0, 700)]);
    let s = v4(48_000, 2);
    let mut seen = Vec::new();
    let out = encode_with_progress(&s, &pcm, &mut |f| seen.push(f)).unwrap();
    assert_eq!(out, encode(&s, &pcm).unwrap());
    assert_eq!(seen.first(), Some(&0.0));
    assert_eq!(seen.last(), Some(&1.0));
    assert!(seen.windows(2).all(|w| w[0] <= w[1]));
    // Half way after the statistics pass.
    assert!(seen.iter().any(|&f| (0.45..=0.55).contains(&f)));
    // The other steps are untouched by the bundle (its off switch changes nothing there).
    for q in [3u8, 5] {
        let mut c = EncoderConfig::cbr(44_100, 2, 128);
        c.mode = RateMode::Vbr { quality: q };
        let pcm = item(44_100, 2, &[(0, 500)]);
        let a = encode_to_vec(c, &pcm).unwrap();
        c.overrides.no_vbr_v4_gk = true;
        assert_eq!(encode_to_vec(c, &pcm).unwrap(), a, "V{q}");
    }
}

/// Task E-91 (T-182 finding): a measurement path that holds the whole input but runs the
/// streaming encoder takes `encode`'s C68 decision with `decide_on_whole` — the flip item's
/// bytes are `encode`'s, and without the call they are the look-ahead's.
#[cfg(feature = "experiments")]
#[test]
fn e91_decide_on_whole_is_one_shot() {
    let rate = 44_100;
    let s = v4(rate, 1);
    let flip = flip_item(rate, 1);
    let one = encode(&s, &flip).unwrap();
    let run = |whole: bool| {
        let mut cfg = s.config().unwrap();
        cfg.info_tag = InfoTagMode::Placeholder;
        let mut e = Encoder::new(cfg).unwrap();
        if whole {
            e.decide_on_whole(&flip);
        }
        let mut out = Vec::new();
        e.push(&flip).unwrap();
        e.flush().unwrap();
        e.drain_into(&mut out);
        let tag = e.info_frame().unwrap().to_vec();
        out[..tag.len()].copy_from_slice(&tag);
        out
    };
    assert_eq!(run(true), one);
    assert_ne!(
        run(false),
        one,
        "the look-ahead decides the flip item otherwise"
    );
    // Off the V4 look-ahead it does nothing.
    let s2 = Settings::new(rate, 1, Quality::Vbr(2));
    let mut cfg = s2.config().unwrap();
    cfg.info_tag = InfoTagMode::Placeholder;
    let mut e = Encoder::new(cfg).unwrap();
    e.decide_on_whole(&flip);
    let mut out = Vec::new();
    e.push(&flip).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    let tag = e.info_frame().unwrap().to_vec();
    out[..tag.len()].copy_from_slice(&tag);
    assert_eq!(out, encode(&s2, &flip).unwrap());
}
