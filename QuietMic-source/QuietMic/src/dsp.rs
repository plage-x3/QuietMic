//! Everything that touches the sound itself. No device code here, so it can be tested offline.

use crate::{
    knocks::{Highpass, Knocks},
    pitch::{speed_for, Pitch},
};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};

pub const RATE: u32 = 48_000;
pub const FRAME: usize = dfn3_rs::FRAME_SIZE; // 480 samples = 10 ms

/// An f32 that the window and the audio threads can share without locking.
pub struct AtomicF32(AtomicU32);

impl AtomicF32 {
    pub fn new(v: f32) -> Self {
        Self(AtomicU32::new(v.to_bits()))
    }
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Relaxed))
    }
    pub fn set(&self, v: f32) {
        self.0.store(v.to_bits(), Relaxed)
    }
}

/// Live controls (window -> audio) and meters (audio -> window).
pub struct Shared {
    /// 0 = untouched microphone, 1 = full suppression.
    pub strength: AtomicF32,
    /// 0 = deeper, 50 = unchanged, 100 = higher.
    pub pitch: AtomicF32,
    /// Output volume, 1 = unchanged.
    pub volume: AtomicF32,
    pub level_in: AtomicF32,
    pub level_out: AtomicF32,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            strength: AtomicF32::new(1.0),
            pitch: AtomicF32::new(50.0),
            volume: AtomicF32::new(1.0),
            level_in: AtomicF32::new(0.0),
            level_out: AtomicF32::new(0.0),
        }
    }
}

/// Takes 48 kHz mono samples in -1..1, gives back cleaned 48 kHz mono samples.
///
/// Two stages: [`Knocks`] flattens sudden hits (desk, mouse, keys, mic stand), which speech
/// models are bad at, then DeepFilterNet3 removes everything else that isn't a voice.
pub struct Suppressor {
    highpass: Highpass,
    knocks: Knocks,
    model: dfn3_rs::Denoiser,
    pitch: Pitch,
    input: [f32; FRAME],
    filled: usize,
    volume: f32,
    peak_in: f32,
}

/// Samples between a sound going in and coming out, with the pitch slider in the middle.
pub const DELAY: usize = Knocks::DELAY + dfn3_rs::ALGORITHM_DELAY;

/// Slider position to the most the model may turn noise down. Even steps sound even in dB,
/// and the top of the slider removes the limit.
fn limit_db(strength: f32) -> f32 {
    if strength >= 0.995 {
        100.0
    } else {
        strength * 40.0
    }
}

impl Suppressor {
    pub fn new(shared: &Shared) -> Self {
        let mut model = dfn3_rs::Denoiser::new();
        // Always run every stage. Letting the model skip work saves 1 % of a core but makes
        // the voice change slightly whenever a noise comes and goes.
        model.set_thresholds(-100.0, 100.0, 100.0);
        model.set_attenuation_limit(limit_db(shared.strength.get()));
        Self {
            highpass: Highpass::new(80.0),
            knocks: Knocks::new(),
            model,
            pitch: Pitch::new(),
            input: [0.0; FRAME],
            filled: 0,
            volume: shared.volume.get(),
            peak_in: 0.0,
        }
    }

    pub fn push(&mut self, sample: f32, shared: &Shared, mut out: impl FnMut(f32)) {
        let x = if sample.is_finite() { sample.clamp(-1.0, 1.0) } else { 0.0 };
        self.peak_in = self.peak_in.max(x.abs());
        // The first stage fades in over the lower half of the slider, so 0 % is truly untouched.
        let amount = (shared.strength.get() * 2.0).min(1.0);
        let x = x + (self.highpass.step(x) - x) * amount;

        let Self { knocks, model, pitch, input, filled, volume, peak_in, .. } = self;
        knocks.push(x, amount, |y| {
            input[*filled] = y;
            *filled += 1;
            if *filled < FRAME {
                return;
            }
            *filled = 0;
            model.set_attenuation_limit_smooth(limit_db(shared.strength.get()), std::time::Duration::from_millis(20));
            let mut clean = [0.0f32; FRAME];
            model.process(input, &mut clean);

            // Volume glides across the frame, otherwise moving the slider would click.
            let to = shared.volume.get();
            let speed = speed_for(shared.pitch.get());
            let mut peak_out = 0.0f32;
            for (i, y) in clean.iter().enumerate() {
                let v = *volume + (to - *volume) * (i + 1) as f32 / FRAME as f32;
                let y = soft_limit(pitch.step(*y, speed) * v);
                peak_out = peak_out.max(y.abs());
                out(y);
            }
            *volume = to;
            shared.level_in.set(peak_in.max(shared.level_in.get() * 0.93));
            shared.level_out.set(peak_out.max(shared.level_out.get() * 0.93));
            *peak_in = 0.0;
        });
    }
}

/// Leaves normal levels alone and rounds off anything that would clip.
fn soft_limit(x: f32) -> f32 {
    const KNEE: f32 = 0.85;
    let a = x.abs();
    if a <= KNEE {
        x
    } else {
        (KNEE + (1.0 - KNEE) * ((a - KNEE) / (1.0 - KNEE)).tanh()).copysign(x)
    }
}

/// Windowed-sinc sample rate converter whose speed can be nudged while running.
pub struct Resampler {
    taps: usize,
    table: Vec<f32>,
    /// Written twice, `taps` apart, so the newest `taps` samples are always contiguous.
    hist: Vec<f32>,
    head: usize,
    pos: f64,
    base_step: f64,
    step: f64,
}

const PHASES: usize = 256;

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        let ratio = from as f64 / to as f64;
        let taps = (32.0 * ratio.max(1.0)).ceil() as usize / 2 * 2;
        let cutoff = 0.94 * (1.0 / ratio).min(1.0);
        let half = taps as f64 / 2.0;
        let mut table = Vec::with_capacity((PHASES + 1) * taps);
        for p in 0..=PHASES {
            let center = half - 1.0 + p as f64 / PHASES as f64;
            let row: Vec<f64> = (0..taps)
                .map(|i| {
                    let x = i as f64 - center;
                    let px = std::f64::consts::PI * x * cutoff;
                    let sinc = if px.abs() < 1e-9 { 1.0 } else { px.sin() / px };
                    let w = (std::f64::consts::PI * x / (2.0 * half)).cos().max(0.0);
                    sinc * w * w
                })
                .collect();
            let sum: f64 = row.iter().sum();
            table.extend(row.iter().map(|v| (v / sum) as f32));
        }
        Self { taps, table, hist: vec![0.0; taps * 2], head: 0, pos: 0.0, base_step: ratio, step: ratio }
    }

    /// `trim` of 0.001 means "produce 0.1 % fewer samples".
    pub fn set_trim(&mut self, trim: f64) {
        self.step = self.base_step * (1.0 + trim);
    }

    pub fn push(&mut self, x: f32, mut out: impl FnMut(f32)) {
        self.hist[self.head] = x;
        self.hist[self.head + self.taps] = x;
        self.head = (self.head + 1) % self.taps;
        let window = &self.hist[self.head..self.head + self.taps];
        while self.pos < 1.0 {
            let p = self.pos * PHASES as f64;
            let row = p as usize;
            let f = (p - row as f64) as f32;
            let a = &self.table[row * self.taps..(row + 1) * self.taps];
            let b = &self.table[(row + 1) * self.taps..(row + 2) * self.taps];
            let mut y = 0.0;
            for i in 0..self.taps {
                y += window[i] * (a[i] + (b[i] - a[i]) * f);
            }
            out(y);
            self.pos += self.step;
        }
        self.pos -= 1.0;
    }
}

/// Numbers the two audio threads use to agree on how much sound to keep queued.
struct Queue {
    /// Least sound left after a read, over the last half second.
    lowest: AtomicUsize,
    /// Slack for late callbacks.
    reserve: AtomicUsize,
    biggest_write: AtomicUsize,
}

impl Queue {
    /// How much should be left at the lowest point. One whole block on top of the slack, because
    /// as the two clocks slide past each other a write can go from just before a read to just after.
    fn goal(&self) -> usize {
        self.reserve.load(Relaxed) + self.biggest_write.load(Relaxed)
    }
}

/// One destination for the cleaned sound: the virtual cable, or the user's headphones.
pub struct Tap {
    to_out: Resampler,
    tx: rtrb::Producer<f32>,
    q: std::sync::Arc<Queue>,
    rate: u32,
    made: usize,
}

/// Output side: hands queued sound to the output device.
pub struct Drain {
    rx: rtrb::Consumer<f32>,
    q: std::sync::Arc<Queue>,
    rate: u32,
    playing: bool,
    last: f32,
    lowest: usize,
    watched: usize,
    pub underruns: u32,
}

pub fn tap(rate: u32) -> (Tap, Drain) {
    let (tx, rx) = rtrb::RingBuffer::new(rate as usize); // room for one second
    let reserve = rate as usize / 250; // 4 ms
    let q = std::sync::Arc::new(Queue {
        lowest: AtomicUsize::new(reserve + rate as usize / 100),
        reserve: AtomicUsize::new(reserve),
        biggest_write: AtomicUsize::new(rate as usize / 100),
    });
    (
        Tap { to_out: Resampler::new(RATE, rate), tx, q: q.clone(), rate, made: 0 },
        Drain { rx, q, rate, playing: false, last: 0.0, lowest: usize::MAX, watched: 0, underruns: 0 },
    )
}

impl Tap {
    fn push(&mut self, y: f32) {
        let Self { to_out, tx, made, .. } = self;
        to_out.push(y, |z| {
            *made += 1;
            let _ = tx.push(z); // a full queue means the output stalled; dropping is right
        });
    }

    /// A USB mic and the output device never run at exactly the same speed. Without this the
    /// queue would slowly run dry or pile up, giving a click or growing delay every few minutes.
    /// Steering by the lowest point rather than the average copes with devices that deliver
    /// sound in uneven lumps.
    fn follow_clock(&mut self) {
        self.q.biggest_write.fetch_max(self.made.min(self.rate as usize / 10), Relaxed);
        self.made = 0;
        let over = self.q.lowest.load(Relaxed) as f64 - self.q.goal() as f64;
        self.to_out.set_trim((over / self.rate as f64 * 0.2).clamp(-0.004, 0.004));
    }
}

/// Which destination a new [`Tap`] replaces.
pub const MAIN: usize = 0;
pub const MONITOR: usize = 1;

/// Microphone side: denoises and queues. Runs inside the microphone's audio callback.
pub struct Feeder {
    to_48k: Option<Resampler>,
    suppressor: Suppressor,
    taps: [Option<Tap>; 2],
    changes: rtrb::Consumer<(usize, Option<Tap>)>,
}

/// Lets the window plug destinations in and out while the microphone keeps running.
pub type Plug = rtrb::Producer<(usize, Option<Tap>)>;

pub fn feeder(in_rate: u32, shared: &Shared) -> (Feeder, Plug) {
    let (plug, changes) = rtrb::RingBuffer::new(16);
    let to_48k = (in_rate != RATE).then(|| Resampler::new(in_rate, RATE));
    (Feeder { to_48k, suppressor: Suppressor::new(shared), taps: [None, None], changes }, plug)
}

impl Feeder {
    pub fn feed(&mut self, mono: impl Iterator<Item = f32>, shared: &Shared) {
        while let Ok((which, tap)) = self.changes.pop() {
            self.taps[which] = tap;
        }
        let Self { to_48k, suppressor, taps, .. } = self;
        let mut taken = 0usize;
        let mut clean = |x: f32| suppressor.push(x, shared, |y| taps.iter_mut().flatten().for_each(|t| t.push(y)));
        for x in mono {
            taken += 1;
            match to_48k {
                Some(r) => r.push(x, &mut clean),
                None => clean(x),
            }
        }
        if taken > 0 {
            self.taps.iter_mut().flatten().for_each(Tap::follow_clock);
        }
    }
}

impl Drain {
    /// Calls `write` exactly `frames` times.
    pub fn fill(&mut self, frames: usize, mut write: impl FnMut(f32)) {
        let goal = self.q.goal();
        let target = frames + goal;
        let ready = self.rx.slots();
        if !self.playing && ready >= target {
            self.playing = true;
            self.lowest = usize::MAX;
            self.watched = 0;
            self.q.lowest.store(goal, Relaxed);
        }
        if self.playing && ready > target + self.rate as usize / 10 {
            // Over 100 ms behind, e.g. after the PC woke up. Jump back to live.
            if let Ok(chunk) = self.rx.read_chunk(ready - target) {
                chunk.commit_all();
            }
        }
        for _ in 0..frames {
            if self.playing {
                match self.rx.pop() {
                    Ok(x) => self.last = x,
                    Err(_) => {
                        // Ran dry: fade out, then keep a little more in reserve from now on.
                        self.playing = false;
                        self.underruns += 1;
                        let more = self.q.reserve.load(Relaxed) + self.rate as usize / 200;
                        self.q.reserve.store(more.min(self.rate as usize / 25), Relaxed);
                    }
                }
            }
            if !self.playing {
                self.last *= 0.97;
            }
            write(self.last);
        }
        if self.playing {
            self.lowest = self.lowest.min(self.rx.slots());
            self.watched += frames;
            if self.watched >= self.rate as usize / 2 {
                self.q.lowest.store(self.lowest, Relaxed);
                self.lowest = usize::MAX;
                self.watched = 0;
            }
        }
    }

    pub fn queued(&self) -> usize {
        self.rx.slots()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, hz: f64, n: usize) -> Vec<f32> {
        (0..n).map(|i| (0.5 * (std::f64::consts::TAU * hz * i as f64 / rate as f64).sin()) as f32).collect()
    }

    /// Size of whatever is left after removing the best-fitting sine, relative to that sine, in dB.
    fn residue_db(x: &[f32], rate: u32, hz: f64) -> f64 {
        let (mut a, mut b) = (0.0, 0.0);
        let w = std::f64::consts::TAU * hz / rate as f64;
        for (i, &v) in x.iter().enumerate() {
            a += v as f64 * (w * i as f64).sin();
            b += v as f64 * (w * i as f64).cos();
        }
        let n = x.len() as f64;
        let (a, b) = (2.0 * a / n, 2.0 * b / n);
        let err: f64 = x
            .iter()
            .enumerate()
            .map(|(i, &v)| (v as f64 - a * (w * i as f64).sin() - b * (w * i as f64).cos()).powi(2))
            .sum::<f64>()
            / n;
        10.0 * (err / ((a * a + b * b) / 2.0)).log10()
    }

    #[test]
    fn resampler_is_clean_and_makes_the_right_count() {
        for (from, to) in [(44_100, 48_000), (48_000, 44_100), (48_000, 48_000), (16_000, 48_000), (96_000, 48_000), (192_000, 48_000), (48_000, 96_000), (8_000, 48_000)] {
            let mut r = Resampler::new(from, to);
            let mut out = Vec::new();
            for x in sine(from, 1000.0, from as usize) {
                r.push(x, |y| out.push(y));
            }
            assert!((out.len() as i64 - to as i64).abs() <= 7, "{from}->{to}: {}", out.len());
            let body = &out[to as usize / 10..to as usize / 10 + to as usize / 2];
            let db = residue_db(body, to, 1000.0);
            assert!(db < -60.0, "{from}->{to}: {db}");
        }
    }

    #[test]
    fn slider_at_zero_leaves_the_sound_alone() {
        let shared = Shared::default();
        shared.strength.set(0.0);
        let mut s = Suppressor::new(&shared);
        let mut seed = 1u32;
        let x: Vec<f32> = (0..48_000)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 16) as f32 / 65_536.0 - 0.5
            })
            .collect();
        let mut y = Vec::new();
        x.iter().for_each(|&v| s.push(v, &shared, |o| y.push(o)));
        for i in DELAY + 2000..y.len() {
            assert!((y[i] - x[i - DELAY]).abs() < 1e-3, "sample {i}: {} vs {}", y[i], x[i - DELAY]);
        }
    }

    #[test]
    fn queue_survives_clock_drift_and_uneven_callbacks() {
        for (in_rate, out_rate, ppm, in_cb, out_cb) in [
            (48_000u32, 48_000u32, 300.0, 480usize, 480usize),
            (48_000, 44_100, -300.0, 480, 441),
            (44_100, 48_000, 200.0, 441, 1056),
            (16_000, 48_000, -200.0, 160, 480),
            (48_000, 48_000, 0.0, 128, 1024),
        ] {
            let shared = Shared::default();
            shared.strength.set(0.0);
            let (mut feed, mut plug) = feeder(in_rate, &shared);
            let (t, mut drain) = tap(out_rate);
            plug.push((MAIN, Some(t))).ok().unwrap();
            let seconds = 400.0;
            let in_dt = in_cb as f64 / (in_rate as f64 * (1.0 + ppm * 1e-6));
            let out_dt = out_cb as f64 / out_rate as f64;
            let (mut ti, mut to, mut late) = (0.0, 0.003, 0u32);
            let mut worst = 0;
            while to < seconds {
                if ti <= to {
                    // Real drivers sometimes split a block, so do the same here.
                    let cut = (ti * 7919.0) as usize % in_cb;
                    feed.feed((0..cut).map(|_| 0.0), &shared);
                    feed.feed((cut..in_cb).map(|_| 0.0), &shared);
                    ti += in_dt;
                } else {
                    let before = drain.underruns;
                    if to > 1.0 {
                        worst = worst.max(drain.queued());
                    }
                    drain.fill(out_cb, |_| ());
                    if to > 1.0 {
                        late += drain.underruns - before;
                    }
                    to += out_dt;
                }
            }
            let ms = worst as f64 * 1000.0 / out_rate as f64;
            eprintln!("{in_rate}->{out_rate} {ppm} ppm: worst queue {ms:.1} ms, underruns after 1 s: {late}");
            assert_eq!(late, 0);
            assert!(ms < 75.0);
        }
    }

    #[test]
    fn output_never_clips_and_survives_bad_input() {
        let shared = Shared::default();
        shared.strength.set(0.0);
        shared.volume.set(4.0);
        let mut s = Suppressor::new(&shared);
        for i in 0..48_000 {
            let x = if i % 1000 == 0 { f32::NAN } else { (i as f32 * 0.05).sin() * 3.0 };
            s.push(x, &shared, |y| assert!(y.is_finite() && y.abs() <= 1.0));
        }
    }
}
