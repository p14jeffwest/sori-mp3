//! Task E-44 (D-0307 ④·D-0316, C43 m2 — T-135 Ⓜ): the VBR V6 default takes the mono
//! column `L_V_MONO[6] = −495` on a mono stream and the recalibrated global `L_V[6] = −2209`
//! (stereo and the mono base). `Overrides::no_v6_mono_column` (both builds) gives the bytes
//! before E-44 (`L_V_E43`, T-135 Ⓝ). Every other step, CBR and ABR are unchanged.
//!
//! Both builds: the new V6 fingerprints (mono and stereo, two signals), the off path = main
//! `5fe61aa` V6, and V0–V5·V7–V9 = main with and without the knob. With `experiments`: the
//! default V6 = the off path with T-135 Ⓜ's flags (`vbr_l −2209` + `vbr_l_mono −495`), and
//! an explicit `vbr_l_mono` replaces the column's `ΔL`.

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;
#[path = "e21_signals.rs"]
mod sig;

use e09a::md5;
use sig::Kind;
// E-51: the tables before E-51 (the off path `no_vbr_t155`; `e51_vbr_t155` checks the new ones).
use sori_mp3_enc::lab::{
    EncoderConfig, RateMode, L_V_E43, L_V_E50 as L_V, L_V_MONO_E50 as L_V_MONO,
};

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
const KINDS: [Kind; 2] = [Kind::Wide, Kind::Clicks];

fn pcm(k: Kind, nch: u8) -> Vec<f32> {
    sig::signal(k, 44_100, usize::from(nch), SECS)
}

fn vbr(nch: u8, v: u8, off: bool) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, nch, 128);
    c.mode = RateMode::Vbr { quality: v };
    // E-51 (D-0341): fingerprints predate the T-155 rows of V3·V4·V7·V8·V9; pin the off
    // path (`e51_vbr_t155` pins the new bytes).
    c.overrides.no_vbr_t155 = true;
    c.overrides.no_v5_t158 = true;
    c.overrides.no_v6_mono_column = off;
    // E-48 (C53): V7's fingerprints predate the 96 segment; pin its off path.
    c.overrides.no_v7_seg96 = true;
    // Fingerprints predate E-47 (V4·V6 C44 default); pin the off paths (`e47_c44_default`
    // pins the new bytes).
    c.overrides.no_v4_c44 = true;
    c.overrides.no_v6_c44 = true;
    // E-52 (C52): V1's fingerprints predate the two-pass G10 default; pin its off path.
    c.overrides.no_vbr_v1_gk = true;
    c
}

fn fp(c: EncoderConfig, k: Kind) -> String {
    md5(&encode_to_vec(pre89(c), &pcm(k, c.channels)).unwrap())
}

/// New default V6 (this branch): [mono, stereo] × [`KINDS`].
const FP_V6: [[&str; 2]; 2] = [
    [
        "87d9eca309ac240b407f86741a4d72af",
        "8d2b979d1023884797fb7fe93ff52d93",
    ],
    [
        "0f922498486104e4bb920d3ce1e0a3b0",
        "b6b0908927fdeea12183e4c01be994e8",
    ],
];

/// main `5fe61aa` default VBR V0…V9: [mono, stereo] × [`KINDS`] × step.
const FP_MAIN: [[[&str; 10]; 2]; 2] = [
    [
        [
            "fafae2add9feca37c24e08eba756976f",
            "baf386e0a2020acf107ef3b2090bf250",
            "f5d9a2f07715dfa8d650a61acf685016",
            "fb05a1330052a4857b8d8a86ecbed93f",
            "a7c24a5b583b353dd0dfa59ac7fbac17",
            "97f4c373685d0826a4ab71116f3a4f1c",
            "fa7c768f34399fcb49c251740fe4b96b",
            "e685fbfeb9132f4b01414ff315ff99fc",
            "117a3880150827929e4649763efe732e",
            "2f6848229a7f8231dac461ab7bcaad96",
        ],
        [
            "3b7e15e6553eb8c972e8a949691f00ad",
            "ba851ebba7df9147b6eb758e685e4a3a",
            "4e71648bba1e4a4fe371288856fa54b9",
            "63597bd694dde1c54501c3445f154479",
            "4d1a1743fa50e5fb88431ed3e04a7511",
            "c9527fe6615d2b7bf4a272dc472fc7b6",
            "0200c9e19ea874ab638aa097c7d4b748",
            "32b2b20f566afecb1efcef8e6a971ec7",
            "968077c36e0d17ebd9b68cd0c11ca2f5",
            "65419fef5df127ed5187d3f9dd7cbf06",
        ],
    ],
    [
        [
            "29b61558ed911553f23584db9bd192d6",
            "d28be78e5dc001f41ece8a0c8f2d2478",
            "2df7d5dcd1bc2c612be48f5948f972cd",
            "d32415ae71dec5a7fb9681a7e8ff0db7",
            "7bc00bdc72a9fb1b882fb5cfcc122811",
            "e9d43a867b018b107157f00c2afe389d",
            "5c9f96a1d5a1bdefc236c8b5c6e87d91",
            "18ecd01d197289d84cec35ab1e4b4a32",
            "7bafdb1c914b22bb3df9c8dbca416a57",
            "4774650d450afc4d6b0c247cea03ceb1",
        ],
        [
            "77b13626f12a258b00af1fad88f9bc09",
            "d3a07f6168be6ec03dcc7d5022fb9c32",
            "94be6165dd2e18e72fdee8e12152fcf0",
            "ed0ebbb3ae52c11920abebffed592568",
            "6c454da2344b6aab867a64fe42544301",
            "5f2c076e04aa386fac9b7c2e62c04295",
            "290d1f87a393a9c62a72bdb863c48bcd",
            "af07a997e7863a1bb0e72e5d746bcb8a",
            "b3e7922e7c7a65aa61582f1e64d3d17b",
            "48b931b13c2ee85546197c59433d946b",
        ],
    ],
];

#[test]
fn e44_table_cells() {
    assert_eq!(L_V[6], -2209);
    assert_eq!(L_V_MONO[6], -495);
    assert_eq!(L_V_E43[6], -2219);
    // E-48 moved V7 (C53); `no_v6_mono_column` reads only the V6 cell.
    for v in (0..10).filter(|&v| v != 6 && v != 7) {
        assert_eq!(L_V[v], L_V_E43[v], "V{v}");
        assert_eq!(L_V_MONO[v], 0, "V{v}");
    }
}

/// The new V6 default: pinned bytes, and it moved from the off path (mono and stereo).
#[test]
fn e44_default_v6_fingerprints() {
    for (i, nch) in [1u8, 2].into_iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            let got = fp(vbr(nch, 6, false), k);
            assert_eq!(got, FP_V6[i][j], "{nch} ch V6 {k:?}");
            assert_ne!(got, fp(vbr(nch, 6, true), k), "{nch} ch V6 {k:?} moved");
        }
    }
}

/// The off path = main V6; every other step = main with the knob on or off.
#[test]
fn e44_off_path_and_other_steps_are_main() {
    for (i, nch) in [1u8, 2].into_iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            for v in 0..10u8 {
                let want = FP_MAIN[i][j][usize::from(v)];
                assert_eq!(fp(vbr(nch, v, true), k), want, "{nch} ch V{v} {k:?} off");
                if v != 6 {
                    assert_eq!(fp(vbr(nch, v, false), k), want, "{nch} ch V{v} {k:?}");
                }
            }
        }
    }
}

/// CBR and ABR ignore the knob.
#[test]
fn e44_cbr_abr_untouched() {
    for nch in [1u8, 2] {
        for mode in [
            RateMode::Cbr { kbps: 96 },
            RateMode::Cbr { kbps: 128 },
            RateMode::Abr { kbps: 96 },
            RateMode::Abr { kbps: 128 },
        ] {
            let mut c = EncoderConfig::cbr(44_100, nch, 128);
            c.mode = mode;
            let mut d = c;
            d.overrides.no_v6_mono_column = true;
            assert_eq!(fp(c, Kind::Wide), fp(d, Kind::Wide), "{nch} ch {mode:?}");
        }
    }
}

#[test]
#[ignore = "fingerprint dump"]
fn dump_e44() {
    for nch in [1u8, 2] {
        for &k in &KINDS {
            let new: Vec<String> = (0..10u8).map(|v| fp(vbr(nch, v, false), k)).collect();
            let off: Vec<String> = (0..10u8).map(|v| fp(vbr(nch, v, true), k)).collect();
            println!("{nch} {k:?} new {new:?}");
            println!("{nch} {k:?} off {off:?}");
        }
    }
}

#[cfg(feature = "experiments")]
mod knobs {
    use super::*;

    /// The default V6 = the off path with T-135 Ⓜ's flags (`--vbr-l v6:-2209
    /// --vbr-l-mono -495`), mono and stereo.
    #[test]
    fn e44_default_is_t135_m() {
        for nch in [1u8, 2] {
            for &k in &KINDS {
                let mut m = vbr(nch, 6, true);
                m.overrides.vbr_l = Some(-2209);
                m.overrides.vbr_l_mono = -495;
                assert_eq!(fp(vbr(nch, 6, false), k), fp(m, k), "{nch} ch {k:?}");
            }
        }
    }

    /// An explicit `vbr_l_mono` takes the column's place (so Ⓜ's flags on the new default
    /// give the same bytes), and `vbr_l` replaces the base with the column still added.
    #[test]
    fn e44_explicit_knobs_compose() {
        let kind = Kind::Wide;
        let mut m_flags = vbr(1, 6, false);
        m_flags.overrides.vbr_l = Some(-2209);
        m_flags.overrides.vbr_l_mono = -495;
        assert_eq!(fp(m_flags, kind), fp(vbr(1, 6, false), kind));
        let mut base_l = vbr(1, 6, false);
        base_l.overrides.vbr_l = Some(-3000);
        let mut base_ref = vbr(1, 6, true);
        base_ref.overrides.vbr_l = Some(-3495);
        assert_eq!(fp(base_l, kind), fp(base_ref, kind));
        let mut dl_l = vbr(1, 6, false);
        dl_l.overrides.vbr_l_mono = -100;
        let mut dl_ref = vbr(1, 6, true);
        dl_ref.overrides.vbr_l = Some(-2309);
        assert_eq!(fp(dl_l, kind), fp(dl_ref, kind));
    }
}
