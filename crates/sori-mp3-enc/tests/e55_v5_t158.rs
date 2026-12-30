//! Task E-55 (D-0349 ②·D-0350): the VBR V5 default is T-158 `F″` (C56 V5 — `cd40M` + the
//! kbps floor guard `ρ` 2 %): its `vbr::VBR_T155` row holds the key 96, the cd40 knobs, `L`
//! −2895, the mono column −495 and the guard, which runs on the regular path in both builds.
//! `Overrides::no_v5_t158` (both builds) gives main's V5 bytes before E-55; every other step,
//! CBR and ABR are unchanged.
//!
//! Both builds: the new V5 fingerprints (mono and stereo, two signals) moved from main, the
//! off path = main (`6376bf9`, = `e51_vbr_t155`'s V5 row), the other steps / CBR / ABR ignore
//! the switch; with `experiments` the default = the T-158 flags spelled out (the guard set
//! through `Encoder::set_vbr_kbps_floor` — the same code path).

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;
#[path = "e21_signals.rs"]
mod sig;

use e09a::md5;
use sig::Kind;
use sori_mp3_enc::lab::{EncoderConfig, RateMode, L_V, L_V_MONO, SEG_V, VBR_T155};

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

const SECS: f32 = 2.0;
const KINDS: [Kind; 2] = [Kind::Wide, Kind::Clicks];

fn pcm(k: Kind, nch: u8) -> Vec<f32> {
    sig::signal(k, 44_100, usize::from(nch), SECS)
}

fn vbr(nch: u8, v: u8, off: bool) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, nch, 128);
    c.mode = RateMode::Vbr { quality: v };
    c.overrides.no_v5_t158 = off;
    c
}

fn fp(c: EncoderConfig, k: Kind) -> String {
    md5(&encode_to_vec(c, &pcm(k, c.channels)).unwrap())
}

/// main (`6376bf9`, before E-55) VBR V5: [mono, stereo][`KINDS`].
const FP_MAIN_V5: [[&str; 2]; 2] = [
    [
        "97f4c373685d0826a4ab71116f3a4f1c",
        "c9527fe6615d2b7bf4a272dc472fc7b6",
    ],
    [
        "e9d43a867b018b107157f00c2afe389d",
        "5f2c076e04aa386fac9b7c2e62c04295",
    ],
];

/// The new V5 default (T-158 `F″`): [mono, stereo][`KINDS`].
const FP_NEW_V5: [[&str; 2]; 2] = [
    [
        "32df3b644c2cae60736753f08e143033",
        "50fa37f1e89578f4db0b624fc97b644c",
    ],
    [
        "3ba17083665527db5ab3991922345cc6",
        "9c6ee96d00921efe9c5681b0e9de85a2",
    ],
];

#[test]
fn e55_table_cell() {
    let r = VBR_T155[5].unwrap();
    assert_eq!(SEG_V[5], 96);
    assert_eq!((L_V[5], L_V_MONO[5]), (-2895, -495));
    assert_eq!(r.kbps_floor.map(|f| f.rho), Some(20));
}

#[test]
fn e55_default_fingerprints() {
    for (i, nch) in [1u8, 2].into_iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            let got = fp(vbr(nch, 5, false), k);
            assert_eq!(got, FP_NEW_V5[i][j], "{nch} ch {k:?}");
            assert_ne!(got, FP_MAIN_V5[i][j], "{nch} ch {k:?} moved");
        }
    }
}

#[test]
fn e55_off_path_is_main() {
    for (i, nch) in [1u8, 2].into_iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            assert_eq!(fp(vbr(nch, 5, true), k), FP_MAIN_V5[i][j], "{nch} ch {k:?}");
        }
    }
}

/// Every other step, CBR and ABR (the 96 key V5 shares) ignore the switch.
#[test]
fn e55_outside_v5_untouched() {
    for nch in [1u8, 2] {
        for v in (0..10u8).filter(|&v| v != 5) {
            assert_eq!(
                fp(vbr(nch, v, false), Kind::Wide),
                fp(vbr(nch, v, true), Kind::Wide),
                "{nch} ch V{v}"
            );
        }
        for mode in [
            RateMode::Cbr { kbps: 96 },
            RateMode::Cbr { kbps: 128 },
            RateMode::Abr { kbps: 96 },
            RateMode::Abr { kbps: 112 },
        ] {
            let mut c = EncoderConfig::cbr(44_100, nch, 128);
            c.mode = mode;
            let mut d = c;
            d.overrides.no_v5_t158 = true;
            assert_eq!(fp(c, Kind::Wide), fp(d, Kind::Wide), "{nch} ch {mode:?}");
        }
    }
}

/// With `experiments`: the default = T-158's `F″` flags spelled out on main's V5 (the guard
/// through `set_vbr_kbps_floor`, the streaming encoder as the harness).
#[cfg(feature = "experiments")]
#[test]
fn e55_default_is_the_t158_flags() {
    use sori_mp3_enc::{
        lab::{DenseGuard, KbpsFloor, VbrRef},
        Encoder,
    };
    let run = |c: EncoderConfig, kf: Option<KbpsFloor>, k: Kind| {
        let mut e = Encoder::new(c).unwrap();
        if let Some(f) = kf {
            e.set_vbr_kbps_floor(f).unwrap();
        }
        let mut out = Vec::new();
        e.push(&pcm(k, c.channels)).unwrap();
        e.flush().unwrap();
        e.drain_into(&mut out);
        md5(&out)
    };
    for nch in [1u8, 2] {
        for &k in &KINDS {
            let mut f = vbr(nch, 5, true);
            let o = &mut f.overrides;
            o.vbr_ref = VbrRef::Loop(5);
            o.vbr_short_dl = 768;
            o.vbr_ref_dense = Some(DenseGuard { lo: 40, sep: false });
            o.vbr_l_mono = -495;
            o.vbr_l = Some(-2895);
            assert_eq!(
                run(vbr(nch, 5, false), None, k),
                run(f, Some(KbpsFloor { rho: 20 }), k),
                "{nch} ch {k:?}"
            );
        }
    }
}

#[test]
#[ignore = "fingerprint dump"]
fn dump_e55() {
    for nch in [1u8, 2] {
        for &k in &KINDS {
            println!("NEW {nch} {k:?} {}", fp(vbr(nch, 5, false), k));
        }
    }
}
