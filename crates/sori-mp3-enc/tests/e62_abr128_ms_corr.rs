//! Task E-62 (C65, D-0368 ②·D-0369): ABR 128 default = T-164 branch A — the M/S granule
//! correlation rule `x:10:10` (`max(ρ̄_n, ρ̄_h)`, `t` 0.10, `h` 0.10, entry run 1; design 12
//! §3.2.4) on the ABR 128 row. Both builds:
//!
//! - ABR 128 stereo (44.1 and 48 kHz) = the new bytes [`NEW`], not main's ([`MAIN`]);
//! - the off switch `no_abr_ms_corr` = main's ABR 128 bytes ([`MAIN`]);
//! - mono ABR 128, ABR 96·112·160·192, CBR 128 and VBR V2 = main's bytes, the switch on or
//!   off.
//!
//! `experiments` adds: the new default = the rule spelled out (`Encoder::set_ms_corr`) on
//! the off path, and the CBR 128 experiment path (`x:20:10`, S-73) still moves bytes.
//!
//! [`MAIN`] was taken on main `81b877f` (a one-off dump there with the same probes). Inputs:
//! [`bass_and_air`] and `e21_signals.rs` clicks (2 s).

#![cfg(feature = "resample")]

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;
#[path = "e21_signals.rs"]
mod sig;

use e09a::md5;
use sig::{signal, Kind};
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

/// Tasks E-89·E-90·E-91 (D-0469·D-0470·D-0471): the bytes pinned here are main's before C70
/// became the CBR 256 / VBR V2 default, C71 the CBR 112 / 128 default and all3 the VBR V2
/// default — the off paths (`no_hf21`, `no_rescue`, `no_v2_all3`; task E-93 (D-0475): and
/// `no_hf_keep` for C74's V0·V2·V4 hold; task E-94b (D-0487): and `no_region_search`, the
/// Huffman region search of every stream; task E-95 (D-0513): and `no_short_dl`, V2's
/// SHORT-granule `ΔL`; task E-96 (D-0560): and `no_c320_qc`, CBR 320's QC bundle).
fn pre89(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.no_hf21 = true;
    c.overrides.no_rescue = true;
    c.overrides.no_v2_all3 = true;
    c.overrides.no_hf_keep = true;
    c.overrides.no_region_search = true;
    c.overrides.no_short_dl = true;
    c.overrides.no_c320_qc = true;
    c
}

const SECS: f32 = 2.0;
/// `Wide` stands for [`bass_and_air`] here.
const KINDS: [Kind; 2] = [Kind::Wide, Kind::Clicks];

/// Input rate, channels, mode.
#[derive(Clone, Copy, Debug)]
struct Probe(u32, u8, RateMode);

const fn abr(fs: u32, ch: u8, kbps: u16) -> Probe {
    Probe(fs, ch, RateMode::Abr { kbps })
}

/// The ABR 128 streams whose bytes move.
const SEG: [Probe; 2] = [abr(44_100, 2, 128), abr(48_000, 2, 128)];

/// Streams that keep main's default bytes.
const KEEP: [Probe; 7] = [
    abr(44_100, 1, 128),
    abr(44_100, 2, 96),
    abr(44_100, 2, 112),
    abr(44_100, 2, 160),
    abr(44_100, 2, 192),
    Probe(44_100, 2, RateMode::Cbr { kbps: 128 }),
    Probe(44_100, 2, RateMode::Vbr { quality: 2 }),
];

fn config(Probe(fs, ch, mode): Probe) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = mode;
    c
}

fn off(p: Probe) -> EncoderConfig {
    let mut c = config(p);
    c.overrides.no_abr_ms_corr = true;
    c
}

/// E-73 (D-0396): [`MAIN`]'s CBR 128 row predates CBR 128's own M/S correlation row — the
/// probes take its off switch (`e73_cbr128_ms_corr` pins the new bytes).
fn pinned(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.no_cbr_ms_corr = true;
    c
}

fn pcm(c: &EncoderConfig, k: Kind) -> Vec<f32> {
    let nch = usize::from(c.channels);
    match k {
        Kind::Wide => bass_and_air(c.sample_rate, nch, SECS),
        _ => signal(k, c.sample_rate, nch, SECS),
    }
}

/// A loud common 110 Hz tone (L = R: the granule correlation `ρ_g` is high, so the M/S
/// decision takes M/S) under independent white noise in each channel (every band above the
/// bass uncorrelated: `max(ρ̄_n, ρ̄_h)` near 0) — the case the C65 rule codes L/R.
fn bass_and_air(fs: u32, nch: usize, secs: f32) -> Vec<f32> {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let n = (secs * fs as f32) as usize;
    let mut seed = [0x9e37_79b9_7f4a_7c15u64, 0x2545_f491_4f6c_dd1d];
    let mut noise = |c: usize| {
        let x = &mut seed[c];
        *x ^= *x << 13;
        *x ^= *x >> 7;
        *x ^= *x << 17;
        #[allow(clippy::cast_precision_loss)]
        let v = (*x >> 40) as f32 / (1u64 << 24) as f32 - 0.5;
        v
    };
    let w = 2.0 * core::f64::consts::PI * 110.0 / f64::from(fs);
    let mut out = Vec::with_capacity(n * nch);
    for i in 0..n {
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        let bass = (0.5 * (w * i as f64).sin()) as f32;
        for c in 0..nch {
            out.push(bass + 0.08 * noise(c));
        }
    }
    out
}

fn fp(c: EncoderConfig, k: Kind) -> String {
    md5(&encode_to_vec(pre89(c), &pcm(&c, k)).unwrap())
}

/// The new default of [`SEG`] × [`KINDS`].
/// (Clicks: correlated content, the rule keeps M/S — the bytes stay main's.)
const NEW: [[&str; 2]; 2] = [
    [
        "e69bd4d69c2196912d1235fc795b21c2",
        "5bc383f03ee514c11620041693c4e293",
    ], // ABR 128 44.1 st
    [
        "b329bd2ad0be488695ab11a45c9259a6",
        "4aab46631db032efbc5bee6f30ee1185",
    ], // ABR 128 48 st
];

/// main's default: [`SEG`] then [`KEEP`], each × [`KINDS`].
const MAIN: [[&str; 2]; 9] = [
    [
        "7a921310fb3909aa8b2eb1cb95c112d4",
        "5bc383f03ee514c11620041693c4e293",
    ], // ABR 128 44.1 st
    [
        "b637970f33a688f89a92bc1f3e8397e8",
        "4aab46631db032efbc5bee6f30ee1185",
    ], // ABR 128 48 st
    [
        "c8504870478874bde6e261fa5f3ad776",
        "40f99a066c0d277f9145058a2c5169a7",
    ], // ABR 128 44.1 mono
    [
        "a612656b8d8bddea52f5c33e5ee8b0a1",
        "c826d3ddbe668e82a9d567c0a81d5add",
    ], // ABR 96 st
    [
        "cae0667c99752a27120e03f78668c919",
        "ba627f02deea6a71b1b5558d87ae7116",
    ], // ABR 112 st
    [
        "4a0616678eb4980db4b1c4de5536ab5f",
        "6a7ca983b45861767ae73ae3f09f369a",
    ], // ABR 160 st
    [
        "9e83c5e25343e18f285e187e646230bc",
        "1a70bbcffd96bbebd81c0b8268f0862b",
    ], // ABR 192 st
    [
        "b315e3e5729b478dcfb62c45b2b114ad",
        "ff78773afd58653c373c8f49e6b25218",
    ], // CBR 128 st
    [
        "7c78a419b10b369d6f2041f4c4bcdf3b",
        "94be6165dd2e18e72fdee8e12152fcf0",
    ], // V2 st
];

#[test]
#[ignore = "fingerprint dump"]
fn dump() {
    for &p in SEG.iter().chain(&KEEP) {
        for &k in &KINDS {
            println!("{p:?} {k:?} new {} off {}", fp(config(p), k), fp(off(p), k));
        }
    }
}

#[test]
fn e62_abr128_default_is_branch_a() {
    for (i, &p) in SEG.iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            let got = fp(config(p), k);
            assert_eq!(got, NEW[i][j], "{p:?} {k:?}");
            if k == Kind::Wide {
                assert_ne!(got, MAIN[i][j], "{p:?} {k:?}: still main's bytes");
            }
        }
    }
}

#[test]
fn e62_off_switch_is_main() {
    for (i, &p) in SEG.iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            assert_eq!(fp(off(p), k), MAIN[i][j], "{p:?} {k:?}");
        }
    }
}

#[test]
fn e62_other_streams_keep_main() {
    for (i, &p) in KEEP.iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            assert_eq!(
                fp(pinned(config(p)), k),
                MAIN[SEG.len() + i][j],
                "{p:?} {k:?}"
            );
            // The off switch touches only the ABR 128 row.
            assert_eq!(
                fp(pinned(off(p)), k),
                MAIN[SEG.len() + i][j],
                "{p:?} {k:?} off"
            );
        }
    }
}

/// T-164 A = `--ms-corr x:10:10` on main's ABR 128: spelled out on the off path through the
/// experiment setter, the same bytes as the new default; the CBR 128 experiment path
/// (`x:20:10`, S-73's loop) still works.
#[cfg(feature = "experiments")]
#[test]
fn e62_default_is_t164_a_flags() {
    use sori_mp3_enc::{
        lab::{CorrMeasure, MsCorr},
        Encoder,
    };
    let enc = |c: EncoderConfig, k: Kind, r: Option<MsCorr>| {
        let mut e = Encoder::new(pre89(c)).unwrap();
        if let Some(r) = r {
            e.set_ms_corr(r).unwrap();
        }
        let mut out = Vec::new();
        e.push(&pcm(&c, k)).unwrap();
        e.flush().unwrap();
        e.drain_into(&mut out);
        if let Some(tag) = e.info_frame() {
            out[..tag.len()].copy_from_slice(tag);
        }
        md5(&out)
    };
    let rule = |t: i8| MsCorr {
        measure: CorrMeasure::Joint,
        t,
        h: 10,
        k: 1,
    };
    for &p in &SEG {
        for &k in &KINDS {
            assert_eq!(
                enc(off(p), k, Some(rule(10))),
                enc(config(p), k, None),
                "{p:?} {k:?}"
            );
        }
    }
    let cbr = pinned(config(Probe(44_100, 2, RateMode::Cbr { kbps: 128 })));
    assert_ne!(
        enc(cbr, Kind::Wide, Some(rule(20))),
        enc(cbr, Kind::Wide, None),
        "CBR 128 x:20:10"
    );
}
