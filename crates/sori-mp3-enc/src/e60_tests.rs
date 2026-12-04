//! Task E-60 (design 17 §10.18.2 (나), C66 N50, D-0359): the V1 G-k default's first pass is
//! the light one (`F` 50 %, `S` 4 s, `L′_F` −6221) — `k̂` the same as the slow reference, the
//! output the second pass at `L′_F + round(β·ln(k̂/k̄))`, the off switch `no_v1_light` = the
//! E-59 bytes, and no change off the V1 G-k path.

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::stream::{encode_to_vec_e59, encode_v1_at, v1_light_k_ref};
use crate::vbr::{gk_v1_item_l_at, GK_V1_LIGHT_F, GK_V1_LIGHT_S, GK_V1_L_PRIME_F};
use crate::{encode_to_vec, EncoderConfig, RateMode};

/// `secs` of a mix that changes halfway (quiet tone, then noise and clicks) at `fs`, `nch`
/// channels.
#[allow(clippy::cast_precision_loss)]
fn sig(fs: usize, nch: usize, secs: usize, seed: u64) -> Vec<f32> {
    let n = fs * secs;
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(nch * n);
    for t in 0..n {
        let ph = 2.0 * core::f32::consts::PI * 440.0 * t as f32 / fs as f32;
        let late = t > n / 2;
        let k = t % (fs / 4);
        let click = if late && k < 200 {
            0.5 * (-(k as f32) / 40.0).exp() * rng.gauss()
        } else {
            0.0
        };
        let v = 0.2 * ph.sin() + if late { 0.05 } else { 0.002 } * rng.gauss() + click;
        out.push(v);
        if nch == 2 {
            out.push(0.8 * v + 0.01 * rng.gauss());
        }
    }
    out
}

/// E-70: these items are shorter than the `short@12` guard, so the light pass is held on
/// every item with [`crate::Overrides::no_v1_short_guard`] (the E-60 default's bytes).
fn cfg(fs: u32, nch: u8, mode: RateMode) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, 128);
    c.mode = mode;
    c.overrides.no_v1_short_guard = true;
    c
}

const V1: RateMode = RateMode::Vbr { quality: 1 };

/// The design 17 / T-163 N50 values.
#[test]
fn e60_constants() {
    assert_eq!(
        (GK_V1_LIGHT_F, GK_V1_LIGHT_S, GK_V1_L_PRIME_F),
        (50, 4, -6221)
    );
}

/// The default V1 output is the second pass at the item `L` of the slow reference `k̂`
/// (segments coded for real), on stereo and mono, 44.1, 48 and 32 kHz, short (one segment)
/// and long enough for several segments; the light pass codes half the item.
#[test]
fn e60_default_is_light_n50() {
    for (fs, nch, secs, seed) in [
        (44_100, 2, 3, 0x6001),
        (44_100, 1, 3, 0x6002),
        (48_000, 2, 3, 0x6003),
        (32_000, 2, 3, 0x6004),
        (44_100, 2, 13, 0x6005),
    ] {
        let pcm = sig(fs as usize, usize::from(nch), secs, seed);
        let c = cfg(fs, nch, V1);
        let (k, coded) = v1_light_k_ref(c, &pcm, GK_V1_LIGHT_F, GK_V1_LIGHT_S).unwrap();
        let n = (fs as usize * secs) as u64;
        assert!(
            coded.abs_diff(n / 2) <= 4,
            "{fs} {nch} {secs}: {coded} of {n}"
        );
        let want = encode_v1_at(c, &pcm, gk_v1_item_l_at(k, GK_V1_L_PRIME_F))
            .unwrap()
            .unwrap();
        assert_eq!(
            encode_to_vec(c, &pcm).unwrap(),
            want,
            "{fs} Hz {nch} ch {secs} s"
        );
    }
}

/// `no_v1_light` gives the E-59 bytes (the taped second pass = the untaped E-52 reference),
/// and the light default differs from it on a signal whose halves differ.
#[test]
fn e60_off_switch_is_e59() {
    for (fs, nch, seed) in [(44_100, 2, 0x6011), (44_100, 1, 0x6012)] {
        let pcm = sig(fs as usize, usize::from(nch), 9, seed);
        let mut off = cfg(fs, nch, V1);
        off.overrides.no_v1_light = true;
        let (e52, _) = encode_to_vec_e59(off, &pcm, false).unwrap();
        let (taped, heap) = encode_to_vec_e59(off, &pcm, true).unwrap();
        assert!(heap > 0);
        assert_eq!(taped, e52);
        assert_eq!(encode_to_vec(off, &pcm).unwrap(), e52);
        // The light path keeps no tape.
        let (light, none) = encode_to_vec_e59(cfg(fs, nch, V1), &pcm, true).unwrap();
        assert_eq!(none, 0);
        assert_eq!(light, encode_to_vec(cfg(fs, nch, V1), &pcm).unwrap());
    }
}

/// Off the V1 G-k path the switch changes nothing: V0, V2, V9, CBR, ABR, and V1 with G-k off.
#[test]
fn e60_switch_only_on_v1() {
    let pcm = sig(44_100, 2, 2, 0x6021);
    for mode in [
        RateMode::Vbr { quality: 0 },
        RateMode::Vbr { quality: 2 },
        RateMode::Vbr { quality: 9 },
        RateMode::Cbr { kbps: 128 },
        RateMode::Abr { kbps: 128 },
    ] {
        let on = cfg(44_100, 2, mode);
        let mut off = on;
        off.overrides.no_v1_light = true;
        assert_eq!(
            encode_to_vec(on, &pcm).unwrap(),
            encode_to_vec(off, &pcm).unwrap(),
            "{mode:?}"
        );
    }
    let mut one = cfg(44_100, 2, V1);
    one.overrides.no_vbr_v1_gk = true;
    let mut both = one;
    both.overrides.no_v1_light = true;
    assert_eq!(
        encode_to_vec(one, &pcm).unwrap(),
        encode_to_vec(both, &pcm).unwrap()
    );
}

/// T-163's side question: a 96 kHz input is refused under the default rate choice
/// (`RateSelect::Auto` keeps a non-MP3 input rate — the same refusal for CBR, ABR and every
/// VBR step), and V1's two passes take it like the others once a resampling choice is made
/// (`Recommended` → 48 kHz, `Fixed(48 kHz)`), with the light first pass's `k̂` in input
/// samples.
#[cfg(feature = "resample")]
#[test]
fn e60_96k_input() {
    use crate::{EncodeError, RateSelect};
    let pcm = sig(96_000, 2, 3, 0x6031);
    for mode in [
        V1,
        RateMode::Vbr { quality: 0 },
        RateMode::Vbr { quality: 5 },
        RateMode::Cbr { kbps: 128 },
        RateMode::Abr { kbps: 128 },
    ] {
        let c = cfg(96_000, 2, mode);
        assert!(
            matches!(
                encode_to_vec(c, &pcm),
                Err(EncodeError::InvalidSampleRate(96_000))
            ),
            "{mode:?} Auto"
        );
        for rate in [RateSelect::Recommended, RateSelect::Fixed(48_000)] {
            let mp3 = encode_to_vec(c.with_output_rate(rate), &pcm).unwrap();
            assert!(mp3.len() > 1_000, "{mode:?} {rate:?}");
        }
    }
    // V1 at 96 → 48 kHz is the light default: the second pass at the reference `k̂`'s `L`.
    let c = cfg(96_000, 2, V1).with_output_rate(RateSelect::Recommended);
    let (k, coded) = v1_light_k_ref(c, &pcm, GK_V1_LIGHT_F, GK_V1_LIGHT_S).unwrap();
    assert!(coded.abs_diff(3 * 96_000 / 2) <= 4);
    let want = encode_v1_at(c, &pcm, gk_v1_item_l_at(k, GK_V1_L_PRIME_F))
        .unwrap()
        .unwrap();
    assert_eq!(encode_to_vec(c, &pcm).unwrap(), want);
}
