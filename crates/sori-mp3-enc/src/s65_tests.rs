//! S-65 (design 17 §10.17, C48b): the quality-assured VBR's per-frame `L` schedule —
//! engineering-sample tests.

#![allow(clippy::cast_precision_loss)]

use alloc::vec::Vec;

use crate::e04_tests::Rng;
use crate::e07a_tests::{decode, run};
use crate::{
    EncodeError, Encoder, EncoderConfig, Feature, LSchedule, Overrides, RateMode, L_SCHEDULE_MAX,
};

/// A stereo tone-and-noise mix with clicks every ½ s.
fn mix(n: usize, fs: u32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(2 * n);
    let half = fs as usize / 2;
    for t in 0..n {
        let ph = 2.0 * core::f32::consts::PI * 440.0 * t as f32 / fs as f32;
        let k = t % half;
        let click = if k < 150 {
            0.4 * (-(k as f32) / 40.0).exp() * rng.gauss()
        } else {
            0.0
        };
        let v = 0.2 * ph.sin() + 0.03 * rng.gauss() + click;
        out.push(v);
        out.push(0.7 * v + 0.02 * rng.gauss());
    }
    out
}

fn vbr(q: u8, f: impl Fn(&mut Overrides)) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    c.mode = RateMode::Vbr { quality: q };
    c.overrides.block_switching = true;
    f(&mut c.overrides);
    c
}

fn sched(segs: &[(u32, u32, u16)]) -> LSchedule {
    LSchedule(alloc::boxed::Box::leak(segs.to_vec().into_boxed_slice()))
}

/// `δ_f` = the largest `δ` of the segments holding `f`, 0 elsewhere; validity edges.
#[test]
fn s65_schedule_delta() {
    let s = sched(&[(10, 20, 300), (15, 30, 500), (40, 40, 128)]);
    assert!(s.is_valid());
    let want = [
        (0, 0),
        (9, 0),
        (10, 300),
        (14, 300),
        (15, 500),
        (20, 500),
        (30, 500),
    ];
    for (f, d) in want {
        assert_eq!(s.delta(f), d, "frame {f}");
    }
    assert_eq!((s.delta(31), s.delta(40), s.delta(41)), (0, 128, 0));
    assert!(LSchedule::EMPTY.is_valid() && LSchedule::EMPTY.delta(5) == 0);
    assert!(!sched(&[(5, 4, 100)]).is_valid());
    assert!(!sched(&[(5, 6, 0)]).is_valid());
    assert!(!sched(&[(5, 6, 2049)]).is_valid() && sched(&[(5, 6, 2048)]).is_valid());
    let over = alloc::vec![(1u32, 2u32, 100u16); L_SCHEDULE_MAX + 1];
    assert!(!sched(&over).is_valid());
    assert!(sched(&over[..L_SCHEDULE_MAX]).is_valid());
}

/// Off and the empty schedule = today's bytes; a schedule codes finer (more bytes) only from
/// its first frame — the decoded output before it is the same sample for sample —
/// deterministic, decodable.
#[test]
fn s65_bytes_and_locality() {
    let d = Overrides::default();
    assert!(d.vbr_l_schedule.is_none());
    let fs = 44_100;
    let pcm = mix(fs as usize * 4, fs, 0x6501);
    let off = run(vbr(4, |_| {}), &pcm, None).0;
    assert_eq!(
        off,
        run(
            vbr(4, |o| o.vbr_l_schedule = Some(LSchedule::EMPTY)),
            &pcm,
            None
        )
        .0
    );
    let (first, last) = (60u32, 100u32);
    let on = vbr(4, |o| o.vbr_l_schedule = Some(sched(&[(first, last, 624)])));
    let b = run(on, &pcm, None).0;
    assert!(b.len() > off.len(), "{} vs {}", b.len(), off.len());
    assert_eq!(b, run(on, &pcm, None).0);
    let (y0, y1) = (decode(&off), decode(&b));
    // Frames before `first` code alike; the overlap and the decoder's delay reach ≤ 2 frames
    // back in the trimmed output.
    let same = (first as usize - 3) * 1152 * 2;
    assert_eq!(y0[..same], y1[..same]);
    let mid = (first as usize + 5) * 1152 * 2;
    assert_ne!(y0[same..mid], y1[same..mid]);
}

/// The empty schedule keeps every VBR column's bytes — a mono V6 stream (E-44's mono
/// column), and a V6 stereo stream with S-64's slope (the schedule multiplies the frame's own
/// scale, `δ_f = 0` leaves it as is).
#[test]
fn s65_empty_keeps_columns_and_slope() {
    let fs = 44_100;
    let pcm = mix(fs as usize * 3, fs, 0x6502);
    let mono: Vec<f32> = pcm.iter().step_by(2).copied().collect();
    let mut c = vbr(6, |_| {});
    c.channels = 1;
    let mut e = c;
    e.overrides.vbr_l_schedule = Some(LSchedule::EMPTY);
    assert_eq!(
        run(c, &mono, None).0,
        run(e, &mono, None).0,
        "mono V6 column"
    );
    let slope = crate::MsSlope {
        beta: 300,
        prior: crate::MS_SLOPE_PRIOR,
        fixed_pct: None,
    };
    let s = vbr(6, |o| o.vbr_l_ms_slope = Some(slope));
    let se = vbr(6, |o| {
        o.vbr_l_ms_slope = Some(slope);
        o.vbr_l_schedule = Some(LSchedule::EMPTY);
    });
    assert_eq!(run(s, &pcm, None).0, run(se, &pcm, None).0, "S-64 slope");
    let sd = vbr(6, |o| {
        o.vbr_l_ms_slope = Some(slope);
        o.vbr_l_schedule = Some(sched(&[(20, 40, 500)]));
    });
    assert!(run(sd, &pcm, None).0.len() > run(s, &pcm, None).0.len());
}

/// Refused: CBR, ABR, an invalid schedule.
#[test]
fn s65_ranges() {
    let refused = |c: EncoderConfig| {
        matches!(
            Encoder::new(c),
            Err(EncodeError::Unsupported(Feature::VbrRef))
        )
    };
    let ok = sched(&[(1, 2, 300)]);
    let mut cbr = vbr(1, |o| o.vbr_l_schedule = Some(ok));
    cbr.mode = RateMode::Cbr { kbps: 192 };
    assert!(refused(cbr));
    let mut abr = vbr(1, |o| o.vbr_l_schedule = Some(ok));
    abr.mode = RateMode::Abr { kbps: 192 };
    assert!(refused(abr));
    assert!(refused(
        vbr(1, |o| o.vbr_l_schedule = Some(sched(&[(3, 2, 300)])))
    ));
    assert!(Encoder::new(vbr(2, |o| o.vbr_l_schedule = Some(ok))).is_ok());
}
