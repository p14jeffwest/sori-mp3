//! Task E-22 (D-0216 ④⑤, D-0218 ④): the 128 segment's default also takes C27 r3
//! (`short_reservoir_draw = Rule { 4, 4, 0, 1, keep 0, target }`, design 10 §4.8) and C29
//! `attack_pre_gate_hf = 6k:15` (design 11 §2.6.10) on the `Draw` outer layer — the T-77 ②
//! branch — filled in by [`RateTable::Auto`]; everything else keeps the former default.
//!
//! The MD5 tables were taken on `enc/E-21` `038414c` (E-21's `RateTable::Auto` B4 default on
//! main `815f27d` — the base this task starts from) with `e21_signals.rs`/`e22_signals.rs`:
//! [`T77_EXPLICIT`] = `EncoderConfig::cbr` with the two T-77 ② flags set explicitly
//! (`--features experiments`), [`BASE_OUT`] = `EncoderConfig::cbr` unchanged.

#![allow(clippy::cast_possible_truncation)]

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;
#[path = "e21_signals.rs"]
mod sig;
#[path = "e22_signals.rs"]
mod sig22;

use e09a::md5;
use sig::{signal, Kind};
use sig22::{attack, Attack};
use sori_mp3_enc::{
    lab::{
        EncoderConfig, Feature, HfBand, InfoTagMode, Overrides, PreGateHf, Preset, RateMode,
        RateSelect, RateTable, ShortDrawRule, ShortReservoirDraw, StereoMode,
    },
    EncodeError, Encoder,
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

/// The E-22 inputs: the three T-75 kinds (1 s) and the two attack kinds (1.5 s).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sig {
    T75(Kind),
    Att(Attack),
}

const WIDE: Sig = Sig::T75(Kind::Wide);
const NEAR: Sig = Sig::T75(Kind::NearMono);
const CLICKS: Sig = Sig::T75(Kind::Clicks);
const CAST: Sig = Sig::Att(Attack::Castanets);
const HIHAT: Sig = Sig::Att(Attack::HiHat);

/// S-45 r3 (T-77 ② `--short-reservoir-draw rule:4,4,0,1`).
const R3: ShortDrawRule = ShortDrawRule {
    rho: 4,
    cap: 4,
    stop: 0,
    repay: 1,
    keep: 0,
    target: true,
};

/// C29 (T-77 ② `--attack-pre-gate-hf 6k:15`).
const HF: PreGateHf = PreGateHf {
    band: HfBand::Above6k,
    db: 15,
};

/// The T-77 ② flags given explicitly to the E-21 default (B4), `038414c`. Wide and
/// near-mono have no SHORT granule and no high-band attack: their bytes are B4's.
const T77_EXPLICIT: [(u32, Sig, &str); 10] = [
    (44_100, WIDE, "2450ed9119b5526231e7ca8cf83bfa85"),
    (44_100, NEAR, "e7df9c0dd04460aedd73f24981deed2c"),
    (44_100, CLICKS, "33b885f66ed7f02c6da934676bca6a7e"),
    (44_100, CAST, "2bb45cdc4c05158cd02b692114fbceb3"),
    (44_100, HIHAT, "d4e560c23524c75ceab31d0c2a13f108"),
    (48_000, WIDE, "9e8ba5b0734266901ad372b049f059f2"),
    (48_000, NEAR, "a02df8aa8aff387eeff7be961ca6baba"),
    (48_000, CLICKS, "6617792f31cf43d67311bcc02c4374ac"),
    (48_000, CAST, "a53ff7ecadafae8986e02851e0a7c0eb"),
    (48_000, HIHAT, "54bcf78c0ff8901beba1b135edbb5d24"),
];

/// The same with `stereo = LeftRight` (44.1 kHz, wide) — still the segment.
const T77_EXPLICIT_LR: &str = "5ca2b73bd1f3a9e56127d7a266cc7b5a";

/// The E-21 default (B4 only) on the attack inputs, `038414c`: E-22 changes these.
const BASE_128: [(u32, Sig, &str); 6] = [
    (44_100, CLICKS, "4ad5343b7269fdfc7a48efacd291efd6"),
    (44_100, CAST, "a27c40ccaa67d48af718032b7f1e825e"),
    (44_100, HIHAT, "f22ccafa164641417ccb14dda1d2481b"),
    (48_000, CLICKS, "955d579329b85ae873f5ee9723d9d6bd"),
    (48_000, CAST, "c6071c465b4fbab3b3ba67ee86cc89be"),
    (48_000, HIHAT, "8b505112e2e76854db865d93e4431c09"),
];

/// Defaults outside the segment, `038414c`: (preset, rate, channels, kbps, wide, castanets,
/// hi-hat). Unchanged by E-22. Stereo 64 at 44.1/48 kHz runs at E-18's half rate.
type OutRow = (
    Preset,
    u32,
    u8,
    u16,
    &'static str,
    &'static str,
    &'static str,
);
const BASE_OUT: [OutRow; 15] = [
    (
        Preset::Normal,
        44_100,
        1,
        128,
        "7af740707c6eb8e7d03592eae477ccd3",
        "324de46c51d03464f999c63819a7c5df",
        "356aca4ae4497b52dc8ccb7ba89d4522",
    ),
    (
        Preset::Normal,
        48_000,
        1,
        128,
        "1b98f423e6f42f38b64f2cc14f8d1a0a",
        "97134237febe22842ef0f247341bb1e5",
        "5afae0c3cfc9d06b6b36f1f43040fe63",
    ),
    (
        Preset::Normal,
        44_100,
        2,
        112,
        "2a17a18b810d96fb44e9d1c3629f64a6",
        "ce5ce84bbb4402027f1f9d943d1837fb",
        "2b4cfa0b1d409ef8b0475aa7d4fc1014",
    ),
    (
        Preset::Normal,
        48_000,
        2,
        112,
        "c8c1bfd4af83fc5f4ebd962940bd958b",
        "8f7b22c4ca0d3b623d84b7d761ffd90b",
        "a6d85d1c230214b04756a5a106b92980",
    ),
    (
        Preset::Normal,
        44_100,
        2,
        160,
        "d108c861d9cdfc87dcb1181f506a7da4",
        "626667c022ac2875df72b6b2398cf4cf",
        "b667bdb5d03724691dd52a3787c72c5c",
    ),
    (
        Preset::Normal,
        44_100,
        2,
        192,
        "98dc09dd051e9d19ae636f2d88b820da",
        "b02b223435501a5ad0a7eda5d90c1b81",
        "95404ec08072e88ced77461e0c18c2eb",
    ),
    (
        Preset::Normal,
        44_100,
        2,
        96,
        "a4436333fe46b5512381bdee52a4d07b",
        "8d6d7f7245f900c4b415338135e8fc3d",
        "e8bd8e9283b7b8b289baf609c7c2e185",
    ),
    (
        Preset::Normal,
        48_000,
        2,
        96,
        "0fb3d84ff09dff188c6a1d58c2ff994a",
        "eded783771f86cf931810005949e30db",
        "966d08f2fab3553075b0d2c158f34f6a",
    ),
    (
        Preset::Normal,
        44_100,
        2,
        64,
        "b2741776a35db6c5c8c107de29c1b2c0",
        "e8b26ae9b863eec473685f1b4da6ee73",
        "83609fe6825c8a69fcdbcbdb775ac92f",
    ),
    (
        Preset::Normal,
        48_000,
        2,
        64,
        "80494aed8d2a431d1916a612f5ae8897",
        "8bd44b30df04bbd555afc97f3a782e05",
        "c4f408a1b457e29acd225670adee05ec",
    ),
    (
        Preset::Normal,
        32_000,
        2,
        128,
        "6a79a7ecb1053a47eef4f823ff8e8dc4",
        "0b9792ec8c65f837aed8b56316f66811",
        "538105170d176d835a44fde72c6ca392",
    ),
    (
        Preset::Normal,
        22_050,
        2,
        64,
        "4214924b7c597d6943b91544276a672b",
        "676255b1212446ef9a75fcb8826a0985",
        "480aa27b2794085c72b78ffb9d9db361",
    ),
    (
        Preset::Normal,
        24_000,
        1,
        64,
        "ddd37cf72e0d3e15b90c7b71b5c99890",
        "cdd5e5b1737839cc8e5562f6d0cc8f08",
        "25ebf638262606da1bd4cf31151108a8",
    ),
    (
        Preset::Fast,
        44_100,
        2,
        128,
        "95e476dea0f06ecb0bbf89fca1de1ad9",
        "ec604058185ee6f99c1eb39e2e9ff0d6",
        "40ff7db16945922ef72e87cdf2ff8fbe",
    ),
    (
        Preset::Fast,
        48_000,
        2,
        128,
        "9d687a8df9876376fb88c4d28ac19ed5",
        "16e5a98ba4fd7f80f28bfc18d60d400e",
        "88e73922d46c8c1b1c50a451ace433d2",
    ),
];

fn pcm(c: &EncoderConfig, s: Sig) -> Vec<f32> {
    let nch = usize::from(c.channels);
    match s {
        Sig::T75(k) => signal(k, c.sample_rate, nch, 1.0),
        Sig::Att(a) => attack(a, c.sample_rate, nch, 1.5),
    }
}

fn enc(c: EncoderConfig, s: Sig) -> Result<Vec<u8>, EncodeError> {
    encode_to_vec(pre89(c), &pcm(&c, s))
}

fn md5_of(c: EncoderConfig, s: Sig) -> String {
    md5(&enc(c, s).unwrap())
}

fn off(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.rate_table = RateTable::Off;
    c
}

/// The E-22 default before E-23 (D-0221 ④): `Off` + B4 + C27 r3 + C29 explicit
/// (experiment values — `experiments` only).
#[cfg(feature = "experiments")]
fn e22_pinned(fs: u32) -> EncoderConfig {
    let mut c = off(EncoderConfig::cbr(fs, 2, 128));
    c.overrides.sf_smooth = sori_mp3_enc::lab::SfSmooth::Scfsi { margin_tenths: 30 };
    c.overrides.sf_repr = sori_mp3_enc::lab::SfRepr::Bits;
    c.overrides.ns_profile = sori_mp3_enc::lab::NsProfile::Table(sori_mp3_enc::lab::NsScale::Full);
    c.overrides.ath_offset_db = -6;
    c.overrides.short_reservoir_draw = ShortReservoirDraw::Rule(R3);
    c.overrides.attack_pre_gate_hf = Some(HF);
    c
}

#[test]
fn default_overrides_hold_the_former_values() {
    let d = Overrides::DEFAULT;
    assert_eq!(d.short_reservoir_draw, ShortReservoirDraw::Current);
    assert_eq!(d.attack_pre_gate_hf, None);
    assert_eq!(d.rate_table, RateTable::Auto);
}

/// ② The new default bytes = the E-21 default + the T-77 ② flags given explicitly.
#[test]
fn segment_default_is_t77_branch_bytes() {
    // E-23 (D-0221 ④) adds the S2 values on top at 128, which no explicit value can take
    // back inside the segment: the E-22 bytes are `Off` + B4 + the two flags explicit
    // (`experiments`). E-23's own test chains the new default to these.
    #[cfg(feature = "experiments")]
    for (fs, s, want) in T77_EXPLICIT {
        let got = md5_of(e22_pinned(fs), s);
        assert_eq!(
            got, want,
            "{fs} Hz {s:?}: Off + B4 + flags ≠ B4 + T-77 ② flags"
        );
    }
    // E-33 (D-0277): `LeftRight` is in T-112 `128-d33pg`'s segment too, so its E-22 bytes
    // move (`e33_default_d33pg_128.rs` pins the new ones).
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    c.stereo = StereoMode::LeftRight;
    assert_ne!(
        md5_of(c, WIDE),
        T77_EXPLICIT_LR,
        "LeftRight is in the E-33 segment"
    );
}

/// The two values change the attack inputs' bytes (the fill is not a no-op): castanets need
/// the rule, hi-hat the C29 leg.
#[test]
fn segment_differs_from_e21_default() {
    for ((fs, s, base), (fs2, s2, new)) in BASE_128.iter().zip(
        T77_EXPLICIT
            .iter()
            .filter(|(_, s, _)| ![WIDE, NEAR].contains(s)),
    ) {
        assert_eq!((fs, s), (fs2, s2));
        assert_ne!(base, new, "{fs} Hz {s:?}");
    }
}

/// ③ Outside the segment the default bytes do not change (table) and `Auto` = `Off` for the
/// two E-22 fields (the B4 fields are E-21's — outside the segment `Auto` = `Off` there too).
#[test]
fn out_of_segment_defaults_unchanged() {
    for (p, fs, ch, kbps, wide, cast, hihat) in BASE_OUT {
        let mut c = EncoderConfig::cbr(fs, ch, kbps);
        c.preset = p;
        // E-24 (D-0226): stereo 64 on the half rate takes S2 v2 + `MsAlways` — its former
        // bytes are `RateTable::Off`'s.
        if p == Preset::Normal && ch == 2 && kbps == 64 && [44_100, 48_000].contains(&fs) {
            c = off(c);
        }
        // E-25 (D-0229): stereo 96 from 44.1/48 kHz takes T-82 ④ (32 kHz + B4 + S2) — its
        // former bytes are `RateTable::Off`'s.
        if p == Preset::Normal && ch == 2 && kbps == 96 && [44_100, 48_000].contains(&fs) {
            c = off(c);
        }
        // E-28 (D-0243): stereo 160·192 at 44.1/48 kHz take the 128 row (T-91 Ⓒ) — their
        // former bytes are `RateTable::Off`'s.
        if p == Preset::Normal
            && ch == 2
            && matches!(kbps, 160 | 192)
            && [44_100, 48_000].contains(&fs)
        {
            c = off(c);
        }
        // E-33 (D-0277): mono 128 at 44.1/48 kHz takes T-112 `128-d33pg` — its former bytes
        // are `RateTable::Off`'s.
        if p == Preset::Normal && ch == 1 && kbps == 128 && [44_100, 48_000].contains(&fs) {
            c = off(c);
        }
        let tag = format!("{p:?} {fs} Hz {ch} ch {kbps}");
        assert_eq!(md5_of(c, WIDE), wide, "{tag} wide");
        assert_eq!(md5_of(c, CAST), cast, "{tag} castanets");
        assert_eq!(md5_of(c, HIHAT), hihat, "{tag} hi-hat");
        assert_eq!(enc(c, CAST), enc(off(c), CAST), "{tag}: Auto ≠ Off");
    }
    // ABR / VBR: the same answer (refused today) with and without the table.
    // E-35 (C43): V4 runs the 128 bundle now — the DEFAULT-row VBR probe is V0 (224).
    for mode in [RateMode::Abr { kbps: 128 }, RateMode::Vbr { quality: 0 }] {
        let mut c = EncoderConfig::cbr(44_100, 2, 128);
        c.mode = mode;
        // VBR encodes since E-11a; E-11b keys it on `SEG_V` — V0's 224 row has no bundle
        // (the same as the table off). E-11c: ABR codes, on its segment's bundle (17 §10.1).
        assert!(enc(c, CAST).is_ok(), "{mode:?}");
        if matches!(mode, RateMode::Vbr { .. }) {
            assert_eq!(enc(c, CAST), enc(off(c), CAST), "{mode:?}");
        } else {
            assert_ne!(enc(c, CAST), enc(off(c), CAST), "{mode:?}");
        }
    }
}

/// 10 §4.8.3 determinism: two runs and push chunks of 1, 577 and 8195 samples give the same
/// bytes (castanets, 44.1 kHz).
#[test]
fn deterministic_across_push_chunks() {
    let mut c = EncoderConfig::cbr(44_100, 2, 128);
    c.info_tag = InfoTagMode::None;
    let x = pcm(&c, CAST);
    let whole = encode_to_vec(pre89(c), &x).unwrap();
    assert_eq!(whole, encode_to_vec(pre89(c), &x).unwrap(), "two runs");
    for chunk in [1usize, 577, 8195] {
        let mut e = Encoder::new(pre89(c)).unwrap();
        let mut out = Vec::new();
        // Interleaved stereo: a chunk of `chunk` samples per channel.
        for part in x.chunks(2 * chunk) {
            e.push(part).unwrap();
            e.drain_into(&mut out);
        }
        e.flush().unwrap();
        e.drain_into(&mut out);
        assert_eq!(out, whole, "push chunk {chunk}");
    }
}

/// 10 §4.8.3 side metrics: SHORT/STOP granules always, draw/save/debt with the rule (the
/// segment default) and 0 with `RateTable::Off`.
#[test]
fn short_draw_side_metrics() {
    let c = EncoderConfig::cbr(44_100, 2, 128);
    let stats = |c: EncoderConfig| {
        let mut e = Encoder::new(pre89(c)).unwrap();
        e.push(&pcm(&c, CAST)).unwrap();
        e.flush().unwrap();
        e.stats().short_draw
    };
    let on = stats(c);
    assert!(on.short_granules > 0 && on.stop_granules > 0, "{on:?}");
    assert!(on.drawn_bytes > 0 && on.saved_bytes > 0, "{on:?}");
    assert!(on.debt_max > 0 && on.debt_max <= 511, "{on:?}");
    // Repayment never passes the draw (the debt is ≥ 0); the guard ② cap may forgive some.
    assert!(on.saved_bytes <= on.drawn_bytes, "{on:?}");
    let o = stats(off(c));
    assert!(o.short_granules > 0, "{o:?}");
    assert_eq!(
        (o.drawn_bytes, o.saved_bytes, o.debt_max),
        (0, 0, 0),
        "{o:?}"
    );
    // Outside the segment (96 at the input rate kept — E-26 put the rule on the default 96's
    // 32 kHz stream): no rule either.
    let o96 = stats(EncoderConfig::cbr(44_100, 2, 96).with_output_rate(RateSelect::Input));
    assert_eq!((o96.drawn_bytes, o96.saved_bytes), (0, 0), "{o96:?}");
}

/// Refusals (10 §4.8.3): an explicit rule or C29 value is still an experiment value (D-0138
/// ①, D-0217 ② (가)); with the feature, the rule refuses `FastV1`/`Normal`, `Hull`, out of
/// range values; VBR is refused as before.
#[test]
#[allow(clippy::too_many_lines)] // E-76: one more line from the `lab::` paths
fn refusals() {
    let base = EncoderConfig::cbr(44_100, 2, 128);
    let with = |f: &dyn Fn(&mut Overrides)| {
        let mut c = base;
        f(&mut c.overrides);
        Encoder::new(pre89(c)).err()
    };
    #[cfg(not(feature = "experiments"))]
    {
        let exp = Some(EncodeError::Unsupported(Feature::Experiments));
        assert_eq!(
            with(&|o| o.short_reservoir_draw = ShortReservoirDraw::Rule(R3)),
            exp
        );
        assert_eq!(with(&|o| o.attack_pre_gate_hf = Some(HF)), exp);
        assert_eq!(
            with(&|o| {
                o.rate_table = RateTable::Off;
                o.attack_pre_gate_hf = Some(HF);
            }),
            exp
        );
    }
    #[cfg(feature = "experiments")]
    {
        use sori_mp3_enc::lab::{Outer, QuantSearch};
        let rule = Some(EncodeError::Unsupported(Feature::ShortDrawRule));
        assert_eq!(
            with(&|o| o.short_reservoir_draw = ShortReservoirDraw::Rule(R3)),
            None
        );
        assert_eq!(with(&|o| o.attack_pre_gate_hf = Some(HF)), None);
        for (name, f) in [
            (
                "FastV1",
                &(|o: &mut Overrides| o.outer = Outer::FastV1) as &dyn Fn(&mut Overrides),
            ),
            ("Normal", &|o: &mut Overrides| {
                o.outer = Outer::Normal;
                o.quant_search = QuantSearch::Hull;
            }),
            ("Hull", &|o: &mut Overrides| {
                o.quant_search = QuantSearch::Hull;
            }),
            ("rho 9", &|o: &mut Overrides| {
                o.short_reservoir_draw = ShortReservoirDraw::Rule(ShortDrawRule { rho: 9, ..R3 });
            }),
            ("cap 17", &|o: &mut Overrides| {
                o.short_reservoir_draw = ShortReservoirDraw::Rule(ShortDrawRule { cap: 17, ..R3 });
            }),
            ("stop 9", &|o: &mut Overrides| {
                o.short_reservoir_draw = ShortReservoirDraw::Rule(ShortDrawRule { stop: 9, ..R3 });
            }),
            ("repay 17", &|o: &mut Overrides| {
                o.short_reservoir_draw =
                    ShortReservoirDraw::Rule(ShortDrawRule { repay: 17, ..R3 });
            }),
            ("keep 9", &|o: &mut Overrides| {
                o.short_reservoir_draw = ShortReservoirDraw::Rule(ShortDrawRule { keep: 9, ..R3 });
            }),
        ] {
            // An explicit rule with that change: refused.
            let got = with(&|o| {
                o.short_reservoir_draw = ShortReservoirDraw::Rule(R3);
                f(o);
            });
            assert_eq!(got, rule, "{name}");
        }
        // The table never fills the rule where it would be refused: `FastV1` and `Hull` at
        // the segment still encode (the rule stays `Current` there).
        assert_eq!(with(&|o| o.outer = Outer::FastV1), None, "FastV1 default");
        assert_eq!(
            with(&|o| o.quant_search = QuantSearch::Hull),
            None,
            "Hull default"
        );
        // Explicit values = the default (D-0217 ② (가)): the T-77 ② flags on top of it, and
        // `Off` + B4 + the two flags.
        let mut c = base;
        c.overrides.short_reservoir_draw = ShortReservoirDraw::Rule(R3);
        c.overrides.attack_pre_gate_hf = Some(HF);
        assert_eq!(enc(c, CAST), enc(base, CAST), "explicit = default");
        let mut c = off(c);
        c.overrides.sf_smooth = sori_mp3_enc::lab::SfSmooth::Scfsi { margin_tenths: 30 };
        c.overrides.sf_repr = sori_mp3_enc::lab::SfRepr::Bits;
        c.overrides.ns_profile =
            sori_mp3_enc::lab::NsProfile::Table(sori_mp3_enc::lab::NsScale::Full);
        c.overrides.ath_offset_db = -6;
        // E-23: and the S2 segment's two values.
        c.overrides.gain_ms_split = sori_mp3_enc::lab::GainMsSplit::AudibleCapped;
        c.overrides.ms_stereo = sori_mp3_enc::lab::MsStereo::MsAlways;
        // E-33 (D-0277): and T-112 `128-d33pg`'s five values.
        c.lowpass_hz = Some(17_000);
        c.overrides.gg_shift = 4;
        c.overrides.tonality = Some(sori_mp3_enc::lab::Tonality::PredMdct);
        c.overrides.pm_cap = Some(sori_mp3_enc::lab::PmCap::TbFloor(2));
        c.overrides.energy_match = 10;
        // E-73 (D-0396): CBR 128's M/S correlation row has no override to spell it out —
        // compared with its off switch.
        let mut b = base;
        b.overrides.no_cbr_ms_corr = true;
        assert_eq!(enc(c, HIHAT), enc(b, HIHAT), "Off + explicit = default");
        // An explicit value other than the segment's wins: r1 (STOP ½) differs from r3.
        let mut c = base;
        c.overrides.short_reservoir_draw =
            ShortReservoirDraw::Rule(ShortDrawRule { stop: 4, ..R3 });
        assert_ne!(enc(c, CAST), enc(base, CAST), "explicit r1 wins");
    }
    // VBR encodes since E-11a (E-11b: V4, the 112 row — no r3 in VBR, 17 §10.3).
    let mut c = base;
    c.mode = RateMode::Vbr { quality: 4 };
    assert!(Encoder::new(pre89(c)).is_ok());
    let _ = (R3, HF);
}

/// Speed: real-time factor at 128 stereo 44.1 kHz, the new default vs the E-21 default
/// (`Off` + the four B4 values explicit), best of 11 alternating runs of 10 s per signal.
/// Prints only.
#[cfg(feature = "experiments")]
#[test]
#[ignore = "timing report"]
fn e22_speed_report() {
    use std::time::Instant;
    let secs = 10.0_f64;
    let mut old = off(EncoderConfig::cbr(44_100, 2, 128));
    old.overrides.sf_smooth = sori_mp3_enc::lab::SfSmooth::Scfsi { margin_tenths: 30 };
    old.overrides.sf_repr = sori_mp3_enc::lab::SfRepr::Bits;
    old.overrides.ns_profile =
        sori_mp3_enc::lab::NsProfile::Table(sori_mp3_enc::lab::NsScale::Full);
    old.overrides.ath_offset_db = -6;
    let new = EncoderConfig::cbr(44_100, 2, 128);
    for s in [WIDE, CLICKS, CAST, HIHAT] {
        let x = match s {
            Sig::T75(k) => signal(k, 44_100, 2, secs as f32),
            Sig::Att(a) => attack(a, 44_100, 2, secs as f32),
        };
        let time = |c: EncoderConfig| {
            let t = Instant::now();
            let b = encode_to_vec(pre89(c), &x).unwrap();
            assert!(!b.is_empty());
            t.elapsed().as_secs_f64()
        };
        let (mut tn, mut to) = (f64::INFINITY, f64::INFINITY);
        for _ in 0..11 {
            tn = tn.min(time(new));
            to = to.min(time(old));
        }
        println!(
            "{s:?}: new {:.1}x, E-21 {:.1}x, change {:+.1} %",
            secs / tn,
            secs / to,
            100.0 * (to / tn - 1.0)
        );
    }
}
