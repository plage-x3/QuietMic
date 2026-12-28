//! Flattens sudden hits: desk taps, mouse and key clicks, bumps to the mic or its stand.
//!
//! A knock is louder than what came just before AND what comes just after. Speech isn't: a word
//! that starts suddenly keeps going. So each frequency band may never rise far above the louder
//! of its two neighbours in time. Knowing "just after" costs 22.5 ms of delay.

use realfft::{num_complex::Complex32, ComplexToReal, RealFftPlanner, RealToComplex};
use std::sync::Arc;

const SIZE: usize = 480; // 10 ms window, in step with the speech model
const HOP: usize = SIZE / 4; // 2.5 ms
const BINS: usize = SIZE / 2 + 1;
/// Frames ignored on each side of the current one, because the knock itself spreads into them.
const SKIP: usize = 3;
/// Frames then compared on each side.
const LOOK: usize = 3;
const AHEAD: usize = SKIP + LOOK;
const HISTORY: usize = AHEAD * 2 + 1;
/// How far above its surroundings a band may rise.
const HEADROOM: f32 = 1.5;
/// Band edges in Hz.
const EDGES: [f32; 19] = [
    0.0, 150.0, 300.0, 450.0, 650.0, 900.0, 1200.0, 1600.0, 2100.0, 2700.0, 3400.0, 4300.0, 5400.0, 6800.0, 8500.0,
    10500.0, 13000.0, 17000.0, 24001.0,
];
const BANDS: usize = EDGES.len() - 1;

pub struct Knocks {
    fft: Arc<dyn RealToComplex<f32>>,
    ifft: Arc<dyn ComplexToReal<f32>>,
    scratch: Vec<Complex32>,
    window: [f32; SIZE],
    /// For each bin: lower band and how far towards the next one.
    blend: [(usize, f32); BINS],
    ranges: [(usize, usize); BANDS],
    input: [f32; SIZE],
    filled: usize,
    spectra: Vec<Vec<Complex32>>,
    energy: [[f32; BANDS]; HISTORY],
    frame: usize,
    time: Vec<f32>,
    overlap: [f32; SIZE],
}

impl Default for Knocks {
    fn default() -> Self {
        Self::new()
    }
}

impl Knocks {
    pub const DELAY: usize = SIZE + AHEAD * HOP - HOP;

    pub fn new() -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let (fft, ifft) = (planner.plan_fft_forward(SIZE), planner.plan_fft_inverse(SIZE));
        let hz = |bin: usize| bin as f32 * 48_000.0 / SIZE as f32;
        let first = |edge: f32| (0..BINS).find(|&b| hz(b) >= edge).unwrap_or(BINS);
        let center = |b: usize| (EDGES[b] + EDGES[b + 1]) / 2.0;
        let scratch = fft.get_scratch_len().max(ifft.get_scratch_len());
        Self {
            fft,
            ifft,
            scratch: vec![Complex32::default(); scratch],
            window: std::array::from_fn(|i| (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / SIZE as f32).cos()).sqrt()),
            blend: std::array::from_fn(|bin| {
                let f = hz(bin);
                let lo = (0..BANDS - 1).rev().find(|&b| center(b) <= f).unwrap_or(0).min(BANDS - 2);
                (lo, ((f - center(lo)) / (center(lo + 1) - center(lo))).clamp(0.0, 1.0))
            }),
            ranges: std::array::from_fn(|b| (first(EDGES[b]), first(EDGES[b + 1]))),
            input: [0.0; SIZE],
            filled: SIZE - HOP,
            spectra: vec![vec![Complex32::default(); BINS]; AHEAD + 1],
            energy: [[0.0; BANDS]; HISTORY],
            frame: 0,
            time: vec![0.0; SIZE],
            overlap: [0.0; SIZE],
        }
    }

    /// `amount` 0 leaves the sound alone, 1 is full effect. The delay is the same either way.
    pub fn push(&mut self, x: f32, amount: f32, mut out: impl FnMut(f32)) {
        self.input[self.filled] = x;
        self.filled += 1;
        if self.filled < SIZE {
            return;
        }
        self.filled = SIZE - HOP;

        // Analyse the newest frame.
        for i in 0..SIZE {
            self.time[i] = self.input[i] * self.window[i];
        }
        self.input.copy_within(HOP.., 0);
        let newest = self.frame % (AHEAD + 1);
        let used = self.fft.get_scratch_len();
        self.fft.process_with_scratch(&mut self.time, &mut self.spectra[newest], &mut self.scratch[..used]).expect("sizes match");
        let spectrum = &self.spectra[newest];
        self.energy[self.frame % HISTORY] = std::array::from_fn(|b| {
            let (from, to) = self.ranges[b];
            let sum: f32 = spectrum[from..to].iter().map(|c| c.norm_sqr()).sum();
            (sum / (to - from).max(1) as f32).sqrt() + 1e-7
        });

        // Fix up the frame that now has a full view of both sides.
        let at = |age: usize| (self.frame + HISTORY - age) % HISTORY;
        let gain: [f32; BANDS] = std::array::from_fn(|b| {
            let loudest = |ages: std::ops::Range<usize>| ages.map(|a| self.energy[at(a)][b]).fold(0.0, f32::max);
            let around = loudest(0..LOOK).max(loudest(AHEAD + SKIP + 1..HISTORY));
            let g = (HEADROOM * around / self.energy[at(AHEAD)][b]).min(1.0);
            1.0 + (g - 1.0) * amount
        });
        let current = &mut self.spectra[(self.frame + 1) % (AHEAD + 1)];
        for (c, &(lo, t)) in current.iter_mut().zip(&self.blend) {
            *c *= gain[lo] + (gain[lo + 1] - gain[lo]) * t;
        }
        current[0].im = 0.0;
        current[BINS - 1].im = 0.0;
        let used = self.ifft.get_scratch_len();
        self.ifft.process_with_scratch(current, &mut self.time, &mut self.scratch[..used]).expect("sizes match");
        self.frame += 1;

        let scale = 1.0 / (2.0 * SIZE as f32); // four overlapped squared windows add up to 2
        for i in 0..SIZE {
            self.overlap[i] += self.time[i] * self.window[i] * scale;
        }
        self.overlap[..HOP].iter().for_each(|&y| out(y));
        self.overlap.copy_within(HOP.., 0);
        self.overlap[SIZE - HOP..].fill(0.0);
    }
}

/// Fourth-order Butterworth. Cuts thumps and rumble below the human voice.
pub struct Highpass {
    b: [[f32; 3]; 2],
    a: [[f32; 2]; 2],
    z: [[f32; 2]; 2],
}

impl Highpass {
    pub fn new(hz: f32) -> Self {
        let w = std::f64::consts::TAU * hz as f64 / 48_000.0;
        let (mut b, mut a) = ([[0.0; 3]; 2], [[0.0; 2]; 2]);
        for (i, q) in [0.541_196_1f64, 1.306_563].into_iter().enumerate() {
            let alpha = w.sin() / (2.0 * q);
            let a0 = 1.0 + alpha;
            let k = (1.0 + w.cos()) / 2.0 / a0;
            b[i] = [k as f32, (-2.0 * k) as f32, k as f32];
            a[i] = [(-2.0 * w.cos() / a0) as f32, ((1.0 - alpha) / a0) as f32];
        }
        Self { b, a, z: [[0.0; 2]; 2] }
    }

    pub fn step(&mut self, mut x: f32) -> f32 {
        for i in 0..2 {
            let y = self.b[i][0] * x + self.z[i][0];
            self.z[i][0] = self.b[i][1] * x - self.a[i][0] * y + self.z[i][1];
            self.z[i][1] = self.b[i][2] * x - self.a[i][1] * y;
            x = y;
        }
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(x: &[f32]) -> Vec<f32> {
        let mut k = Knocks::new();
        let mut y = Vec::new();
        x.iter().for_each(|&v| k.push(v, 1.0, |o| y.push(o)));
        y
    }

    #[test]
    fn clicks_shrink_and_tones_survive() {
        let mut click = vec![0.0f32; 24_000];
        for i in 0..100 {
            click[10_000 + i] = 0.5 * (-(i as f32) / 25.0).exp() * if i % 5 < 2 { 1.0 } else { -1.0 };
        }
        let peak = |v: &[f32]| v.iter().fold(0.0f32, |a, b| a.max(b.abs()));
        assert!(peak(&run(&click)) < 0.05, "click came out at {}", peak(&run(&click)));

        let tone: Vec<f32> = (0..24_000).map(|i| if i < 8000 { 0.0 } else { 0.5 * (i as f32 * 0.03).sin() }).collect();
        let y = run(&tone);
        for i in 9000 + Knocks::DELAY..y.len() {
            assert!((y[i] - tone[i - Knocks::DELAY]).abs() < 0.01, "at {i}");
        }
    }
}
