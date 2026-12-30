//! Task E-11c (design 17 §3, §5, §10.1–§10.7; D-0264 ⑤, D-0270 ③): the T-103 VBR table
//! as constants, and ABR — tag and TOC, gapless length, ffmpeg and our decoder, push-chunk
//! determinism, the convergence refusals. The controller's 17 §8 ③ check (2-minute
//! synthetic stream, its per-frame log) is `src/e11c_tests.rs`.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]

#[path = "e09a_default_md5.rs"]
#[allow(dead_code)]
mod e09a;
#[path = "e21_signals.rs"]
mod sig;
#[path = "e22_signals.rs"]
mod sig22;

use e09a::md5;
use sig::Kind;
use sig22::Attack;
use sori_mp3_core::info::InfoKind;
use sori_mp3_core::sync::FrameIter;
use sori_mp3_core::InfoTag;
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};
// E-51: the tables before E-51 (the off path `no_vbr_t155`; `e51_vbr_t155` checks the new ones).
use sori_mp3_enc::{
    lab::{
        EncoderConfig, Feature, InfoTagMode, Preset, RateMode, L_V_E43, L_V_E47, L_V_E50 as L_V,
        R_NOM,
    },
    EncodeError, Encoder,
};
use std::process::Command;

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

const SECS: f32 = 3.0;

/// The three synthetic signals of the ABR checks (wide band, castanets, clicks).
fn pcm(kind: u8, fs: u32, nch: usize) -> Vec<f32> {
    match kind {
        0 => sig::signal(Kind::Wide, fs, nch, SECS),
        1 => sig22::attack(Attack::Castanets, fs, nch, SECS),
        2 => sig::signal(Kind::Clicks, fs, nch, SECS),
        _ => sig::signal(Kind::NearMono, fs, nch, SECS),
    }
}

fn abr(fs: u32, nch: u8, kbps: u16) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, 128);
    c.mode = RateMode::Abr { kbps };
    c
}

fn vbr(fs: u32, nch: u8, v: u8) -> EncoderConfig {
    let mut c = EncoderConfig::cbr(fs, nch, 128);
    c.mode = RateMode::Vbr { quality: v };
    // E-51 (D-0341): fingerprints predate the T-155 rows of V3·V4·V7·V8·V9; pin the off
    // path (`e51_vbr_t155` pins the new bytes).
    c.overrides.no_vbr_t155 = true;
    c.overrides.no_v5_t158 = true;
    c
}

/// Audio frames (offset, kbps) after the tag frame, the stream rate and samples per frame.
fn frames(mp3: &[u8]) -> (Vec<(usize, u16)>, u32, u32) {
    let mut fs = 0;
    let mut spf = 0;
    let f = FrameIter::new(mp3)
        .filter(|f| !f.is_info_tag())
        .map(|f| {
            fs = f.header.sample_rate_hz();
            spf = u32::from(f.header.samples_per_frame());
            (f.offset, f.header.bitrate_kbps().unwrap_or(0))
        })
        .collect();
    (f, fs, spf)
}

fn decode(mp3: &[u8]) -> sori_mp3_dec::stream::DecodedAll {
    decode_all(
        mp3,
        DecoderOptions {
            trim: Trim::Gapless,
            output_channels: None,
        },
    )
}

/// T-103's table (D-0264 ⑤) as the constants — but V4·V6, recalibrated on their C43
/// segments by E-35 (T-103 had −4643 and −2714 there).
#[test]
fn e11c_vbr_constants_are_t103() {
    // E-44 moved V6 to −2209 (with the mono column); `L_V_E43` keeps the T-103/E-35 row.
    assert_eq!(
        L_V_E43,
        [-9206, -6628, -5394, -4774, -3907, -3059, -2219, -3603, -3265, -2109]
    );
    let mut e44 = L_V_E43;
    e44[6] = -2209;
    // E-48 (C53, D-0326 ②) moved V7 to the 96 segment with −1659 and the mono column −495
    // (`L_V_E47` keeps the row before).
    assert_eq!(L_V_E47, e44);
    e44[7] = -1659;
    assert_eq!(L_V, e44);
    assert_eq!(R_NOM, [227, 191, 162, 146, 126, 104, 88, 79, 71, 56]);
}

/// VBR V0–V9 on the synthetic set (44.1 kHz stereo, default output rate and tools) = main
/// `0b6e297` with `quality --vbr-l <T-103 L_v>` (the experiment override, measured before
/// the constants changed — `dump_vbr` below on that tree): only the constants moved.
const VBR_T103: [[&str; 3]; 10] = [
    [
        "dde863a28fe9729b842f4396df32907d",
        "5e03820f0ddebf138e7ec2f0ad1ec1c9",
        "14ce0e58f37c9587793fb37ec4cc8b1d",
    ],
    [
        "226cb7281d11f94e9271808b4fff2464",
        "6e8a77b909c48e40b384a4100e8503e7",
        "8c8fe92ffb3426e9e5177dbb77f867cb",
    ],
    [
        "0eacc9064c6e01f86f083eafd0cf0bb4",
        "ee29826197c769afb97944b09ae7bde5",
        "1546dc9f7fff1310dc0963042e9fb88b",
    ],
    [
        "52beeeb58e06e01e5b11abcca5a687b8",
        "e32aee1cb1009a0eb1f2a1bbfe473f99",
        "bf52ba2cb865de13b8fd2ac587a265cc",
    ],
    [
        "a423e58b7004d44da6157283bfadbfda",
        "ec22e6b7b3c2a2a1c3a998259a6fe799",
        "8d9dc3c03dddb6c1d5a67de823c58c04",
    ],
    [
        "ba2037659e8264f8ce0efa97636a7e6c",
        "0aa133365f6032f8151f56d2c40b769d",
        "e2a5a018b4469dfb65a29f11d8ce0a94",
    ],
    [
        "4da1df97b7aa7fcb477465b284a69f96",
        "7f6ce4c747f292596a890c935f7c005b",
        "c5e29f23879cbf0d703edf32b0e4c557",
    ],
    [
        "51b44cbf07dd605f4dfc9187fce3dda8",
        "f3aac6939455c9be70899d73973c9f32",
        "3a602d8fc26bce3e6e45f0b791e6ae1a",
    ],
    [
        "c74b94420ab8bec4fc61d5a5b01b3afd",
        "9f081f3108c168f20715be3215318ee7",
        "7d520b860486dc4ff35b19fe481eee33",
    ],
    [
        "734dcb1f908ebe934e078fee971d82b8",
        "5b33cc27657f2b90da3ee8e3fe08ef7f",
        "76b28bda66605f82f7655e523c27a0c2",
    ],
];

/// The signals of [`VBR_T103`]: wide band, castanets, near-mono.
const VBR_SIGNALS: [u8; 3] = [0, 1, 3];

/// E-35 (C43) moved V4·V6 to other segments with new `L_v`: their rows stay as the record of
/// E-11c and are skipped here (their bytes are `tests/e35_vbr_seg_move.rs`'s).
#[test]
fn e11c_vbr_bytes_are_main_with_t103_l() {
    for v in (0..=9u8).filter(|v| ![4, 6].contains(v)) {
        for (j, &k) in VBR_SIGNALS.iter().enumerate() {
            // E-48 (C53): V7's row is the off path's (`no_v7_seg96`).
            let mut c = vbr(44_100, 2, v);
            c.overrides.no_v7_seg96 = true;
            // E-52 (C52): V1's row is the off path's (`no_vbr_v1_gk`).
            c.overrides.no_vbr_v1_gk = true;
            let mp3 = encode_to_vec(pre89(c), &pcm(k, 44_100, 2)).unwrap();
            assert_eq!(md5(&mp3), VBR_T103[usize::from(v)][j], "V{v} signal {k}");
        }
    }
}

/// Prints this branch's default bytes in [`VBR_T103`]'s layout (the table itself was
/// printed on main `0b6e297` by the same loop with `--features experiments` and
/// `overrides.vbr_l = Some(<T-103 L_v>)`).
#[test]
#[ignore = "fingerprint dump"]
fn dump_vbr() {
    for v in 0..=9u8 {
        let row: Vec<String> = VBR_SIGNALS
            .iter()
            .map(|&k| md5(&encode_to_vec(pre89(vbr(44_100, 2, v)), &pcm(k, 44_100, 2)).unwrap()))
            .collect();
        println!("V{v} {row:?}");
    }
}

/// 17 §5.1 / §8 ⑦ ②: the ABR tag (Xing with frames, bytes and TOC — no quality; LAME
/// method 2, L+20 = the target), its TOC against the real frame list, the gapless length
/// through our decoder; 3 signals × 4 targets at 44.1 kHz stereo (64 → LSF, 96 → 32 kHz).
#[test]
fn e11c_tag_toc_gapless() {
    for k in [64u16, 96, 128, 192] {
        for kind in 0..3u8 {
            let x = pcm(kind, 44_100, 2);
            let mp3 = encode_to_vec(pre89(abr(44_100, 2, k)), &x).unwrap();
            let tag = InfoTag::parse(&mp3).expect("tag");
            assert_eq!(tag.kind, InfoKind::Xing, "{k} {kind}");
            assert_eq!(tag.quality, None, "ABR has no quality");
            assert_eq!(tag.bytes, Some(mp3.len() as u32));
            let (f, fs, spf) = frames(&mp3);
            assert_eq!(
                fs,
                match k {
                    64 => 22_050,
                    96 => 32_000,
                    _ => 44_100,
                },
                "{k}: stream rate of the segment"
            );
            assert_eq!(tag.frames, Some(f.len() as u32));
            let lame = tag.lame.expect("LAME");
            assert!(lame.crc_ok, "tag CRC");
            assert_eq!(lame.vbr_method, 2);
            assert_eq!(lame.enc_delay, 528);
            let l = mp3[..f[0].0]
                .windows(9)
                .position(|w| w == b"LAMEsori1")
                .unwrap();
            assert_eq!(u16::from(mp3[l + 20]), k, "L+20 = ABR target");
            let toc = tag.toc.expect("TOC");
            let total = mp3.len() as u64;
            for (i, &t) in toc.iter().enumerate() {
                let off = f[i * f.len() / 100].0 as u64;
                assert_eq!(u64::from(t), (off * 256 / total).min(255), "TOC {i}");
            }
            // The resampled gapless length: ⌈n·f_out/f_in⌉ (design 18 §6 ④).
            let n = (x.len() / 2) as u64;
            let want = (n * u64::from(fs)).div_ceil(44_100);
            let d = decode(&mp3);
            assert_eq!(d.pcm.len() as u64, 2 * want, "{k} {kind}: gapless length");
            assert_eq!(
                u64::from(lame.enc_padding),
                f.len() as u64 * u64::from(spf) - 528 - want
            );
            assert!(d.flags.iter().all(|(_, fl)| !fl.concealed), "concealment");
            let first = f[0].1;
            assert!(f.iter().any(|x| x.1 != first), "{k} {kind}: one index only");
        }
    }
}

/// ffmpeg decodes every ABR stream without error, at the gapless length, and our decoder
/// gives the same samples (RMS of the difference ≤ 2⁻¹⁵ of full scale); 3 signals × 4
/// targets. Skipped without ffmpeg.
#[test]
fn e11c_ffmpeg_and_our_decoder() {
    if Command::new("ffmpeg").arg("-version").output().is_err() {
        eprintln!("ffmpeg not found — skipped");
        return;
    }
    let dir = std::env::temp_dir();
    for k in [64u16, 96, 128, 192] {
        for kind in 0..3u8 {
            let x = pcm(kind, 44_100, 2);
            let mp3 = encode_to_vec(pre89(abr(44_100, 2, k)), &x).unwrap();
            let path = dir.join(format!("e11c_{k}_{kind}_{}.mp3", std::process::id()));
            std::fs::write(&path, &mp3).unwrap();
            let out = Command::new("ffmpeg")
                .args(["-v", "error", "-i"])
                .arg(&path)
                .args(["-f", "f32le", "-acodec", "pcm_f32le", "-"])
                .output()
                .unwrap();
            let _ = std::fs::remove_file(&path);
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success() && err.trim().is_empty(), "{k}: {err}");
            let ff: Vec<f32> = out
                .stdout
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect();
            let ours = decode(&mp3).pcm;
            assert_eq!(ff.len(), ours.len(), "{k} {kind}: ffmpeg gapless length");
            let e2: f64 = ff
                .iter()
                .zip(&ours)
                .map(|(a, b)| f64::from(a - b).powi(2))
                .sum::<f64>()
                / ff.len() as f64;
            assert!(
                e2.sqrt() <= 1.0 / 32_768.0,
                "{k} {kind}: RMS {:.3e}",
                e2.sqrt()
            );
        }
    }
}

/// 17 §8 ⑥: push chunks 1, 577, 8195 → the same bytes (tag overwritten).
#[test]
fn e11c_deterministic_chunks() {
    for k in [96u16, 128] {
        let x = pcm(1, 44_100, 2);
        let want = encode_to_vec(pre89(abr(44_100, 2, k)), &x).unwrap();
        for chunk in [1usize, 577, 8195] {
            let mut c = abr(44_100, 2, k);
            c.info_tag = InfoTagMode::Placeholder;
            let mut e = Encoder::new(pre89(c)).unwrap();
            let mut out = Vec::new();
            for p in x.chunks(chunk * 2) {
                e.push(p).unwrap();
                e.drain_into(&mut out);
            }
            e.flush().unwrap();
            e.drain_into(&mut out);
            let tag = e.info_frame().unwrap();
            assert_eq!(frames(&out).0[0].0, tag.len(), "placeholder length");
            out[..tag.len()].copy_from_slice(tag);
            assert!(out == want, "{k} chunk {chunk}");
        }
    }
}

/// 17 §3.3: a target outside `8·N(i_min) ≤ R_t ≤ 8·N(i_max)` of its stream is
/// `InvalidBitrate` (design 10 §3.1's configuration error); any kbps inside codes. The
/// fast preset and the exact tag are outside the path (`Unsupported(Abr)`).
#[test]
fn e11c_refusals() {
    let err = |c: EncoderConfig| Encoder::new(pre89(c)).err();
    let v1 = sori_mp3_core::Version::Mpeg1;
    for (fs, nch, k) in [(44_100u32, 2u8, 320u16), (44_100, 1, 31), (44_100, 1, 400)] {
        assert_eq!(
            err(abr(fs, nch, k)),
            Some(EncodeError::InvalidBitrate {
                kbps: k,
                version: v1
            }),
            "{fs} {nch} {k}"
        );
    }
    for (fs, nch, k) in [
        (44_100u32, 2u8, 319u16),
        (48_000, 2, 320),
        (44_100, 1, 32),
        (44_100, 2, 100),
        (44_100, 2, 33),
        (44_100, 2, 8),
    ] {
        assert!(err(abr(fs, nch, k)).is_none(), "{fs} {nch} {k}");
    }
    let mut c = abr(44_100, 2, 128);
    c.preset = Preset::Fast;
    assert_eq!(err(c), Some(EncodeError::Unsupported(Feature::Abr)));
    let mut c = abr(44_100, 2, 128);
    c.info_tag = InfoTagMode::Exact {
        total_samples: 44_100,
    };
    assert_eq!(err(c), Some(EncodeError::Unsupported(Feature::Abr)));
}

/// An off-table target codes and lands near it (short signal: the λ₀ frames weigh more,
/// so a loose bound), and the stats report it.
#[test]
fn e11c_off_table_target() {
    let x = sig::signal(Kind::Wide, 44_100, 2, 8.0);
    let mut e = Encoder::new(pre89(abr(44_100, 2, 100))).unwrap();
    e.push(&x).unwrap();
    e.flush().unwrap();
    let st = e.stats();
    let a = f64::from(st.abr_active_bps) / 1000.0;
    assert!((a / 100.0 - 1.0).abs() < 0.1, "active {a:.1}");
    assert_eq!(st.abr_clamped, 0);
    assert!(st.file_bps > 0);
}
