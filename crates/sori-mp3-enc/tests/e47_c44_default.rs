//! Task E-47 (D-0316 ③·D-0319·D-0321 ②): the VBR V4 default = C44 `c1` (T-145: `loop:5:1:2`
//! with C45 768, `L` −3865) and the V6 default = C44 `cd40` (T-140: `loop:5` with C45 768 and
//! the dense guard `lo:40`, `L` −2108 on the E-44 mono column), from the one const table
//! `vbr::C44_V`. `Overrides::no_v4_c44` / `no_v6_c44` (both builds) give main's bytes after
//! E-44. Every other step, CBR and ABR are unchanged.
//!
//! Both builds: the new V4·V6 fingerprints (mono and stereo, two signals), the off paths =
//! main after E-44, other steps = main with the switches on or off. With `experiments`: the
//! default = the off path with the T-145/T-140 flags (`--vbr-ref loop:5:1:2 --vbr-short-dl
//! 768 --vbr-l v4:-3865`, `--vbr-ref loop:5 --vbr-short-dl 768 --vbr-ref-dense lo:40
//! --vbr-l v6:-2108`).

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;
#[path = "e21_signals.rs"]
mod sig;

use e09a::md5;
use sig::Kind;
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
const KINDS: [Kind; 2] = [Kind::Wide, Kind::Clicks];

fn pcm(k: Kind, fs: u32, nch: u8) -> Vec<f32> {
    sig::signal(k, fs, usize::from(nch), SECS)
}

fn vbr_at(fs: u32, nch: u8, v: u8, off: bool) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, 128);
    c.mode = RateMode::Vbr { quality: v };
    // E-51 (D-0341): fingerprints predate the T-155 rows of V3·V4·V7·V8·V9; pin the off
    // path (`e51_vbr_t155` pins the new bytes).
    c.overrides.no_vbr_t155 = true;
    c.overrides.no_v5_t158 = true;
    c.overrides.no_v4_c44 = off;
    c.overrides.no_v6_c44 = off;
    // E-48 (C53): V7's fingerprints predate the 96 segment; pin its off path.
    c.overrides.no_v7_seg96 = true;
    // E-52 (C52): V1's fingerprints predate the two-pass G10 default; pin its off path.
    c.overrides.no_vbr_v1_gk = true;
    c
}

fn vbr(nch: u8, v: u8, off: bool) -> EncoderConfig {
    vbr_at(44_100, nch, v, off)
}

fn fp(c: EncoderConfig, k: Kind) -> String {
    md5(&encode_to_vec(pre89(c), &pcm(k, c.sample_rate, c.channels)).unwrap())
}

/// New default (this branch): [V4, V6] × [mono, stereo] × [`KINDS`].
const FP_NEW: [[[&str; 2]; 2]; 2] = [
    [
        [
            "89ef3f91108faf3bb2f153bb47145f7f",
            "1ca38cb7871fbbdc5e0258ed3d401d2d",
        ],
        [
            "5ca8e3c2c64b00da077ec2953be167bf",
            "e83abd118f8d2c765f70909e00a75ddb",
        ],
    ],
    [
        [
            "194b8ef7dea4da85e5f113b1d449b70e",
            "49b2decdf760fdff2069e84a30296aa0",
        ],
        [
            "627a12e85b0439b187d0079952474763",
            "6362e46c83237013ef3d64ea5b77832d",
        ],
    ],
];

/// main after E-44 — V6 (`e44_v6_mono_column` `FP_V6`): [mono, stereo] × [`KINDS`].
const MAIN_V6: [[&str; 2]; 2] = [
    [
        "87d9eca309ac240b407f86741a4d72af",
        "8d2b979d1023884797fb7fe93ff52d93",
    ],
    [
        "0f922498486104e4bb920d3ce1e0a3b0",
        "b6b0908927fdeea12183e4c01be994e8",
    ],
];

/// main `5fe61aa` default VBR V0…V9 (`e44_v6_mono_column` `FP_MAIN`; V6 there is before
/// E-44 — [`MAIN_V6`] takes its place): [mono, stereo] × [`KINDS`] × step.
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

fn main_fp(i: usize, j: usize, v: u8) -> &'static str {
    if v == 6 {
        MAIN_V6[i][j]
    } else {
        FP_MAIN[i][j][usize::from(v)]
    }
}

/// The new V4·V6 defaults: pinned bytes, moved from the off path (mono and stereo).
#[test]
fn e47_default_v4_v6_fingerprints() {
    for (i, nch) in [1u8, 2].into_iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            for (s, v) in [4u8, 6].into_iter().enumerate() {
                let got = fp(vbr(nch, v, false), k);
                assert_eq!(got, FP_NEW[s][i][j], "{nch} ch V{v} {k:?}");
                assert_ne!(got, main_fp(i, j, v), "{nch} ch V{v} {k:?} moved");
            }
        }
    }
}

/// The off paths = main after E-44 (V4·V6); every other step = main with them on or off.
#[test]
fn e47_off_paths_and_other_steps_are_main() {
    for (i, nch) in [1u8, 2].into_iter().enumerate() {
        for (j, &k) in KINDS.iter().enumerate() {
            for v in 0..10u8 {
                let want = main_fp(i, j, v);
                assert_eq!(fp(vbr(nch, v, true), k), want, "{nch} ch V{v} {k:?} off");
                if v != 4 && v != 6 {
                    assert_eq!(fp(vbr(nch, v, false), k), want, "{nch} ch V{v} {k:?}");
                }
            }
        }
    }
}

/// One switch leaves the other step's default alone.
#[test]
fn e47_switches_are_per_step() {
    for nch in [1u8, 2] {
        let mut c = vbr(nch, 4, false);
        c.overrides.no_v6_c44 = true;
        assert_eq!(
            fp(c, Kind::Clicks),
            fp(vbr(nch, 4, false), Kind::Clicks),
            "{nch} V4"
        );
        let mut c = vbr(nch, 6, false);
        c.overrides.no_v4_c44 = true;
        assert_eq!(
            fp(c, Kind::Clicks),
            fp(vbr(nch, 6, false), Kind::Clicks),
            "{nch} V6"
        );
    }
}

/// CBR and ABR ignore the switches (VBR V4·V6 has no LSF stream: `Unsupported(VbrPath)`);
/// a 32 kHz input takes the rows.
#[test]
fn e47_cbr_abr_untouched() {
    for nch in [1u8, 2] {
        // 32 kHz input (MPEG-1 stream) takes the rows; the bytes move with the switches.
        for v in [4u8, 6] {
            let a = fp(vbr_at(32_000, nch, v, false), Kind::Wide);
            assert_ne!(
                a,
                fp(vbr_at(32_000, nch, v, true), Kind::Wide),
                "32k {nch} V{v}"
            );
        }
        for mode in [
            RateMode::Cbr { kbps: 96 },
            RateMode::Cbr { kbps: 128 },
            RateMode::Abr { kbps: 96 },
            RateMode::Abr { kbps: 128 },
        ] {
            let mut c = EncoderConfig::cbr(44_100, nch, 128);
            c.mode = mode;
            let mut d = c;
            d.overrides.no_v4_c44 = true;
            d.overrides.no_v6_c44 = true;
            assert_eq!(fp(c, Kind::Wide), fp(d, Kind::Wide), "{nch} ch {mode:?}");
        }
    }
}

#[test]
#[ignore = "fingerprint dump"]
fn dump_e47() {
    for v in [4u8, 6] {
        for nch in [1u8, 2] {
            let new: Vec<String> = KINDS.iter().map(|&k| fp(vbr(nch, v, false), k)).collect();
            println!("V{v} {nch} {new:?}");
        }
    }
}

#[cfg(feature = "experiments")]
mod knobs {
    use super::*;
    use sori_mp3_enc::lab::{DenseGuard, LoopCap, VbrRef};

    /// The default V4·V6 = the off path with the T-145 `c1` / T-140 `cd40` flags.
    #[test]
    fn e47_default_is_the_flags() {
        for nch in [1u8, 2] {
            for &k in &KINDS {
                let mut m = vbr(nch, 4, true);
                m.overrides.vbr_ref = VbrRef::Loop(5);
                m.overrides.vbr_ref_cap = LoopCap { coarse: 1, fine: 2 };
                m.overrides.vbr_short_dl = 768;
                m.overrides.vbr_l = Some(-3865);
                assert_eq!(fp(vbr(nch, 4, false), k), fp(m, k), "{nch} ch V4 {k:?}");
                let mut m = vbr(nch, 6, true);
                m.overrides.vbr_ref = VbrRef::Loop(5);
                m.overrides.vbr_short_dl = 768;
                m.overrides.vbr_ref_dense = Some(DenseGuard { lo: 40, sep: false });
                m.overrides.vbr_l = Some(-2108);
                assert_eq!(fp(vbr(nch, 6, false), k), fp(m, k), "{nch} ch V6 {k:?}");
            }
        }
    }
}
