//! Task E-19: S2 v2 `GainMsSplit::AudibleCapped` as the regular implementation (12 §3.2.1
//! "v2" and its "enc 정식 구현 지시서 초안"). The bytes must equal the S-43 ES prototype
//! (`23af195`): fingerprints below were taken from that code before the clean-up, over a
//! synthetic set that reaches every path the ES items do (M/S and L/R frames, capped and
//! uncapped granules, SHORT granules, 32/44.1/48 kHz MPEG-1, 22.05/24 kHz LSF, `MsRule`
//! and `MsAlways`). Then the unit checks of the draft: the cap rule at its boundary, L = R
//! equal to `Audible`, the capped granules' budgets = the 09 §4 split, refusals,
//! determinism and chunk-size independence, and the diagnostic counter.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    clippy::uninlined_format_args,
    clippy::many_single_char_names,
    clippy::unreadable_literal
)]

extern crate std;
use std::println;
use std::vec::Vec;

use sori_mp3_core::{FrameIter, InfoTag};
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};

use crate::hull::QuantSearch;
use crate::iso_loop::IsoParts;
use crate::stereo::{audible_budget, gain_ms_capped, GainMsSplit, MsBitShift, MsStereo};
use crate::stream::{Encoder, EncoderConfig, Feature, InfoTagMode};
use crate::EncodeError;

/// Task E-94b (D-0487): [`crate::Encoder::new`] on the off path of the region search (the
/// bytes pinned here predate it).
fn encoder_new(mut c: crate::stream::EncoderConfig) -> Result<Encoder, crate::EncodeError> {
    c.overrides.no_region_search = true;
    c.overrides.no_short_dl = true;
    c.overrides.no_c320_qc = true;
    Encoder::new(c)
}

/// Deterministic xorshift (no platform math anywhere in the generators).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// Uniform in `[-0.5, 0.5)`.
    fn uni(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64 - 0.5
    }
}

/// A sine by rotation recurrence (`f64` adds and multiplies only): `cos`/`sin` of the step
/// from a 3-term Taylor seed is exact enough and identical on every IEEE platform.
struct Osc {
    c: f64,
    s: f64,
    x: f64,
    y: f64,
}

impl Osc {
    fn new(f: f64, fs: f64) -> Self {
        let w = 2.0 * core::f64::consts::PI * f / fs;
        let w2 = w * w;
        Self {
            c: 1.0 - w2 / 2.0 + w2 * w2 / 24.0,
            s: w - w * w2 / 6.0 + w * w2 * w2 / 120.0,
            x: 1.0,
            y: 0.0,
        }
    }

    fn next(&mut self) -> f64 {
        let (x, y) = (
            self.x * self.c - self.y * self.s,
            self.x * self.s + self.y * self.c,
        );
        self.x = x;
        self.y = y;
        y
    }
}

/// The synthetic set (interleaved stereo).
#[derive(Clone, Copy, Debug)]
enum Sig {
    /// Low tones in M, broadband noise in S louder at the top: `w_S > w_M` granules (caps).
    WideS,
    /// Two partly correlated noises plus tones: wide stereo, caps in some granules only.
    Wide,
    /// Near-mono first half, wide second half (M/S frames with and without caps).
    NearMono,
    /// Noise bursts with clicks every 0.25 s: SHORT granules in M/S frames.
    Clicks,
    /// L = R exactly (S = 0): never capped.
    Mono,
}

impl Sig {
    const ALL: [Self; 5] = [
        Self::WideS,
        Self::Wide,
        Self::NearMono,
        Self::Clicks,
        Self::Mono,
    ];

    fn pcm(self, fs: u32, secs: f64) -> Vec<f32> {
        let n = (f64::from(fs) * secs) as usize;
        let fsf = f64::from(fs);
        let mut r = Rng(0x2545_f491_4f6c_dd1d ^ u64::from(fs));
        let mut t = [
            Osc::new(220.0, fsf),
            Osc::new(330.0, fsf),
            Osc::new(495.0, fsf),
            Osc::new(1210.0, fsf),
        ];
        let (mut a_prev, mut lp) = (0f64, 0f64);
        let mut out = Vec::with_capacity(2 * n);
        for i in 0..n {
            let tones = 0.20 * t[0].next() + 0.12 * t[1].next() + 0.08 * t[2].next();
            let hi = 0.05 * t[3].next();
            let a = r.uni();
            let b = r.uni();
            // First difference of `a` (brighter S) and a one-pole low-pass of `b`.
            let hp = a - a_prev;
            a_prev = a;
            lp = 0.9 * lp + 0.1 * b;
            let (m, s) = match self {
                Self::WideS => (tones, 0.25 * hp + 0.02 * b),
                Self::Wide => (tones + 0.15 * a + hi, 0.18 * tones + 0.12 * b + 0.1 * lp),
                Self::NearMono => {
                    let s = if i < n / 2 { 0.002 * b } else { 0.15 * b };
                    (tones + 0.05 * lp, s)
                }
                Self::Clicks => {
                    let k = i % (fs as usize / 4);
                    let env = if k < 64 { 1.0 } else { 0.05 };
                    (env * 0.6 * a + 0.5 * tones, env * 0.4 * b)
                }
                Self::Mono => (tones + 0.1 * lp, 0.0),
            };
            out.push((m + s) as f32);
            out.push((m - s) as f32);
        }
        out
    }
}

/// `(fs, kbps)` of the set: MPEG-1 at 96 and 128 like the ES items, 32 kHz, and LSF.
const RATES: [(u32, u16); 6] = [
    (44_100, 96),
    (44_100, 128),
    (48_000, 128),
    (32_000, 96),
    (22_050, 64),
    (24_000, 48),
];

fn cfg(fs: u32, kbps: u16, split: GainMsSplit, always: bool) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, 2, kbps);
    c.overrides.gain_ms_split = split;
    if always {
        c.overrides.ms_stereo = MsStereo::MsAlways;
    }
    c.info_tag = InfoTagMode::Placeholder;
    // E-21 (D-0211 ②): written before the 128 segment's B4 values.
    c.overrides.rate_table = crate::RateTable::Off;
    c
}

/// Encode in chunks of `chunk` interleaved values (0 = one push).
fn encode_chunked(c: EncoderConfig, pcm: &[f32], chunk: usize) -> (Vec<u8>, Encoder) {
    let mut e = encoder_new(c).unwrap();
    if chunk == 0 {
        e.push(pcm).unwrap();
    } else {
        for p in pcm.chunks(chunk) {
            e.push(p).unwrap();
        }
    }
    e.flush().unwrap();
    let mut out = Vec::new();
    e.drain_into(&mut out);
    if let Some(t) = e.info_frame() {
        out[..t.len()].copy_from_slice(t);
    }
    (out, e)
}

fn encode(c: EncoderConfig, pcm: &[f32]) -> Vec<u8> {
    encode_chunked(c, pcm, 0).0
}

/// FNV-1a 64 of a byte stream.
fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325, |h, &x| {
        (h ^ u64::from(x)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The splits fingerprinted: `Equal` (default) and `Audible` must not move, and
/// `AudibleCapped` must equal the ES prototype.
const SPLITS: [GainMsSplit; 3] = [
    GainMsSplit::Equal,
    GainMsSplit::Audible,
    GainMsSplit::AudibleCapped,
];

/// Every `(signal, rate, always, split)` of the set in a fixed order, with its fingerprint.
fn fingerprints() -> Vec<u64> {
    let mut v = Vec::new();
    for sig in Sig::ALL {
        for (fs, kbps) in RATES {
            let pcm = sig.pcm(fs, 1.5);
            for always in [false, true] {
                for split in SPLITS {
                    v.push(fnv(&encode(cfg(fs, kbps, split, always), &pcm)));
                }
            }
        }
    }
    v
}

/// Fingerprints of the S-43 ES prototype (main `f9fb9ca`, before the E-19 clean-up), in
/// the order of [`fingerprints`].
const ES_FINGERPRINTS: [u64; 180] = [
    0x888cd7f18ed52ff6,
    0x12090ab6dfbd3b63,
    0x888cd7f18ed52ff6,
    0x888cd7f18ed52ff6,
    0x12090ab6dfbd3b63,
    0x888cd7f18ed52ff6,
    0xd4fcf2f87abd17de,
    0xca60da2a35e5d02c,
    0xd4fcf2f87abd17de,
    0xd4fcf2f87abd17de,
    0xca60da2a35e5d02c,
    0xd4fcf2f87abd17de,
    0x75c053880a64cdfc,
    0x19822e8737c726f0,
    0x75c053880a64cdfc,
    0x75c053880a64cdfc,
    0x19822e8737c726f0,
    0x75c053880a64cdfc,
    0xac473ec72ea0d375,
    0xfcc7b596e40e165e,
    0xac473ec72ea0d375,
    0xac473ec72ea0d375,
    0xfcc7b596e40e165e,
    0xac473ec72ea0d375,
    0x5d2eb66ca78acf4a,
    0xf511295451813889,
    0x5d2eb66ca78acf4a,
    0x5d2eb66ca78acf4a,
    0xf511295451813889,
    0x5d2eb66ca78acf4a,
    0x67e780ebd154eede,
    0xa3c2e68d0fbf28ea,
    0x67e780ebd154eede,
    0x67e780ebd154eede,
    0xa3c2e68d0fbf28ea,
    0x67e780ebd154eede,
    0xd366ce2eb4308896,
    0xe094976932056f9f,
    0xe094976932056f9f,
    0xd366ce2eb4308896,
    0xe094976932056f9f,
    0xe094976932056f9f,
    0x0387f5d6d8cff4f9,
    0xc48c3896882cb0eb,
    0xc72b3c25a9967269,
    0x0387f5d6d8cff4f9,
    0xc48c3896882cb0eb,
    0xc72b3c25a9967269,
    0x7c28fd360afe7180,
    0xde1baa209ae17f01,
    0x16c00febe77875af,
    0x7c28fd360afe7180,
    0xde1baa209ae17f01,
    0x16c00febe77875af,
    0x8e333cc4957a57c6,
    0xed6b8bad8282110b,
    0xed6b8bad8282110b,
    0x8e333cc4957a57c6,
    0xed6b8bad8282110b,
    0xed6b8bad8282110b,
    0x4cb186c762cfb131,
    0x4cb186c762cfb131,
    0x4cb186c762cfb131,
    0x4cb186c762cfb131,
    0x4cb186c762cfb131,
    0x4cb186c762cfb131,
    0x9ff1d6887137c97e,
    0x9ff1d6887137c97e,
    0x9ff1d6887137c97e,
    0x9ff1d6887137c97e,
    0x9ff1d6887137c97e,
    0x9ff1d6887137c97e,
    0x733a9cca13e964c8,
    0x6c3b34cbdc0d70ac,
    0xdf20f6246b1ef515,
    0x733a9cca13e964c8,
    0x6c3b34cbdc0d70ac,
    0xdf20f6246b1ef515,
    0x1500c7a9d14c170a,
    0xaf489f3d064ee916,
    0x248ce2f4b0996723,
    0x1500c7a9d14c170a,
    0xaf489f3d064ee916,
    0x248ce2f4b0996723,
    0x40e710927ed42e14,
    0x9d26a4ba6a356d74,
    0x9af53df6f886202f,
    0x40e710927ed42e14,
    0x9d26a4ba6a356d74,
    0x9af53df6f886202f,
    0xf6809b3b45530c2a,
    0xc409e7713afcd0be,
    0xf7c9c6d307aa33d9,
    0xf6809b3b45530c2a,
    0xc409e7713afcd0be,
    0xf7c9c6d307aa33d9,
    0x3ef67088eb172297,
    0xe07c90067776e9c3,
    0xa4a13e063b0dba1d,
    0x3ef67088eb172297,
    0xe07c90067776e9c3,
    0xa4a13e063b0dba1d,
    0x2bf0017c2e3a4156,
    0xb55361eeefa995eb,
    0xdc0a4d2a7914083c,
    0x2bf0017c2e3a4156,
    0xb55361eeefa995eb,
    0xdc0a4d2a7914083c,
    0xc7bfd4ec043665fb,
    0x226cbae61fe7fc63,
    0x226cbae61fe7fc63,
    0xc7bfd4ec043665fb,
    0x226cbae61fe7fc63,
    0x226cbae61fe7fc63,
    0xf28f080ab35b3706,
    0x79d93cbd5fab41b0,
    0x79d93cbd5fab41b0,
    0xf28f080ab35b3706,
    0x79d93cbd5fab41b0,
    0x79d93cbd5fab41b0,
    0xd925ba80b7ebeae8,
    0xe790fc142b0e76f9,
    0x683c7baa5ed5f115,
    0x2b547b39c1525700,
    0x0796f76a1c5ad351,
    0x9a2a9820a98c8379,
    0x728bb836749b005f,
    0x66ed963b00ce3562,
    0x66ed963b00ce3562,
    0x728bb836749b005f,
    0x66ed963b00ce3562,
    0x66ed963b00ce3562,
    0xc4a3555dacedfdc6,
    0xc4985f6d4148397d,
    0xc4985f6d4148397d,
    0xc4a3555dacedfdc6,
    0xc4985f6d4148397d,
    0xc4985f6d4148397d,
    0x22ffadcb4391817e,
    0x711d1ab801a9a74c,
    0x711d1ab801a9a74c,
    0x9cf46d0449b9d9a6,
    0xcf75600ab81a2fec,
    0xcf75600ab81a2fec,
    0x2b5404e7417a7334,
    0x4c16f80d2745859a,
    0x4c16f80d2745859a,
    0x2b5404e7417a7334,
    0x4c16f80d2745859a,
    0x4c16f80d2745859a,
    0x80a39c7d151a0fbe,
    0x5ca90afeb1e97b79,
    0x5ca90afeb1e97b79,
    0x80a39c7d151a0fbe,
    0x5ca90afeb1e97b79,
    0x5ca90afeb1e97b79,
    0xd79383ad4909cce3,
    0x3690df27b0529d3e,
    0x3690df27b0529d3e,
    0xd79383ad4909cce3,
    0x3690df27b0529d3e,
    0x3690df27b0529d3e,
    0x40b0e52356cdb886,
    0x259123b9b9c07084,
    0x259123b9b9c07084,
    0x40b0e52356cdb886,
    0x259123b9b9c07084,
    0x259123b9b9c07084,
    0xb8ce5c91e492705a,
    0xe26a2e5c26d0b3d6,
    0xe26a2e5c26d0b3d6,
    0xb8ce5c91e492705a,
    0xe26a2e5c26d0b3d6,
    0xe26a2e5c26d0b3d6,
    0x02d565b5dabfcbf0,
    0x7f8622871aab3143,
    0x7f8622871aab3143,
    0x02d565b5dabfcbf0,
    0x7f8622871aab3143,
    0x7f8622871aab3143,
];

/// Print the fingerprints (run on the ES code to fill [`ES_FINGERPRINTS`]).
#[test]
#[ignore = "prints the fingerprint table"]
fn print_fingerprints() {
    let v = fingerprints();
    println!("const ES_FINGERPRINTS: [u64; {}] = [", v.len());
    for x in &v {
        println!("    0x{x:016x},");
    }
    println!("];");
}

/// ① and the byte-equality condition: `Equal` and `Audible` unchanged, `AudibleCapped` = the
/// ES prototype, over the whole synthetic set.
#[test]
fn bytes_equal_es_prototype() {
    let v = fingerprints();
    assert_eq!(v.len(), ES_FINGERPRINTS.len());
    for (k, (a, b)) in v.iter().zip(&ES_FINGERPRINTS).enumerate() {
        let split = SPLITS[k % 3];
        assert_eq!(a, b, "case {k} ({split:?})");
    }
}

/// The cap rule (12 §3.2.1 v2): capped iff `w_S > w_M` — equality and an M wider than S
/// keep S2.
#[test]
fn cap_rule_boundary() {
    assert!(!gain_ms_capped(0, 0));
    assert!(!gain_ms_capped(100, 100));
    assert!(gain_ms_capped(100, 101));
    assert!(!gain_ms_capped(101, 100));
    assert!(gain_ms_capped(0, 1));
    assert!(!gain_ms_capped(1, 0));
    assert!(!gain_ms_capped(u64::MAX, u64::MAX));
    assert!(gain_ms_capped(u64::MAX - 1, u64::MAX));
}

/// ② L = R and near-mono (S 54 dB under M — never wider than M): `AudibleCapped` =
/// `Audible`, and no granule is capped (the counter still sees the weighted granules).
#[test]
fn lr_and_near_mono_equal_audible() {
    for (fs, kbps) in RATES {
        // `NearMono`'s first half only (S at 0.002 of the noise).
        let mut near = Sig::NearMono.pcm(fs, 2.0);
        near.truncate(near.len() / 4 * 2);
        for (name, pcm) in [("L = R", Sig::Mono.pcm(fs, 1.0)), ("near-mono", near)] {
            for always in [false, true] {
                let a = encode(cfg(fs, kbps, GainMsSplit::Audible, always), &pcm);
                let (c, e) =
                    encode_chunked(cfg(fs, kbps, GainMsSplit::AudibleCapped, always), &pcm, 0);
                assert_eq!(a, c, "{name} {fs} {kbps} {always}");
                let st = e.stats().gain_ms;
                assert_eq!(st.capped, 0, "{name} {fs} {kbps} {always}");
                if always {
                    assert!(st.granules > 0, "{name} {fs} {kbps}");
                }
            }
        }
    }
}

/// ③ In a near-mono-then-wide stereo signal both kinds of granule occur: every capped
/// granule's two units got the 09 §4 split, the others S2's `audible_budget`.
#[test]
fn capped_granules_use_equal_split() {
    for (fs, kbps) in RATES {
        let pcm = Sig::NearMono.pcm(fs, 1.5);
        let c = cfg(fs, kbps, GainMsSplit::AudibleCapped, true);
        let mut e = encoder_new(c).unwrap();
        e.coder_mut().split_log = Some(Vec::new());
        e.push(&pcm).unwrap();
        e.flush().unwrap();
        let log = e.coder_mut().split_log.take().unwrap();
        let (mut capped, mut s2) = (0, 0);
        for u in &log {
            if u.capped {
                capped += 1;
                assert_eq!(u.budget, u.equal, "{fs} {kbps} {u:?}");
            } else {
                s2 += 1;
                assert_eq!(
                    u.budget,
                    audible_budget(u.remaining, &u.w[..u.n], &u.live[..u.n], u.unit),
                    "{fs} {kbps} {u:?}"
                );
            }
        }
        let st = e.stats().gain_ms;
        assert!(
            capped > 0 && s2 > 0,
            "{fs} {kbps}: {capped} capped, {s2} S2"
        );
        assert_eq!(2 * st.capped, capped as u64, "{fs} {kbps}");
        let units_per_gr = 2;
        assert_eq!(st.granules * units_per_gr, log.len() as u64);
        println!(
            "{fs} {kbps}: granules {} capped {} ({:.1} %)",
            st.granules,
            st.capped,
            100.0 * st.capped as f64 / st.granules as f64
        );
    }
}

/// The counter is 0 with `Equal` and `Audible` (it counts caps only) and for L/R-only.
#[test]
fn counter_only_for_capped() {
    let pcm = Sig::WideS.pcm(44_100, 1.0);
    for split in [GainMsSplit::Equal, GainMsSplit::Audible] {
        let (_, e) = encode_chunked(cfg(44_100, 128, split, true), &pcm, 0);
        assert_eq!(e.stats().gain_ms.capped, 0, "{split:?}");
    }
    let mut c = cfg(44_100, 128, GainMsSplit::AudibleCapped, false);
    c.overrides.ms_stereo = MsStereo::LrOnly;
    let (b, e) = encode_chunked(c, &pcm, 0);
    assert_eq!(e.stats().gain_ms, crate::GainMsStats::default());
    let mut eq = cfg(44_100, 128, GainMsSplit::Equal, false);
    eq.overrides.ms_stereo = MsStereo::LrOnly;
    assert_eq!(b, encode(eq, &pcm), "LrOnly: bytes unchanged");
}

/// ④ Refusals: with S1 (`GainMsSplitBoth`), and outside the gain search (`GainMsCombo`).
#[test]
fn refusals() {
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    c.overrides.gain_ms_split = GainMsSplit::AudibleCapped;
    c.overrides.ms_bit_shift = Some(MsBitShift {
        phi_max_pct: 50,
        s_floor: 64,
    });
    assert_eq!(
        encoder_new(c).err(),
        Some(EncodeError::Unsupported(Feature::GainMsSplitBoth))
    );
    for q in [QuantSearch::Hull, QuantSearch::IsoLoop(IsoParts::Full)] {
        let mut c = EncoderConfig::cbr(44_100, 2, 128);
        c.overrides.gain_ms_split = GainMsSplit::AudibleCapped;
        c.overrides.quant_search = q;
        assert_eq!(
            encoder_new(c).err(),
            Some(EncodeError::Unsupported(Feature::GainMsCombo)),
            "{q:?}"
        );
    }
}

/// ⑤ Determinism and chunk-size independence; the stream decodes frame by frame.
#[test]
fn deterministic_chunked_and_decodable() {
    for (fs, kbps) in [(44_100, 128), (22_050, 64)] {
        let pcm = Sig::Wide.pcm(fs, 1.0);
        let c = cfg(fs, kbps, GainMsSplit::AudibleCapped, false);
        let a = encode(c, &pcm);
        assert_eq!(a, encode(c, &pcm));
        for chunk in [2, 1152, 4097 * 2] {
            assert_eq!(a, encode_chunked(c, &pcm, chunk).0, "{fs} chunk {chunk}");
        }
        let mut frames = 0;
        for (k, f) in FrameIter::new(&a).enumerate() {
            if k == 0 && InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
                continue;
            }
            frames += 1;
        }
        assert!(frames > 30, "{fs}: {frames} frames");
        let d = decode_all(
            &a,
            DecoderOptions {
                trim: Trim::Raw,
                output_channels: None,
            },
        );
        assert_eq!(d.audio_frames, frames as u64, "{fs}");
        assert!(
            d.flags
                .iter()
                .all(|(_, f)| !f.concealed && !f.main_data_missing),
            "{fs}: decoder concealed a frame"
        );
    }
}

/// The ES set of S-43 (`docs/design/es/S-43/items.txt`, under `refs/`, not committed).
const ES_ITEMS: [&str; 9] = [
    "extra/corpus/piano-regret.wav",
    "extra/corpus/strings-violin-solo.wav",
    "odaq/corpus/brass-trumpet.wav",
    "odaq/corpus/electronic-synth-dialogue.wav",
    "odaq/corpus/attack-clapping.wav",
    "odaq/corpus/speech-applause.wav",
    "odaq/corpus/acoustic-guitar.wav",
    "odaq/corpus/classical-violin.wav",
    "extra/corpus/rock-fight-them.wav",
];

/// Byte check on the real ES items: prints `item kbps split fnv capped/granules` for
/// `Audible` and `AudibleCapped` at 96 and 128 kbps (run on the ES code and on this code,
/// then compare; E-19 `## 결과` records the comparison).
#[test]
#[ignore = "corpus report (refs/extra, refs/odaq)"]
fn es_items_fingerprints() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../refs");
    for item in ES_ITEMS {
        let Some((fs, 2, x)) = crate::e04b_tests::read_wav(&root.join(item)) else {
            println!("{item}: missing");
            continue;
        };
        for kbps in [96u16, 128] {
            for split in [GainMsSplit::Audible, GainMsSplit::AudibleCapped] {
                let (b, e) = encode_chunked(cfg(fs, kbps, split, false), &x, 0);
                let st = e.stats().gain_ms;
                println!(
                    "{item} {kbps} {split:?} {:016x} {}/{}",
                    fnv(&b),
                    st.capped,
                    st.granules
                );
            }
        }
    }
}

/// Speed (E-19 완료 조건): real-time factor at 128 kbps over the ES items for `Equal`,
/// `Audible` and `AudibleCapped`, best of `E19_REPS` (default 5) passes per split.
#[test]
#[ignore = "speed report (refs/extra, refs/odaq; release build)"]
fn es_items_speed() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../refs");
    let reps: usize = std::env::var("E19_REPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5);
    let items: Vec<(u32, Vec<f32>)> = ES_ITEMS
        .iter()
        .filter_map(|i| crate::e04b_tests::read_wav(&root.join(i)))
        .filter(|w| w.1 == 2)
        .map(|w| (w.0, w.2))
        .collect();
    let secs: f64 = items
        .iter()
        .map(|(fs, x)| x.len() as f64 / 2.0 / f64::from(*fs))
        .sum();
    for split in SPLITS {
        let mut best = f64::MAX;
        for _ in 0..reps {
            let t = std::time::Instant::now();
            for (fs, x) in &items {
                core::hint::black_box(encode(cfg(*fs, 128, split, false), x));
            }
            best = best.min(t.elapsed().as_secs_f64());
        }
        println!(
            "{split:?}: {secs:.1} s audio, best {best:.3} s, x{:.1}",
            secs / best
        );
    }
}
