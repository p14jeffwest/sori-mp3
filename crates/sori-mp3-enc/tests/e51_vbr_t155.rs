//! Task E-51 (D-0335 ④·D-0341): the VBR V3·V4·V7·V8·V9 defaults are the T-155 forms that
//! passed rule D — one const table `VBR_T155` (V3·V4 on V2's key 160 + C44 c1 + mono column
//! −495, V7 cd40 on the 96 key, V8 c1, V9 c1 + an 11.25 kHz lowpass on stereo only, each with
//! its calibrated `L`). `Overrides::no_vbr_t155` (both builds) gives those steps' bytes of
//! main before E-51; V0–V2, V5, V6, CBR and ABR are unchanged.
//!
//! Both builds: the new fingerprints (mono and stereo, two signals) moved from main, the off
//! path = main (`87e49c6`), every other step = main, CBR/ABR ignore the knob, the stream
//! rates and the Xing quality field.

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;
#[path = "e21_signals.rs"]
mod sig;

use e09a::md5;
use sig::Kind;
use sori_mp3_enc::lab::{
    EncoderConfig, RateMode, L_V, L_V_E50, L_V_MONO, L_V_MONO_E50, SEG_V, SEG_V_E50, VBR_T155,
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
/// The steps with a T-155 row.
const ROWS: [u8; 5] = [3, 4, 7, 8, 9];

fn pcm(k: Kind, nch: u8) -> Vec<f32> {
    sig::signal(k, 44_100, usize::from(nch), SECS)
}

fn vbr(nch: u8, v: u8, off: bool) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, nch, 128);
    c.mode = RateMode::Vbr { quality: v };
    c.overrides.no_vbr_t155 = off;
    c.overrides.no_v5_t158 = true;
    // E-52 (C52): V1's fingerprints predate the two-pass G10 default; pin its off path.
    c.overrides.no_vbr_v1_gk = true;
    // E-83 (D-0437): V4's fingerprints predate the G-k + C68 bundle; pin its off path
    // (`e83_vbr_v4_gk.rs` pins the new bytes).
    c.overrides.no_vbr_v4_gk = true;
    c
}

fn fp(c: EncoderConfig, k: Kind) -> String {
    md5(&encode_to_vec(pre89(c), &pcm(k, c.channels)).unwrap())
}

/// main (`87e49c6`, before E-51) VBR V0…V9: [step][mono, stereo][`KINDS`].
const FP_MAIN: [[[&str; 2]; 2]; 10] = [
    [
        [
            "fafae2add9feca37c24e08eba756976f",
            "3b7e15e6553eb8c972e8a949691f00ad",
        ],
        [
            "29b61558ed911553f23584db9bd192d6",
            "77b13626f12a258b00af1fad88f9bc09",
        ],
    ],
    [
        [
            "baf386e0a2020acf107ef3b2090bf250",
            "ba851ebba7df9147b6eb758e685e4a3a",
        ],
        [
            "d28be78e5dc001f41ece8a0c8f2d2478",
            "d3a07f6168be6ec03dcc7d5022fb9c32",
        ],
    ],
    [
        [
            "f5d9a2f07715dfa8d650a61acf685016",
            "4e71648bba1e4a4fe371288856fa54b9",
        ],
        [
            "2df7d5dcd1bc2c612be48f5948f972cd",
            "94be6165dd2e18e72fdee8e12152fcf0",
        ],
    ],
    [
        [
            "fb05a1330052a4857b8d8a86ecbed93f",
            "63597bd694dde1c54501c3445f154479",
        ],
        [
            "d32415ae71dec5a7fb9681a7e8ff0db7",
            "ed0ebbb3ae52c11920abebffed592568",
        ],
    ],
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
            "97f4c373685d0826a4ab71116f3a4f1c",
            "c9527fe6615d2b7bf4a272dc472fc7b6",
        ],
        [
            "e9d43a867b018b107157f00c2afe389d",
            "5f2c076e04aa386fac9b7c2e62c04295",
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
    [
        [
            "97739766156e43761ff96ae07f93b410",
            "2747b579e7af4f606b7eea0c8886fe24",
        ],
        [
            "18b16c5acdf022b0e94a2226a5b0edab",
            "a138f5c6493ece15a765501d7cd12c9e",
        ],
    ],
    [
        [
            "117a3880150827929e4649763efe732e",
            "968077c36e0d17ebd9b68cd0c11ca2f5",
        ],
        [
            "7bafdb1c914b22bb3df9c8dbca416a57",
            "b3e7922e7c7a65aa61582f1e64d3d17b",
        ],
    ],
    [
        [
            "2f6848229a7f8231dac461ab7bcaad96",
            "65419fef5df127ed5187d3f9dd7cbf06",
        ],
        [
            "4774650d450afc4d6b0c247cea03ceb1",
            "48b931b13c2ee85546197c59433d946b",
        ],
    ],
];

/// This branch's default of the five row steps (`ROWS` order): [mono, stereo][`KINDS`].
const FP_NEW: [[[&str; 2]; 2]; 5] = [
    [
        [
            "b0a5ddb8e2c3e16d678c4611f4f17549",
            "dd12677e8687ea3cb5af0a9b2eebdb79",
        ],
        [
            "a7540beead28cd67ac6e3c05672bb66a",
            "2f11a420534347f8c6c603bfda2af013",
        ],
    ],
    [
        [
            "a1090e37a21fe8c3da22c74d5daa42a1",
            "26a8a8144afec83ee5538e58ec5037d5",
        ],
        [
            "c43593dafaab83ea94cb079685e99c7b",
            "802435a46c9241bbafa5cb35ce6d89ab",
        ],
    ],
    [
        [
            "f26539ffbfd8e5b023d164be05cd9ef7",
            "3e9f7ab5474bf6b31f2df5e9453dc00d",
        ],
        [
            "142b1a2f156a595a495f7ca3255f1a4e",
            "8e6edecf080682a1bd6f4339a11a4f89",
        ],
    ],
    [
        [
            "4b0c9a44c833d9fb1a69fbd321cb0699",
            "47eecec4d0099be6a7356447323e7176",
        ],
        [
            "e92803929f36ec7a787d8891369f469a",
            "1fa27087362ad5ea2fc5c0447305e2ca",
        ],
    ],
    [
        [
            "3f07254beaaa45ab130335c97fb06cbf",
            "f894c7a1ca514023d762972b593c99e4",
        ],
        [
            "ea210dc3703eb1fec80f0e5cfa8df191",
            "58505777837b621a393e59981d83508c",
        ],
    ],
];

#[test]
fn e51_table_cells() {
    assert_eq!(SEG_V, [224, 160, 160, 160, 160, 96, 96, 96, 56, 48]);
    assert_eq!(SEG_V_E50, [224, 160, 160, 128, 128, 96, 96, 96, 56, 48]);
    assert_eq!(
        L_V,
        // E-55: V5 = T-158 `F″`'s −2895 (its own row).
        [-9206, -6628, -5394, -4588, -3743, -2895, -2209, -1562, -3037, -1767]
    );
    assert_eq!(
        L_V_E50,
        [-9206, -6628, -5394, -4774, -3907, -3059, -2209, -1659, -3265, -2109]
    );
    assert_eq!(L_V_MONO, [0, 0, 0, -495, -495, -495, -495, -495, 0, 0]);
    assert_eq!(L_V_MONO_E50, [0, 0, 0, 0, 0, 0, -495, -495, 0, 0]);
    for v in 0..10u8 {
        let row = VBR_T155[usize::from(v)];
        // E-55: V5 has a row too (`e55_v5_t158`).
        assert_eq!(row.is_some(), ROWS.contains(&v) || v == 5, "V{v}");
        if let Some(r) = row {
            assert_eq!(r.stereo_lowpass_hz.is_some(), v == 9, "V{v}");
            assert_eq!(r.knobs.short_dl, 768, "V{v} C45");
        }
    }
    assert_eq!(VBR_T155[9].unwrap().stereo_lowpass_hz, Some(11_250));
}

/// The new defaults: pinned bytes, moved from main (mono and stereo, both signals).
#[test]
fn e51_default_fingerprints() {
    for (r, &v) in ROWS.iter().enumerate() {
        for (i, nch) in [1u8, 2].into_iter().enumerate() {
            for (j, &k) in KINDS.iter().enumerate() {
                let got = fp(vbr(nch, v, false), k);
                assert_eq!(got, FP_NEW[r][i][j], "{nch} ch V{v} {k:?}");
                assert_ne!(
                    got,
                    FP_MAIN[usize::from(v)][i][j],
                    "{nch} ch V{v} {k:?} moved"
                );
            }
        }
    }
}

/// The off path = main for the five steps; every other step = main with the knob on or off.
#[test]
fn e51_off_path_and_other_steps_are_main() {
    for v in 0..10u8 {
        for (i, nch) in [1u8, 2].into_iter().enumerate() {
            for (j, &k) in KINDS.iter().enumerate() {
                let want = FP_MAIN[usize::from(v)][i][j];
                assert_eq!(fp(vbr(nch, v, true), k), want, "{nch} ch V{v} {k:?} off");
                if !ROWS.contains(&v) {
                    assert_eq!(fp(vbr(nch, v, false), k), want, "{nch} ch V{v} {k:?}");
                }
            }
        }
    }
}

/// CBR and ABR ignore the knob (the keys the rows touch: 48, 56, 96, 128, 160).
#[test]
fn e51_cbr_abr_untouched() {
    for nch in [1u8, 2] {
        for mode in [
            RateMode::Cbr { kbps: 48 },
            RateMode::Cbr { kbps: 56 },
            RateMode::Cbr { kbps: 128 },
            RateMode::Cbr { kbps: 160 },
            RateMode::Abr { kbps: 96 },
            RateMode::Abr { kbps: 128 },
            RateMode::Abr { kbps: 160 },
        ] {
            let mut c = EncoderConfig::cbr(44_100, nch, 128);
            c.mode = mode;
            let mut d = c;
            d.overrides.no_vbr_t155 = true;
            d.overrides.no_v5_t158 = true;
            assert_eq!(fp(c, Kind::Wide), fp(d, Kind::Wide), "{nch} ch {mode:?}");
        }
    }
}

/// Stream rates are those of the keys (V3·V4 160 = 128: the input rate; V7 32 kHz; V8·V9 the
/// LSF half rate on stereo), with or without the rows.
#[test]
fn e51_stream_rates() {
    for (fs, half) in [(44_100u32, 22_050u32), (48_000, 24_000)] {
        for off in [false, true] {
            let rate = |nch: u8, v: u8| {
                let mut c = vbr(nch, v, off);
                c.sample_rate = fs;
                c.stream_sample_rate().unwrap()
            };
            for v in [3u8, 4] {
                assert_eq!(rate(2, v), fs, "{fs} V{v}");
                assert_eq!(rate(1, v), fs, "{fs} mono V{v}");
            }
            assert_eq!(rate(2, 7), 32_000, "{fs} V7");
            assert_eq!(rate(2, 8), half, "{fs} V8");
            assert_eq!(rate(2, 9), half, "{fs} V9");
        }
    }
}

/// The Xing quality field stays `100 − 10v` (D-0078 ⑧) — V3·V4 run V2's key but say V3·V4.
#[test]
fn e51_xing_quality_is_the_step() {
    for v in ROWS {
        let mp3 = encode_to_vec(pre89(vbr(2, v, false)), &pcm(Kind::Wide, 2)).unwrap();
        let x = mp3.windows(4).take(64).position(|w| w == b"Xing").unwrap();
        let q = u32::from_be_bytes([mp3[x + 116], mp3[x + 117], mp3[x + 118], mp3[x + 119]]);
        assert_eq!(q, 100 - 10 * u32::from(v), "V{v}");
    }
}

#[test]
#[ignore = "fingerprint dump"]
fn dump_e51() {
    for v in ROWS {
        for nch in [1u8, 2] {
            for &k in &KINDS {
                println!("NEW {v} {nch} {k:?} {}", fp(vbr(nch, v, false), k));
            }
        }
    }
}
