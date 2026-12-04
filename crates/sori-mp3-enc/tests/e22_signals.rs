//! Synthetic attack inputs of task E-22 (shared module — no tests of its own): castanet-like
//! broadband hits and hi-hat-like high-band hits over a quiet tone bed. `+ − ×` only, no
//! `sin`, so every IEEE-754 target gives the same samples (the MD5 tables were taken with
//! this same file).

#![allow(
    dead_code,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]

/// Attack kinds of the E-22 byte test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attack {
    /// Broadband noise hits every 0.17 s with a ≈ 15 ms decay (castanets).
    Castanets,
    /// First-difference (high-band) noise hits every 0.13 s with a ≈ 8 ms decay over louder
    /// low tones (hi-hat — the C29 high-band leg).
    HiHat,
}

/// Xorshift noise in `[-0.5, 0.5)`.
struct Noise(u64);

impl Noise {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 40) as f32 / (1u64 << 24) as f32) - 0.5
    }
}

/// Sine oscillator by the rotation recurrence (no `sin` call).
struct Osc {
    c: f32,
    s: f32,
    cw: f32,
    sw: f32,
}

impl Osc {
    fn new(f: f32, fs: u32) -> Self {
        let w = 2.0 * core::f32::consts::PI * f / fs as f32;
        let w2 = w * w;
        let cw = 1.0 - w2 / 2.0 + w2 * w2 / 24.0 - w2 * w2 * w2 / 720.0;
        let sw = w * (1.0 - w2 / 6.0 + w2 * w2 / 120.0 - w2 * w2 * w2 / 5040.0);
        Self {
            c: 1.0,
            s: 0.0,
            cw,
            sw,
        }
    }

    fn next(&mut self) -> f32 {
        let v = self.s;
        let c = self.c * self.cw - self.s * self.sw;
        let s = self.s * self.cw + self.c * self.sw;
        self.c = c;
        self.s = s;
        v
    }
}

/// `secs` seconds of interleaved PCM of `kind` at `fs` with `nch` channels (mono = left).
pub fn attack(kind: Attack, fs: u32, nch: usize, secs: f32) -> Vec<f32> {
    let n = (secs * fs as f32) as usize;
    let mut noise = Noise(0x2545_f491_4f6c_dd1d);
    let mut bed = [196.0f32, 293.0, 440.0, 659.0].map(|f| Osc::new(f, fs));
    let (period, decay_ms, bed_amp) = match kind {
        Attack::Castanets => (0.17f32, 15.0f32, 0.05f32),
        Attack::HiHat => (0.13, 8.0, 0.3),
    };
    let period = (period * fs as f32) as usize;
    // Per-sample decay `1 − 1/τ` (τ in samples): no `exp` call either.
    let k = 1.0 - 1000.0 / (decay_ms * fs as f32);
    let mut env = 0.0f32;
    let mut prev = 0.0f32;
    let mut out = Vec::with_capacity(n * nch);
    for i in 0..n {
        if i % period == period / 2 {
            env = 0.8;
        }
        let v: f32 = bed.iter_mut().map(Osc::next).sum::<f32>() * bed_amp * 0.25;
        let w = noise.next();
        let hit = match kind {
            Attack::Castanets => env * w,
            Attack::HiHat => 0.5 * env * (w - prev),
        };
        prev = w;
        env *= k;
        let l = v + hit;
        let r = 0.9 * v + 0.7 * hit + 0.002 * noise.next();
        out.push(l);
        if nch == 2 {
            out.push(r);
        }
    }
    out
}
