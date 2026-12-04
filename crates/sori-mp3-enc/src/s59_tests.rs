//! S-59 (design 16 §4.2.1, G1): the `hf_cap` attack guard — engineering-sample tests.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names
)]

extern crate std;

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::e07a_tests::{cfg, decode, run};
use crate::psy::flags::{AthShape, PsyFlags};
use crate::psy::Psy;
use crate::{EncodeError, Encoder, EncoderConfig, Feature, Overrides, PsyModel, TemporalPost};

/// Clicks every 0.37 s (a decaying broadband burst, castanet-like) over a quiet tone and a
/// faint high hiss, the same in both channels.
fn clicks(n: usize, fs: u32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let period = fs as usize * 37 / 100;
    let mut hp = 0.0f32;
    let mut out = Vec::with_capacity(2 * n);
    for t in 0..n {
        let w = rng.gauss();
        let h = w - hp;
        hp = w;
        let k = t % period;
        let burst = if k < 900 {
            0.6 * (-(k as f32) / 150.0).exp() * rng.gauss()
        } else {
            0.0
        };
        let tone = 0.05 * (2.0 * core::f32::consts::PI * 440.0 * t as f32 / fs as f32).sin();
        let v = burst + tone + 0.003 * h;
        out.push(v);
        out.push(v);
    }
    out
}

/// CBR `kbps` with C41 `hf_cap(10)` on (as the 160 segment and 192 DH), then `f`.
fn at(kbps: u16, f: impl Fn(&mut Overrides)) -> EncoderConfig {
    cfg(44_100, 2, kbps, |o: &mut Overrides| {
        o.ath_shape = AthShape::HfCap(10);
        f(o);
    })
}

/// The model: on the ISO floor the threshold is never below the capped one, so every ISO
/// ratio is ≥ the capped ratio, and some are larger (the cap binds above 2 kHz).
#[test]
fn s59_iso_ratios() {
    let fs = 44_100;
    let x = clicks(fs as usize, fs, 0x5901);
    let mut p = Psy::new(fs, 1).unwrap();
    assert!(p.set_flags(PsyFlags {
        ath_shape: AthShape::HfCap(10),
        ..PsyFlags::BASE
    }));
    p.set_iso_floor(AthShape::Table);
    let (mut more, mut all) = (0usize, 0usize);
    for g in 0..x.len() / 2 / 576 {
        let pcm: [f32; 576] = core::array::from_fn(|i| x[2 * (576 * g + i)]);
        let o = p.granule(0, &pcm);
        let (l, s) = (o.ratio_l_iso.unwrap(), o.ratio_s_iso.unwrap());
        for (a, b) in o.ratio_l.iter().zip(&l) {
            assert!(b >= a, "long {b} < {a}");
            more += usize::from(b > a);
            all += 1;
        }
        for (a, b) in o.ratio_s.iter().flatten().zip(s.iter().flatten()) {
            assert!(b >= a, "short {b} < {a}");
        }
    }
    std::println!("ISO ratio larger in {more} of {all} long sfbs");
    assert!(more > 0);
    // A softer cap (H 20) sits between: capped ≤ H 20 ≤ ISO.
    let mut q = Psy::new(fs, 1).unwrap();
    assert!(q.set_flags(PsyFlags {
        ath_shape: AthShape::HfCap(10),
        ..PsyFlags::BASE
    }));
    q.set_iso_floor(AthShape::HfCap(20));
    let mut soft = 0usize;
    for g in 0..x.len() / 2 / 576 {
        let pcm: [f32; 576] = core::array::from_fn(|i| x[2 * (576 * g + i)]);
        let o = q.granule(0, &pcm);
        for (a, b) in o.ratio_l.iter().zip(&o.ratio_l_iso.unwrap()) {
            assert!(b >= a);
            soft += usize::from(b > a);
        }
    }
    std::println!("H 20 ratio larger in {soft} long sfbs");
    assert!(soft <= more);
}

/// Off is today's bytes; n0 ⊂ n1 ⊂ n2 guard more granules each, change the bytes at 160
/// with C41, decode and are deterministic; SHORT-only + START/STOP-only = n0; without a cap
/// the guard is a no-op.
#[test]
fn s59_bytes() {
    assert_eq!(Overrides::default().hf_cap_attack_guard, None);
    let fs = 44_100;
    let pcm = clicks(fs as usize * 2, fs, 0x5902);
    let def = run(at(160, |_| {}), &pcm, None).0;
    assert_eq!(
        run(at(160, |o| o.hf_cap_attack_guard = None), &pcm, None).0,
        def
    );
    let mut last = 0u64;
    for n in 0..=2u8 {
        let (mp3, mut e) = run(at(160, |o| o.hf_cap_attack_guard = Some(n)), &pcm, None);
        let (_, guarded, total) = e.coder_mut().hf_guard;
        std::println!("n{n}: guarded {guarded} of {total}");
        assert!(
            guarded > last && guarded < total,
            "n{n}: {guarded} of {total}"
        );
        last = guarded;
        assert_ne!(mp3, def, "n{n}");
        assert_eq!(
            mp3,
            run(at(160, |o| o.hf_cap_attack_guard = Some(n)), &pcm, None).0,
            "deterministic"
        );
        let _ = decode(&mp3);
    }
    // SHORT-only and START/STOP-only split n0; a softer floor (H 20) is not n0.
    let count = |n: u8| {
        run(at(160, |o| o.hf_cap_attack_guard = Some(n)), &pcm, None)
            .1
            .coder_mut()
            .hf_guard
            .1
    };
    assert_eq!(count(3) + count(4), count(0));
    let n0 = run(at(160, |o| o.hf_cap_attack_guard = Some(0)), &pcm, None).0;
    let h20 = run(
        at(160, |o| {
            o.hf_cap_attack_guard = Some(0);
            o.hf_cap_attack_guard_h = 20;
        }),
        &pcm,
        None,
    )
    .0;
    // (on this signal H 20 binds in a handful of sfbs only — the bytes equal the default)
    assert_ne!(h20, n0);
    let _ = decode(&h20);
    let table = |g: Option<u8>| {
        at(160, move |o| {
            o.ath_shape = AthShape::Table;
            o.hf_cap_attack_guard = g;
        })
    };
    assert_eq!(
        run(table(Some(1)), &pcm, None).0,
        run(table(None), &pcm, None).0
    );
}

/// Refused: n above 4, the fast model, `temporal_post`; H without a guard or off {15, 20}.
#[test]
fn s59_ranges() {
    let refused = |c: EncoderConfig| {
        matches!(
            Encoder::new(c),
            Err(EncodeError::Unsupported(Feature::HfCapGuard))
        )
    };
    assert!(refused(at(160, |o| o.hf_cap_attack_guard = Some(5))));
    assert!(refused(at(160, |o| {
        o.hf_cap_attack_guard = Some(1);
        o.psy_model = PsyModel::Fast;
    })));
    assert!(refused(at(160, |o| o.hf_cap_attack_guard_h = 20)));
    assert!(refused(at(160, |o| {
        o.hf_cap_attack_guard = Some(0);
        o.hf_cap_attack_guard_h = 10;
    })));
    assert!(refused(at(160, |o| {
        o.hf_cap_attack_guard = Some(1);
        o.temporal_post = TemporalPost::Jesteadt;
    })));
    for n in 0..=4u8 {
        assert!(Encoder::new(at(160, |o| o.hf_cap_attack_guard = Some(n))).is_ok());
    }
}
