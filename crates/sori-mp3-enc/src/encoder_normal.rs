//! [`Outer::Normal`] in the frame coder (design 13 §2, §4–§5, task E-07b): the window's
//! candidate hulls (look-ahead MDCTs on copies of the hybrid state), the pre-echo penalty,
//! the block types by cost, the window plan and the frame budget. The pure pieces are in
//! [`crate::normal`].
//!
//! Implementation choices beyond design 13 (E-07b `## 결과`):
//! - The planning hulls are built once per granule and kind (long = NORM window, short)
//!   when first needed and kept until the granule is coded; the penalty is applied on the
//!   fly (it depends on the type chosen for the block before).
//! - Planning hulls use the L/R signals and the model masks (12's M/S decision stays at the
//!   coded frame, as before); the band hysteresis (14 §3) and `temporal_post` (16 §2.2) are
//!   not applied to them (both off by default).
//! - A unit's start budget (09 §5.2 `gg1`) is the even share `8·S_f/(n_gr·n_ch)` of its
//!   frame's slots.

#![allow(
    clippy::many_single_char_names, // 13's names (i, t, k, f, q)
    clippy::too_many_lines,
    clippy::needless_range_loop // i indexes the queue, the candidates and the types
)]

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec::Vec;

use sori_mp3_core::BlockType;

use super::{BlockMode, FrameEncoder, Model, Outer, NORMAL_LOOKAHEAD};
use crate::attack::AttackInfo;
use crate::bandwidth::lowpass;
use crate::hull;
use crate::normal::{
    decide_types, f_table, penalty_beta, penalty_m, plan, q_end, short_energies, sort_edges, theta,
    Cand, ChanHull, PiTrack, Plan, PlanEdge, PlanFrame, PlanRule, Split, P_LO,
};
use crate::outer::FrameInput;
use crate::rate::reorder_short;
use crate::shortmask::{self, ShortMask};

/// Window length `L_f` in frames (13 §1.1, normal preset).
pub const L_F: usize = 2;
/// Reduced hull window of the non-default kind of an ambiguous granule (13 §2.2).
const K_REDUCED: i32 = 3;
/// Piece size of the convex extension below the floors (13 §2.3), bits.
const EXT_PIECE: u32 = 8;
/// Byte-rounding margin per frame (13 §3).
const MARGIN_BITS: u32 = 7;

/// Planning hulls of one granule and kind, per channel, with what the penalty needs.
#[derive(Debug, Clone)]
struct Kind {
    hull: Vec<ChanHull>,
    /// Short band energies per channel (short kind only; `θ_b`, 13 §4.4).
    e_s: Vec<[[f32; 13]; 3]>,
    /// Short ratios per channel used for the short kind's masks.
    r_s: Vec<[[f32; 13]; 3]>,
}

/// Cached candidates of one queued granule.
#[derive(Debug, Clone, Default)]
struct Cands {
    g: u64,
    long: Option<Kind>,
    short: Option<Kind>,
}

/// Short energies and ratios per channel of a granule's short kind.
type ShortView = (Vec<[[f32; 13]; 3]>, Vec<[[f32; 13]; 3]>);

/// The onset granule just before the window (its short energies and ratios for the next
/// block's penalty, 13 §4.3 `m = j*`).
#[derive(Debug, Clone)]
struct Before {
    onset: [Option<u8>; 2],
    short: Option<ShortView>,
}

/// Counters of the normal layer (tests and the E-07b report).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NormalStats {
    /// Frames planned.
    pub frames: u64,
    /// Blocks forced long because the rewrite would touch a coded block (13 §5.1).
    pub forced_long: u64,
    /// Frames whose second `decide_types` (at `λ_w`) changed the types.
    pub retyped: u64,
    /// Ambiguous granules decided by cost (`p_lo ≤ π ≤ p_hi`).
    pub ambiguous: u64,
    /// Of those, decided SHORT.
    pub ambiguous_short: u64,
    /// Windows split by the prefix-feasibility recursion.
    pub split: u64,
    /// Long blocks with a penalty position.
    pub penalised: u64,
}

/// The normal layer's state inside the frame coder.
#[derive(Debug, Clone)]
pub struct NormalCoder {
    pi: PiTrack,
    cands: VecDeque<Cands>,
    /// Type of the last coded block (`None` at the stream start, 11 §4.1 START).
    before: Option<BlockType>,
    last: Before,
    /// Frames coded.
    coded: u64,
    /// Plan split rule (tests: the first-violation split of R-05 §5.4).
    pub split: Split,
    /// Penalty off (tests: 13 §10.2 pre-attack NMR with and without it).
    #[cfg(test)]
    pub no_penalty: bool,
    /// Per coded granule with a gated onset in some channel: `(g, onset slot, coded type)`
    /// (tests: pre-attack measurements).
    #[cfg(test)]
    pub onsets: Vec<(u64, u8, BlockType)>,
    /// Counters.
    pub stats: NormalStats,
    /// Per coded frame: `(planned bits T_f0, B_f0, λ_w)` (tests).
    #[cfg(test)]
    pub trace: Vec<(u32, u32, Option<f64>)>,
    /// Per coded granule: the pre-echo penalty prediction `Σ_b β_b·D_b` of the long kind at
    /// `λ`-free floor points — X9 preliminary (tests): `(g, long-kind penalty, coded type)`.
    #[cfg(test)]
    pub penalty_log: Vec<(u64, f64, BlockType)>,
}

/// Heap bytes of the normal layer for `cfg` (13 §9.3 order of magnitude: the candidate
/// hulls of the window, both kinds, two channels).
pub fn heap_bytes(cfg: &super::Config) -> usize {
    let ngr = usize::from(cfg.header.granules());
    let units = (ngr * L_F + 1) * 2 * cfg.channels;
    core::mem::size_of::<NormalCoder>()
        + units * (22 * core::mem::size_of::<([hull::Point; hull::MAX_PTS], u8)>() + 4 * 64)
}

impl NormalCoder {
    /// The state `cfg` needs: `Some` for [`Outer::Normal`].
    pub fn for_config(cfg: &super::Config) -> Option<Box<Self>> {
        (cfg.outer_layer() == Outer::Normal).then(|| {
            Box::new(Self {
                pi: PiTrack::new(cfg.channels, cfg.attack.gates()),
                cands: VecDeque::with_capacity(NORMAL_LOOKAHEAD + 4),
                before: None,
                last: Before {
                    onset: [None; 2],
                    short: None,
                },
                coded: 0,
                split: Split::MostViolated,
                #[cfg(test)]
                no_penalty: false,
                #[cfg(test)]
                onsets: Vec::new(),
                stats: NormalStats::default(),
                #[cfg(test)]
                trace: Vec::new(),
                #[cfg(test)]
                penalty_log: Vec::new(),
            })
        })
    }

    /// The frame just coded leaves the window (13 §5.5 `commit`: `q`, `λ_prev` and the
    /// queue are the frame coder's).
    pub fn commit(&mut self) {
        self.coded += 1;
    }
}

impl FrameEncoder {
    /// The normal layer's state (tests).
    #[cfg(test)]
    pub fn normal_coder(&mut self) -> Option<&mut NormalCoder> {
        self.normal.as_deref_mut()
    }

    /// The oldest frame can be planned: a window and the next window's detector output are
    /// queued (13 §5.3, §9.2), with model ratios.
    pub(super) fn normal_ready(&self) -> bool {
        let need = usize::from(self.cfg.header.granules()) + NORMAL_LOOKAHEAD;
        self.queue.len() >= need
            && self
                .queue
                .iter()
                .take(need - 1)
                .all(|q| q.pi.is_some() && q.modelled)
    }

    /// Detector output of the granule before the newest (block switching on), or the fixed
    /// block of the newest (off / injected): `π` and the gated onsets (13 §2.1).
    pub(super) fn normal_push(&mut self, info: Option<[AttackInfo; 2]>) {
        let Some(n) = self.normal.as_deref_mut() else {
            return;
        };
        if self.cfg.blocks == BlockMode::Auto {
            let Some(info) = info else {
                return;
            };
            let len = self.queue.len();
            if len < 2 {
                return;
            }
            let q = &mut self.queue[len - 2];
            let (g, pi) = n.pi.push(&info, q.pe);
            q.pi = Some(pi);
            q.onset = [g[0].onset, g[1].onset];
        } else if let Some(q) = self.queue.back_mut() {
            q.pi = Some(if q.block == Some(BlockType::Short) {
                1.0
            } else {
                0.0
            });
        }
    }

    /// Main data slots of frame `n`.
    #[allow(clippy::cast_possible_truncation)] // < 2^16
    fn slots_of(&self, n: u64) -> u32 {
        (self.cfg.frame_len(n).0 - self.cfg.overhead()) as u32
    }

    /// Build the planning hulls of queued granule `i` of kind `short` with window `k`
    /// (13 §2.2): MDCT on a copy of the hybrid state advanced over the queue, lowpass,
    /// model masks, 09 §5.2 start, 09 §6.1–§6.2 hulls.
    fn plan_kind(&mut self, i: usize, short: bool, k: i32, per: u32) -> Kind {
        let nch = self.cfg.channels;
        let row = self.cfg.sfb_row;
        let bt = if short {
            BlockType::Short
        } else {
            BlockType::Normal
        };
        let use_ratio = self.psy.is_some();
        let mut kind = Kind {
            hull: Vec::with_capacity(nch),
            e_s: Vec::new(),
            r_s: Vec::new(),
        };
        for ch in 0..nch {
            let mut h = self.hybrid[ch].clone();
            for j in 0..i {
                h.set_prev(&self.queue[j].sub[ch]);
            }
            let mut x = h.granule(&self.queue[i].sub[ch], bt);
            let ratio_l = self.queue[i].ratio_l[ch];
            let mut r_s = self.queue[i].ratio_s[ch];
            if short {
                if let Some(Model::Fast(f)) = &mut self.psy {
                    r_s = f.short(&x).ratio_s;
                }
            }
            lowpass(&mut x, bt, self.cfg.cut);
            if short && self.cfg.short_mask == ShortMask::LongFloor && use_ratio {
                shortmask::apply(&mut r_s, &ratio_l, row);
            }
            let xh = if short { reorder_short(&x, row) } else { x };
            let p = self.prepare(&xh, &x, bt, use_ratio.then_some((&ratio_l, &r_s)));
            let u = self.hull_unit(p, per);
            let bands = hull::plan_points(&u, k, self.cfg.hull_shift);
            let mut mask = [0.0f32; 22];
            let mut energy = [0.0f32; 22];
            if !short {
                mask.copy_from_slice(&u.mask[..22]);
                energy.copy_from_slice(&u.an.energy[..22]);
            }
            kind.hull.push(ChanHull {
                bands,
                part2: u.sfc.part2,
                mask,
                energy,
            });
            if short {
                kind.e_s.push(short_energies(&x, row));
                kind.r_s.push(r_s);
            }
        }
        kind
    }

    /// Make sure granule `i`'s kind `short` is cached (`k` = 6 for the default side of
    /// `π`, the reduced 3 for the other).
    fn ensure(&mut self, i: usize, short: bool) {
        let n = self.normal.as_deref_mut().expect("normal");
        while n.cands.len() <= i {
            let g = self.queue[n.cands.len()].g;
            n.cands.push_back(Cands {
                g,
                ..Cands::default()
            });
        }
        debug_assert_eq!(n.cands[i].g, self.queue[i].g);
        let have = if short {
            n.cands[i].short.is_some()
        } else {
            n.cands[i].long.is_some()
        };
        if have {
            return;
        }
        let pi = self.queue[i].pi.unwrap_or(0.0);
        let default_short = pi >= 0.5;
        let k = if default_short == short {
            hull::K_NORMAL
        } else {
            K_REDUCED
        };
        let ngr = usize::from(self.cfg.header.granules());
        let coded = n.coded;
        #[allow(clippy::cast_possible_truncation)] // ≤ 4 units
        let per = 8 * self.slots_of(coded + (i / ngr) as u64) / (ngr * self.cfg.channels) as u32;
        let kind = self.plan_kind(i, short, k, per);
        let n = self.normal.as_deref_mut().expect("normal");
        if short {
            n.cands[i].short = Some(kind);
        } else {
            n.cands[i].long = Some(kind);
        }
    }

    /// `β_b` of granule `i` coded as the long-family type `t` (13 §4.3–§4.5) per channel,
    /// `None` when no position applies (or `π < p_lo`: no penalty outside the candidates).
    fn betas(&self, i: usize, t: BlockType) -> Option<Vec<[f32; 22]>> {
        let n = self.normal.as_deref()?;
        #[cfg(test)]
        if n.no_penalty {
            return None;
        }
        let q = &self.queue[i];
        if q.pi.unwrap_or(0.0) < P_LO {
            return None;
        }
        let f = f_table(t)?;
        let long = n.cands[i].long.as_ref()?;
        let row = self.cfg.sfb_row;
        let mut any = false;
        let mut out = Vec::with_capacity(long.hull.len());
        for (ch, h) in long.hull.iter().enumerate() {
            let (prev_onset, prev_short) = if i == 0 {
                (
                    n.last.onset[ch],
                    n.last.short.as_ref().map(|(e, r)| (e[ch], r[ch])),
                )
            } else {
                (
                    self.queue[i - 1].onset[ch],
                    n.cands[i - 1]
                        .short
                        .as_ref()
                        .map(|k| (k.e_s[ch], k.r_s[ch])),
                )
            };
            let own_short = n.cands[i].short.as_ref().map(|k| (k.e_s[ch], k.r_s[ch]));
            let ms = penalty_m(q.onset[ch], prev_onset);
            let mut beta = [0.0f32; 22];
            for (pos, src, j) in [
                (ms[0], own_short, q.onset[ch]),
                (ms[1], prev_short, prev_onset),
            ] {
                let (Some(m), Some((e_s, r_s)), Some(j)) = (pos, src, j) else {
                    continue;
                };
                let th = theta(&e_s, &r_s, j, row, &h.energy);
                for b in 0..22 {
                    let v = penalty_beta(f, [Some(m), None], h.mask[b], th[b]);
                    beta[b] = beta[b].max(v);
                }
                any = true;
            }
            out.push(beta);
        }
        any.then_some(out)
    }

    /// X9 preliminary (13 §10.2 "벌점 예측값"): `Σ_{ch,b} β_b·D_b` of granule `i` as NORM, at
    /// each band's capped floor point (0 without a penalty position).
    #[cfg(test)]
    fn penalty_pred(&self, i: usize) -> f64 {
        let n = self.normal.as_deref().expect("normal");
        let (Some(long), Some(b)) = (n.cands[i].long.as_ref(), self.betas(i, BlockType::Normal))
        else {
            return 0.0;
        };
        let mut s = 0.0;
        for (h, beta) in long.hull.iter().zip(&b) {
            for ((pts, len), &bb) in h.bands.iter().zip(beta) {
                let pts = &pts[..usize::from(*len)];
                let fl = pts.iter().position(|p| p.d <= 1.0).unwrap_or(pts.len() - 1);
                s += f64::from(bb) * f64::from(pts[fl].d);
            }
        }
        s
    }

    /// Planning hull of granule `i` coded as `t`, per channel (long kinds penalised).
    fn typed(&self, i: usize, t: BlockType) -> Vec<ChanHull> {
        let n = self.normal.as_deref().expect("normal");
        if t == BlockType::Short {
            return n.cands[i].short.as_ref().expect("short kind").hull.clone();
        }
        let long = &n.cands[i].long.as_ref().expect("long kind").hull;
        match self.betas(i, t) {
            Some(b) => long.iter().zip(&b).map(|(h, b)| h.penalized(b)).collect(),
            None => long.clone(),
        }
    }

    /// 13 §5.1 with `λ` (`None`: the default side `π ≥ 0.5 → SHORT`, before any `λ`).
    fn types_at(&mut self, wn: usize, lambda: Option<f64>) -> (Vec<BlockType>, u32) {
        let pi: Vec<f32> = self
            .queue
            .iter()
            .take(wn)
            .map(|q| q.pi.unwrap_or(0.0))
            .collect();
        for (i, &p) in pi.iter().enumerate() {
            if (P_LO..=crate::normal::P_HI).contains(&p) {
                self.ensure(i, false);
                self.ensure(i, true);
            }
        }
        let before = self.normal.as_deref().expect("normal").before;
        let t = decide_types(before, &pi, |i, c| match (lambda, c) {
            (None, Cand::Short) => {
                if pi[i] >= 0.5 {
                    0.0
                } else {
                    1.0
                }
            }
            (None, Cand::Long(_)) => 0.5,
            (Some(l), Cand::Short) => self
                .typed(i, BlockType::Short)
                .iter()
                .map(|h| h.cost(l))
                .sum(),
            (Some(l), Cand::Long(t)) => self.typed(i, t).iter().map(|h| h.cost(l)).sum(),
        });
        (t.types, t.forced_long)
    }

    /// 13 §5.2 over the window with the types `types`.
    fn plan_window(&mut self, types: &[BlockType], f: &FrameInput, q_target: u32) -> Plan {
        let ngr = usize::from(self.cfg.header.granules());
        let nch = self.cfg.channels;
        let lf = types.len() / ngr;
        for (i, &t) in types.iter().enumerate() {
            self.ensure(i, t == BlockType::Short);
        }
        let coded = self.normal.as_deref().expect("normal").coded;
        let mut frames = Vec::with_capacity(lf);
        let mut edges: Vec<PlanEdge> = Vec::new();
        for k in 0..lf {
            let mut floor = 0;
            for gr in 0..ngr {
                let i = k * ngr + gr;
                for (ch, h) in self.typed(i, types[i]).iter().enumerate() {
                    #[allow(clippy::cast_possible_truncation)] // ≤ 16 units, ≤ 2 frames
                    {
                        floor += h.curve(k as u16, (i * nch + ch) as u8, &mut edges);
                    }
                }
            }
            frames.push(PlanFrame {
                slots: self.slots_of(coded + k as u64),
                floor,
            });
        }
        // 13 §2.3 convex extension below the floors: `D_f(R) = D_f(R_min) + 4μ_max,f·(R_min −
        // R)` — one edge per frame of slope `4μ_max,f` from 0 up to `R_min` (filled before
        // any of the frame's hull edges, whose slopes are at most `μ_max,f`). A frame without
        // hull edges takes the window's largest slope.
        let mu_win = edges.iter().map(|e| e.mu).fold(0.0f64, f64::max);
        for (k, fr) in frames.iter_mut().enumerate() {
            let mu_f = edges
                .iter()
                .filter(|e| usize::from(e.frame) == k)
                .map(|e| e.mu)
                .fold(0.0f64, f64::max);
            let mu_f = if mu_f > 0.0 { mu_f } else { mu_win };
            // The extension is linear: in byte-sized pieces so the window's one slope can
            // stop inside it (a single edge of `R_min` bits would not fit any short window).
            let mut left = fr.floor;
            while left > 0 {
                let bits = left.min(EXT_PIECE);
                #[allow(clippy::cast_possible_truncation)] // ≤ 2 frames
                edges.push(PlanEdge {
                    mu: 4.0 * mu_f,
                    bits,
                    frame: k as u16,
                    key: 0,
                });
                left -= bits;
            }
            fr.floor = 0;
        }
        sort_edges(&mut edges);
        let split = self.normal.as_deref().expect("normal").split;
        plan(
            &frames,
            &edges,
            f.q,
            q_target,
            PlanRule {
                q_max: f.max_begin,
                margin: MARGIN_BITS,
                split,
            },
        )
    }

    /// 13 §5.4 `normal_decide`: block types of the window (twice: `λ_prev`, then `λ_w`),
    /// the plan, and the frame budget `B_f0 = 8·min(q + S, T_f0)`; sets the block types
    /// of the frame about to be staged.
    pub(super) fn normal_decide(&mut self, f: &FrameInput) -> u32 {
        let ngr = usize::from(self.cfg.header.granules());
        let left = f.frames_left.unwrap_or(u64::MAX).max(1);
        #[allow(clippy::cast_possible_truncation)] // ≤ 2
        let lf = left.min(L_F as u64) as usize;
        let wn = lf * ngr;
        let next: Vec<f32> = self
            .queue
            .iter()
            .skip(wn)
            .take(L_F * ngr)
            .filter_map(|q| q.pi)
            .collect();
        let q_target = q_end(&next, left <= L_F as u64, f.max_begin);
        let auto = self.cfg.blocks == BlockMode::Auto;
        let fixed: Vec<BlockType> = self
            .queue
            .iter()
            .take(wn)
            .map(|q| q.block.unwrap_or(BlockType::Normal))
            .collect();
        let (mut types, mut forced) = if auto {
            self.types_at(wn, self.lambda_prev)
        } else {
            (fixed.clone(), 0)
        };
        let mut p = self.plan_window(&types, f, q_target);
        let mut retyped = false;
        if auto {
            if let Some(lw) = p.lambda[0] {
                let (t2, f2) = self.types_at(wn, Some(lw));
                if t2 != types {
                    types = t2;
                    forced = f2;
                    p = self.plan_window(&types, f, q_target);
                    retyped = true;
                }
            }
        }
        let t_bytes = p.bits[0].div_ceil(8);
        let budget = 8 * (f.q + f.slots).min(t_bytes);
        // Stats, the penalty trace and the frame's block types.
        let pis: Vec<f32> = self
            .queue
            .iter()
            .take(wn)
            .map(|q| q.pi.unwrap_or(0.0))
            .collect();
        #[cfg(test)]
        let pen: Vec<f64> = (0..ngr).map(|i| self.penalty_pred(i)).collect();
        let penal = (0..ngr)
            .filter(|&i| types[i] != BlockType::Short && self.betas(i, types[i]).is_some())
            .count();
        let (g0, onsets) = (self.queue[0].g, self.queue[ngr - 1].onset);
        #[cfg(test)]
        let onset_v: Vec<Option<u8>> = (0..ngr)
            .map(|i| {
                let o = self.queue[i].onset;
                match (o[0], o[1]) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                }
            })
            .collect();
        for i in 0..ngr {
            self.queue[i].block = Some(types[i]);
        }
        let n = self.normal.as_deref_mut().expect("normal");
        n.stats.frames += 1;
        n.stats.forced_long += u64::from(forced);
        n.stats.retyped += u64::from(retyped);
        n.stats.split += u64::from(p.lambda.iter().any(|l| *l != p.lambda[0]));
        n.stats.penalised += penal as u64;
        if auto {
            for i in 0..ngr {
                if (P_LO..=crate::normal::P_HI).contains(&pis[i]) {
                    n.stats.ambiguous += 1;
                    n.stats.ambiguous_short += u64::from(types[i] == BlockType::Short);
                }
            }
        }
        #[cfg(test)]
        {
            n.trace.push((p.bits[0], budget, p.lambda[0]));
            for (i, v) in pen.iter().enumerate() {
                n.penalty_log.push((g0 + i as u64, *v, types[i]));
            }
            for (i, o) in onset_v.iter().enumerate() {
                if let Some(j) = o {
                    n.onsets.push((g0 + i as u64, *j, types[i]));
                }
            }
        }
        let _ = g0;
        // The frame leaves the window: keep the last granule's onset view for the next
        // block's penalty, drop the frame's candidates.
        n.before = Some(types[ngr - 1]);
        let last = n.cands.get(ngr - 1).and_then(|c| c.short.as_ref());
        n.last = super::normal_plan::Before {
            onset: onsets,
            short: last.map(|k| (k.e_s.clone(), k.r_s.clone())),
        };
        for _ in 0..ngr.min(n.cands.len()) {
            n.cands.pop_front();
        }
        budget
    }
}
