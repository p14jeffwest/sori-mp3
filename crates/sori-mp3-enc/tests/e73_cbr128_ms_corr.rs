//! Task E-73 (C65, D-0396): CBR 128 default = T-171 branch Ⓕ — the M/S granule correlation
//! rule `x:20:10` (`max(ρ̄_n, ρ̄_h)`, `t` 0.20, `h` 0.10, entry run 1; design 12 §3.2.4), its
//! attack guard `short,trans,near` (§3.2.4.2, S-73 `gblk`) and diffuse guard `sfm ≥ 0.139`
//! (§3.2.4.3, S-75 `f14`) on the CBR 128 row (`CBR_MS_CORR`). Both builds:
//!
//! - CBR 128 stereo (44.1 and 48 kHz) = the new bytes [`NEW`], not main's ([`MAIN`]) where
//!   the rule takes M/S away;
//! - the off switch `no_cbr_ms_corr` = main's CBR 128 bytes ([`MAIN`]);
//! - mono CBR 128, CBR 128 forced L/R, a native 32 kHz CBR 128 stream, CBR 96·112·160·192,
//!   ABR 128 (E-62's `x:10:10`) and VBR V2·V3 = main's bytes, the switch on or off.
//!
//! `experiments` adds: the new default = T-171 Ⓕ's flags spelled out through the experiment
//! setters on the off path, and `set_ms_corr` alone still gives the bare rule (S-71 path).
//!
//! [`MAIN`] was taken on main `6d7ae4d` (the [`dump`] probe there, default bytes). Inputs:
//! [`bass_and_air`], [`air`] (uncorrelated flat noise, the diffuse guard's case) and
//! `e21_signals.rs` clicks (2 s).

#![cfg(feature = "resample")]

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;
#[path = "e21_signals.rs"]
mod sig;

use e09a::md5;
use sig::{signal, Kind};
use sori_mp3_enc::lab::{EncoderConfig, RateMode, StereoMode};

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
/// `Wide` stands for [`bass_and_air`], `NearMono` for [`air`] here.
const KINDS: [Kind; 3] = [Kind::Wide, Kind::NearMono, Kind::Clicks];

/// Input rate, channels, mode, forced L/R.
#[derive(Clone, Copy, Debug)]
struct Probe(u32, u8, RateMode, bool);

const fn cbr(fs: u32, ch: u8, kbps: u16) -> Probe {
    Probe(fs, ch, RateMode::Cbr { kbps }, false)
}

/// The CBR 128 streams whose bytes move.
const SEG: [Probe; 2] = [cbr(44_100, 2, 128), cbr(48_000, 2, 128)];

/// Streams that keep main's default bytes.
const KEEP: [Probe; 11] = [
    cbr(44_100, 1, 128),
    Probe(44_100, 2, RateMode::Cbr { kbps: 128 }, true),
    cbr(32_000, 2, 128),
    cbr(44_100, 2, 96),
    cbr(44_100, 2, 112),
    cbr(44_100, 2, 160),
    cbr(48_000, 2, 192),
    Probe(44_100, 2, RateMode::Abr { kbps: 128 }, false),
    Probe(48_000, 2, RateMode::Abr { kbps: 128 }, false),
    Probe(44_100, 2, RateMode::Vbr { quality: 2 }, false),
    Probe(44_100, 2, RateMode::Vbr { quality: 3 }, false),
];

fn config(Probe(fs, ch, mode, lr): Probe) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, ch, 128);
    c.mode = mode;
    if lr {
        c.stereo = StereoMode::LeftRight;
    }
    c
}

fn pcm(c: &EncoderConfig, k: Kind) -> Vec<f32> {
    let nch = usize::from(c.channels);
    match k {
        Kind::Wide => bass_and_air(c.sample_rate, nch, SECS, 0.5),
        Kind::NearMono => bass_and_air(c.sample_rate, nch, SECS, 0.0),
        Kind::Clicks => signal(k, c.sample_rate, nch, SECS),
    }
}

/// A common 110 Hz tone of amplitude `bass` (L = R: the granule correlation `ρ_g` is high,
/// so the M/S decision takes M/S) under independent white noise in each channel (every band
/// above the bass uncorrelated: `max(ρ̄_n, ρ̄_h)` near 0) — the case the C65 rule codes L/R.
/// `bass` 0 ([`air`]): the noise alone — flat band densities, the diffuse guard's case.
fn bass_and_air(fs: u32, nch: usize, secs: f32, bass: f64) -> Vec<f32> {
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
        let b = (bass * (w * i as f64).sin()) as f32;
        for c in 0..nch {
            out.push(b + 0.08 * noise(c));
        }
    }
    out
}

/// [`bass_and_air`] without the tone (doc name).
#[allow(dead_code)]
fn air(fs: u32, nch: usize, secs: f32) -> Vec<f32> {
    bass_and_air(fs, nch, secs, 0.0)
}

fn fp(c: EncoderConfig, k: Kind) -> String {
    md5(&encode_to_vec(pre89(c), &pcm(&c, k)).unwrap())
}

fn off(p: Probe) -> EncoderConfig {
    let mut c = config(p);
    c.overrides.no_cbr_ms_corr = true;
    c
}

/// The new default of [`SEG`] × [`KINDS`]. (`air`: the diffuse guard keeps every judged
/// frame M/S; clicks: correlated content — both stay main's bytes.)
const NEW: [[&str; 3]; 2] = [
    [
        "cacdbc340f9a6d29b6e4962fa32975ff",
        "ffa5c287057f09233f1ba6b84d5030ad",
        "ff78773afd58653c373c8f49e6b25218",
    ], // CBR 128 44.1 st
    [
        "ae12e452089b024963f7988928a15317",
        "9de9d13d0822d518f813b8b4d03d446d",
        "4ada460dd4ffc42fba0205074fab16f4",
    ], // CBR 128 48 st
];

/// main's default: [`SEG`] then [`KEEP`], each × [`KINDS`].
const MAIN: [[&str; 3]; 13] = [
    [
        "b315e3e5729b478dcfb62c45b2b114ad",
        "ffa5c287057f09233f1ba6b84d5030ad",
        "ff78773afd58653c373c8f49e6b25218",
    ], // CBR 128 44.1 st
    [
        "d358320c760e174a9701bc9242de7939",
        "9de9d13d0822d518f813b8b4d03d446d",
        "4ada460dd4ffc42fba0205074fab16f4",
    ], // CBR 128 48 st
    [
        "5c13f0b32e8308a41a7913fe5ad401fe",
        "804686a8aeef459836ab5ffab1555e60",
        "6ac46125406f6ce44d3d0bfaff991d82",
    ], // CBR 128 44.1 mono
    [
        "1d1ddd4bf865d8ec85d7c8f145ebdf25",
        "a863eac6a462754ad905fd26181368f6",
        "87998712e3fe3ae63abf76308e553628",
    ], // CBR 128 44.1 st, L/R
    [
        "83b30b6425064fd2b55817fbf6d2f3fa",
        "8839296d47e87187b586c2bb171a91a2",
        "e508b559e4e2b4fd0032f5e04d235cf1",
    ], // CBR 128 32 st
    [
        "f07163d5254f05b1d97097a41ec7635b",
        "98c81b2c5f9348af9f83f60274642f20",
        "7f7285602044122b2ed72fdc7ec76bf2",
    ], // CBR 96 st
    [
        "5c3c56236cfd9880ddd93891f775ab15",
        "77dc9aaab2d540523162e89dec48b3ee",
        "0af41061378b1c85574c64d340b0e024",
    ], // CBR 112 st
    [
        "493803f11bbc1b2ce7d263caedd18d48",
        "f1a1002a3f9b156a63ee742efd311634",
        "24c46cc6aeaf84e29a0636f48ac84a8b",
    ], // CBR 160 st
    [
        "b7b63f50939adc5ffefa260ffc933103",
        "98e64c847ec79220d302121043736ad7",
        "1abdef153189dca5215479581fc33b62",
    ], // CBR 192 48 st
    [
        "e69bd4d69c2196912d1235fc795b21c2",
        "f3b7c990f94823c0e10a788c3703f3ee",
        "5bc383f03ee514c11620041693c4e293",
    ], // ABR 128 44.1 st
    [
        "b329bd2ad0be488695ab11a45c9259a6",
        "3a6596df814082209fa2a4453138af1e",
        "4aab46631db032efbc5bee6f30ee1185",
    ], // ABR 128 48 st
    [
        "7c78a419b10b369d6f2041f4c4bcdf3b",
        "71a019e2ea2a6456b169c46a51632530",
        "94be6165dd2e18e72fdee8e12152fcf0",
    ], // V2 st
    [
        "c7fc29738dfdba2c67c2a9ef7d74e419",
        "bbbfaf673bf7835392c06b2241cfe053",
        "2f11a420534347f8c6c603bfda2af013",
    ], // V3 st
];

/// Prints the default bytes of every probe (run on main for [`MAIN`], here for [`NEW`]).
#[test]
#[ignore = "fingerprint dump"]
fn dump() {
    for &p in SEG.iter().chain(&KEEP) {
        let row: Vec<String> = KINDS.iter().map(|&k| fp(config(p), k)).collect();
        println!("{p:?} {row:?}");
    }
}

#[test]
fn e73_cbr128_default_is_branch_f() {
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
fn e73_off_switch_is_main() {
    for (i, &p) in SEG.iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            assert_eq!(fp(off(p), k), MAIN[i][j], "{p:?} {k:?}");
        }
    }
}

#[test]
fn e73_other_streams_keep_main() {
    for (i, &p) in KEEP.iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            assert_eq!(fp(config(p), k), MAIN[SEG.len() + i][j], "{p:?} {k:?}");
            // The off switch touches only the CBR 128 row.
            assert_eq!(fp(off(p), k), MAIN[SEG.len() + i][j], "{p:?} {k:?} off");
        }
    }
}

/// T-171 Ⓕ = `--ms-corr x:20:10 --ms-guard short,trans,near --ms-diffuse sfm:ge:0.139` on
/// main's CBR 128: spelled out on the off path through the experiment setters, the same bytes
/// as the new default. `set_ms_corr` alone replaces the whole default (its guards cleared):
/// on the default path the same bytes as on the off path (S-71/S-73's bare rule), and on
/// [`air`] not the default's (the diffuse guard matters there).
#[cfg(feature = "experiments")]
#[test]
fn e73_default_is_t171_f_flags() {
    use sori_mp3_enc::lab::diffuse::{Guard, Term};
    use sori_mp3_enc::{
        lab::{ms_guard, CorrMeasure, MsCorr},
        Encoder,
    };
    let x20 = MsCorr {
        measure: CorrMeasure::Joint,
        t: 20,
        h: 10,
        k: 1,
    };
    let f14 = Guard {
        terms: [
            Term {
                feat: 6,
                ge: true,
                milli: 139,
            },
            Term {
                feat: 0,
                ge: true,
                milli: 0,
            },
        ],
        n: 1,
    };
    let enc = |c: EncoderConfig, k: Kind, arm: u8| {
        let mut e = Encoder::new(pre89(c)).unwrap();
        if arm >= 1 {
            e.set_ms_corr(x20).unwrap();
        }
        if arm >= 2 {
            e.set_ms_guard(ms_guard::SHORT | ms_guard::TRANS | ms_guard::NEAR)
                .unwrap();
            e.set_ms_diffuse(f14).unwrap();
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
    for &p in &SEG {
        for &k in &KINDS {
            let def = enc(config(p), k, 0);
            assert_eq!(enc(off(p), k, 2), def, "{p:?} {k:?} Ⓕ flags");
            assert_eq!(
                enc(config(p), k, 1),
                enc(off(p), k, 1),
                "{p:?} {k:?} bare rule"
            );
        }
        assert_ne!(
            enc(config(p), Kind::NearMono, 1),
            enc(config(p), Kind::NearMono, 0),
            "{p:?} air: the diffuse guard"
        );
    }
}
