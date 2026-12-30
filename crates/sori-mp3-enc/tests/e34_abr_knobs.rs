//! Task E-34 (D-0280 ③, D-0281; design 17 §3·§10.7): the ABR diagnosis — the knobs `K`,
//! the λ₀ window and the start schedule (`experiments`, default = the E-11c control), the
//! trace hooks (`Encoder::set_trace`, `abr_trace`, `leq_trace`), and the default ABR bytes
//! fixed against main.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;
#[path = "e21_signals.rs"]
mod sig;
#[path = "e22_signals.rs"]
mod sig22;

use e09a::md5;
use sig::Kind;
use sig22::Attack;
use sori_mp3_enc::lab::{EncoderConfig, RateMode};

/// Task E-94b (D-0487): the bytes pinned here predate the Huffman region search (on by
/// default since E-94b) and V2's SHORT-granule `ΔL` (E-95) — every encode of this file takes
/// their off paths (`no_region_search`, `no_short_dl`; `e94b_tests`·`e95_tests` pin the new bytes).
fn encode_to_vec(
    mut c: sori_mp3_enc::lab::EncoderConfig,
    pcm: &[f32],
) -> Result<Vec<u8>, sori_mp3_enc::EncodeError> {
    c.overrides.no_region_search = true;
    c.overrides.no_short_dl = true;
    c.overrides.no_c320_qc = true;
    sori_mp3_enc::lab::encode_to_vec(c, pcm)
}

/// Task E-94b (D-0487): `Encoder::new` on this file's off path (as its `encode_to_vec`).
#[cfg(feature = "experiments")]
fn encoder_new(
    mut c: sori_mp3_enc::lab::EncoderConfig,
) -> Result<sori_mp3_enc::Encoder, sori_mp3_enc::EncodeError> {
    c.overrides.no_region_search = true;
    c.overrides.no_short_dl = true;
    c.overrides.no_c320_qc = true;
    sori_mp3_enc::Encoder::new(c)
}

const SECS: f32 = 3.0;

/// Wide band, castanets, near-mono (the e11c signals).
fn pcm(kind: u8, fs: u32, nch: usize) -> Vec<f32> {
    match kind {
        0 => sig::signal(Kind::Wide, fs, nch, SECS),
        1 => sig22::attack(Attack::Castanets, fs, nch, SECS),
        _ => sig::signal(Kind::NearMono, fs, nch, SECS),
    }
}

/// ABR `kbps` with the E-11c control: E-42's 96·192 segment defaults (inheritance, w4)
/// switched out — `e42_abr_w4_default.rs` covers them.
fn abr(fs: u32, nch: u8, kbps: u16) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, 128);
    c.mode = RateMode::Abr { kbps };
    c.overrides.no_abr_inherit = true;
    c.overrides.no_abr_w4 = true;
    c.overrides.no_abr_d2_128_160 = true; // E-50: ABR 128·160 = T-146 `d2`
    c.overrides.no_abr_ms_corr = true; // E-62: ABR 128 = C65 `x:10:10`
    c
}

/// (input rate, channels, target) of the fingerprints.
const CASES: [(u32, u8, u16); 5] = [
    (44_100, 2, 64),
    (44_100, 2, 96),
    (44_100, 2, 128),
    (48_000, 2, 192),
    (44_100, 1, 128),
];
const SIGNALS: [u8; 3] = [0, 1, 2];

/// Default ABR bytes, printed on main `033fff7b5` (before E-34) by [`dump`]: the knobs at
/// their default and the trace code leave the ABR stream as it was, in both builds.
const MAIN_ABR: [[&str; 3]; 5] = [
    [
        "0fe9d4d99ed6f77d57e31e516bdc44ab",
        "27f50e25c383304fc01835cf0538a262",
        "8e960bed827a9e0719a6241d7f543e0d",
    ],
    [
        "6ffd188dfc976a0f55e2f4152c6ead8a",
        "610362ff3cfe4ec7ef2ccf775940df5a",
        "1eb18e5fa0f573d45a6fd6fd6731c730",
    ],
    [
        "44452e967d36730f6a3dcb28347c4eb0",
        "8f7e02c500a20b8ec19cb4d872a3c9db",
        "75a3288075999f96c426a497303d6118",
    ],
    [
        "fe897a09c7a29142b1f8802611e4c57e",
        "85d2414c1b8088bfe5ac69722f9b8779",
        "b53f4b5ba1cdb02f338c924318299b72",
    ],
    [
        "26d4d70d84bb6e268828935de3fed831",
        "27bd736c1e8261e8d75e25e87c2a624a",
        "7d4f16fb76b90a7313769f040fb30ea4",
    ],
];

#[test]
fn e34_default_abr_bytes_are_main() {
    for (i, &(fs, ch, k)) in CASES.iter().enumerate() {
        for (j, &s) in SIGNALS.iter().enumerate() {
            let mp3 = encode_to_vec(abr(fs, ch, k), &pcm(s, fs, usize::from(ch))).unwrap();
            assert_eq!(md5(&mp3), MAIN_ABR[i][j], "{fs} {ch} ch ABR {k} signal {s}");
        }
    }
}

#[test]
#[ignore = "fingerprint dump"]
fn dump() {
    for &(fs, ch, k) in &CASES {
        let row: Vec<String> = SIGNALS
            .iter()
            .map(|&s| md5(&encode_to_vec(abr(fs, ch, k), &pcm(s, fs, usize::from(ch))).unwrap()))
            .collect();
        println!("{row:?},");
    }
}

#[cfg(feature = "experiments")]
mod knobs {
    use super::*;
    use sori_mp3_enc::{
        lab::{AbrKnobs, Feature, InfoTagMode},
        EncodeError,
    };

    /// Encode with the trace on; the stream bytes, the ABR trace and the `L_eq` trace.
    fn traced(
        c: EncoderConfig,
        x: &[f32],
    ) -> (Vec<u8>, Option<i32>, Vec<sori_mp3_enc::lab::AbrRec>, usize) {
        let mut c = c;
        c.info_tag = InfoTagMode::Placeholder;
        let mut e = encoder_new(c).unwrap();
        e.set_trace(true);
        let mut out = Vec::new();
        e.push(x).unwrap();
        e.flush().unwrap();
        e.drain_into(&mut out);
        if let Some(tag) = e.info_frame() {
            out[..tag.len()].copy_from_slice(tag);
        }
        let (l0, log) = e.abr_trace();
        (out, l0, log.to_vec(), e.leq_trace().len())
    }

    /// The explicit default knobs and the trace leave the bytes; the trace has one record
    /// per audio frame whose lengths add up to the stream, `L_0` known, the λ₀ CBR frames
    /// first (8 by default, `lambda0_frames` moves it), their `L_eq` samples in the `L_eq`
    /// trace.
    #[test]
    fn e34_trace_and_default_knobs() {
        for &(fs, ch, k) in &CASES {
            let x = pcm(1, fs, usize::from(ch));
            let base = encode_to_vec(abr(fs, ch, k), &x).unwrap();
            let mut c = abr(fs, ch, k);
            c.overrides.abr_knobs = AbrKnobs::DEFAULT;
            assert_eq!(encode_to_vec(c, &x).unwrap(), base);
            let (b, l0, log, nleq) = traced(abr(fs, ch, k), &x);
            assert_eq!(b, base, "{fs} {ch} {k}: trace changed the bytes");
            assert!(l0.is_some());
            let tag = b.len() - log.iter().map(|r| r.len as usize).sum::<usize>();
            assert!(tag > 0 && tag < 2000, "tag {tag}");
            assert!(log[..8].iter().all(|r| r.l.is_none()));
            assert!(log[8..].iter().all(|r| r.l.is_some()));
            assert!(log
                .iter()
                .all(|r| !r.clamped && r.index >= 1 && r.index <= 14));
            assert!(nleq > 0 && nleq <= 4 * 8);
            let mut c = abr(fs, ch, k);
            c.overrides.abr_knobs.lambda0_frames = 32;
            let (_, _, log, nleq) = traced(c, &x);
            assert!(log[..32].iter().all(|r| r.l.is_none()) && log[32].l.is_some());
            assert!(nleq > 4 * 8);
        }
    }

    /// The CBR `L_eq` hook (the T-103 request): same bytes, one sample per non-silent
    /// granule/channel; no ABR trace on CBR.
    #[test]
    fn e34_cbr_leq_trace() {
        let x = pcm(0, 44_100, 2);
        let c = EncoderConfig::cbr(44_100, 2, 128);
        let base = encode_to_vec(c, &x).unwrap();
        let (b, l0, log, nleq) = traced(c, &x);
        assert_eq!(b, base);
        assert!(l0.is_none() && log.is_empty());
        let frames = (SECS * 44_100.0 / 1152.0) as usize;
        assert!(
            nleq >= 4 * frames - 16 && nleq <= 4 * (frames + 4),
            "{nleq}"
        );
    }

    /// The knobs move the bytes (K, window, schedule); out of range is refused.
    #[test]
    fn e34_knobs_live_and_range() {
        let x = pcm(1, 44_100, 2);
        let base = encode_to_vec(abr(44_100, 2, 128), &x).unwrap();
        for kn in [
            AbrKnobs {
                k_1024: 128,
                ..AbrKnobs::DEFAULT
            },
            AbrKnobs {
                lambda0_frames: 32,
                ..AbrKnobs::DEFAULT
            },
            AbrKnobs {
                boost_frames: 64,
                boost_gain: 4,
                ..AbrKnobs::DEFAULT
            },
        ] {
            let mut c = abr(44_100, 2, 128);
            c.overrides.abr_knobs = kn;
            assert_ne!(encode_to_vec(c, &x).unwrap(), base, "{kn:?}");
        }
        // N > 0 with m = 1 is the constant gain.
        let mut c = abr(44_100, 2, 128);
        c.overrides.abr_knobs.boost_frames = 64;
        assert_eq!(encode_to_vec(c, &x).unwrap(), base);
        for kn in [
            AbrKnobs {
                k_1024: 0,
                ..AbrKnobs::DEFAULT
            },
            AbrKnobs {
                k_1024: 1025,
                ..AbrKnobs::DEFAULT
            },
            AbrKnobs {
                lambda0_frames: 0,
                ..AbrKnobs::DEFAULT
            },
            AbrKnobs {
                boost_gain: 0,
                ..AbrKnobs::DEFAULT
            },
            AbrKnobs {
                boost_gain: 65,
                ..AbrKnobs::DEFAULT
            },
        ] {
            let mut c = abr(44_100, 2, 128);
            c.overrides.abr_knobs = kn;
            assert_eq!(
                encoder_new(c).err(),
                Some(EncodeError::Unsupported(Feature::AbrKnobRange)),
                "{kn:?}"
            );
        }
        // No effect off ABR, even out of range.
        let mut c = EncoderConfig::cbr(44_100, 2, 128);
        c.overrides.abr_knobs.k_1024 = 0;
        assert_eq!(
            encode_to_vec(c, &x).unwrap(),
            encode_to_vec(EncoderConfig::cbr(44_100, 2, 128), &x).unwrap()
        );
    }
}
