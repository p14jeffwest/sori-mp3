//! Task E-06g: why the gain search with M/S leaves CBR bits unused on L = R vocals (T-59:
//! `MsRule`/`MsAlways` + `Gain` ≈ 83 % at 96 and 77 % at 128 kbps, `LrOnly` and `Hull` ≥ 99.5 %).
//! Diagnosis only — the production code is unchanged; the one hook ([`s_share_to_m`], read
//! by `FrameEncoder::code_staged` in test builds) is off unless a test turns it on.
//!
//! What the tests read: the frame coder's per-unit log (`GranuleLog`: unit budget, bits,
//! what bounds the unit), the stream's frame records (`q`, `B_f`, used bytes, slots) and
//! discarded reservoir bytes (`Encoder::discarded`), and the side info of the coded stream
//! (`part2_3_length`, `global_gain`, `mode_extension`).
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    clippy::uninlined_format_args,
    clippy::many_single_char_names
)]

extern crate std;
use core::cell::Cell;

std::thread_local! {
    /// Counterfactual for hypothesis H1: an M unit of an M/S frame budgets as if the frame's
    /// remaining all-zero S units were not there (`⌊remaining / (left − zero S)⌋`).
    static S_TO_M: Cell<bool> = const { Cell::new(false) };
}

/// The encoder's hook (`code_staged`, test builds): H1 counterfactual on.
pub(crate) fn s_share_to_m() -> bool {
    S_TO_M.with(Cell::get)
}

#[cfg(feature = "experiments")]
mod probe {
    extern crate std;
    use std::println;
    use std::vec::Vec;

    use sori_mp3_core::{FrameIter, InfoTag, SideInfo};

    use crate::encoder::GranuleLog;
    use crate::stereo::MsStereo;
    use crate::stream::{Encoder, EncoderConfig, FrameRec, InfoTagMode};

    use super::S_TO_M;
    use crate::e05i_tests::snr_db;
    use crate::e06a_tests::decode;

    /// The branches of T-59 that matter here (all at the encoder's default blocks, on + G 15).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Branch {
        /// (a) `LrOnly + Gain`.
        A,
        /// (g) `MsRule + Gain`.
        G,
        /// (f) `MsRule + Gain + α½`.
        F,
        /// (f′) `MsAlways + Gain + α½`.
        Fp,
    }

    impl Branch {
        fn name(self) -> &'static str {
            match self {
                Self::A => "(a)",
                Self::G => "(g)",
                Self::F => "(f)",
                Self::Fp => "(f′)",
            }
        }
    }

    fn cfg(fs: u32, kbps: u16, b: Branch) -> EncoderConfig {
        let mut c = EncoderConfig::cbr(fs, 2, kbps).with_output_rate(crate::RateSelect::Input);
        c.overrides.ms_stereo = match b {
            Branch::A => MsStereo::LrOnly,
            Branch::G | Branch::F => MsStereo::MsRule,
            Branch::Fp => MsStereo::MsAlways,
        };
        // Explicit α for every branch (since E-06f the default is `Auto` = α½ where allowed).
        c.overrides.quant_shape = if matches!(b, Branch::F | Branch::Fp) {
            crate::rate::QuantShape::Partial { eighths: 4 }
        } else {
            crate::rate::QuantShape::Mask
        };
        // E-21 (D-0211 ②): written before the 128 segment's B4 values.
        c.overrides.rate_table = crate::RateTable::Off;
        c
    }

    /// One coded unit (granule/channel) of an audio frame.
    #[derive(Clone, Copy, Debug)]
    struct Unit {
        /// Unit budget `B_u` the gain search got (part 2 + part 3 bits).
        budget: u32,
        /// `part2_3_length` written.
        bits: u32,
        /// `global_gain` written.
        gg: u8,
        /// What bounded the search (`GranuleLog::bound`: 0 budget, 1 the 8206 floor, 2 silent).
        bound: u8,
    }

    /// One audio frame: its record, whether M/S, and its units in coding order (gr, ch).
    struct Frame {
        rec: FrameRec,
        ms: bool,
        units: Vec<Unit>,
    }

    struct Run {
        mp3: Vec<u8>,
        frames: Vec<Frame>,
        /// Reservoir bytes over `max_begin` dropped (stuffing).
        discarded: u64,
    }

    fn run(c: EncoderConfig, pcm: &[f32], s_to_m: bool) -> Run {
        let mut c = c;
        c.info_tag = InfoTagMode::Placeholder;
        S_TO_M.with(|v| v.set(s_to_m));
        let mut e = Encoder::new(c).unwrap();
        e.push(pcm).unwrap();
        e.flush().unwrap();
        S_TO_M.with(|v| v.set(false));
        let mut mp3 = Vec::new();
        e.drain_into(&mut mp3);
        if let Some(t) = e.info_frame() {
            mp3[..t.len()].copy_from_slice(t);
        }
        let recs = core::mem::take(&mut e.frame_log);
        let log: Vec<GranuleLog> = core::mem::take(&mut e.coder_mut().log);
        let discarded = e.discarded;
        let mut side = Vec::new();
        for (k, f) in FrameIter::new(&mp3).enumerate() {
            if k == 0 && InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
                continue;
            }
            let si = SideInfo::parse_frame(&f.header, f.bytes).expect("side info");
            side.push((f.header.mode_extension & 2 != 0, si));
        }
        assert_eq!(side.len(), recs.len(), "frames");
        let nu = 2 * usize::from(c.channels);
        assert_eq!(log.len(), nu * recs.len(), "one log entry per unit");
        let frames = recs
            .iter()
            .zip(&side)
            .zip(log.chunks_exact(nu))
            .map(|((rec, (ms, si)), l)| {
                let units = (0..nu)
                    .map(|u| {
                        let g = &si.gr[u / 2][u % 2];
                        Unit {
                            budget: l[u].budget,
                            bits: u32::from(g.part2_3_length),
                            gg: g.global_gain,
                            bound: l[u].bound,
                        }
                    })
                    .collect();
                Frame {
                    rec: *rec,
                    ms: *ms,
                    units,
                }
            })
            .collect();
        Run {
            mp3,
            frames,
            discarded,
        }
    }

    /// The diagnosis numbers of one run.
    #[derive(Debug, Default, Clone, Copy)]
    struct Stats {
        frames: usize,
        ms_frames: usize,
        /// Σ 8·slots (CBR capacity) and Σ `part2_3_length`.
        capacity: u64,
        p23: u64,
        /// Σ (`B_f` − 8·used) over all frames and over M/S frames (frame slack, bits).
        slack: u64,
        slack_ms: u64,
        /// Frame slack of M/S frames split: M units' own slack by bound (0 budget, 1 floor),
        /// and the rest (`H1`: shares of S units that coded nothing).
        m_slack: [u64; 2],
        h1: u64,
        /// Discarded reservoir bytes ×8.
        discarded: u64,
        /// Frames starting with a full reservoir (`q = max_begin`), mean `q` and `B_f`/8·slots.
        full: usize,
        q_sum: u64,
        bf_sum: u64,
        /// M units of M/S frames: count, Σ budget, Σ bits, Σ gg, floor-bound count.
        m_units: u64,
        m_budget: u64,
        m_bits: u64,
        m_gg: u64,
        m_floor: u64,
        /// S units of M/S frames: count, coded with 0 bits.
        s_units: u64,
        s_zero: u64,
        /// L/R units (L/R frames): count and floor-bound count.
        lr_units: u64,
        lr_floor: u64,
    }

    impl Stats {
        fn of(r: &Run, max_begin: u32) -> Self {
            let mut s = Self {
                discarded: 8 * r.discarded,
                ..Self::default()
            };
            for f in &r.frames {
                s.frames += 1;
                s.capacity += 8 * u64::from(f.rec.slots);
                s.p23 += f.units.iter().map(|u| u64::from(u.bits)).sum::<u64>();
                let slack = u64::from(f.rec.budget) - 8 * u64::from(f.rec.used);
                s.slack += slack;
                s.full += usize::from(f.rec.q >= max_begin);
                s.q_sum += u64::from(f.rec.q);
                s.bf_sum += u64::from(f.rec.budget);
                if f.ms {
                    s.ms_frames += 1;
                    s.slack_ms += slack;
                    let mut ms_own = 0u64;
                    for (k, u) in f.units.iter().enumerate() {
                        if k % 2 == 0 {
                            let own = u64::from(u.budget.saturating_sub(u.bits));
                            let b = usize::from(u.bound == 1);
                            s.m_slack[b] += own;
                            ms_own += own;
                            s.m_units += 1;
                            s.m_budget += u64::from(u.budget);
                            s.m_bits += u64::from(u.bits);
                            s.m_gg += u64::from(u.gg);
                            s.m_floor += u64::from(u.bound == 1);
                        } else {
                            s.s_units += 1;
                            s.s_zero += u64::from(u.bits == 0);
                        }
                    }
                    s.h1 += slack.saturating_sub(ms_own);
                } else {
                    for u in &f.units {
                        s.lr_units += 1;
                        s.lr_floor += u64::from(u.bound == 1);
                    }
                }
            }
            s
        }

        fn fill(&self) -> f64 {
            self.p23 as f64 / self.capacity as f64
        }

        fn pct(&self, x: u64) -> f64 {
            100.0 * x as f64 / self.capacity as f64
        }
    }

    /// L = R test signal: the E-05i voice with a click, copied to both channels (S = 0 exactly).
    fn lr_voice(fs: u32, secs: f32) -> Vec<f32> {
        crate::e05i_tests::voice_with_click(fs, secs)
            .iter()
            .flat_map(|&v| [v, v])
            .collect()
    }

    /// E-06g on the synthetic L = R voice at 128 kbps: (g) `MsRule + Gain` codes every frame
    /// M/S with S at 0 bits, the M/S frames' slack is almost all H1 (shares of S units, not M's
    /// own slack), the reservoir runs full and drops bits, and the frame coder uses about 5/8 of
    /// `B_f` (09 §4 split: M gets ¼ + ⅜). The H1 counterfactual takes the use to ≥ 98 % and drops
    /// nothing; (a) `LrOnly` drops nothing either.
    #[test]
    fn e06g_lr_equal_gain_ms_slack_is_s_share() {
        let fs = 44_100u32;
        let lr = lr_voice(fs, 3.0);
        let mb = 511;
        let g = Stats::of(&run(cfg(fs, 128, Branch::G), &lr, false), mb);
        let gv = Stats::of(&run(cfg(fs, 128, Branch::G), &lr, true), mb);
        let a = Stats::of(&run(cfg(fs, 128, Branch::A), &lr, false), mb);
        assert_eq!(g.ms_frames, g.frames, "every frame M/S");
        assert_eq!(g.s_zero, g.s_units, "S coded with 0 bits");
        assert!(
            g.h1 as f64 >= 0.9 * g.slack_ms as f64,
            "H1 {} of slack {}",
            g.h1,
            g.slack_ms
        );
        let use_bf = 1.0 - g.slack as f64 / g.bf_sum as f64;
        assert!((0.60..0.70).contains(&use_bf), "used/B_f {use_bf:.3}");
        assert!(g.fill() < 0.85, "(g) fill {:.3}", g.fill());
        assert!(
            g.discarded > 0 && g.full > g.frames / 2,
            "reservoir not full"
        );
        assert!(gv.fill() > 0.98, "counterfactual fill {:.3}", gv.fill());
        assert_eq!(gv.discarded, 0, "counterfactual drops bits");
        assert!(a.fill() > 0.98 && a.discarded == 0, "(a) {:.3}", a.fill());
    }

    /// The hook is off by default: with it off the stream is the plain encoder's bytes (the
    /// hook only reads a thread-local that `run` resets).
    #[test]
    fn e06g_hook_off_is_identity() {
        let fs = 44_100u32;
        let lr = lr_voice(fs, 1.0);
        let c = cfg(fs, 96, Branch::G);
        let mut plain = Encoder::new(EncoderConfig {
            info_tag: InfoTagMode::Placeholder,
            ..c
        })
        .unwrap();
        plain.push(&lr).unwrap();
        plain.flush().unwrap();
        let mut out = Vec::new();
        plain.drain_into(&mut out);
        if let Some(t) = plain.info_frame() {
            out[..t.len()].copy_from_slice(t);
        }
        assert_eq!(run(c, &lr, false).mp3, out);
        assert_ne!(run(c, &lr, true).mp3, out, "counterfactual changes nothing");
    }

    /// E-06g report: the four L = R vocals of T-59 (`refs/extra/lr/*.wav`, `ffmpeg -ac 2`) ×
    /// CBR 96·128 × (a)·(g)·(f)·(f′), and the H1 counterfactual of the M/S branches; the
    /// vocalise also at 64/160/192/256/320 for (f).
    #[test]
    #[ignore = "corpus report: cargo test -p sori-mp3-enc --features experiments --release e06g_report -- --ignored --nocapture"]
    fn e06g_report() {
        let items = [
            "vocal-solo-english",
            "vocal-solo-tagalog-a",
            "vocal-solo-tagalog-b",
            "vocal-solo-vocalise",
        ];
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../refs/extra/lr");
        println!(
            "| item | kbps | branch | cf | fill % | stuffed % | end-res % | M/S % | full-q % | q̄ B | B_f/S | slack % | H1 % | M slack budget % | M slack floor % | M budget̄ | M bits̄ | M ḡg | M floor % | S 0 % | L/R floor % | SNR dB |"
        );
        println!("|---|---:|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|");
        let mut sums: std::collections::BTreeMap<(u16, &str, bool), (f64, f64, usize)> =
            std::collections::BTreeMap::new();
        for item in items {
            let p = dir.join(std::format!("{item}.wav"));
            let Some((fs, 2, pcm)) = crate::e04b_tests::read_wav(&p) else {
                println!("{}: missing", p.display());
                continue;
            };
            // The vocalise also over the other MPEG-1 rates, (f) only (the 4095-bit unit cap).
            let rates: &[u16] = if item == "vocal-solo-vocalise" {
                &[64, 96, 128, 160, 192, 256, 320]
            } else {
                &[96, 128]
            };
            for &kbps in rates {
                for b in [Branch::A, Branch::G, Branch::F, Branch::Fp] {
                    for cf in [false, true] {
                        if (cf && b == Branch::A) || (!matches!(kbps, 96 | 128) && b != Branch::F) {
                            continue;
                        }
                        let r = run(cfg(fs, kbps, b), &pcm, cf);
                        let snr = snr_db(&pcm, &decode(&r.mp3));
                        let s = Stats::of(&r, 511);
                        let n = s.frames as f64;
                        let end = s.capacity as f64 - s.p23 as f64 - s.discarded as f64;
                        println!(
                            "| {} | {} | {} | {} | {:.2} | {:.2} | {:.2} | {:.1} | {:.1} | {:.0} | {:.3} | {:.2} | {:.2} | {:.2} | {:.2} | {:.0} | {:.0} | {:.1} | {:.1} | {:.1} | {:.1} | {:.2} |",
                            item,
                            kbps,
                            b.name(),
                            if cf { "S→M" } else { "-" },
                            100.0 * s.fill(),
                            s.pct(s.discarded),
                            100.0 * end / s.capacity as f64,
                            100.0 * s.ms_frames as f64 / n,
                            100.0 * s.full as f64 / n,
                            s.q_sum as f64 / n,
                            s.bf_sum as f64 / s.capacity as f64,
                            s.pct(s.slack),
                            s.pct(s.h1),
                            s.pct(s.m_slack[0]),
                            s.pct(s.m_slack[1]),
                            s.m_budget as f64 / s.m_units.max(1) as f64,
                            s.m_bits as f64 / s.m_units.max(1) as f64,
                            s.m_gg as f64 / s.m_units.max(1) as f64,
                            100.0 * s.m_floor as f64 / s.m_units.max(1) as f64,
                            100.0 * s.s_zero as f64 / s.s_units.max(1) as f64,
                            100.0 * s.lr_floor as f64 / s.lr_units.max(1) as f64,
                            snr,
                        );
                        let e = sums.entry((kbps, b.name(), cf)).or_default();
                        e.0 += 100.0 * s.fill();
                        e.1 += s.pct(s.discarded);
                        e.2 += 1;
                    }
                }
            }
        }
        println!("\n| kbps | branch | cf | mean fill % | mean stuffed % |");
        println!("|---:|---|---|---:|---:|");
        for ((kbps, b, cf), (f, d, n)) in sums {
            println!(
                "| {kbps} | {b} | {} | {:.2} | {:.2} |",
                if cf { "S→M" } else { "-" },
                f / n as f64,
                d / n as f64
            );
        }
    }
}
