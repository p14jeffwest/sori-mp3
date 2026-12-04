//! E-02 CBR bit-exactness (task E-02): 64/96/128/192 kbps at 44.1 kHz stereo and mono, and
//! 48/32 kHz — every frame within its budget, frame lengths by the padding rule, our decoder
//! conceals nothing, ffmpeg decodes without a message (skipped without `ffmpeg`), and the
//! output is deterministic.

#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]

use std::process::Command;

use sori_mp3_core::{FrameIter, SideInfo};
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};
use sori_mp3_enc::lab::{encode_to_vec, EncoderConfig, InfoTagMode};

/// E-01/E-02 stream shape: no tag frame (frame counts and the raw 1057-sample alignment as
/// before), reservoir on (task E-03a).
fn enc(pcm: &[f32], nch: u8, fs: u32, kbps: u16) -> Vec<u8> {
    let mut cfg =
        EncoderConfig::cbr(fs, nch, kbps).with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
    cfg.info_tag = InfoTagMode::None;
    encode_to_vec(cfg, pcm).unwrap()
}

/// Music-like stereo: harmonics up to 10 kHz with a 2 Hz envelope, a noise floor and
/// decaying noise bursts (deterministic xorshift).
fn music(n: usize, fs: f32, nch: usize) -> Vec<f32> {
    use std::f32::consts::PI;
    let mut st = 0x2545_f491_4f6c_dd1du64;
    let mut rnd = move || {
        st ^= st << 13;
        st ^= st >> 7;
        st ^= st << 17;
        ((st >> 40) as f32 / (1u64 << 24) as f32) - 0.5
    };
    let mut out = Vec::with_capacity(n * nch);
    for i in 0..n {
        let t = i as f32 / fs;
        let mut v = 0.0f32;
        for &f in &[110.0f32, 164.8, 246.9] {
            let mut h = 1.0f32;
            while f * h < 10_000.0 {
                v += 0.04 / h * (2.0 * PI * f * h * t).sin();
                h += 1.0;
            }
        }
        let env = 0.5 + 0.5 * (2.0 * PI * 2.0 * t).sin().max(0.0);
        let burst = (-((t * 4.0).fract() * 30.0)).exp() * rnd() * 0.5;
        let floor = 0.01 * rnd();
        out.push(v * env + burst + floor);
        if nch == 2 {
            out.push(0.7 * v + 0.3 * burst + 0.01 * rnd());
        }
    }
    out
}

fn have(tool: &str) -> bool {
    Command::new(tool)
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success())
}

#[test]
fn cbr_bit_exact_and_decodable() {
    let ffmpeg = have("ffmpeg");
    if !ffmpeg {
        println!("ffmpeg not found: ffmpeg part skipped");
    }
    let mut cases = Vec::new();
    for kbps in [64u16, 96, 128, 192] {
        cases.push((44_100u32, 2u8, kbps));
        cases.push((44_100, 1, kbps));
    }
    cases.push((48_000, 2, 128));
    cases.push((32_000, 1, 96));
    for (fs, nch, kbps) in cases {
        let pcm = music(fs as usize * 3 / 2, fs as f32, usize::from(nch));
        let mp3 = enc(&pcm, nch, fs, kbps);
        assert_eq!(mp3, enc(&pcm, nch, fs, kbps), "deterministic");
        let a = 144 * u64::from(kbps) * 1000;
        let b = u64::from(fs);
        let mut total = 0;
        for (k, f) in FrameIter::new(&mp3).enumerate() {
            let k = k as u64;
            assert_eq!(
                f.bytes.len() as u64,
                (k + 1) * a / b - k * a / b,
                "{fs} {nch} {kbps}"
            );
            let si = SideInfo::parse_frame(&f.header, f.bytes).unwrap();
            let begin = usize::from(si.main_data_begin);
            assert!(begin <= 511);
            let slots = f.bytes.len() - f.header.main_data_offset();
            assert!(
                si.total_main_data_bits() as usize <= 8 * (slots + begin),
                "budget {fs} {nch} {kbps}"
            );
            total += f.bytes.len();
        }
        assert_eq!(total, mp3.len());
        let d = decode_all(
            &mp3,
            DecoderOptions {
                trim: Trim::Raw,
                output_channels: None,
            },
        );
        assert!(
            d.flags.iter().all(|(_, fl)| !fl.concealed),
            "{fs} {nch} {kbps}: concealed"
        );
        assert_eq!(d.junk_bytes, 0);
        if ffmpeg {
            let path = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
                .join(format!("e02_{fs}_{nch}_{kbps}.mp3"));
            std::fs::write(&path, &mp3).unwrap();
            let out = Command::new("ffmpeg")
                .args(["-v", "error", "-i"])
                .arg(&path)
                .args(["-f", "f32le", "-"])
                .output()
                .unwrap();
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(
                out.status.success() && err.trim().is_empty(),
                "ffmpeg {fs} {nch} {kbps}: {err}"
            );
            let _ = std::fs::remove_file(&path);
        }
    }
}
