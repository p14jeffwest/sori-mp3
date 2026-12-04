//! Synthetic inputs of task E-21 (shared module — no tests of its own). `+ − ×` only, no
//! `sin`, so every IEEE-754 target gives the same samples (the MD5 tables were taken on main
//! with this same file).

#![allow(
    dead_code,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]

/// Signal kinds of the T-75 byte test: wide stereo, near-mono, clicks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Two partly independent tone sets plus uncorrelated noise (L/R far apart).
    Wide,
    /// One tone set, R = 0.97·L plus a little noise (M/S territory).
    NearMono,
    /// Quiet tones with loud noise bursts every 0.21 s (block switching, reservoir).
    Clicks,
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

/// Sine oscillator by the rotation recurrence (no `sin` call): `(c, s)` turns by `2π f/fs`
/// using a 5-term Taylor cosine/sine of the step angle.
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
pub fn signal(kind: Kind, fs: u32, nch: usize, secs: f32) -> Vec<f32> {
    let n = (secs * fs as f32) as usize;
    let mut noise = Noise(0x9e37_79b9_7f4a_7c15);
    let mut a = [220.0f32, 331.0, 997.0, 2_489.0, 6_011.0].map(|f| Osc::new(f, fs));
    let mut b = [277.0f32, 415.0, 1_301.0, 3_203.0, 8_009.0].map(|f| Osc::new(f, fs));
    let amp = [0.2f32, 0.12, 0.08, 0.04, 0.02];
    let burst = (0.21 * fs as f32) as usize;
    let mut out = Vec::with_capacity(n * nch);
    for i in 0..n {
        let va: f32 = a.iter_mut().zip(amp).map(|(o, g)| g * o.next()).sum();
        let vb: f32 = b.iter_mut().zip(amp).map(|(o, g)| g * o.next()).sum();
        let (l, r) = match kind {
            Kind::Wide => (
                0.8 * va + 0.2 * vb + 0.03 * noise.next(),
                0.2 * va + 0.8 * vb + 0.03 * noise.next(),
            ),
            Kind::NearMono => {
                let x = va + 0.5 * vb;
                (0.7 * x, 0.97 * 0.7 * x + 0.004 * noise.next())
            }
            Kind::Clicks => {
                let c = i % burst;
                let hit = if c < 64 { 0.7 * noise.next() } else { 0.0 };
                let x = 0.3 * va + 0.01 * noise.next();
                (x + hit, 0.8 * x + 0.6 * hit)
            }
        };
        out.push(l);
        if nch == 2 {
            out.push(r);
        }
    }
    out
}
