//! Task E-06d: the head losses of the M/S branches after T-52 — (d) `MsHull + Hull` +
//! `FineAtZero` + `Reassign` on `piano-regret` (128 head, 96 out of the head) and the
//! `vocal-solo-vocalise` L = R head 0.2 s. Diagnosis only: per-granule decode error, the
//! side info of the coded granules, the frame coder's λ*·`B_f`·reservoir, and what
//! [`crate::stereo::MsMaskMono::Reassign`] changed (12 §2.3.1) through [`log_ms`].
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    clippy::uninlined_format_args,
    clippy::many_single_char_names
)]

extern crate std;
use core::cell::RefCell;
use std::vec::Vec;

use crate::rate::MAX_BANDS;

/// One two-channel frame's M/S decision (tests): the mode, whether the hull comparison
/// decided it (else the rule: first frame, gain path, silence), and per granule the
/// `Reassign` bands `[S zero, M zero]`, the mean M mask raise over the S-zero bands
/// (`10·log10(M_M / M_S)`, dB — `M_S = m` there) and `[zeroed S energy, all S energy]`.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct MsRec {
    pub ms: bool,
    pub hull: bool,
    pub zero: [[u8; 2]; 2],
    pub raise_db: [f32; 2],
    pub s_energy: [[f64; 2]; 2],
}

std::thread_local! {
    /// The logs below record only while this is on (set by the report's `run`).
    pub(crate) static ON: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
    /// `Reassign` diagnosis variants (bit 1: no M-zero branch, bit 2: no mask raise —
    /// the zero sets stay, bit 4: only granules with `Σ E_S ≤ 10⁻³ Σ E_M`); 0 = 12 §2.3.1
    /// as written.
    pub(crate) static VARIANT: core::cell::Cell<u8> = const { core::cell::Cell::new(0) };
    /// `ReassignGated` granule gate (12 §2.3.1.1): (passed, evaluated) granules.
    pub(crate) static GATE: core::cell::Cell<(u32, u32)> = const { core::cell::Cell::new((0, 0)) };
    pub(crate) static MS_LOG: RefCell<Vec<MsRec>> = const { RefCell::new(Vec::new()) };
    /// Per frame (when `lr_nmr` is on), per granule: (bands with L/R-domain NMR > 1 dB
    /// against the channel's own mask, worst band NMR dB).
    pub(crate) static NMR_LOG: RefCell<Vec<Vec<(u32, f64)>>> = const { RefCell::new(Vec::new()) };
}

/// The encoder's hook (`stereo_frame`, after the decision).
pub(crate) fn log_ms(
    ms: bool,
    hull: bool,
    mask: &[[[f32; MAX_BANDS]; 2]; 2],
    zero: &[[[bool; MAX_BANDS]; 2]; 2],
    s_energy: &[[f64; 2]; 2],
    ngr: usize,
) {
    if !ON.with(core::cell::Cell::get) {
        return;
    }
    let mut r = MsRec {
        ms,
        hull,
        s_energy: *s_energy,
        ..MsRec::default()
    };
    for gr in 0..ngr {
        let (mut n, mut sum) = (0u32, 0f64);
        for b in 0..MAX_BANDS {
            if zero[gr][1][b] {
                r.zero[gr][0] += 1;
                if mask[gr][1][b] > 0.0 {
                    n += 1;
                    sum += 10.0 * f64::from(mask[gr][0][b] / mask[gr][1][b]).log10();
                }
            }
            r.zero[gr][1] += u8::from(zero[gr][0][b]);
        }
        r.raise_db[gr] = if n > 0 {
            (sum / f64::from(n)) as f32
        } else {
            0.0
        };
    }
    MS_LOG.with(|v| v.borrow_mut().push(r));
}

#[cfg(feature = "experiments")]
mod exp {
    extern crate std;
    use super::{MsRec, MS_LOG, NMR_LOG, VARIANT};
    use core::fmt::Write;
    use std::println;
    use std::string::String;
    use std::vec::Vec;

    use sori_mp3_core::{BlockType, FrameIter, InfoTag, SideInfo};

    use crate::hull::{HullGg1, HullWiden, QuantSearch};
    use crate::stereo::{MsMaskMono, MsStereo};
    use crate::stream::{Encoder, EncoderConfig, FrameRec, InfoTagMode};

    /// Encoder delay + decoder delay in samples (E-06c: coded granule = output granule + 2).
    const LAG: usize = 2;

    /// The T-52 X7 branches (blocks on + G 15 = default, `hull_gg1` default `Search`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Br {
        /// (a) `LrOnly + Gain` — the default.
        A,
        /// (a′) `LrOnly + Hull`.
        Ap,
        /// (c) `MsHull + Hull`.
        C,
        /// (d₀) (c) + `FineAtZero`.
        D0,
        /// (d) (d₀) + `Reassign`.
        D,
        /// (d′) (d₀) + `ReassignGated { tau_db }` (12 §2.3.1.1, E-06e).
        G(u8),
    }

    pub(crate) fn cfg(fs: u32, kbps: u16, b: Br) -> EncoderConfig {
        let mut c = EncoderConfig::cbr(fs, 2, kbps).with_output_rate(crate::RateSelect::Input);
        if b == Br::A {
            return c;
        }
        c.overrides.quant_search = QuantSearch::Hull;
        c.overrides.hull_gg1 = HullGg1::Search;
        if b == Br::Ap {
            return c;
        }
        c.overrides.ms_stereo = MsStereo::MsHull;
        if matches!(b, Br::D0 | Br::D | Br::G(_)) {
            c.overrides.hull_widen = HullWiden::FineAtZero;
        }
        if b == Br::D {
            c.overrides.ms_mask_mono = MsMaskMono::Reassign;
        }
        if let Br::G(tau_db) = b {
            c.overrides.ms_mask_mono = MsMaskMono::ReassignGated { tau_db };
        }
        c
    }

    pub(crate) struct Run {
        pub mp3: Vec<u8>,
        pub frames: Vec<FrameRec>,
        pub ms: Vec<MsRec>,
        pub gr: Vec<Gr>,
        pub y: Vec<f32>,
        /// Per coded granule: (bands with L/R NMR > 1 dB, worst band NMR dB).
        pub over: Vec<(u32, f64)>,
        /// `ReassignGated` gate: (passed, evaluated) granules (E-06e).
        pub gate: (u32, u32),
    }

    /// One coded granule from the side info.
    #[derive(Clone, Copy, Debug)]
    pub(crate) struct Gr {
        pub ms: bool,
        pub bt: [BlockType; 2],
        pub p23: [u16; 2],
        pub gg: [u8; 2],
    }

    pub(crate) fn run(c: EncoderConfig, pcm: &[f32]) -> Run {
        let mut c = c;
        c.info_tag = InfoTagMode::Placeholder;
        MS_LOG.with(|v| v.borrow_mut().clear());
        NMR_LOG.with(|v| v.borrow_mut().clear());
        super::ON.with(|v| v.set(true));
        super::GATE.with(|v| v.set((0, 0)));
        let mut e = Encoder::new(c).unwrap();
        e.coder_mut().lr_nmr = Some(Vec::new());
        e.push(pcm).unwrap();
        e.flush().unwrap();
        let mut mp3 = Vec::new();
        e.drain_into(&mut mp3);
        if let Some(t) = e.info_frame() {
            mp3[..t.len()].copy_from_slice(t);
        }
        super::ON.with(|v| v.set(false));
        let gate = super::GATE.with(core::cell::Cell::get);
        let frames = core::mem::take(&mut e.frame_log);
        let ms = MS_LOG.with(|v| core::mem::take(&mut *v.borrow_mut()));
        let over = NMR_LOG
            .with(|v| core::mem::take(&mut *v.borrow_mut()))
            .into_iter()
            .flatten()
            .collect();
        let mut gr = Vec::new();
        for (k, f) in FrameIter::new(&mp3).enumerate() {
            if k == 0 && InfoTag::parse_with_header(f.bytes, &f.header).is_ok() {
                continue;
            }
            let si = SideInfo::parse_frame(&f.header, f.bytes).expect("side info");
            for g in 0..usize::from(si.granules()) {
                let s = &si.gr[g];
                gr.push(Gr {
                    ms: f.header.mode_extension & 2 != 0,
                    bt: [s[0].block_type, s[1].block_type],
                    p23: [s[0].part2_3_length, s[1].part2_3_length],
                    gg: [s[0].global_gain, s[1].global_gain],
                });
            }
        }
        let y = crate::e06a_tests::decode(&mp3);
        Run {
            mp3,
            frames,
            ms,
            gr,
            y,
            over,
            gate,
        }
    }

    /// Error energy per output granule (576 samples × 2 channels).
    pub(crate) fn gr_err(x: &[f32], y: &[f32]) -> Vec<f64> {
        x.chunks(1152)
            .zip(y.chunks(1152))
            .map(|(a, b)| {
                a.iter()
                    .zip(b)
                    .map(|(&p, &q)| f64::from(p - q).powi(2))
                    .sum()
            })
            .collect()
    }

    fn db(e: f64) -> f64 {
        10.0 * (e / 1152.0).max(1e-20).log10()
    }

    fn bt(b: BlockType) -> char {
        match b {
            BlockType::Normal => 'N',
            BlockType::Start => 'A',
            BlockType::Short => 'S',
            BlockType::Stop => 'P',
        }
    }

    /// Columns of coded granule `g` of run `r`.
    fn cols(r: &Run, g: usize) -> String {
        let (Some(s), Some(f)) = (r.gr.get(g), r.frames.get(g / 2)) else {
            return String::from("—");
        };
        let mut t = std::format!(
            "{} {}{} p23 {}/{} gg {}/{} λ {:.2e} q {} B {}",
            if s.ms { "MS" } else { "LR" },
            bt(s.bt[0]),
            bt(s.bt[1]),
            s.p23[0],
            s.p23[1],
            s.gg[0],
            s.gg[1],
            f.lambda,
            f.q,
            f.budget
        );
        if let Some(&(o, w)) = r.over.get(g) {
            let _ = write!(t, " NMR>1dB {o} max {w:.1}");
        }
        if let Some(m) = r.ms.get(g / 2) {
            let k = g % 2;
            if m.zero[k] != [0, 0] {
                let [z, all] = m.s_energy[k];
                let _ = write!(
                    t,
                    " zS {} zM {} +{:.1} dB S₀ {:.0} %",
                    m.zero[k][0],
                    m.zero[k][1],
                    m.raise_db[k],
                    100.0 * z / all.max(1e-30)
                );
            }
        }
        t
    }

    fn read(name: &str, dir: &str) -> Option<(u32, Vec<f32>)> {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(std::format!("../../refs/extra/{dir}/{name}.wav"));
        if let Some((fs, 2, x)) = crate::e04b_tests::read_wav(&p) {
            Some((fs, x))
        } else {
            println!("{}: missing (2 ch)", p.display());
            None
        }
    }

    /// Head = the first 0.2 s of the output (granules starting before it).
    fn head_granules(fs: u32) -> usize {
        (fs as usize / 5).div_ceil(576)
    }

    /// Per-branch summary: SNR in/out of the head, M/S frames, `Reassign` statistics.
    fn summary(name: &str, kbps: u16, b: Br, x: &[f32], r: &Run, h: usize) {
        let e = gr_err(x, &r.y);
        let sig: Vec<f64> = x
            .chunks(1152)
            .map(|a| a.iter().map(|&v| f64::from(v).powi(2)).sum())
            .collect();
        let snr = |r: core::ops::Range<usize>| {
            let (a, b): (f64, f64) = r
                .clone()
                .fold((0.0, 0.0), |(a, c), g| (a + sig[g], c + e[g]));
            10.0 * (a / b.max(1e-30)).log10()
        };
        let n = e.len();
        let msf = r.ms.iter().filter(|m| m.ms).count();
        let hull = r.ms.iter().filter(|m| m.hull).count();
        let msg: Vec<(&MsRec, usize)> =
            r.ms.iter()
                .filter(|m| m.ms)
                .flat_map(|m| [(m, 0), (m, 1)])
                .collect();
        let k = msg.len().max(1) as f64;
        let zs = msg
            .iter()
            .map(|(m, g)| f64::from(m.zero[*g][0]))
            .sum::<f64>()
            / k;
        let zm = msg
            .iter()
            .map(|(m, g)| f64::from(m.zero[*g][1]))
            .sum::<f64>()
            / k;
        let rs = msg
            .iter()
            .map(|(m, g)| f64::from(m.raise_db[*g]))
            .sum::<f64>()
            / k;
        let (z, all) = msg.iter().fold((0.0, 0.0), |(a, c), (m, g)| {
            (a + m.s_energy[*g][0], c + m.s_energy[*g][1])
        });
        let zero = r.frames.iter().filter(|f| f.lambda == 0.0).count();
        let (u, bud): (u64, u64) = r.frames.iter().fold((0, 0), |(u, c), f| {
            (u + u64::from(8 * f.used), c + u64::from(f.budget))
        });
        // L/R-domain NMR over 1 dB, by the coded granule's mode.
        let mut ov = [(0u32, 0u32, 0u32); 2];
        for (s, &(o, _)) in r.gr.iter().zip(&r.over) {
            let k = &mut ov[usize::from(s.ms)];
            k.0 += 1;
            k.1 += u32::from(o > 0);
            k.2 += o;
        }
        println!(
            "  {b:?} L/R NMR > 1 dB: LR granules {}/{} (bands {}), MS granules {}/{} (bands {})",
            ov[0].1, ov[0].0, ov[0].2, ov[1].1, ov[1].0, ov[1].2
        );
        if r.gate.1 > 0 {
            println!(
                "  {b:?} gate passed {}/{} granules ({:.1} %)",
                r.gate.0,
                r.gate.1,
                100.0 * f64::from(r.gate.0) / f64::from(r.gate.1)
            );
        }
        println!(
            "{name} {kbps} {b:?}: SNR all {:.2} head {:.2} rest {:.2} dB | M/S {msf}/{} (hull-decided {hull}) | λ*=0 {:.1} % used/B {:.1} % | per M/S granule zS {zs:.1} zM {zm:.2} raise {rs:.2} dB, S energy zeroed {:.1} %",
            snr(0..n),
            snr(0..h),
            snr(h..n),
            r.ms.len(),
            100.0 * zero as f64 / r.frames.len() as f64,
            100.0 * u as f64 / bud as f64,
            100.0 * z / f64::max(all, 1e-30)
        );
    }

    /// E-06d report (`piano-regret` stereo, `vocal-solo-vocalise` L = R as T-52 made it).
    /// `cargo test -p sori-mp3-enc --features experiments --release --lib e06d_report -- --ignored --nocapture`
    #[test]
    #[ignore = "corpus report (refs/extra)"]
    fn e06d_report() {
        if let Some((fs, x)) = read("piano-regret", "corpus") {
            let h = head_granules(fs);
            for kbps in [128u16, 96] {
                let runs: Vec<(Br, Run)> = [
                    Br::A,
                    Br::Ap,
                    Br::C,
                    Br::D0,
                    Br::D,
                    Br::G(20),
                    Br::G(30),
                    Br::G(40),
                ]
                .into_iter()
                .map(|b| (b, run(cfg(fs, kbps, b), &x)))
                .collect();
                for (b, r) in &runs {
                    summary("piano-regret", kbps, *b, &x, r, h);
                }
                let get = |b: Br| &runs.iter().find(|(c, _)| *c == b).unwrap().1;
                let (ra, rd0, rd) = (get(Br::A), get(Br::D0), get(Br::D));
                let (ea, ed0, ed) = (gr_err(&x, &ra.y), gr_err(&x, &rd0.y), gr_err(&x, &rd.y));
                for (title, range) in [("head", 0..h), ("rest", h..ed.len())] {
                    let mut idx: Vec<usize> = range.collect();
                    idx.sort_by(|&p, &q| (ed[q] - ed0[q]).total_cmp(&(ed[p] - ed0[p])));
                    println!(
                        "  {kbps} top-10 (d) − (d₀) error, {title} (out granule → coded +{LAG}):"
                    );
                    for &g in idx.iter().take(10) {
                        let c = g + LAG;
                        println!(
                            "   out {g} ({:.3} s) err dB a {:.1} d0 {:.1} d {:.1}\n      d0: {}\n      d : {}\n      a : {}",
                            (g * 576) as f64 / f64::from(fs),
                            db(ea[g]),
                            db(ed0[g]),
                            db(ed[g]),
                            cols(rd0, c),
                            cols(rd, c),
                            cols(ra, c)
                        );
                        println!(
                            "      prev d0: {}\n      prev d : {}",
                            cols(rd0, c - 1),
                            cols(rd, c - 1)
                        );
                    }
                }
                // Error by the (d₀, d) modes of the two coded granules an output granule
                // overlaps (c − 1, c): [d₀ LR/MS][d LR/MS] → (granules, Σ err d₀, Σ err d).
                let mut cls = [[(0u32, 0f64, 0f64); 2]; 2];
                for g in h..ed.len() {
                    let c = g + LAG;
                    let any = |r: &Run| {
                        usize::from(
                            r.gr.get(c - 1).is_some_and(|s| s.ms)
                                || r.gr.get(c).is_some_and(|s| s.ms),
                        )
                    };
                    let k = &mut cls[any(rd0)][any(rd)];
                    k.0 += 1;
                    k.1 += ed0[g];
                    k.2 += ed[g];
                }
                for (i, row) in cls.iter().enumerate() {
                    for (j, k) in row.iter().enumerate() {
                        println!(
                            "  {kbps} rest, overlap d₀ {} d {}: {} granules, Σerr d₀ {:.1} d {:.1} dB",
                            ["LR", "MS"][i],
                            ["LR", "MS"][j],
                            k.0,
                            db(k.1),
                            db(k.2)
                        );
                    }
                }
                if let Ok(d) = std::env::var("E06D_DUMP") {
                    for (b, r) in &runs {
                        std::fs::write(std::format!("{d}/piano-{kbps}-{b:?}.mp3"), &r.mp3).unwrap();
                    }
                }
                let first = rd0
                    .y
                    .iter()
                    .zip(&rd.y)
                    .position(|(p, q)| p.to_bits() != q.to_bits());
                println!(
                    "  {kbps} decoded (d) vs (d₀): first differing sample {:?} ({:?} s)",
                    first.map(|i| i / 2),
                    first.map(|i| (i / 2) as f64 / f64::from(fs))
                );
                // How many granules differ at all between (d₀) and (d), and where.
                let diff: Vec<usize> = (0..rd.gr.len().min(rd0.gr.len()))
                    .filter(|&g| {
                        rd.gr[g].p23 != rd0.gr[g].p23
                            || rd.gr[g].gg != rd0.gr[g].gg
                            || rd.gr[g].ms != rd0.gr[g].ms
                    })
                    .collect();
                println!(
                    "  {kbps} coded granules (d) ≠ (d₀): {}/{}, first {:?}",
                    diff.len(),
                    rd.gr.len(),
                    &diff[..diff.len().min(12)]
                );
            }
        }
        if let Some((fs, x)) = read("vocal-solo-vocalise", "lr") {
            // The click: the loudest 64-sample block (E-07b).
            let (mut best, mut at) = (0f64, 0usize);
            for (k, c) in x.chunks(128).enumerate() {
                let e: f64 = c.iter().map(|&v| f64::from(v).powi(2)).sum();
                if e > best {
                    (best, at) = (e, k * 64);
                }
            }
            let h = head_granules(fs);
            println!(
                "vocalise L = R: click at sample {at} = out granule {} (coded {})",
                at / 576,
                at / 576 + LAG
            );
            for kbps in [96u16, 128] {
                let runs: Vec<(Br, Run)> = [
                    Br::A,
                    Br::Ap,
                    Br::C,
                    Br::D0,
                    Br::D,
                    Br::G(20),
                    Br::G(30),
                    Br::G(40),
                ]
                .into_iter()
                .map(|b| (b, run(cfg(fs, kbps, b), &x)))
                .collect();
                for (b, r) in &runs {
                    summary("vocalise", kbps, *b, &x, r, h);
                }
                let errs: Vec<(Br, Vec<f64>)> =
                    runs.iter().map(|(b, r)| (*b, gr_err(&x, &r.y))).collect();
                println!("  {kbps} first coded granules:");
                for c in 0..12usize {
                    let o = c.checked_sub(LAG);
                    let e: Vec<String> = errs
                        .iter()
                        .map(|(b, e)| match o {
                            Some(g) => std::format!("{b:?} {:.1}", db(e[g])),
                            None => std::format!("{b:?} —"),
                        })
                        .collect();
                    println!("   coded {c}: err dB {}", e.join(" "));
                    for (b, r) in &runs {
                        if matches!(b, Br::Ap | Br::C | Br::D) {
                            println!("      {b:?}: {}", cols(r, c));
                        }
                    }
                }
            }
        }
    }

    /// E-06d: which part of `Reassign` makes the (d) onset loss — the rule (0), without the
    /// M-zero branch (1), without the mask raise (2), neither (3), only near-L = R granules
    /// (4); (d₀) for reference.
    /// `cargo test -p sori-mp3-enc --features experiments --release --lib e06d_variants -- --ignored --nocapture`
    #[test]
    #[ignore = "corpus report (refs/extra)"]
    fn e06d_variants() {
        for (item, dir) in [("piano-regret", "corpus"), ("vocal-solo-vocalise", "lr")] {
            let Some((fs, x)) = read(item, dir) else {
                continue;
            };
            let h = head_granules(fs);
            for kbps in [128u16, 96] {
                let d0 = gr_err(&x, &run(cfg(fs, kbps, Br::D0), &x).y);
                for v in [0u8, 1, 2, 3, 4] {
                    VARIANT.with(|c| c.set(v));
                    let r = run(cfg(fs, kbps, Br::D), &x);
                    VARIANT.with(|c| c.set(0));
                    let e = gr_err(&x, &r.y);
                    let sig: f64 = x.iter().map(|&v| f64::from(v).powi(2)).sum();
                    let all: f64 = e.iter().sum();
                    // Granules where this run errs ≥ 6 dB above (d₀), and their share.
                    let worse: Vec<usize> = (0..e.len()).filter(|&g| e[g] > 4.0 * d0[g]).collect();
                    let we: f64 = worse.iter().map(|&g| e[g]).sum();
                    let msf = r.ms.iter().filter(|m| m.ms).count();
                    let ov: u32 =
                        r.gr.iter()
                            .zip(&r.over)
                            .filter(|(s, _)| s.ms)
                            .map(|(_, o)| o.0)
                            .sum();
                    println!(
                        "{item} {kbps} variant {v}: SNR {:.2} (d₀ {:.2}) head {:.2} dB | M/S frames {msf}/{} | MS bands NMR>1dB {ov} | granules ≥ 6 dB over d₀ {} (share of error {:.0} %, first {:?})",
                        10.0 * (sig / all).log10(),
                        10.0 * (sig / d0.iter().sum::<f64>()).log10(),
                        10.0 * (x.chunks(1152).take(h).flatten().map(|&v| f64::from(v).powi(2)).sum::<f64>() / e[..h].iter().sum::<f64>()).log10(),
                        r.ms.len(),
                        worse.len(),
                        100.0 * we / all,
                        &worse[..worse.len().min(6)]
                    );
                }
            }
        }
    }
}
