//! Mono synthetic inputs of task E-27 (shared module — no tests of its own). `+ − ×` only,
//! no `sin`/`exp`, so every IEEE-754 target gives the same samples (the MD5 tables were taken
//! on main with this same file).

#![allow(
    dead_code,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

/// Mono signal kinds of the E-27 byte test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mono {
    /// Five steady sines (220 … 6 011 Hz).
    Sine,
    /// White noise at a constant level.
    Noise,
    /// Quiet tones with loud 64-sample noise clicks every 0.21 s (block switching).
    Clicks,
    /// Broadband noise hits every 0.17 s with a ≈ 15 ms decay over a soft tone bed.
    Castanets,
    /// Piano-like notes: six harmonics, 1/k amplitudes, ≈ 0.35 s decay, a new note every
    /// 0.4 s (196 / 262 / 330 / 392 Hz) — the low solo of T-87's `piano-regret`.
    Piano,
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

/// `secs` seconds of mono PCM of `kind` at `fs`.
pub fn mono(kind: Mono, fs: u32, secs: f32) -> Vec<f32> {
    let n = (secs * fs as f32) as usize;
    let mut noise = Noise(0x9e37_79b9_7f4a_7c15);
    let mut tones = [220.0f32, 331.0, 997.0, 2_489.0, 6_011.0].map(|f| Osc::new(f, fs));
    let amp = [0.2f32, 0.12, 0.08, 0.04, 0.02];
    let mut out = Vec::with_capacity(n);
    match kind {
        Mono::Sine | Mono::Clicks => {
            let burst = (0.21 * fs as f32) as usize;
            for i in 0..n {
                let v: f32 = tones.iter_mut().zip(amp).map(|(o, g)| g * o.next()).sum();
                out.push(if kind == Mono::Sine {
                    1.5 * v
                } else {
                    let hit = if i % burst < 64 {
                        0.7 * noise.next()
                    } else {
                        0.0
                    };
                    0.3 * v + 0.01 * noise.next() + hit
                });
            }
        }
        Mono::Noise => out.extend((0..n).map(|_| 0.4 * noise.next())),
        Mono::Castanets => {
            let period = (0.17 * fs as f32) as usize;
            let k = 1.0 - 1000.0 / (15.0 * fs as f32);
            let mut env = 0.0f32;
            for i in 0..n {
                if i % period == period / 2 {
                    env = 0.8;
                }
                let v: f32 = tones.iter_mut().zip(amp).map(|(o, g)| g * o.next()).sum();
                out.push(0.1 * v + env * noise.next());
                env *= k;
            }
        }
        Mono::Piano => {
            let note = (0.4 * fs as f32) as usize;
            let k = 1.0 - 1000.0 / (350.0 * fs as f32);
            let mut partials: Vec<Osc> = Vec::new();
            let mut env = 0.0f32;
            for i in 0..n {
                if i % note == 0 {
                    let f0 = [196.0f32, 262.0, 330.0, 392.0][(i / note) % 4];
                    partials = (1..=6u8).map(|h| Osc::new(f0 * f32::from(h), fs)).collect();
                    env = 0.6;
                }
                let v: f32 = partials
                    .iter_mut()
                    .zip(1..=6u8)
                    .map(|(o, h)| o.next() / f32::from(h))
                    .sum();
                out.push(env * 0.5 * v + 0.0005 * noise.next());
                env *= k;
            }
        }
    }
    out
}
