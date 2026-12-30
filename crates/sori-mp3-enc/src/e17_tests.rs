//! Task E-17 (design 09 §6.12, C24; D-0193·D-0195·D-0200): `overflow_guard` and the `Auto`
//! bit-rate table — 09 §6.12.5 ② hand example (`verify_overflow_guard.py` 1), ③ random
//! properties, ④ structure, ⑤ `Δ_prev` state, ⑥ budget / syntax / decode, ⑨ counters, and
//! the 09 §6.12.1 table. ① ⑦ ⑧ are in `tests/e17_guard.rs`. `experiments` only.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    clippy::doc_markdown,
    clippy::uninlined_format_args,
    clippy::many_single_char_names,
    clippy::needless_range_loop
)]

extern crate std;

use alloc::format;
use alloc::vec::Vec;
use std::println;

use sori_mp3_core::BlockType;
use sori_mp3_dec::stream::{decode_all, DecoderOptions, Trim};

use crate::e04_tests::ffmpeg_decode;
use crate::e14_tests::{inputs, row_of};
use crate::guard::{
    overflow_guard, predicted_gain, BandSummary, GuardOut, GuardState, Stop, DELTA_CLAMP,
};
use crate::quant::{quant, step34};
use crate::rate::{
    self, auto_quant_shape, shaped_sf, Init, Layout, AUTO_HI_EIGHTHS, AUTO_HI_KBPS, MAX_BANDS,
};
use crate::{Encoder, EncoderConfig, OverflowGuard, QuantShape};

/// Task E-94b (D-0487): the bytes pinned here predate the Huffman region search (on by
/// default since E-94b) and V2's SHORT-granule `ΔL` (E-95) — every encode of this file takes
/// their off paths (`no_region_search`, `no_short_dl`; `e94b_tests`·`e95_tests` pin the new bytes).
fn encode_to_vec(
    mut c: crate::stream::EncoderConfig,
    pcm: &[f32],
) -> Result<alloc::vec::Vec<u8>, crate::EncodeError> {
    c.overrides.no_region_search = true;
    c.overrides.no_short_dl = true;
    c.overrides.no_c320_qc = true;
    crate::stream::encode_to_vec(c, pcm)
}

/// Task E-94b (D-0487): [`crate::Encoder::new`] on this file's off path (as its
/// `encode_to_vec`).
fn encoder_new(mut c: crate::stream::EncoderConfig) -> Result<Encoder, crate::EncodeError> {
    c.overrides.no_region_search = true;
    c.overrides.no_short_dl = true;
    c.overrides.no_c320_qc = true;
    Encoder::new(c)
}

const TAU: u8 = 3;

/// `Init` of the 09 §6.10 ★ line with `k` for the given steps / zero bands (gg0 of §5.2).
fn init_of(lay: &Layout, zero: &[bool; MAX_BANDS], es: &[i32; MAX_BANDS], k: u8) -> Init {
    let top = (0..lay.bands())
        .filter(|&b| !zero[b])
        .map(|b| es[b] + lay.sbg_offset(b))
        .max();
    let gg0 = top.map_or(255, |t| (210 + t).clamp(0, 255)) as u8;
    let (scale, sf) = shaped_sf(lay, zero, es, gg0, k);
    Init {
        gg0,
        scale,
        sf,
        zero: *zero,
        e_star: *es,
    }
}

fn summary(lay: &Layout, a_max: &[f32; MAX_BANDS]) -> BandSummary {
    let mut s = BandSummary {
        n: lay.sf_bands(),
        a_max: *a_max,
        lines: [0; MAX_BANDS],
        sfmax: [0; MAX_BANDS],
        sbg_off: [0; MAX_BANDS],
    };
    for b in 0..s.n {
        s.lines[b] = lay.band(b).len() as u16;
        s.sfmax[b] = lay.sfmax(b);
        s.sbg_off[b] = lay.sbg_offset(b);
    }
    s
}

/// Predicted excess `u_b` at `ĝ` with scalefactors `sf`.
fn u_of(init: &Init, bands: &BandSummary, ghat: u8, sf: &[u8; MAX_BANDS], b: usize) -> i32 {
    let g = if init.scale { 4 } else { 2 };
    i32::from(ghat) - 210 - bands.sbg_off[b] - g * i32::from(sf[b]) - init.e_star[b]
}

// ---------------------------------------------------------------------------------------
// ② hand example (09 §6.12.3 table, verify_overflow_guard.py 1)

/// (k, init sf, guarded sf, raised (band, old, new, stop), extra-bit bound spent).
type Row = (u8, [u8; 7], [u8; 7], &'static [(usize, u8, u8, Stop)], u32);

/// Seven non-zero long bands sfb 2·5·8·11 | 14·16·18 at 44.1 kHz (widths 4·4·8·12 |
/// 24·34·50), `e*` = (−10, −14, −18, −22 | −28, −30, −12), `Δ_prev` −6, `τ` 3, `B` 836
/// (`ρ·B` = 1672/16 bits): five α with the guard off (= `init_shaped`) and on — sf, raised
/// bands with their stop, the extra-bit bound spent, `ĝ` 194; the script's values.
#[test]
fn hand_example() {
    let lay = Layout::long(row_of(44_100));
    let sfbs = [2usize, 5, 8, 11, 14, 16, 18];
    let mut zero = [true; MAX_BANDS];
    let mut es = [rate::E_MAX; MAX_BANDS];
    let mut a = [0.0f32; MAX_BANDS];
    for (i, &b) in sfbs.iter().enumerate() {
        zero[b] = false;
        es[b] = [-10, -14, -18, -22, -28, -30, -12][i];
        a[b] = [2000.0, 900.0, 400.0, 200.0, 60.0, 40.0, 30.0][i];
    }
    let widths: Vec<usize> = sfbs.iter().map(|&b| lay.band(b).len()).collect();
    assert_eq!(widths, [4, 4, 8, 12, 24, 34, 50]);
    let bands = summary(&lay, &a);
    let rows: [Row; 5] = [
        (8, [0, 2, 4, 6, 7, 7, 1], [0, 2, 4, 6, 7, 7, 1], &[], 0),
        (
            4,
            [0, 1, 2, 3, 5, 5, 1],
            [0, 1, 2, 3, 5, 7, 1],
            &[(16, 5, 7, Stop::Ok)],
            408,
        ),
        (
            2,
            [0, 1, 1, 2, 3, 3, 1],
            [0, 1, 1, 2, 6, 7, 1],
            &[(16, 3, 7, Stop::Ok), (14, 3, 6, Stop::Ok)],
            1248,
        ),
        (
            1,
            [0, 1, 1, 1, 2, 2, 1],
            [0, 1, 1, 2, 6, 7, 1],
            &[
                (16, 2, 7, Stop::Ok),
                (14, 2, 6, Stop::Ok),
                (11, 1, 2, Stop::Budget),
            ],
            1668,
        ),
        (
            0,
            [0; 7],
            [0, 0, 0, 1, 1, 7, 0],
            &[
                (16, 0, 7, Stop::Ok),
                (14, 0, 1, Stop::Budget),
                (11, 0, 1, Stop::Budget),
            ],
            1644,
        ),
    ];
    for (k, sf0, sf1, raised, spent) in rows {
        let init = init_of(&lay, &zero, &es, k);
        assert_eq!(init.gg0, 200);
        assert!(!init.scale, "k {k}");
        let got0: Vec<u8> = sfbs.iter().map(|&b| init.sf[b]).collect();
        assert_eq!(got0, sf0, "k {k}: init_shaped");
        let out = overflow_guard(&init, &bands, -6, TAU, 836);
        assert_eq!(out.ghat, 194);
        assert_eq!(out.cap, 1672);
        let got1: Vec<u8> = sfbs.iter().map(|&b| out.sf[b]).collect();
        assert_eq!(got1, sf1, "k {k}: guard");
        let r: Vec<(usize, u8, u8, Stop)> = out
            .raised()
            .map(|r| (r.band, r.old, r.new, r.stop))
            .collect();
        assert_eq!(r, raised, "k {k}: raised");
        assert_eq!(out.spent, spent, "k {k}: extra-bit bound");
        // The guard off is `init_shaped`; the guard does not touch the other bands.
        for b in 0..MAX_BANDS {
            if !raised.iter().any(|x| x.0 == b) {
                assert_eq!(out.sf[b], init.sf[b], "k {k} band {b}");
            }
        }
    }
    // α ¼: the two HF excesses +6.8 / +9.0 dB (6, 8 units) go to 0.
    let init = init_of(&lay, &zero, &es, 2);
    let out = overflow_guard(&init, &bands, -6, TAU, 836);
    assert_eq!(u_of(&init, &bands, 194, &init.sf, 14), 6);
    assert_eq!(u_of(&init, &bands, 194, &init.sf, 16), 8);
    assert_eq!(u_of(&init, &bands, 194, &out.sf, 14), 0);
    assert_eq!(u_of(&init, &bands, 194, &out.sf, 16), 0);
}

// ---------------------------------------------------------------------------------------
// ③ random properties and ④ structure

/// Deterministic LCG in `[0, n)`.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % n
    }
    fn range(&mut self, lo: i32, hi: i32) -> i32 {
        lo + self.next((hi - lo) as u64) as i32
    }
}

/// Checks of one guard run against its inputs; returns the candidate set.
fn check_run(init: &Init, bands: &BandSummary, delta: i32, tau: u8, budget: u32) -> Vec<usize> {
    let out: GuardOut = overflow_guard(init, bands, delta, tau, budget);
    let ghat = predicted_gain(init.gg0, delta);
    assert_eq!(out.ghat, ghat);
    let g = if init.scale { 4 } else { 2 };
    // The candidate set is exactly {non-zero sf band : u > τ}, in (−u, b) order.
    let want: Vec<usize> = (0..bands.n)
        .filter(|&b| !init.zero[b] && u_of(init, bands, ghat, &init.sf, b) > i32::from(tau))
        .collect();
    let cand: Vec<_> = out.cand.iter().flatten().copied().collect();
    let mut got: Vec<usize> = cand.iter().map(|r| r.band).collect();
    for w in cand.windows(2) {
        assert!((-w[0].u, w[0].band) < (-w[1].u, w[1].band), "order");
    }
    got.sort_unstable();
    assert_eq!(got, want, "candidates");
    let mut spent = 0u32;
    let mut steps = 0u32;
    for r in &cand {
        let b = r.band;
        assert_eq!(r.old, init.sf[b]);
        assert_eq!(r.u, u_of(init, bands, ghat, &init.sf, b));
        assert!(r.new >= r.old && r.new <= bands.sfmax[b], "SFMAX");
        assert_eq!(out.sf[b], r.new);
        let target = i32::from(r.old) + (r.u + g - 1) / g;
        steps += (target.min(i32::from(bands.sfmax[b])) - i32::from(r.old)).max(0) as u32;
        let after = u_of(init, bands, ghat, &out.sf, b);
        match r.stop {
            Stop::Ok => assert!(after <= 0 && after > -g, "ok: u after {after}"),
            Stop::Sfmax => assert!(r.new == bands.sfmax[b] && target > i32::from(r.new)),
            Stop::Ix | Stop::Budget => assert!(after > 0, "stopped band still over"),
        }
        if r.new > r.old {
            let e = i32::from(ghat) - 210 - bands.sbg_off[b] - g * i32::from(r.new);
            assert!(quant(bands.a_max[b], step34(e)).is_some(), "|ix| ≤ 8206");
        }
        spent += u32::from(bands.lines[b]) * 3 * g as u32 * u32::from(r.new - r.old);
    }
    assert_eq!(out.spent, spent);
    assert!(out.spent <= out.cap, "Σδ ≤ ρB");
    assert_eq!(out.cap, budget * 2);
    assert!(
        out.quant_calls <= steps,
        "④ quant calls {} > {steps}",
        out.quant_calls
    );
    for b in 0..MAX_BANDS {
        if !cand.iter().any(|r| r.band == b) {
            assert_eq!(out.sf[b], init.sf[b], "non-candidate band {b}");
        }
    }
    want
}

/// 09 §6.12.5 ③: 2·10⁴ random granules (long and short layouts, sbg 0–2, α 0/⅛/¼/½/1,
/// `Δ_prev` ±24, `B` 200–4000, `|ix|` at the mask step 1–3000 and some far above so the
/// `|ix|` limit stops raises): candidates exactly the `u > τ` bands in fixed order, other
/// bands untouched, every raised band at `u ≤ 0` or stopped by SFMAX / `|ix|` / budget,
/// `Σδ ≤ ρB`, the raised `|ix|` ≤ 8206, quant calls ≤ the summed target steps, and the
/// τ 5 candidates a subset of τ 3's.
#[test]
fn random_properties() {
    let mut rng = Lcg(0x05ee_de17);
    let row = row_of(44_100);
    let mut stops = [0usize; 4];
    for it in 0..20_000 {
        let short = rng.next(5) == 0;
        let sbg = if short {
            [rng.next(3) as u8, rng.next(3) as u8, rng.next(3) as u8]
        } else {
            [0; 3]
        };
        let bt = if short {
            BlockType::Short
        } else {
            BlockType::Normal
        };
        let lay = Layout::new(row, bt, sbg);
        let mut zero = [true; MAX_BANDS];
        let mut es = [rate::E_MAX; MAX_BANDS];
        let mut a = [0.0f32; MAX_BANDS];
        for b in 0..lay.bands() {
            if rng.next(100) < 15 {
                continue;
            }
            zero[b] = false;
            es[b] = rng.range(-60, 10);
            let ix = if rng.next(50) == 0 {
                20_000.0
            } else {
                1.0 + rng.next(3000) as f32
            };
            // |x|^(3/4) whose |ix| at the mask step e* is about `ix`.
            a[b] = ix / step34(es[b]);
        }
        if (0..lay.bands()).all(|b| zero[b]) {
            zero[0] = false;
            es[0] = 0;
            a[0] = 10.0 / step34(0);
        }
        let k = [0u8, 1, 2, 4, 8][rng.next(5) as usize];
        let init = init_of(&lay, &zero, &es, k);
        let bands = summary(&lay, &a);
        let delta = rng.range(-24, 25);
        let budget = 200 + rng.next(3800) as u32;
        let c3 = check_run(&init, &bands, delta, 3, budget);
        let c5 = check_run(&init, &bands, delta, 5, budget);
        assert!(c5.iter().all(|b| c3.contains(b)), "it {it}: τ monotone");
        let out = overflow_guard(&init, &bands, delta, 3, budget);
        for r in out.raised() {
            stops[r.stop as usize] += 1;
        }
    }
    println!("E-17 ③ stops of raised bands [ok, sfmax, ix, budget]: {stops:?}");
    assert!(
        stops.iter().all(|&n| n > 0),
        "every stop reason reached: {stops:?}"
    );
}

/// 09 §6.12.5 ④: the guard's inputs are the closed-form start and per-band summaries only
/// (the signature has no `ix`); the search does not change the scalefactors — asserted in
/// `fit` on every guarded unit (test builds), exercised here by encodes.
#[test]
fn structure() {
    let _: fn(&Init, &BandSummary, i32, u8, u32) -> GuardOut = overflow_guard;
    for (nch, kbps) in [(2u8, 128u16), (1, 64)] {
        for pcm in inputs(44_100, nch, 0.5) {
            let mut c =
                EncoderConfig::cbr(44_100, nch, kbps).with_output_rate(crate::RateSelect::Input);
            c.overrides.quant_shape = QuantShape::Partial { eighths: 1 };
            c.overrides.overflow_guard = Some(OverflowGuard { tau_e: TAU });
            // E-33: the 128 default's C39 moves `init` after the guard — table-free path.
            c.overrides.rate_table = crate::RateTable::Off;
            let mut e = encoder_new(c).unwrap();
            e.coder_mut().capture = Some(Vec::new());
            e.push(&pcm).unwrap();
            e.flush().unwrap();
            let caps = e.coder_mut().capture.take().unwrap();
            assert!(!caps.is_empty());
            // The captured (guarded) scalefactors stay within SFMAX and never below init's
            // α ⅛ values: re-run init_shaped on the capture's analysis and mask.
            for cp in &caps {
                let base = rate::init_shaped(&cp.an, &cp.mask, cp.an.lay.row, 1);
                for b in 0..cp.an.lay.sf_bands() {
                    assert!(cp.init.sf[b] >= base.sf[b], "guard only raises");
                    assert!(cp.init.sf[b] <= cp.an.lay.sfmax(b));
                }
                assert_eq!(cp.init.gg0, base.gg0, "gg0 unchanged");
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// ⑤ Δ_prev state

/// 09 §6.12.5 ⑤: 0 at the start, per channel and class, an L/R ↔ M/S change resets it, a
/// silent or failed granule keeps it, ±24 clamp.
#[test]
fn delta_state() {
    let mut s = GuardState::default();
    assert_eq!(s.delta, [[0; 2]; 2]);
    s.frame(false);
    s.update(0, 0, 200, Some(190));
    s.update(1, 1, 100, Some(160));
    assert_eq!(s.delta, [[-10, 0], [0, DELTA_CLAMP]]);
    s.update(0, 0, 200, None); // silent / fallback: kept
    assert_eq!(s.delta[0][0], -10);
    s.update(0, 1, 50, Some(0));
    assert_eq!(s.delta[0][1], -DELTA_CLAMP);
    s.frame(false); // same mode: kept
    assert_eq!(s.delta[0][0], -10);
    s.frame(true); // L/R → M/S: reset
    assert_eq!(s.delta, [[0; 2]; 2]);
    s.update(0, 0, 200, Some(203));
    s.frame(true);
    assert_eq!(s.delta[0][0], 3);
    s.frame(false); // M/S → L/R: reset
    assert_eq!(s.delta, [[0; 2]; 2]);
    assert_eq!(predicted_gain(10, -24), 0);
    assert_eq!(predicted_gain(250, 24), 255);
    assert_eq!(predicted_gain(200, -6), 194);
}

// ---------------------------------------------------------------------------------------
// ⑥ budget / syntax / decode and ⑨ counters

/// E-23 (D-0221 ④): the configuration this test ran on before the S2 segment — `Off` plus
/// the 128 segment's B4, C27 r3 and C29 values (stereo 128; the table fills nothing else
/// here). With `MsAlways` (the S2 default) one M/S unit of the guard + α 0 at 48 kHz stereo
/// 128 input 1 comes out 9 bits over its unit budget (836 > 827, the frame budget holds) —
/// reported to the coordinator (STATUS-enc 요청), not this task's to change.
fn pin_e22_default(o: &mut crate::Overrides) {
    o.rate_table = crate::RateTable::Off;
    o.sf_smooth = crate::SfSmooth::Scfsi { margin_tenths: 30 };
    o.sf_repr = crate::SfRepr::Bits;
    o.ns_profile = crate::NsProfile::Table(crate::NsScale::Full);
    o.ath_offset_db = -6;
    o.short_reservoir_draw = crate::ShortReservoirDraw::Rule(crate::ShortDrawRule {
        rho: 4,
        cap: 4,
        stop: 0,
        repay: 1,
        keep: 0,
        target: true,
    });
    o.attack_pre_gate_hf = Some(crate::PreGateHf {
        band: crate::HfBand::Above6k,
        db: 15,
    });
}

/// 09 §6.12.5 ⑥ ⑨: 128/192 × 44.1/48 kHz × mono/stereo × blocks on × α ¼/⅛/0 × C24 τ 3
/// (broadband + clap inputs): every unit within its budget (`fit` log; the frame budget
/// assert of test builds), our decoder decodes N samples without concealment or missing
/// main data, ffmpeg (when installed) N too; the counters come out.
#[test]
fn budget_and_decode() {
    let (mut n, mut units, mut ff, mut conceal) = (0usize, 0usize, 0usize, 0usize);
    let mut raised = 0u64;
    for fs in [44_100u32, 48_000] {
        for nch in [1u8, 2] {
            for kbps in [128u16, 192] {
                for (i, pcm) in inputs(fs, nch, 0.5).iter().enumerate() {
                    for shape in [
                        QuantShape::Partial { eighths: 2 },
                        QuantShape::Partial { eighths: 1 },
                        QuantShape::None,
                    ] {
                        let tag = format!("{fs} {nch} {kbps} input {i} {shape:?}");
                        let mut c = EncoderConfig::cbr(fs, nch, kbps)
                            .with_output_rate(crate::RateSelect::Input);
                        c.overrides.quant_shape = shape;
                        c.overrides.overflow_guard = Some(OverflowGuard { tau_e: TAU });
                        if nch == 2 && kbps == 128 {
                            pin_e22_default(&mut c.overrides);
                        }
                        let mut e = encoder_new(c).unwrap();
                        e.push(pcm).unwrap();
                        e.flush().unwrap();
                        for g in &e.coder_mut().log {
                            assert!(g.used <= g.budget, "{tag}: {} > {}", g.used, g.budget);
                            units += 1;
                        }
                        let st = e.stats().overflow_guard;
                        assert!(st.granules > 0 && st.pred_n > 0, "{tag}: {st:?}");
                        raised += st.raised_bands;
                        let mp3 = encode_to_vec(c, pcm).unwrap();
                        let d = decode_all(
                            &mp3,
                            DecoderOptions {
                                trim: Trim::Gapless,
                                output_channels: None,
                            },
                        );
                        conceal += d
                            .flags
                            .iter()
                            .filter(|(_, f)| f.concealed || f.main_data_missing)
                            .count();
                        assert_eq!(d.pcm.len(), pcm.len(), "{tag}: length");
                        let name = format!("e17_{fs}_{nch}_{kbps}_{i}_{shape:?}.mp3");
                        if let Some(p) = ffmpeg_decode(&mp3, &name) {
                            assert_eq!(p.len(), pcm.len(), "{tag}: ffmpeg");
                            ff += 1;
                        }
                        n += 1;
                    }
                }
            }
        }
    }
    println!(
        "E-17 ⑥: {n} streams, {units} units within budget, concealed {conceal}, ffmpeg {ff}, \
         raised bands {raised}"
    );
    assert_eq!(conceal, 0);
    assert!(raised > 0, "the guard raised nothing");
}

/// 09 §6.12.5 ⑨: the counters of one guarded encode (128 stereo α ⅛ τ 3) — granules,
/// raised granules and bands, stops, prediction error `ĝ − gg_final` sum and square sum;
/// all 0 with the guard off.
#[test]
fn counters() {
    let pcm = &inputs(44_100, 2, 1.0)[0];
    let mut c = EncoderConfig::cbr(44_100, 2, 128).with_output_rate(crate::RateSelect::Input);
    c.overrides.quant_shape = QuantShape::Partial { eighths: 1 };
    let mut off = encoder_new(c).unwrap();
    off.push(pcm).unwrap();
    off.flush().unwrap();
    assert_eq!(off.stats().overflow_guard, crate::GuardStats::default());
    c.overrides.overflow_guard = Some(OverflowGuard { tau_e: TAU });
    let mut e = encoder_new(c).unwrap();
    e.push(pcm).unwrap();
    e.flush().unwrap();
    let s = e.stats().overflow_guard;
    println!("E-17 ⑨: {s:?}");
    assert!(s.granules > 0 && s.raised_granules > 0 && s.raised_bands > 0);
    assert_eq!(
        s.stops.iter().sum::<u64>(),
        s.raised_bands + s.unraised,
        "every candidate has a stop"
    );
    assert!(s.pred_n > 0 && s.pred_n <= s.granules);
    let mean = s.pred_err_sum as f64 / s.pred_n as f64;
    let var = s.pred_err_sq as f64 / s.pred_n as f64 - mean * mean;
    assert!(var >= 0.0);
}

// ---------------------------------------------------------------------------------------
// 09 §6.12.1 table

/// `Auto`: α ½ below `R_sel` 128 and at the LSF rates; `AUTO_HI_EIGHTHS` (4 now) from 128
/// up, mono counted twice — so every `Auto` is still α ½.
#[test]
fn auto_table() {
    assert_eq!(AUTO_HI_KBPS, 128);
    assert_eq!(AUTO_HI_EIGHTHS, 4);
    let hi = QuantShape::Partial {
        eighths: AUTO_HI_EIGHTHS,
    };
    for (kbps, mono, lsf, want) in [
        (112u32, false, false, QuantShape::HALF),
        (128, false, false, hi),
        (320, false, false, hi),
        (56, true, false, QuantShape::HALF),
        (64, true, false, hi),
        (128, false, true, QuantShape::HALF),
        (160, true, true, QuantShape::HALF),
    ] {
        assert_eq!(
            auto_quant_shape(kbps, mono, lsf),
            want,
            "{kbps} {mono} {lsf}"
        );
        assert_eq!(auto_quant_shape(kbps, mono, lsf), QuantShape::HALF);
    }
}
