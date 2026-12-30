//! Task E-40 (D-0300 ③, 96 bundle loop 2/3): counterfactual knobs behind `experiments` for
//! C40's (`energy_match`) cut of the SHORT reservoir draw — `Overrides::em_off_switch` (①:
//! no C40 in a frame with a non-NORMAL granule), `Overrides::em_draw_floor` (②: the r3 SHORT
//! draw reads a reservoir that counts C40's bytes as saved — 1 since the last SHORT-class
//! frame, 2 the shadow reservoir gap) and the guard forms `Overrides::em_dense_gate` (③: no
//! C40 where SHORT granules are dense) and `Overrides::em_resv_gate` (④: no C40 while the
//! reservoir is below `⌊Q_max·g/8⌋`). Both builds: the default CBR 96·128 bytes are main's.
//! With `experiments`: the 96 PDG bundle (Ⓟ+a2+C39+C40) with the knobs off is main's, each
//! knob moves bytes on the clicks signal, a knob without C40 is a no-op, and out-of-range
//! values are refused.

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;
#[path = "e21_signals.rs"]
mod sig;

use e09a::md5;
use sig::Kind;
use sori_mp3_enc::lab::EncoderConfig;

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
const RATES: [u16; 2] = [96, 128];

fn pcm(k: Kind) -> Vec<f32> {
    sig::signal(k, 44_100, 2, SECS)
}

/// main `ad67dcd` default CBR stereo 44.1 kHz: [wide, clicks] × [96, 128].
const FP_MAIN: [[&str; 2]; 2] = [
    [
        "2f85ff53a3c1d8d0d2072ee239bd272a",
        "27e184fdbd022c03230d362dd4473007",
    ],
    [
        "77403eec580fd560cfe2cc0551f346b8",
        "ff78773afd58653c373c8f49e6b25218",
    ],
];

/// The CBR default at `r` as main `ad67dcd` had it: E-43 (D-0310) made T-138 G1a the 96
/// default, `no_96_bundle` keeps the former bytes (`e43_default_g1a_96` pins the new ones).
fn main_cbr(r: u16) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(44_100, 2, r);
    c.overrides.no_96_bundle = true;
    c
}

#[test]
fn e40_default_cbr_is_main() {
    for (i, &k) in KINDS.iter().enumerate() {
        let x = pcm(k);
        for (j, &r) in RATES.iter().enumerate() {
            let got = md5(&encode_to_vec(pre89(main_cbr(r)), &x).unwrap());
            assert_eq!(got, FP_MAIN[i][j], "{k:?} {r}");
        }
    }
}

#[test]
#[ignore = "fingerprint dump"]
fn dump_e40() {
    for k in KINDS {
        let x = pcm(k);
        let row: Vec<String> = RATES
            .iter()
            .map(|&r| md5(&encode_to_vec(pre89(main_cbr(r)), &x).unwrap()))
            .collect();
        println!("{k:?} {row:?}");
    }
    #[cfg(feature = "experiments")]
    for k in KINDS {
        let x = pcm(k);
        println!(
            "pdg {k:?} {}",
            md5(&encode_to_vec(pre89(exp::pdg(0, 0)), &x).unwrap())
        );
    }
}

#[cfg(feature = "experiments")]
mod exp {
    use super::{e09a::md5, encode_to_vec, main_cbr, pcm, pre89, EncoderConfig, Kind};
    use sori_mp3_enc::lab::{PmCap, Tonality};

    /// T-112 `96-pdg`'s encoder values on the library default 96 (Ⓟ+a2, C39 4, C40 1 dB),
    /// knobs ① `off` and ② `floor` (1 = on).
    pub fn pdg(off: u8, floor: u8) -> EncoderConfig {
        pdg3(off, floor, 0)
    }

    /// [`pdg`] with ③ `dense` (percent, 0 = off).
    pub fn pdg3(off: u8, floor: u8, dense: u8) -> EncoderConfig {
        pdg4(off, floor, dense, 0)
    }

    /// [`pdg3`] with ④ `resv` (eighths of `Q_max`, 0 = off).
    pub fn pdg4(off: u8, floor: u8, dense: u8, resv: u8) -> EncoderConfig {
        // E-43: the explicit gate 0 equals the default, which the 96 segment would fill
        // with 1 — `no_96_bundle` keeps the fill out (the explicit values stay).
        let mut c = main_cbr(96);
        let o = &mut c.overrides;
        o.tonality = Some(Tonality::PredMdct);
        o.pm_cap = Some(PmCap::TbFloor(2));
        o.gg_shift = 4;
        o.energy_match = 10;
        o.em_off_switch = off == 1;
        o.em_draw_floor = floor;
        o.em_dense_gate = dense;
        o.em_resv_gate = resv;
        c
    }

    /// main `ad67dcd` 96 PDG (knobs off): [wide, clicks].
    const FP_PDG: [&str; 2] = [
        "860ed5df892507374952f5340430a94d",
        "591173dac1df263294afb10673588d8c",
    ];

    #[test]
    fn e40_pdg_knobs_off_is_main() {
        for (i, k) in [Kind::Wide, Kind::Clicks].into_iter().enumerate() {
            let got = md5(&encode_to_vec(pre89(pdg(0, 0)), &pcm(k)).unwrap());
            assert_eq!(got, FP_PDG[i], "{k:?}");
        }
    }

    /// Each knob changes the clicks bytes (SHORT frames and C40 both present).
    #[test]
    fn e40_knobs_move_clicks() {
        let x = pcm(Kind::Clicks);
        let base = md5(&encode_to_vec(pre89(pdg(0, 0)), &x).unwrap());
        for (off, floor, dense) in [
            (1, 0, 0),
            (0, 1, 0),
            (0, 2, 0),
            (1, 1, 0),
            (1, 2, 0),
            (0, 0, 5),
        ] {
            let got = md5(&encode_to_vec(pre89(pdg3(off, floor, dense)), &x).unwrap());
            assert_ne!(got, base, "① {off} ② {floor} ③ {dense}");
        }
        let got = md5(&encode_to_vec(pre89(pdg4(0, 0, 0, 2)), &x).unwrap());
        assert_ne!(got, base, "④ 2");
    }

    /// Without C40 (the 96 default before E-43) the knobs leave the bytes alone.
    #[test]
    fn e40_knobs_without_c40_are_noop() {
        for k in [Kind::Wide, Kind::Clicks] {
            let x = pcm(k);
            let base = md5(&encode_to_vec(pre89(main_cbr(96)), &x).unwrap());
            let mut c = main_cbr(96);
            c.overrides.em_off_switch = true;
            c.overrides.em_draw_floor = 2;
            c.overrides.em_dense_gate = 5;
            c.overrides.em_resv_gate = 2;
            assert_eq!(md5(&encode_to_vec(pre89(c), &x).unwrap()), base, "{k:?}");
        }
    }

    /// ② above 2, ③ above 50 % and ④ above 8 are refused.
    #[test]
    fn e40_knob_ranges() {
        let x = pcm(Kind::Wide);
        assert!(encode_to_vec(pre89(pdg(0, 3)), &x).is_err());
        assert!(encode_to_vec(pre89(pdg3(0, 0, 51)), &x).is_err());
        assert!(encode_to_vec(pre89(pdg4(0, 0, 0, 9)), &x).is_err());
        assert!(encode_to_vec(pre89(pdg4(0, 2, 50, 8)), &x).is_ok());
    }
}
