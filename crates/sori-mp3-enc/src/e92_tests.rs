//! Task E-92 (D-0472, T-183): two more passed cells on by default — CBR 192 takes C70 with the
//! S-82 `near` guard (`HF21_DEFAULT` row `12:2`, δ 10), CBR 112 its C71 with the S-82 reach
//! `Pull(2)` (`RESCUE_DEFAULT`). And the P-12 §5 ⑤ property of E-91's C72: on a stream whose
//! frames are never capped, the coded values (side information, Huffman data — the decoded
//! PCM) are those of C72 off; only the bitrate indices (frame lengths) and `main_data_begin`
//! move.

// Test arithmetic on sample counts (small, positive) and short loop names.
#![allow(clippy::many_single_char_names)]

use alloc::vec::Vec;

use sori_mp3_core::{FrameIter, SideInfo};
use sori_mp3_dec::decode::decode_stream;

use crate::stream::{EncoderConfig, InfoTagMode, RateMode, HF21_DEFAULT, RESCUE_DEFAULT};
use crate::{encode, Encoder, Quality, Settings};

/// Task E-94b (D-0487): the bytes pinned here predate the Huffman region search (on by
/// default since E-94b) and V2's SHORT-granule `ΔL` (E-95) — every encode of this file takes
/// their off paths (`no_region_search`, `no_short_dl`; `e94b_tests`·`e95_tests` pin the new bytes).
fn encode_to_vec(
    mut c: crate::stream::EncoderConfig,
    pcm: &[f32],
) -> Result<alloc::vec::Vec<u8>, crate::EncodeError> {
    c.overrides.no_region_search = true;
    c.overrides.no_short_dl = true;
    c.overrides.no_c320_qc = true;
    crate::stream::encode_to_vec(c, pcm)
}

/// Task E-94b (D-0487): [`crate::Encoder::new`] on this file's off path (as its
/// `encode_to_vec`).
fn encoder_new(mut c: crate::stream::EncoderConfig) -> Result<Encoder, crate::EncodeError> {
    c.overrides.no_region_search = true;
    c.overrides.no_short_dl = true;
    c.overrides.no_c320_qc = true;
    Encoder::new(c)
}

/// 64-bit FNV-1a of the output bytes (a fingerprint; no `md5` crate in `no_std` tests).
fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &x| {
        (h ^ u64::from(x)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// [`signal_w`] with the 4/1000 high tones and 8/100 noise.
fn signal(fs: u32, ch: u8) -> Vec<f32> {
    signal_w(fs, ch, 4, 8)
}

/// Two seconds of tones over white noise whose level swings slowly (×0.2 … ×1, 1.5 Hz) plus
/// faint 12.5 and 14.5 kHz tones (`hf`/1000 and ¾ of it; noise `nz`/100) — the 12–16 kHz
/// bands sit near their mask in part of the granules, where C71 acts. An LCG, interleaved.
#[allow(clippy::cast_precision_loss)]
fn signal_w(fs: u32, ch: u8, hf: u8, nz: u8) -> Vec<f32> {
    let n = 2 * fs as usize;
    let mut s = 0x2468_ace1_u32;
    let mut v = Vec::with_capacity(n * usize::from(ch));
    let tau = core::f32::consts::TAU;
    let (a, z) = (f32::from(hf) * 0.001, f32::from(nz) * 0.01);
    for t in 0..n {
        let x = t as f32 / fs as f32;
        let swing = 0.6 + 0.4 * libm_sin(tau * 1.5 * x);
        for c in 0..ch {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = ((s >> 8) as f32 / 16_777_216.0 - 0.5) * z * swing;
            let f = 330.0 + 110.0 * f32::from(c);
            let tone = 0.3 * libm_sin(tau * f * x)
                + a * libm_sin(tau * 12_500.0 * x)
                + 0.75 * a * libm_sin(tau * 14_500.0 * x);
            v.push(tone + noise);
        }
    }
    v
}

/// A deterministic sine without `std` (Taylor series on the reduced argument — the test
/// signal only needs to be the same on every run).
fn libm_sin(x: f32) -> f32 {
    let tau = core::f32::consts::TAU;
    let mut r = x - tau * (x / tau).floor();
    if r > core::f32::consts::PI {
        r -= tau;
    }
    let r2 = r * r;
    r * (1.0 - r2 / 6.0 * (1.0 - r2 / 20.0 * (1.0 - r2 / 42.0 * (1.0 - r2 / 72.0))))
}

fn config(fs: u32, ch: u8, kbps: u16) -> EncoderConfig {
    EncoderConfig::cbr(fs, ch, kbps)
}

/// The changed cells' fingerprints (task E-92): (rate, channels, kbps, `hf`, `nz`) → FNV-1a of
/// `encode_to_vec` of [`signal_w`]. The 112 cells' levels are picked so that the reach acts
/// (a rescued band its scalefactor cannot make) — except 48 kHz mono, where no level of this
/// signal needs it (C71 alone acts there; the cell checks the default = the judged arm).
const CHANGED: [(u32, u8, u16, u8, u8, u64); 8] = [
    (44_100, 2, 192, 4, 8, 0x6bc8_e7be_41ac_55f7),
    (48_000, 2, 192, 4, 8, 0xa649_26d3_1d3a_0cec),
    (44_100, 1, 192, 4, 8, 0x0ac6_a582_7791_7a3a),
    (48_000, 1, 192, 4, 8, 0x9530_a92a_28a5_e0cc),
    (44_100, 2, 112, 4, 1, 0xf630_ba91_39ab_59f2),
    (48_000, 2, 112, 4, 1, 0x65e7_7eaa_d3c4_fbeb),
    (44_100, 1, 112, 16, 1, 0x8e4e_e4db_0a67_66aa),
    (48_000, 1, 112, 2, 2, 0x519c_049d_f129_46ae),
];

#[test]
fn e92_rows_are_t183() {
    assert_eq!(
        HF21_DEFAULT[0],
        (RateMode::Cbr { kbps: 192 }, 12, false, 2, Some(10))
    );
    assert!(HF21_DEFAULT[1..].iter().all(|r| r.4.is_none()));
    assert_eq!(RESCUE_DEFAULT[0], (112, 17, 18, 3, false, Some(2)));
    assert_eq!(RESCUE_DEFAULT[1], (128, 17, 18, 3, false, None));
    // CBR 320 and 128 stay as they were (T-183 Ⓖ320 and Ⓡ128 failed).
    assert!(!HF21_DEFAULT
        .iter()
        .any(|r| r.0 == RateMode::Cbr { kbps: 320 }));
}

#[test]
fn e92_changed_cells() {
    for &(fs, ch, kbps, hf, nz, want) in &CHANGED {
        let pcm = signal_w(fs, ch, hf, nz);
        let on = encode_to_vec(config(fs, ch, kbps), &pcm).unwrap();
        let mut c = config(fs, ch, kbps);
        if kbps == 192 {
            c.overrides.no_hf21 = true;
        } else {
            c.overrides.no_rescue = true;
        }
        let off = encode_to_vec(c, &pcm).unwrap();
        assert_ne!(on, off, "{fs} {ch} {kbps}");
        assert_eq!(on.len(), off.len(), "{fs} {ch} {kbps}: CBR keeps its size");
        assert_eq!(fnv(&on), want, "{fs} {ch} {kbps}");
    }
}

#[test]
fn e92_facade_and_stream() {
    for (kbps, fs, ch) in [(192u16, 48_000, 2u8), (112, 44_100, 2)] {
        let pcm = signal(fs, ch);
        let s = Settings::new(fs, ch, Quality::Cbr(kbps));
        let one = encode(&s, &pcm).unwrap();
        assert_eq!(
            one,
            crate::stream::encode_to_vec(s.config().unwrap(), &pcm).unwrap()
        );
        let mut e = Encoder::from_settings_with_tag(&s).unwrap();
        let mut out = Vec::new();
        let sizes = [1usize, 577, 4_096, 33];
        let (mut i, mut k) = (0, 0);
        while i < pcm.len() {
            let j = (i + sizes[k % sizes.len()]).min(pcm.len());
            e.push(&pcm[i..j]).unwrap();
            e.drain_into(&mut out);
            i = j;
            k += 1;
        }
        let fin = e.finish_with_tag(&mut out).unwrap();
        let tag = fin.tag.unwrap();
        out[..tag.len()].copy_from_slice(&tag);
        assert_eq!(out, one, "{kbps} {fs} {ch}");
    }
}

/// The defaults are the S-82 arms T-183 judged: Ⓖ192 `--hf21 12:2 --hf21-guard 0:10:-`,
/// Ⓡ112 `--rescue 17:18:3 --reach pull:2` — on the off paths.
#[cfg(feature = "experiments")]
#[test]
fn e92_default_is_the_judged_arm() {
    use crate::bandwidth::{Hf21Guard, Reach};
    for &(fs, ch, kbps, hf, nz, _) in &CHANGED {
        let pcm = signal_w(fs, ch, hf, nz);
        let def = encode_to_vec(config(fs, ch, kbps), &pcm).unwrap();
        let mut c = config(fs, ch, kbps);
        c.info_tag = InfoTagMode::Placeholder;
        c.overrides.no_hf21 = true;
        c.overrides.no_rescue = true;
        let mut e = encoder_new(c).unwrap();
        if kbps == 192 {
            e.set_hf21(12, false, 2).unwrap();
            e.set_hf21_guard(Hf21Guard::new(0, Some(10), None, false, false, false).unwrap())
                .unwrap();
        } else {
            e.set_rescue(17, 18, 3, false).unwrap();
            e.set_reach(Reach::Pull(2)).unwrap();
        }
        let mut arm = Vec::new();
        e.push(&pcm).unwrap();
        e.flush().unwrap();
        e.drain_into(&mut arm);
        let tag = e.info_frame().unwrap().to_vec();
        arm[..tag.len()].copy_from_slice(&tag);
        assert_eq!(arm, def, "{fs} {ch} {kbps}");
        // 112: the reach is what moves the bytes off main's C71 (E-90) — the arm without it.
        if kbps == 112 && (fs, ch) != (48_000, 1) {
            let mut e = encoder_new(c).unwrap();
            e.set_rescue(17, 18, 3, false).unwrap();
            let mut main = Vec::new();
            e.push(&pcm).unwrap();
            e.flush().unwrap();
            e.drain_into(&mut main);
            assert_ne!(
                main[tag.len()..],
                def[tag.len()..],
                "{fs} {ch}: the reach acts"
            );
        }
    }
}

/// VBR V2 (E-91 default, C72 on) with the hold as it is or taken off: frames, capped count.
fn v2_frames(pcm: &[f32], fs: u32, ch: u8, hold: bool) -> (Vec<u8>, u64) {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = RateMode::Vbr { quality: 2 };
    c.info_tag = InfoTagMode::None;
    let mut e = encoder_new(c).unwrap();
    assert!(e.vbr_hold.is_some(), "C72 is V2's default");
    if !hold {
        e.vbr_hold = None;
    }
    let mut out = Vec::new();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    e.drain_into(&mut out);
    (out, e.stats().vbr_capped)
}

/// P-12 §5 ⑤ (task E-92): C72 chooses only the frame length. On streams with no capped frame
/// (the branch where the reservoir could change the coded values), every granule's side
/// information but `main_data_begin` and the decoded PCM are those of C72 off; the bitrate
/// indices and the reservoir level move.
#[test]
fn e92_c72_changes_only_frame_lengths() {
    // Levels per cell with no capped frame (the 44.1 kHz stereo stream at 4/8 caps ~20).
    for (fs, ch, hf, nz) in [(44_100, 2u8, 1u8, 1u8), (48_000, 1, 4, 8)] {
        let pcm = signal_w(fs, ch, hf, nz);
        let (on, cap_on) = v2_frames(&pcm, fs, ch, true);
        let (off, cap_off) = v2_frames(&pcm, fs, ch, false);
        assert_eq!(
            (cap_on, cap_off),
            (0, 0),
            "{fs} {ch}: the test stream has no capped frame"
        );
        let fa: Vec<_> = FrameIter::new(&on).collect();
        let fb: Vec<_> = FrameIter::new(&off).collect();
        assert_eq!(fa.len(), fb.len(), "{fs} {ch}: frames");
        let (mut idx_moved, mut mdb_on, mut mdb_off) = (0usize, 0u64, 0u64);
        for (k, (a, b)) in fa.iter().zip(&fb).enumerate() {
            let sa = SideInfo::parse_frame(&a.header, a.bytes).unwrap();
            let sb = SideInfo::parse_frame(&b.header, b.bytes).unwrap();
            assert_eq!(
                sa.gr, sb.gr,
                "{fs} {ch} frame {k}: granule side information"
            );
            assert_eq!(sa.scfsi, sb.scfsi, "{fs} {ch} frame {k}: scfsi");
            assert_eq!(
                (a.header.mode, a.header.mode_extension),
                (b.header.mode, b.header.mode_extension),
                "{fs} {ch} frame {k}: stereo mode"
            );
            idx_moved += usize::from(a.header.bitrate_index != b.header.bitrate_index);
            mdb_on += u64::from(sa.main_data_begin);
            mdb_off += u64::from(sb.main_data_begin);
        }
        assert!(idx_moved > 0, "{fs} {ch}: C72 moved no frame length");
        assert!(mdb_on > mdb_off, "{fs} {ch}: C72 keeps a higher reservoir");
        let (da, db) = (decode_stream(&on), decode_stream(&off));
        assert!(
            da.pcm.len() == db.pcm.len()
                && da
                    .pcm
                    .iter()
                    .zip(&db.pcm)
                    .all(|(x, y)| x.to_bits() == y.to_bits()),
            "{fs} {ch}: decoded PCM"
        );
    }
}
