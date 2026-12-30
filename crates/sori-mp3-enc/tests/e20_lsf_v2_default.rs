//! Task E-20 (D-0227): ① the `LsfQuant::GainLowRate` 정식 판 (design 19 §8.10) in both builds
//! with the S-44 prototype's bytes, `R_sel` from one function (`RateMode::r_sel`, design 17
//! §4); ② ⑧ = ⑦ (`gain_ms_split = AudibleCapped`, `ms_stereo = MsAlways`) + `lsf_quant =
//! GainLowRate` as the stereo 48·64 LSF default — `Preset::Normal` ∧ CBR 48|64 ∧ two
//! channels ∧ joint stereo ∧ a 44.1/48 kHz input that `RateSelect::Auto` halves to
//! 22.05/24 kHz ∧ the gain search on the `Draw` outer layer — the range T-81 measured.
//!
//! The MD5 tables were taken before the change on `enc/E-24` `f493f12` (= main `5dd4899` +
//! E-24, #263; the enc code of main `5dd4899` merged in is the same) with
//! `e21_signals.rs`/`e22_signals.rs` and the L = R input below: [`V8_EXPLICIT`] = the default
//! configuration with the three ⑧ values set explicitly (`--features experiments`),
//! [`BASE_SEG`], [`BASE_OUT`], [`BASE_PATHS`] = the configurations unchanged, [`PROTO`] =
//! the S-44 prototype with `rate_table = Off`.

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
        EncoderConfig, GainMsStats, InfoTagMode, LsfQuant, Preset, RateMode, RateSelect, RateTable,
        StereoMode,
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

/// The E-23/E-24 inputs: wide stereo, near-mono, L = R (the near-mono left channel on both),
/// clicks (1 s) and castanets (1.5 s).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sig {
    T75(Kind),
    SameLr,
    Att(Attack),
}

const WIDE: Sig = Sig::T75(Kind::Wide);
const NEAR: Sig = Sig::T75(Kind::NearMono);
const LR: Sig = Sig::SameLr;
const CLICKS: Sig = Sig::T75(Kind::Clicks);
const CAST: Sig = Sig::Att(Attack::Castanets);

/// Outside the segment: (configuration, wide, near-mono, castanets).
#[derive(Debug, Clone, Copy)]
enum Out {
    /// `EncoderConfig::cbr(fs, ch, kbps)` with the preset.
    Cbr(Preset, u32, u8, u16),
    /// Stereo `kbps` from 44.1 kHz with an explicit output rate (`Input` = `--keep-rate`).
    Rate(u16, RateSelect),
    /// Stereo `kbps` from 44.1 kHz with `stereo = LeftRight` (not measured by T-81).
    LeftRight(u16),
}

/// The S-44 prototype with `rate_table = Off` (`enc/E-24` `f493f12`, `--features
/// experiments`): `(fs, channels, kbps, quantiser, wide, near-mono)`. `GainLowRate` = `Gain`
/// on the stereo 48·64 LSF and mono 32 (24 kHz) cells, = `Flat` on mono 48·64 (and on the
/// MPEG-1 rows, where it is not read).
#[rustfmt::skip]
const PROTO: [(u32, u8, u16, LsfQuant, &str, &str); 12] = [
    (44_100, 2, 64, LsfQuant::Flat, "b2741776a35db6c5c8c107de29c1b2c0", "268ab11c0eb2145cd4200d80a98b8cd3"),
    (44_100, 2, 64, LsfQuant::GainLowRate, "9819ae673a420b4af693154a2bcb758c", "e83464f731a9cf518b8ec2969bdfc5fa"),
    (48_000, 2, 48, LsfQuant::Flat, "9db9106e883e671b8f4d0d891a37cd1d", "763034f639b41e347820773aded1414f"),
    (48_000, 2, 48, LsfQuant::GainLowRate, "df22651384526501dd62f46034a4ba60", "616dc5c6f193a7ea3612bf370d6a0851"),
    (22_050, 2, 64, LsfQuant::GainLowRate, "464131c9a1293089b0cdcebbed838f4d", "e326883a3f981b1c65a9039251b512c8"),
    (24_000, 2, 48, LsfQuant::GainLowRate, "1b98e4e340fd0bed1d5600ab1377f44c", "fa0d4e8b3af69c3561cbc6802c651426"),
    (24_000, 1, 32, LsfQuant::Flat, "3576fcdbd147d2e44708841747a4f36b", "eda216e1b13087b32e53d9660d877ba8"),
    (24_000, 1, 32, LsfQuant::GainLowRate, "b87937184e4da6777aceb2aa58c22b1b", "bf0113d6fc2272be55ad19e031c74939"),
    (44_100, 1, 48, LsfQuant::GainLowRate, "e25100a1035ff76b6a57acb566310bb8", "b5a2e80dcc2220d3a64515de15b22525"),
    (48_000, 1, 64, LsfQuant::GainLowRate, "815f46a0f1e7b8b521bd71946623b7b3", "253a130744f9d58bed1054d1ab5acf5a"),
    (44_100, 1, 32, LsfQuant::GainLowRate, "d4567164970e67713d415b5b67ee3df6", "539ca111b6f20268cdc1fcbcba2bd2f2"),
    (48_000, 1, 32, LsfQuant::GainLowRate, "c5c595db3205dd4ee2d55b88f905dd53", "9b9d5513c53f9e2c135004e46bb492f9"),
];

/// The three ⑧ values given explicitly to the default stereo 48·64 (LSF half rate).
const V8_EXPLICIT: [(u16, u32, Sig, &str); 20] = [
    (64, 44_100, WIDE, "4bc601cd5c72424a813866823e345d10"),
    (64, 44_100, NEAR, "055f24802371a1a0ded0fc3596b52080"),
    (64, 44_100, LR, "d2aeb9ae5958a3f9df0d24e50995bbe2"),
    (64, 44_100, CLICKS, "fad2b9e01350935934aa1ea20d292caa"),
    (64, 44_100, CAST, "a149af95c2cab8f6f7cf683222ea913d"),
    (64, 48_000, WIDE, "679213f2a72850ee8858fbb3c6ea4322"),
    (64, 48_000, NEAR, "0b93cdc78e63751a8a9f33a636859223"),
    (64, 48_000, LR, "16a2956a5f8912981763da47c51d68b8"),
    (64, 48_000, CLICKS, "158ac3dce6cf9775deb591012de6b2c9"),
    (64, 48_000, CAST, "18f786321bacc44f27f6451ad70874af"),
    (48, 44_100, WIDE, "e036f7664cac9843fc0e1caa971794ec"),
    (48, 44_100, NEAR, "a0ddc1d488427b122cd52847441cc2ca"),
    (48, 44_100, LR, "364e7c31001358317cfa59da52f44fc8"),
    (48, 44_100, CLICKS, "ec405a4b662e88309dec4469ff03febe"),
    (48, 44_100, CAST, "5eff0cb32455ea3a9384099984ec4a6d"),
    (48, 48_000, WIDE, "6d25f02fa76cd6c5889766cd000285b2"),
    (48, 48_000, NEAR, "3c0fd2330c0027c0c51bf59a523e057d"),
    (48, 48_000, LR, "9ea5bec4361b703f0f49065053beb90b"),
    (48, 48_000, CLICKS, "902b9c1a6e419ba7163d0469739c3e12"),
    (48, 48_000, CAST, "725187b0219aac303bd8bd9e5fb33cbe"),
];

/// The default stereo 48·64 on the same inputs before E-20 (64 = ⑦ since E-24, 48 = flat):
/// E-20 changes every one (`RateTable::Off` gives the 48 ones back).
const BASE_SEG: [(u16, u32, Sig, &str); 20] = [
    (64, 44_100, WIDE, "84c00ff238a850a0a9738f9f7326dce0"),
    (64, 44_100, NEAR, "13fe6a5ce09651903c8691917f62956a"),
    (64, 44_100, LR, "4bc1f09d06048c6fa889e2165c2a53e1"),
    (64, 44_100, CLICKS, "8644ca11e195d8a7a85f2b3a696ffd9b"),
    (64, 44_100, CAST, "cd997620cd97ed9f6d33b2a0f259664c"),
    (64, 48_000, WIDE, "cda6889f6926e4d6163bff8ee2ab6472"),
    (64, 48_000, NEAR, "23dfb98bb2c7adaca68783d844bf795d"),
    (64, 48_000, LR, "23b1251af7ee2b5fb34b6d2ee46a555f"),
    (64, 48_000, CLICKS, "34ea19b88d3b5b1f88509a9595a8d8c2"),
    (64, 48_000, CAST, "b3c07d997df1eb93242b5e039970299a"),
    (48, 44_100, WIDE, "988cf43779c3573ff5e83f7e5a77068a"),
    (48, 44_100, NEAR, "e0ef5734ef9bc536c094369ab75f8119"),
    (48, 44_100, LR, "8d60f25b5d0028a6f4c0553d9cde050f"),
    (48, 44_100, CLICKS, "efc6a32417c106db8eefbd7f6708049f"),
    (48, 44_100, CAST, "31d6760ff4342043729be20f2f8240a5"),
    (48, 48_000, WIDE, "9db9106e883e671b8f4d0d891a37cd1d"),
    (48, 48_000, NEAR, "763034f639b41e347820773aded1414f"),
    (48, 48_000, LR, "416b96ee645257f04ea42907c27e23c1"),
    (48, 48_000, CLICKS, "eaaa817ddce36d31a307d398cc12b9cd"),
    (48, 48_000, CAST, "4801065cd07085aa0c6392cd0af6c022"),
];

/// Outside the segment, before E-20: mono 32·48·64, 32 kHz and LSF-rate inputs, 96 … 192,
/// `Fast`, `--keep-rate`, the half rate chosen explicitly, `LeftRight`.
const BASE_OUT: [(Out, &str, &str, &str); 25] = [
    (
        Out::Cbr(Preset::Normal, 44_100, 1, 32),
        "d4567164970e67713d415b5b67ee3df6",
        "539ca111b6f20268cdc1fcbcba2bd2f2",
        "1b9d76a43cb4d52b4568e4de8b78b945",
    ),
    (
        Out::Cbr(Preset::Normal, 48_000, 1, 32),
        "c5c595db3205dd4ee2d55b88f905dd53",
        "9b9d5513c53f9e2c135004e46bb492f9",
        "cc8d4b8dec1ee6ab7ca512c827aa4a74",
    ),
    (
        Out::Cbr(Preset::Normal, 44_100, 1, 48),
        "e25100a1035ff76b6a57acb566310bb8",
        "b5a2e80dcc2220d3a64515de15b22525",
        "2f352a7208f5e594414e63b8b7926cfc",
    ),
    (
        Out::Cbr(Preset::Normal, 48_000, 1, 48),
        "ff3307c79d7534ec43a4aa9b4c38b191",
        "573f9e730b8397a4a1727fd2f54d3852",
        "6ef650b36934e8fe8e611085d585805d",
    ),
    (
        Out::Cbr(Preset::Normal, 44_100, 1, 64),
        "9d959585046691a43179f12bdf181280",
        "3b83f04ab0c3e7aad5d8c2b1ec331a29",
        "a41aab423384110f828fbb1369733a03",
    ),
    (
        Out::Cbr(Preset::Normal, 48_000, 1, 64),
        "815f46a0f1e7b8b521bd71946623b7b3",
        "253a130744f9d58bed1054d1ab5acf5a",
        "9739cd3b78d617e1548d8eab36971c8c",
    ),
    (
        Out::Cbr(Preset::Normal, 32_000, 2, 64),
        "f49a011d1e5365e9cbe9b19787552d7e",
        "a1cc96519343535fbc3ac68efdd2bf6e",
        "b36603e57924030fe80a947dc573d939",
    ),
    (
        Out::Cbr(Preset::Normal, 22_050, 2, 64),
        "4214924b7c597d6943b91544276a672b",
        "9ab12170b68ac9b8da9213ec01268f5a",
        "676255b1212446ef9a75fcb8826a0985",
    ),
    (
        Out::Cbr(Preset::Normal, 24_000, 2, 48),
        "8ccc0b2b3e570cae389f795c63dbbbb8",
        "3774466ae70e325ef2f1ff495b7d0bbc",
        "b3aba6b3ce690d89f69be1c64edcf607",
    ),
    (
        Out::Cbr(Preset::Normal, 44_100, 2, 96),
        "a4436333fe46b5512381bdee52a4d07b",
        "3fae20376e26e3156eb6fb38fd7f80c1",
        "8d6d7f7245f900c4b415338135e8fc3d",
    ),
    (
        Out::Cbr(Preset::Normal, 44_100, 2, 112),
        "2a17a18b810d96fb44e9d1c3629f64a6",
        "472dad50e12a1ec2cece15d6dfb8bf61",
        "ce5ce84bbb4402027f1f9d943d1837fb",
    ),
    (
        Out::Cbr(Preset::Normal, 44_100, 2, 128),
        "294bf28eebc6edc4f1afd46bcee4c6f8",
        "da8ef1b893d24c1383b710d1ae839dc0",
        "6f5e88d4a11311ee868f63e336bfcec1",
    ),
    (
        Out::Cbr(Preset::Normal, 48_000, 2, 128),
        "e68a5dd3cea20e042fdc0a55296339f7",
        "a3fe18f9e0082184906a5d6f9dd2dd3d",
        "6eb87bbd9c67151ba680707a401db34e",
    ),
    (
        Out::Cbr(Preset::Normal, 44_100, 2, 160),
        "d108c861d9cdfc87dcb1181f506a7da4",
        "0e1590f9594d8b5690ae5f62ad1d744c",
        "626667c022ac2875df72b6b2398cf4cf",
    ),
    (
        Out::Cbr(Preset::Normal, 44_100, 2, 192),
        "98dc09dd051e9d19ae636f2d88b820da",
        "f9b5eb8877cb6d1a9ca3e81a9ccfc786",
        "b02b223435501a5ad0a7eda5d90c1b81",
    ),
    (
        Out::Cbr(Preset::Fast, 44_100, 2, 64),
        "b2741776a35db6c5c8c107de29c1b2c0",
        "268ab11c0eb2145cd4200d80a98b8cd3",
        "e8b26ae9b863eec473685f1b4da6ee73",
    ),
    (
        Out::Cbr(Preset::Fast, 44_100, 2, 48),
        "988cf43779c3573ff5e83f7e5a77068a",
        "e0ef5734ef9bc536c094369ab75f8119",
        "31d6760ff4342043729be20f2f8240a5",
    ),
    (
        Out::Rate(64, RateSelect::Input),
        "4065c838267208197063cfedce7650fa",
        "88ad962a88e391d1a13053873bf02b2e",
        "3d1642a5695b37b757db7afe9f1ecabf",
    ),
    (
        Out::Rate(48, RateSelect::Input),
        "71cce59267698eb9a363b59af0e0d9d2",
        "c49e32679262925f0106c26fc6922975",
        "8b1ec0f55f009bf4e6ac9008b5ca3e94",
    ),
    (
        Out::Rate(64, RateSelect::Fixed(22_050)),
        "b2741776a35db6c5c8c107de29c1b2c0",
        "268ab11c0eb2145cd4200d80a98b8cd3",
        "e8b26ae9b863eec473685f1b4da6ee73",
    ),
    (
        Out::Rate(48, RateSelect::Fixed(22_050)),
        "988cf43779c3573ff5e83f7e5a77068a",
        "e0ef5734ef9bc536c094369ab75f8119",
        "31d6760ff4342043729be20f2f8240a5",
    ),
    (
        Out::Rate(64, RateSelect::Recommended),
        "b2741776a35db6c5c8c107de29c1b2c0",
        "268ab11c0eb2145cd4200d80a98b8cd3",
        "e8b26ae9b863eec473685f1b4da6ee73",
    ),
    (
        Out::Rate(48, RateSelect::Recommended),
        "988cf43779c3573ff5e83f7e5a77068a",
        "e0ef5734ef9bc536c094369ab75f8119",
        "31d6760ff4342043729be20f2f8240a5",
    ),
    (
        Out::LeftRight(64),
        "5d90ae9a9518690fcfbd9a1ec884f244",
        "0fd361a4a0d98f30891684a7b7303a25",
        "405a4c0fd9c56e0028afb2b755281801",
    ),
    (
        Out::LeftRight(48),
        "b98368908faad3f1d620d3fdad2eea16",
        "8ddfcf4fdd1b1c23e19d57567c1603ca",
        "f8b0f7413b1eebb4655c4e50db9720cf",
    ),
];

/// The experiment paths at stereo 64·48 from 44.1 kHz before E-20: `Hull`, `Hull` + `Search`,
/// the flat quantiser (all = the LSF flat stream — no `Hull` on LSF), `LsfQuant::Gain`.
#[cfg(feature = "experiments")]
const BASE_PATHS: [(&str, u16, &str, &str, &str); 8] = [
    (
        "hull",
        64,
        "b2741776a35db6c5c8c107de29c1b2c0",
        "268ab11c0eb2145cd4200d80a98b8cd3",
        "e8b26ae9b863eec473685f1b4da6ee73",
    ),
    (
        "hull",
        48,
        "988cf43779c3573ff5e83f7e5a77068a",
        "e0ef5734ef9bc536c094369ab75f8119",
        "31d6760ff4342043729be20f2f8240a5",
    ),
    (
        "hull-search",
        64,
        "b2741776a35db6c5c8c107de29c1b2c0",
        "268ab11c0eb2145cd4200d80a98b8cd3",
        "e8b26ae9b863eec473685f1b4da6ee73",
    ),
    (
        "hull-search",
        48,
        "988cf43779c3573ff5e83f7e5a77068a",
        "e0ef5734ef9bc536c094369ab75f8119",
        "31d6760ff4342043729be20f2f8240a5",
    ),
    (
        "flatq",
        64,
        "b2741776a35db6c5c8c107de29c1b2c0",
        "268ab11c0eb2145cd4200d80a98b8cd3",
        "e8b26ae9b863eec473685f1b4da6ee73",
    ),
    (
        "flatq",
        48,
        "988cf43779c3573ff5e83f7e5a77068a",
        "e0ef5734ef9bc536c094369ab75f8119",
        "31d6760ff4342043729be20f2f8240a5",
    ),
    (
        "lsf-gain",
        64,
        "9819ae673a420b4af693154a2bcb758c",
        "e83464f731a9cf518b8ec2969bdfc5fa",
        "e34ab82291019e938b5c961e873e9fb6",
    ),
    (
        "lsf-gain",
        48,
        "85c6279b94b227f65e1c1c986260cd8b",
        "4ce3df3f4c8a39e9b56caeaad04384ff",
        "78e899307857b4239f424ca8a8ff4497",
    ),
];

fn pcm(c: &EncoderConfig, s: Sig) -> Vec<f32> {
    let nch = usize::from(c.channels);
    match s {
        Sig::T75(k) => signal(k, c.sample_rate, nch, 1.0),
        Sig::Att(a) => attack(a, c.sample_rate, nch, 1.5),
        Sig::SameLr => {
            let m = signal(Kind::NearMono, c.sample_rate, 1, 1.0);
            if nch == 1 {
                m
            } else {
                m.iter().flat_map(|&v| [v, v]).collect()
            }
        }
    }
}

fn enc(c: EncoderConfig, s: Sig) -> Result<Vec<u8>, EncodeError> {
    encode_to_vec(pre89(c), &pcm(&c, s))
}

fn md5_of(c: EncoderConfig, s: Sig) -> String {
    md5(&enc(c, s).unwrap())
}

/// The segment: stereo `kbps` with the default output rate (44.1/48 kHz → LSF half rate).
fn seg(kbps: u16, fs: u32) -> EncoderConfig {
    EncoderConfig::cbr(fs, 2, kbps)
}

fn off(mut c: EncoderConfig) -> EncoderConfig {
    c.overrides.rate_table = RateTable::Off;
    c
}

fn out_config(o: Out) -> EncoderConfig {
    match o {
        Out::Cbr(p, fs, ch, kbps) => {
            let mut c = EncoderConfig::cbr(fs, ch, kbps);
            c.preset = p;
            // E-49 (D-0326): mono 64·80·112 take their key's stereo bundle — the switch
            // keeps the former bytes (`e49_mono_bundle_key` pins the new ones).
            c.overrides.no_mono_bundle_key = true;
            c
        }
        Out::Rate(kbps, r) => seg(kbps, 44_100).with_output_rate(r),
        Out::LeftRight(kbps) => {
            let mut c = seg(kbps, 44_100);
            c.stereo = StereoMode::LeftRight;
            c
        }
    }
}

fn run(c: EncoderConfig, s: Sig) -> (GainMsStats, u64) {
    let mut e = Encoder::new(pre89(c)).unwrap();
    e.push(&pcm(&c, s)).unwrap();
    e.flush().unwrap();
    let st = e.stats();
    (st.gain_ms, st.ms_frames)
}

/// ② The new default bytes = the former default + the ⑧ values given explicitly (both
/// builds), and they differ from the former default; the stream is LSF (22.05/24 kHz).
#[test]
fn segment_default_is_v8_bytes() {
    for ((k, fs, s, want), (k2, f2, s2, old)) in V8_EXPLICIT.iter().zip(&BASE_SEG) {
        assert_eq!((k, fs, s), (k2, f2, s2));
        assert_eq!(seg(*k, *fs).stream_sample_rate(), Ok(fs / 2));
        let got = md5_of(seg(*k, *fs), *s);
        assert_eq!(&got, want, "{k} kbit/s {fs} Hz {s:?}: default ≠ ⑧ explicit");
        assert_ne!(want, old, "{k} kbit/s {fs} Hz {s:?}");
    }
}

/// D-0217 ② (가): `RateTable::Off` gives the former flat stream back (48: the former
/// default; 64: E-24's ⑦ is off too, so it is the default before E-24 — checked against an
/// explicit flat, not the table).
#[test]
fn rate_table_off_keeps_flat() {
    for (k, fs, s, old) in BASE_SEG {
        let c = off(seg(k, fs));
        if k == 48 {
            assert_eq!(md5_of(c, s), old, "{fs} Hz {s:?}");
        } else {
            assert_ne!(md5_of(c, s), md5_of(seg(k, fs), s), "{fs} Hz {s:?}");
        }
    }
}

/// ① The 정식 판 has the prototype's bytes (`rate_table = Off`, both builds): `GainLowRate` =
/// L1 on stereo 48·64 LSF and mono 32 at 24 kHz, = flat on mono 48·64; MPEG-1 rows ignore it.
#[test]
fn gain_low_rate_is_the_prototype() {
    for (fs, ch, k, q, wide, near) in PROTO {
        let mut c = off(EncoderConfig::cbr(fs, ch, k));
        c.overrides.lsf_quant = q;
        assert_eq!(md5_of(c, WIDE), wide, "{fs} {ch} {k} {q:?} wide");
        assert_eq!(md5_of(c, NEAR), near, "{fs} {ch} {k} {q:?} near-mono");
    }
}

/// ① `R_sel` (17 §4) is one rule: CBR/ABR kbps, twice for mono; none for VBR. The
/// `GainLowRate` cut follows it; VBR (refused today) answers as with `Flat`.
#[test]
fn r_sel_one_function() {
    assert_eq!(RateMode::Cbr { kbps: 64 }.r_sel(2), Some(64));
    assert_eq!(RateMode::Cbr { kbps: 32 }.r_sel(1), Some(64));
    assert_eq!(RateMode::Abr { kbps: 48 }.r_sel(1), Some(96));
    assert_eq!(RateMode::Vbr { quality: 4 }.r_sel(2), None);
    for (r, q) in [
        (Some(64), LsfQuant::Gain),
        (Some(65), LsfQuant::Flat),
        (None, LsfQuant::Flat),
    ] {
        assert_eq!(LsfQuant::GainLowRate.resolve(r), q, "{r:?}");
        assert_eq!(LsfQuant::Flat.resolve(r), LsfQuant::Flat);
    }
    // E-35 (C43): V4 runs the 128 bundle now — the DEFAULT-row VBR probe is V0 (224).
    for mode in [RateMode::Abr { kbps: 48 }, RateMode::Vbr { quality: 0 }] {
        let mut c = seg(48, 44_100);
        c.mode = mode;
        let mut g = c;
        g.overrides.lsf_quant = LsfQuant::GainLowRate;
        // VBR encodes since E-11a; E-11b keys it on `SEG_V` — V0's 224 row has no bundle
        // (the same as the table off). E-11c: ABR 48 codes, on the 48 bundle (⑧ + S2) —
        // its `GainLowRate` is the explicit one's; with the table off D-0253 ① gives it the
        // gain quantiser too and S2's split is off in ABR, so on this signal the bytes are
        // the same as well.
        assert!(enc(c, NEAR).is_ok(), "{mode:?}");
        assert_eq!(enc(g, NEAR), enc(c, NEAR), "{mode:?}");
        assert_eq!(enc(c, NEAR), enc(off(c), NEAR), "{mode:?}");
    }
}

/// ③ Outside the segment the default bytes do not change (table).
#[test]
fn out_of_segment_defaults_unchanged() {
    for (o, wide, near, cast) in BASE_OUT {
        let mut c = out_config(o);
        // E-25 (D-0229): stereo 96 from 44.1/48 kHz takes T-82 ④ (32 kHz + B4 + S2) — its
        // former bytes are `RateTable::Off`'s; E-27 (D-0238): so does mono 32 (T-87 ⓗL, half
        // rate + `GainLowRate`).
        // E-28 (D-0243): and stereo 160·192 (the 128 row, T-91 Ⓒ).
        if let Out::Cbr(Preset::Normal, 44_100 | 48_000, 2, 96 | 160 | 192)
        | Out::Cbr(Preset::Normal, 44_100 | 48_000, 1, 32) = o
        {
            c = off(c);
        }
        // E-33 (D-0277): stereo 128 at 44.1/48 kHz takes T-112 `128-d33pg` — its former
        // default (E-23's) is no longer reachable by any flag: the bytes move
        // (`e33_default_d33pg_128.rs` checks the new ones).
        if let Out::Cbr(Preset::Normal, 44_100 | 48_000, 2, 128) = o {
            assert_ne!(md5_of(c, WIDE), wide, "{o:?} wide: E-33");
            assert_ne!(md5_of(c, CAST), cast, "{o:?} castanets: E-33");
            continue;
        }
        assert_eq!(md5_of(c, WIDE), wide, "{o:?} wide");
        assert_eq!(md5_of(c, NEAR), near, "{o:?} near-mono");
        assert_eq!(md5_of(c, CAST), cast, "{o:?} castanets");
    }
}

/// ③ The experiment paths keep their bytes: `Hull`, `Hull + Search`, the flat quantiser, an
/// explicit `LsfQuant::Gain` (not measured with ⑦: no fill); `FastV1` is still refused on LSF.
#[cfg(feature = "experiments")]
#[test]
fn experiment_paths_unchanged() {
    use sori_mp3_enc::lab::{HullGg1, Outer, QuantSearch, Quantiser};
    for (name, k, wide, near, cast) in BASE_PATHS {
        let mut c = seg(k, 44_100);
        match name {
            "hull" => c.overrides.quant_search = QuantSearch::Hull,
            "hull-search" => {
                c.overrides.quant_search = QuantSearch::Hull;
                c.overrides.hull_gg1 = HullGg1::Search;
            }
            "flatq" => c.overrides.quantiser = Quantiser::Flat,
            "lsf-gain" => c.overrides.lsf_quant = LsfQuant::Gain,
            _ => unreachable!(),
        }
        assert_eq!(md5_of(c, WIDE), wide, "{name} {k} wide");
        assert_eq!(md5_of(c, NEAR), near, "{name} {k} near-mono");
        assert_eq!(md5_of(c, CAST), cast, "{name} {k} castanets");
    }
    for k in [64, 48] {
        let mut c = seg(k, 44_100);
        c.overrides.outer = Outer::FastV1;
        assert!(enc(c, NEAR).is_err());
        assert_eq!(enc(c, NEAR), enc(off(c), NEAR));
    }
}

/// Explicit values keep precedence field by field (D-0217 ② (가)): `LrOnly` keeps L/R with
/// ⑧'s quantiser; an explicit hole fill (which L1 refuses) keeps the flat stream valid.
#[cfg(feature = "experiments")]
#[test]
fn explicit_values_take_precedence() {
    use sori_mp3_enc::lab::{GainMsSplit, HfHoleFill, MsStereo};
    let mut lr = seg(48, 44_100);
    lr.overrides.ms_stereo = MsStereo::LrOnly;
    let mut lr_explicit = off(lr);
    lr_explicit.overrides.lsf_quant = LsfQuant::GainLowRate;
    lr_explicit.overrides.gain_ms_split = GainMsSplit::AudibleCapped;
    assert_eq!(md5_of(lr, NEAR), "989ac285318d5841cc35aa98dd4cc499");
    assert_eq!(enc(lr, NEAR), enc(lr_explicit, NEAR));
    assert_eq!(run(lr, NEAR).0, GainMsStats::default());
    let mut hf = seg(48, 44_100);
    hf.overrides.hf_hole_fill = HfHoleFill::On { t_db: 6 };
    assert_eq!(md5_of(hf, WIDE), "988cf43779c3573ff5e83f7e5a77068a");
    assert_eq!(enc(hf, WIDE), enc(off(hf), WIDE));
}

/// Without the feature `GainLowRate` is an ordinary value (the 정식 판) and `Gain` is still an
/// experiment value (D-0138 ①); the ⑦ values given explicitly too.
#[cfg(not(feature = "experiments"))]
#[test]
fn gain_needs_experiments() {
    use sori_mp3_enc::lab::{Feature, GainMsSplit};
    let exp = Some(EncodeError::Unsupported(Feature::Experiments));
    let with = |f: &dyn Fn(&mut sori_mp3_enc::lab::Overrides)| {
        let mut c = seg(48, 48_000);
        f(&mut c.overrides);
        Encoder::new(pre89(c)).err()
    };
    assert_eq!(with(&|o| o.lsf_quant = LsfQuant::GainLowRate), None);
    assert_eq!(with(&|o| o.lsf_quant = LsfQuant::Gain), exp);
    assert_eq!(with(&|o| o.gain_ms_split = GainMsSplit::AudibleCapped), exp);
}

/// The side metric `EncoderStats::gain_ms` on the new 48 cell (both builds): one granule per
/// LSF frame, all M/S; 0 with `Off`.
#[test]
fn gain_ms_side_metric_48() {
    for fs in [44_100, 48_000] {
        let (on, frames) = run(seg(48, fs), WIDE);
        assert!(on.granules > 0 && on.capped <= on.granules, "{fs}: {on:?}");
        assert_eq!(on.granules, frames, "{fs}: one granule per LSF frame");
        assert_eq!(
            run(off(seg(48, fs)), WIDE).0,
            GainMsStats::default(),
            "{fs}"
        );
    }
}

/// Determinism (D-0012): two runs and push chunks of 1, 577 and 8195 samples give the same
/// bytes (48 kHz → 24 kHz at 48 kbit/s, castanets).
#[test]
fn deterministic_across_push_chunks() {
    let mut c = seg(48, 48_000);
    c.info_tag = InfoTagMode::None;
    let x = pcm(&c, CAST);
    let whole = encode_to_vec(pre89(c), &x).unwrap();
    assert_eq!(whole, encode_to_vec(pre89(c), &x).unwrap(), "two runs");
    for chunk in [1usize, 577, 8195] {
        let mut e = Encoder::new(pre89(c)).unwrap();
        let mut out = Vec::new();
        for part in x.chunks(2 * chunk) {
            e.push(part).unwrap();
            e.drain_into(&mut out);
        }
        e.flush().unwrap();
        e.drain_into(&mut out);
        assert_eq!(out, whole, "push chunk {chunk}");
    }
}
