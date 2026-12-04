//! S-68 (design 17 §10.12.2): the C44 loop's kbps floor guard — engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::e07a_tests::decode;
use crate::rate::KbpsFloor;
use crate::{
    EncodeError, Encoder, EncoderConfig, EncoderStats, Feature, InfoTagMode, LoopCap, MsStereo,
    Overrides, RateMode, VbrRef,
};

/// `dense` = a loud broadband noise bed (the C44 loop codes it coarser); otherwise a quiet tone
/// with clicks (the loop codes it finer) — S-62's two stand-ins.
fn sig(n: usize, fs: u32, seed: u64, dense: bool) -> Vec<f32> {
    let mut rng = Rng(seed);
    let period = fs as usize * 2 / 5;
    let (mut a, mut b) = (0.0f32, 0.0f32);
    let mut out = Vec::with_capacity(2 * n);
    for t in 0..n {
        let ph = 2.0 * core::f32::consts::PI * 330.0 * t as f32 / fs as f32;
        let v = if dense {
            a = 0.6 * a + 0.4 * rng.gauss();
            b = 0.9 * b + 0.1 * rng.gauss();
            0.15 * a + 0.3 * b + 0.05 * ph.sin()
        } else {
            let k = t % period;
            let click = if k < 400 {
                0.8 * (-(k as f32) / 50.0).exp() * rng.gauss()
            } else {
                0.0
            };
            0.03 * ph.sin() + click + 0.001 * rng.gauss()
        };
        out.push(v);
        out.push(0.9 * v + 0.02 * rng.gauss());
    }
    out
}

/// VBR `q` with the c1 loop (`loop:5:1:2`).
fn c1(q: u8) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, 128).with_output_rate(crate::RateSelect::Input);
    c.mode = RateMode::Vbr { quality: q };
    c.info_tag = InfoTagMode::None;
    let o: &mut Overrides = &mut c.overrides;
    o.block_switching = true;
    o.attack_pre_gate_db = Some(15);
    o.ms_stereo = MsStereo::MsRule;
    o.vbr_ref = VbrRef::Loop(5);
    o.vbr_ref_cap = LoopCap { coarse: 1, fine: 2 };
    c
}

/// Encode with the streaming API, the guard `f` set before the first push.
fn kf_run(c: &EncoderConfig, pcm: &[f32], f: Option<KbpsFloor>) -> (Vec<u8>, EncoderStats) {
    let mut enc = Encoder::new(*c).unwrap();
    if let Some(f) = f {
        enc.set_vbr_kbps_floor(f).unwrap();
    }
    let mut out = Vec::new();
    enc.push(pcm).unwrap();
    enc.flush().unwrap();
    enc.drain_into(&mut out);
    (out, enc.stats())
}

/// The share test `S/(B + S) > ρ` (1/16 bit `S`), its 16-frame start, validity.
#[test]
fn s68_active() {
    let f = KbpsFloor { rho: 30 }; // 3 %
                                   // S = 31 bits, B = 1000 → 3.007 % > 3 %; S = 30 → 2.913 %.
    assert!(f.active(31 * 16, 1000, 16));
    assert!(!f.active(30 * 16, 1000, 16));
    assert!(!f.active(31 * 16, 1000, 15), "before the 16th frame");
    assert!(!f.active(-500 * 16, 1000, 100) && !f.active(0, 1000, 100));
    for (r, ok) in [(4, false), (5, true), (100, true), (101, false)] {
        assert_eq!(KbpsFloor { rho: r }.is_valid(), ok, "ρ {r}");
    }
}

/// Off = today's bytes. On the sparse stand-in the loop codes finer (`S < 0`), the guard never
/// acts: the same bytes. On the dense stand-in the loop takes bits off; a 0.5 % floor caps it —
/// more bytes than the unguarded stream, units capped, the share near 0.5 %, deterministic,
/// decodable.
#[test]
fn s68_bytes() {
    let n = 44_100 * 4;
    let c = c1(4);
    let sparse = sig(n, 44_100, 0x6801, false);
    let (off, _) = kf_run(&c, &sparse, None);
    let (on, st) = kf_run(&c, &sparse, Some(KbpsFloor { rho: 5 }));
    assert_eq!(on, off, "sparse: the guard never acts");
    assert!(st.vbr_kf.0 < 0 && st.vbr_kf.3 == 0, "{:?}", st.vbr_kf);
    let dense = sig(n, 44_100, 0x6802, true);
    let (d0, s0) = kf_run(&c, &dense, None);
    assert_eq!(s0.vbr_kf, (0, 0, 0, 0), "no tally without the guard");
    let f = Some(KbpsFloor { rho: 5 });
    let (d1, s1) = kf_run(&c, &dense, f);
    let (saved, bits, frames, capped) = s1.vbr_kf;
    assert!(d1.len() > d0.len(), "{} vs {}", d1.len(), d0.len());
    assert!(capped > 0 && frames > 100);
    let share = saved as f64 / 16.0 / (bits as f64 + saved as f64 / 16.0);
    assert!(share < 0.02, "share {share:.4}");
    assert_eq!(d1, kf_run(&c, &dense, f).0);
    let y = decode(&d1);
    assert!(y.len() >= 2 * n && y.iter().all(|v| v.is_finite()));
}

/// Refused: CBR, ABR, a VBR stream without the loop (`max`), an invalid `ρ`, after the first
/// push.
#[test]
fn s68_ranges() {
    // A configuration the encoder refuses itself counts as refused too.
    let set = |c: EncoderConfig, r: u8| {
        Encoder::new(c).and_then(|mut e| e.set_vbr_kbps_floor(KbpsFloor { rho: r }))
    };
    let refused =
        |r: Result<(), EncodeError>| matches!(r, Err(EncodeError::Unsupported(Feature::VbrRef)));
    assert!(set(c1(4), 30).is_ok() && set(c1(7), 5).is_ok());
    let mut cbr = c1(4);
    cbr.mode = RateMode::Cbr { kbps: 128 };
    cbr.overrides.vbr_ref = VbrRef::Max;
    assert!(refused(set(cbr, 30)));
    let mut abr = cbr;
    abr.mode = RateMode::Abr { kbps: 128 };
    assert!(refused(set(abr, 30)));
    let mut max = c1(4);
    max.overrides.vbr_ref = VbrRef::Max;
    max.overrides.no_vbr_t155 = true;
    max.overrides.no_v4_c44 = true;
    assert!(refused(set(max, 30)));
    assert!(refused(set(c1(4), 4)) && refused(set(c1(4), 101)));
    let mut e = Encoder::new(c1(4)).unwrap();
    e.push(&[0.0; 2304]).unwrap();
    assert!(refused(e.set_vbr_kbps_floor(KbpsFloor { rho: 30 })));
}
