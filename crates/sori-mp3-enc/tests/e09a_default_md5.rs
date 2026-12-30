//! Task E-09a: with the default settings (`Overrides::psy_model = Iso`, D-0083) the output
//! bytes are those of the encoder before the fast model existed. The MD5 values were taken
//! from commit `ec150cc` (`enc/E-08a`, the base of E-09a) with this same file; the input
//! uses `+ − ×` only (no `sin`), so it is the same on every IEEE-754 target.
//!
//! Task E-04f (D-0090 ①): block switching is off by default. [`BASE`] now holds the main
//! `4ac9dd7` output with `long_blocks_only = true`; the former default values moved to
//! [`BLOCKS_ON`] (`block_switching = true`), unchanged.
//!
//! Task E-04g (D-0126 ③): block switching is on again by default (with `attack_pre_gate_db =
//! Some(15)`). The expected values are unchanged; the tests now ask for
//! `block_switching = false` (and `BLOCKS_ON` for the gate off). The new default is pinned in
//! `e04g_default.rs`.
//!
//! Task E-06f (D-0172): the default is `ms_stereo = MsRule` + α ½ (pinned in
//! `e06f_default.rs`); `check` sets `ms_stereo = LrOnly` + `quant_shape = Mask` first, the
//! expected values are unchanged.
//!
//! Task E-18 (D-0204): the default stream rate is `RateSelect::Auto` (stereo 44.1/48 kHz at
//! ≤ 64 kbit/s is coded at half the rate). Every configuration here now asks for
//! `with_output_rate(RateSelect::Input)`; the expected values are unchanged. The new default
//! is pinned in `e18_default_rate.rs`.

#![allow(
    clippy::too_many_lines,
    clippy::format_collect,
    clippy::cast_sign_loss,
    clippy::format_push_string,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names
)]

use sori_mp3_enc::lab::{encode_to_vec, EncoderConfig, MsStereo, QuantShape, RateTable, Transform};

/// MD5 (RFC 1321), enough for test fingerprints.
pub fn md5(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    // K[i] = floor(|sin(i + 1)| · 2^32), RFC 1321 §3.4.
    const K: [u32; 64] = [
        0xd76a_a478,
        0xe8c7_b756,
        0x2420_70db,
        0xc1bd_ceee,
        0xf57c_0faf,
        0x4787_c62a,
        0xa830_4613,
        0xfd46_9501,
        0x6980_98d8,
        0x8b44_f7af,
        0xffff_5bb1,
        0x895c_d7be,
        0x6b90_1122,
        0xfd98_7193,
        0xa679_438e,
        0x49b4_0821,
        0xf61e_2562,
        0xc040_b340,
        0x265e_5a51,
        0xe9b6_c7aa,
        0xd62f_105d,
        0x0244_1453,
        0xd8a1_e681,
        0xe7d3_fbc8,
        0x21e1_cde6,
        0xc337_07d6,
        0xf4d5_0d87,
        0x455a_14ed,
        0xa9e3_e905,
        0xfcef_a3f8,
        0x676f_02d9,
        0x8d2a_4c8a,
        0xfffa_3942,
        0x8771_f681,
        0x6d9d_6122,
        0xfde5_380c,
        0xa4be_ea44,
        0x4bde_cfa9,
        0xf6bb_4b60,
        0xbebf_bc70,
        0x289b_7ec6,
        0xeaa1_27fa,
        0xd4ef_3085,
        0x0488_1d05,
        0xd9d4_d039,
        0xe6db_99e5,
        0x1fa2_7cf8,
        0xc4ac_5665,
        0xf429_2244,
        0x432a_ff97,
        0xab94_23a7,
        0xfc93_a039,
        0x655b_59c3,
        0x8f0c_cc92,
        0xffef_f47d,
        0x8584_5dd1,
        0x6fa8_7e4f,
        0xfe2c_e6e0,
        0xa301_4314,
        0x4e08_11a1,
        0xf753_7e82,
        0xbd3a_f235,
        0x2ad7_d2bb,
        0xeb86_d391,
    ];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_le_bytes());
    let mut h = [0x6745_2301u32, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    for chunk in msg.chunks_exact(64) {
        let m: Vec<u32> = chunk
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        let [mut a, mut b, mut c, mut d] = h;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let t = d;
            d = c;
            c = b;
            b = b.wrapping_add(
                a.wrapping_add(f)
                    .wrapping_add(K[i])
                    .wrapping_add(m[g])
                    .rotate_left(S[i]),
            );
            a = t;
        }
        h = [
            h[0].wrapping_add(a),
            h[1].wrapping_add(b),
            h[2].wrapping_add(c),
            h[3].wrapping_add(d),
        ];
    }
    h.iter()
        .flat_map(|w| w.to_le_bytes())
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Triangle chord + white noise + a click every 0.37 s, interleaved; `+ − ×` only.
pub fn signal(n: usize, fs: u32, nch: usize, seed: u64) -> Vec<f32> {
    let mut st = seed | 1;
    let mut noise = move || {
        st ^= st << 13;
        st ^= st >> 7;
        st ^= st << 17;
        ((st >> 40) as f32 / (1u64 << 24) as f32) - 0.5
    };
    let tri = |ph: f32| 4.0 * (ph - 0.5).abs() - 1.0;
    let incs = [220.0f32, 277.0, 330.0, 1234.0].map(|f| f / fs as f32);
    let mut ph = [0.0f32; 4];
    let click_every = (0.37 * fs as f32) as usize;
    let mut out = Vec::with_capacity(n * nch);
    for i in 0..n {
        let mut v = 0.0f32;
        for (k, p) in ph.iter_mut().enumerate() {
            v += [0.2, 0.12, 0.1, 0.04][k] * tri(*p);
            *p += incs[k];
            if *p >= 1.0 {
                *p -= 1.0;
            }
        }
        let c = i % click_every;
        let click = if c < 40 { 0.6 * noise() } else { 0.0 };
        out.push(v + 0.02 * noise() + click);
        if nch == 2 {
            out.push(0.7 * v - 0.03 * noise() + 0.5 * click);
        }
    }
    out
}

/// The default since E-09c (D-0096 ②: fast analysis filterbank and MDCT), main `f18310c`
/// otherwise. Five of the six equal [`BASE`]: the transforms differ by a few f32 ulp, which
/// moves a quantised value (and the rate loop after it) only rarely on this short signal —
/// the 192 kbps mono one shows it.
const FAST: [(u32, usize, u16, &str); 6] = [
    (44_100, 2, 128, "426ff2c8ef358320ee66ca862e75a038"),
    (44_100, 2, 64, "96fdad70708757dc2e5384161aec80ad"),
    (48_000, 1, 64, "62f714a64b7d4674dfb7288c9bb8e5ea"),
    (32_000, 2, 96, "fd87ba3571fbc5292327a88696609289"),
    (44_100, 1, 192, "6a4379a12459abcb9cfde97c3293b53e"),
    (22_050, 2, 64, "5c86799ec6b57d0360f3bc183b53b65c"),
];

/// `(fs, channels, kbps, md5 of encode_to_vec with EncoderConfig::cbr)`: main `4ac9dd7` with
/// `long_blocks_only = true` (D-0090 ①, E-04f) — the default until E-09c, now
/// `Overrides::transform = Transform::Reference`.
const BASE: [(u32, usize, u16, &str); 6] = [
    (44_100, 2, 128, "426ff2c8ef358320ee66ca862e75a038"),
    (44_100, 2, 64, "96fdad70708757dc2e5384161aec80ad"),
    (48_000, 1, 64, "62f714a64b7d4674dfb7288c9bb8e5ea"),
    (32_000, 2, 96, "fd87ba3571fbc5292327a88696609289"),
    (44_100, 1, 192, "424d2b439f73cbc4d5cc5cd8bfd5787d"),
    (22_050, 2, 64, "5c86799ec6b57d0360f3bc183b53b65c"),
];

/// The default before E-04f (block switching on; `ec150cc`, unchanged through main
/// `4ac9dd7`): now `Overrides::block_switching = true` with the reference transform.
const BLOCKS_ON: [(u32, usize, u16, &str); 6] = [
    (44_100, 2, 128, "284a4ab667e82e1316a7dc3d54927dd7"),
    (44_100, 2, 64, "a65251131ab43e4e94d692162d3e4037"),
    (48_000, 1, 64, "d70323283517e851f92f0c97a513f62a"),
    (32_000, 2, 96, "cc00c256dc4c33c974f6902acdafd8b2"),
    (44_100, 1, 192, "e72fc162662c52c8b269e6909e823957"),
    (22_050, 2, 64, "5b51c76440363cf0edb529e3f5b0ce06"),
];

/// md5 of every `table` configuration encoded with `edit` applied; panics listing the
/// mismatches (the printed block is ready to paste).
fn check(table: &[(u32, usize, u16, &str)], edit: impl Fn(&mut EncoderConfig)) {
    let mut report = String::new();
    let mut bad = Vec::new();
    for (k, &(fs, nch, kbps, want)) in table.iter().enumerate() {
        let pcm = signal(fs as usize * 3 / 2, fs, nch, 7 + k as u64);
        let mut cfg = EncoderConfig::cbr(fs, nch as u8, kbps)
            .with_output_rate(sori_mp3_enc::lab::RateSelect::Input);
        // E-06f (D-0172): these bytes predate the `MsRule` + α ½ default.
        cfg.overrides.ms_stereo = MsStereo::LrOnly;
        cfg.overrides.quant_shape = QuantShape::Mask;
        // E-94b (D-0487): the values predate the region search — its off path.
        cfg.overrides.no_region_search = true;
        // E-21 (D-0211 ②): and the 128 segment's B4 values.
        cfg.overrides.rate_table = RateTable::Off;
        edit(&mut cfg);
        let mp3 = encode_to_vec(cfg, &pcm).unwrap();
        let got = md5(&mp3);
        report.push_str(&format!("    ({fs}, {nch}, {kbps}, \"{got}\"),\n"));
        if got != want {
            bad.push(format!("{fs} {nch} {kbps}: {got} != {want}"));
        }
    }
    println!("{report}");
    assert!(bad.is_empty(), "{bad:?}");
}

/// E-09c: the default is the fast transform; an explicit `Transform::Fast` is the same.
/// E-04g (D-0126 ③): with block switching on by default again, these bytes need
/// `block_switching = false` (the new default is pinned in `e04g_default.rs`).
#[test]
fn default_output_is_unchanged() {
    check(&FAST, |c| c.overrides.block_switching = false);
    check(&FAST, |c| {
        c.overrides.block_switching = false;
        c.overrides.transform = Transform::Fast;
    });
}

/// E-09c (D-0096 ②): the reference transform reproduces the bytes of the default before
/// E-09c.
#[test]
fn reference_transform_is_the_former_default() {
    check(&BASE, |c| {
        c.overrides.block_switching = false;
        c.overrides.transform = Transform::Reference;
    });
}

/// D-0090 ①: the former default equals an explicit `long_blocks_only = true` encode, which
/// still wins over `block_switching` (on by default since D-0126 ③).
#[test]
fn long_blocks_only_is_the_default() {
    check(&FAST, |c| c.overrides.long_blocks_only = true);
    let reference = |c: &mut EncoderConfig| c.overrides.transform = Transform::Reference;
    check(&BASE, |c| {
        reference(c);
        c.overrides.long_blocks_only = true;
    });
    check(&BASE, |c| {
        reference(c);
        c.overrides.long_blocks_only = true;
        c.overrides.block_switching = true;
    });
}

/// E-04f ①: block switching on gives the former default bytes (reference transform).
/// E-04g: the (b2) gate is on by default since D-0126 ③; these bytes predate it, so the
/// gate is turned off explicitly.
#[test]
fn block_switching_on_is_the_former_default() {
    check(&BLOCKS_ON, |c| {
        c.overrides.transform = Transform::Reference;
        c.overrides.block_switching = true;
        c.overrides.attack_pre_gate_db = None;
    });
}

#[test]
fn md5_known_answers() {
    assert_eq!(md5(b""), "d41d8cd98f00b204e9800998ecf8427e");
    assert_eq!(md5(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
    assert_eq!(
        md5(b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"),
        "57edf4a22be3c955ac49da2e2107b67a"
    );
}
