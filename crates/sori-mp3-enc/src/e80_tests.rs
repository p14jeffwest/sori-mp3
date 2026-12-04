//! Task E-80 (D-0417): `Quality::Standard` is ABR 160 kbit/s — the bytes of `Quality::Abr(160)`
//! (the encoder itself is unchanged, only the preset's setting).

use crate::e71_tests::signal;
use crate::{encode, Encoder, Quality, Settings};

#[test]
fn e80_standard_is_abr160() {
    for (rate, ch) in [(44_100, 2u8), (48_000, 1), (32_000, 2), (96_000, 2)] {
        let pcm = signal(0, rate, ch, 1_000);
        let s = Settings::new(rate, ch, Quality::Standard);
        let a = Settings::new(rate, ch, Quality::Abr(160));
        assert_eq!(
            encode(&s, &pcm).unwrap(),
            encode(&a, &pcm).unwrap(),
            "{rate} {ch}"
        );
        assert_eq!(s.stream_sample_rate(), a.stream_sample_rate());
        // The streaming encoder too (one pass either way).
        let stream = |x: &Settings| {
            let mut e = Encoder::from_settings(x).unwrap();
            let mut out = alloc::vec::Vec::new();
            e.push(&pcm).unwrap();
            e.finish(&mut out).unwrap();
            out
        };
        assert_eq!(stream(&s), stream(&a), "stream {rate} {ch}");
    }
    // No longer V2.
    let pcm = signal(1, 44_100, 2, 1_000);
    assert_ne!(
        encode(&Settings::new(44_100, 2, Quality::Standard), &pcm).unwrap(),
        encode(&Settings::new(44_100, 2, Quality::Vbr(2)), &pcm).unwrap()
    );
}
