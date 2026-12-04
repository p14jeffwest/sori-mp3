//! E-63 (design 12 §3.2.4.1 (c)): the ABR rate-flow counterfactual — trace and step tape.

use alloc::vec::Vec;

use crate::s71_tests::sig;
use crate::{
    encode_to_vec, CorrMeasure, E63Frame, Encoder, EncoderConfig, InfoTagMode, MsCorr, RateMode,
};

fn cfg(mode: RateMode) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    c.mode = mode;
    c.info_tag = InfoTagMode::Placeholder;
    c
}

const X10: MsCorr = MsCorr {
    measure: CorrMeasure::Joint,
    t: 10,
    h: 10,
    k: 1,
};

/// One streaming encode with the rule, the trace and a tape.
fn run(
    mode: RateMode,
    pcm: &[f32],
    rule: Option<MsCorr>,
    tape: Option<(&[E63Frame], Option<Vec<bool>>)>,
) -> (Vec<u8>, Vec<E63Frame>) {
    let mut enc = Encoder::new(cfg(mode)).unwrap();
    if let Some(r) = rule {
        enc.set_ms_corr(r).unwrap();
    }
    enc.set_e63_trace();
    if let Some((t, m)) = tape {
        enc.set_abr_tape(t, m);
    }
    let mut out = Vec::new();
    enc.push(pcm).unwrap();
    enc.flush().unwrap();
    enc.drain_into(&mut out);
    if let Some(tag) = enc.info_frame() {
        out[..tag.len()].copy_from_slice(tag);
    }
    (out, enc.take_e63_trace())
}

const ABR160: RateMode = RateMode::Abr { kbps: 160 };

/// A frame's ABR step: λ₀ CBR index, `(L_f, L_min)`.
type Step = (Option<u8>, Option<(i32, i32)>);

fn steps(t: &[E63Frame]) -> Vec<Step> {
    t.iter().map(|f| (f.cbr, f.l)).collect()
}

/// The trace records only: the default bytes at ABR 128·160 and CBR 128, one record per
/// audio frame, frame bytes summing to the stream's audio bytes.
#[test]
fn e63_trace_keeps_bytes() {
    let pcm = sig(3, true, 0x6301);
    for mode in [
        RateMode::Abr { kbps: 128 },
        ABR160,
        RateMode::Cbr { kbps: 128 },
    ] {
        let def = encode_to_vec(cfg(mode), &pcm).unwrap();
        let (b, t) = run(mode, &pcm, None, None);
        assert_eq!(b, def, "{mode:?}");
        let audio: usize = t.iter().map(|f| usize::from(f.len)).sum();
        // The Info tag frame is the stream's first frame.
        assert!(audio < b.len() && b.len() - audio < 2000, "{mode:?}");
        assert!(t
            .iter()
            .all(|f| f.gg_n == 4 && !f.taped && f.used_bits <= f.budget));
        let abr = matches!(mode, RateMode::Abr { .. });
        assert_eq!(t.iter().any(|f| f.l.is_some()), abr, "{mode:?}");
    }
}

/// ⓐ with a run's own tape is that run (bytes and steps); ⓐ with Ⓝ's tape under the rule
/// codes Ⓝ's steps on every frame, and differs from the rule with its own controller where
/// the rule coded L/R.
#[test]
fn e63_tape_all() {
    let pcm = sig(4, true, 0x6302);
    let (bn, tn) = run(ABR160, &pcm, None, None);
    let (bs, ts) = run(ABR160, &pcm, None, Some((&tn, None)));
    assert_eq!(bs, bn);
    assert_eq!(steps(&ts), steps(&tn));
    assert!(ts.iter().all(|f| f.taped));
    let (bx, tx) = run(ABR160, &pcm, Some(X10), None);
    let lr = tx.iter().zip(&tn).filter(|(x, n)| !x.ms && n.ms).count();
    assert!(lr > 0, "the rule codes L/R on the spaced signal");
    let (ba, ta) = run(ABR160, &pcm, Some(X10), Some((&tn, None)));
    assert_eq!(steps(&ta), steps(&tn));
    // The rule's decision reads the signal, not `L`: the same frames L/R.
    let ms = |t: &[E63Frame]| t.iter().map(|f| f.ms).collect::<Vec<_>>();
    assert_eq!(ms(&ta), ms(&tx));
    assert_ne!(ba, bx);
}

/// ⓑ: only the marked frames take the tape's step.
#[test]
fn e63_tape_marked() {
    let pcm = sig(4, true, 0x6303);
    let (_, tn) = run(ABR160, &pcm, None, None);
    let (_, tx) = run(ABR160, &pcm, Some(X10), None);
    let marked: Vec<bool> = tx.iter().zip(&tn).map(|(x, n)| !x.ms && n.ms).collect();
    let (_, tb) = run(ABR160, &pcm, Some(X10), Some((&tn, Some(marked.clone()))));
    for (i, f) in tb.iter().enumerate() {
        assert_eq!(
            f.taped,
            marked[i] && (f.l.is_some() || f.cbr.is_some()),
            "{i}"
        );
        if f.taped {
            assert_eq!((f.cbr, f.l), (tn[i].cbr, tn[i].l), "{i}");
        }
    }
    assert!(tb.iter().any(|f| f.taped));
}
