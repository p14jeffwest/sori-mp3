//! Task E-77 (D-0408): the streaming encoder's optional gapless tag (placeholder written
//! back = the bytes of [`encode`] for one-pass settings) and the re-readable input
//! ([`encode_source`] = [`encode_with_progress`] bytes, f32 and i16 readers, any read size).

use alloc::vec::Vec;

use crate::e71_tests::signal;
use crate::{
    encode, encode_i16, encode_source, encode_source_to, encode_with_progress, Encoder, ErrorKind,
    PcmReader, PcmSample, PcmSlice, Quality, Settings, SourceError,
};

/// The streaming encoder with the tag, fed in `piece`-value pieces, drained after each,
/// the tag written back.
fn stream_tagged(s: &Settings, pcm: &[f32], piece: usize) -> Vec<u8> {
    let mut e = Encoder::from_settings_with_tag(s).unwrap();
    let mut out = Vec::new();
    for p in pcm.chunks(piece) {
        e.push(p).unwrap();
        e.drain_into(&mut out);
    }
    let before = out.len();
    let fin = e.finish_with_tag(&mut out).unwrap();
    assert_eq!(fin.written, (out.len() - before) as u64);
    let tag = fin.tag.expect("tag on");
    out[..tag.len()].copy_from_slice(&tag);
    out
}

/// (1) Placeholder + overwrite = `encode` for one-pass settings (CBR, VBR, ABR), any piece
/// size; with the tag off, `from_settings_with_tag` = `from_settings` (no tag frame).
#[test]
fn e77_stream_tag_is_encode() {
    let qs = [
        Quality::Cbr(128),
        Quality::COMPATIBLE,
        Quality::Standard,
        Quality::Vbr(5),
        Quality::Small,
        Quality::Abr(160),
    ];
    for (rate, ch) in [(44_100, 2u8), (48_000, 1), (22_050, 2)] {
        let pcm = signal(0, rate, ch, 1_500);
        for q in qs {
            let s = Settings::new(rate, ch, q);
            let Ok(want) = encode(&s, &pcm) else {
                continue; // a setting the stream rate does not take
            };
            for piece in [1usize, 577 * usize::from(ch), 4_096, pcm.len()] {
                let piece = piece.max(1);
                assert_eq!(
                    stream_tagged(&s, &pcm, piece),
                    want,
                    "{rate} {ch} {q:?} {piece}"
                );
            }
            // Tag off: the plain streaming output, no tag returned.
            let off = s.with_gapless_tag(false);
            let mut e = Encoder::from_settings_with_tag(&off).unwrap();
            let mut out = Vec::new();
            e.push(&pcm).unwrap();
            let fin = e.finish_with_tag(&mut out).unwrap();
            assert!(fin.tag.is_none());
            assert_eq!(out, encode(&off, &pcm).unwrap(), "off {rate} {ch} {q:?}");
        }
    }
}

/// `from_settings` (the 0.1.0 default) still writes no tag.
#[test]
fn e77_from_settings_default_untagged() {
    let pcm = signal(1, 44_100, 2, 500);
    let s = Settings::new(44_100, 2, Quality::Standard);
    let mut e = Encoder::from_settings(&s).unwrap();
    let mut out = Vec::new();
    e.push(&pcm).unwrap();
    let fin = e.finish_with_tag(&mut out).unwrap();
    assert!(fin.tag.is_none());
    assert_eq!(out, encode(&s.with_gapless_tag(false), &pcm).unwrap());
}

/// A reader over a slice that serves reads of at most `max` values per call by splitting the
/// request (the encoder's own read size is fixed; this checks the reader contract) and counts
/// its calls.
struct Split<'a, S> {
    pcm: &'a [S],
    ch: usize,
    calls: usize,
}

impl<S: PcmSample> PcmReader for Split<'_, S> {
    type Sample = S;
    type Error = &'static str;
    fn frames(&self) -> u64 {
        (self.pcm.len() / self.ch) as u64
    }
    fn read(&mut self, at: u64, out: &mut [S]) -> Result<(), Self::Error> {
        assert_eq!(out.len() % self.ch, 0, "whole frames");
        let i = usize::try_from(at).unwrap() * self.ch;
        assert!(i + out.len() <= self.pcm.len(), "inside the input");
        out.copy_from_slice(&self.pcm[i..i + out.len()]);
        self.calls += 1;
        Ok(())
    }
}

/// (2) The source path = `encode_with_progress` bytes: 4 presets × 44.1/48 kHz × mono/stereo,
/// f32 and i16 readers; progress starts at 0, never decreases and ends at 1.
#[test]
fn e77_source_is_encode() {
    let qs = [
        Quality::HighQuality,
        Quality::Standard,
        Quality::Small,
        Quality::COMPATIBLE,
    ];
    for (rate, ch) in [(44_100, 1u8), (44_100, 2), (48_000, 1), (48_000, 2)] {
        let pcm = signal(4, rate, ch, 1_200);
        let pcm16: Vec<i16> = pcm
            .iter()
            .map(|&x| {
                #[allow(clippy::cast_possible_truncation)]
                let v = (x * 32_767.0) as i16;
                v
            })
            .collect();
        for q in qs {
            let s = Settings::new(rate, ch, q);
            let want = encode(&s, &pcm).unwrap();
            let mut seen = Vec::new();
            let mut r = Split {
                pcm: &pcm,
                ch: usize::from(ch),
                calls: 0,
            };
            let got = encode_source(&s, &mut r, &mut |f| seen.push(f)).unwrap();
            assert_eq!(got, want, "f32 {rate} {ch} {q:?}");
            assert!(r.calls > 1);
            assert_eq!(seen.first(), Some(&0.0));
            assert_eq!(seen.last(), Some(&1.0));
            assert!(seen.windows(2).all(|w| w[0] <= w[1]), "monotone {q:?}");
            // The same progress as encode_with_progress.
            let mut seen2 = Vec::new();
            let _ = encode_with_progress(&s, &pcm, &mut |f| seen2.push(f)).unwrap();
            assert_eq!(seen.last(), seen2.last());

            let want16 = encode_i16(&s, &pcm16).unwrap();
            let got16 = encode_source(&s, &mut PcmSlice::new(&pcm16, ch), &mut |_| {}).unwrap();
            assert_eq!(got16, want16, "i16 {rate} {ch} {q:?}");
        }
    }
}

/// The V1 light first pass (items ≥ 12 s) over the source = `encode` — the segment reads.
#[test]
fn e77_source_v1_light() {
    let pcm = signal(2, 32_000, 2, 12_500);
    let s = Settings::new(32_000, 2, Quality::HighQuality);
    let want = encode(&s, &pcm).unwrap();
    let got = encode_source(&s, &mut PcmSlice::new(&pcm, 2), &mut |_| {}).unwrap();
    assert_eq!(got, want);
}

/// `encode_source_to`: the pieces + tag = `encode_source`, `written` = their length, several
/// pieces; resampled input (96 kHz → `Auto`) too.
#[test]
fn e77_source_to_pieces() {
    for (rate, q) in [(44_100, Quality::Standard), (96_000, Quality::Cbr(192))] {
        let pcm = signal(3, rate, 2, 1_000);
        let s = Settings::new(rate, 2, q);
        let want = encode(&s, &pcm).unwrap();
        let mut out = Vec::new();
        let mut pieces = 0;
        let fin = encode_source_to(&s, &mut PcmSlice::new(&pcm, 2), &mut |_| {}, &mut |b| {
            pieces += 1;
            out.extend_from_slice(b);
        })
        .unwrap();
        assert_eq!(fin.written, out.len() as u64);
        assert!(pieces > 1);
        let tag = fin.tag.unwrap();
        out[..tag.len()].copy_from_slice(&tag);
        assert_eq!(out, want, "{rate}");
    }
}

/// Errors: bad settings before any read; a failing reader's own error, kind `Internal`.
#[test]
fn e77_source_errors() {
    struct Bad(u32);
    impl PcmReader for Bad {
        type Sample = i16;
        type Error = u32;
        fn frames(&self) -> u64 {
            44_100
        }
        fn read(&mut self, _at: u64, _out: &mut [i16]) -> Result<(), u32> {
            self.0 += 1;
            if self.0 > 3 {
                Err(7)
            } else {
                Ok(())
            }
        }
    }
    let mut r = Bad(0);
    let e = encode_source(
        &Settings::new(44_100, 3, Quality::Standard),
        &mut r,
        &mut |_| {},
    )
    .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::InvalidInput);
    assert!(matches!(e, SourceError::Encode(_)));
    assert_eq!(r.0, 0, "no read before the settings check");
    for q in [Quality::Standard, Quality::HighQuality] {
        let mut r = Bad(0);
        let e = encode_source(&Settings::new(44_100, 2, q), &mut r, &mut |_| {}).unwrap_err();
        assert_eq!(e, SourceError::Read(7));
        assert_eq!(e.kind(), ErrorKind::Internal);
    }
    // An empty input: as encode of nothing.
    let s = Settings::new(44_100, 2, Quality::Standard);
    let empty: [f32; 0] = [];
    assert_eq!(
        encode_source(&s, &mut PcmSlice::new(&empty[..], 2), &mut |_| {}).unwrap(),
        encode(&s, &empty).unwrap()
    );
}
