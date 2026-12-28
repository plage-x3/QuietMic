//! Light pitch shifting. The voice's whole character moves with the note, so low settings sound
//! bigger and high settings a bit chipmunky.
//!
//! The voice is played back slightly slower or faster from a short buffer. Whenever playback has
//! drifted too far, it hops by a whole number of voice cycles and crossfades, so the hop is not
//! heard. Costs about 10 ms of delay on average, and nothing at all at the neutral setting.

/// Most the slider can do, in semitones each way.
pub const RANGE: f32 = 5.0;

const SIZE: usize = 4096; // power of two
const TAPS: usize = 16;
const PHASES: usize = 256;
/// Crossfade length, 8 ms.
const FADE: usize = 384;
/// Shortest and longest hop: one cycle of a 370 Hz voice, up to a 65 Hz one.
const HOP_MIN: usize = 130;
const HOP_MAX: usize = 740;
/// Sound compared on each side when looking for the best hop.
const MATCH_BACK: usize = 480;
const MATCH_AHEAD: usize = 160;
/// Delay kept in hand, so a crossfade never catches up with the live end.
const NEAR: f32 = 190.0;

pub struct Pitch {
    buf: Box<[f32; SIZE]>,
    now: usize,
    table: Vec<[f32; TAPS]>,
    /// Playback position, as a distance behind the newest sample.
    delay: f32,
    /// While hopping: where playback came from, samples left, and how alike the two sides are.
    old: Option<(f32, usize, f32)>,
    speed: f32,
    /// 0 = straight through, 1 = shifted.
    mix: f32,
}

impl Default for Pitch {
    fn default() -> Self {
        Self::new()
    }
}

/// Slider position (0 to 100, 50 neutral) to playback speed.
pub fn speed_for(slider: f32) -> f32 {
    2f32.powf((slider - 50.0) / 50.0 * RANGE / 12.0)
}

impl Pitch {
    pub fn new() -> Self {
        let table = (0..=PHASES)
            .map(|p| {
                let center = (TAPS / 2 - 1) as f64 + p as f64 / PHASES as f64;
                let row: [f64; TAPS] = std::array::from_fn(|i| {
                    let x = i as f64 - center;
                    let px = std::f64::consts::PI * x * 0.9;
                    let w = (std::f64::consts::PI * x / TAPS as f64).cos().max(0.0);
                    w * w * if px.abs() < 1e-9 { 1.0 } else { px.sin() / px }
                });
                let sum: f64 = row.iter().sum();
                row.map(|v| (v / sum) as f32)
            })
            .collect();
        Self { buf: Box::new([0.0; SIZE]), now: 0, table, delay: NEAR + 300.0, old: None, speed: 1.0, mix: 0.0 }
    }

    /// One sample in, one sample out. A `target` speed of exactly 1 passes sound straight through.
    pub fn step(&mut self, x: f32, target: f32) -> f32 {
        self.now = (self.now + 1) % SIZE;
        self.buf[self.now] = x;

        let shifting = target != 1.0;
        if !shifting && self.mix == 0.0 {
            return x;
        }
        if self.mix == 0.0 {
            self.speed = target;
            self.delay = NEAR + 300.0;
            self.old = None;
        }
        self.mix = if shifting { (self.mix + 0.001).min(1.0) } else { (self.mix - 0.001).max(0.0) };
        self.speed += (target - self.speed) * 0.0007; // dragging the slider glides

        let drift = 1.0 - self.speed;
        self.delay += drift;
        let mut y = self.read(self.delay);
        if let Some((from, left, alike)) = self.old {
            let from = from + drift;
            let t = left as f32 / FADE as f32;
            let (a, b) = (t, 1.0 - t);
            // Keeps loudness steady whether the two sides match or not.
            let level = (a * a + b * b + 2.0 * a * b * alike).max(0.25).sqrt();
            y = (self.read(from) * a + y * b) / level;
            self.old = (left > 1).then_some((from, left - 1, alike));
        } else if self.speed > 1.0 && self.delay < NEAR {
            self.hop(1.0);
        } else if self.speed < 1.0 && self.delay > NEAR + HOP_MAX as f32 + 2.0 {
            self.hop(-1.0);
        }
        x + (y - x) * self.mix
    }

    fn read(&self, delay: f32) -> f32 {
        let whole = delay.floor();
        // Reading between samples: `ahead` of the older one towards the newer one.
        let ahead = 1.0 - (delay - whole);
        let p = ahead * PHASES as f32;
        let row = (p as usize).min(PHASES - 1);
        let f = p - row as f32;
        let (a, b) = (&self.table[row], &self.table[row + 1]);
        let start = self.now + SIZE * 2 - whole as usize - 1 - (TAPS / 2 - 1);
        (0..TAPS).map(|i| self.buf[(start + i) % SIZE] * (a[i] + (b[i] - a[i]) * f)).sum()
    }

    /// Moves playback by whichever distance makes the sound line up best with itself.
    fn hop(&mut self, direction: f32) {
        const SPAN: usize = MATCH_BACK + MATCH_AHEAD;
        let first = |delay: usize| self.now + SIZE * 2 - delay - MATCH_BACK;
        let here = self.delay.round() as usize;
        let mut a = [0.0f32; SPAN];
        a.iter_mut().enumerate().for_each(|(i, v)| *v = self.buf[(first(here) + i) % SIZE]);
        // Lay the other side out flat once, so the search below is a plain loop.
        let mut wide = [0.0f32; SPAN + HOP_MAX + 1];
        let far = if direction > 0.0 { here + HOP_MAX } else { here };
        wide.iter_mut().enumerate().for_each(|(i, v)| *v = self.buf[(first(far) + i) % SIZE]);
        let offset = |hop: usize| if direction > 0.0 { HOP_MAX - hop } else { hop };

        let energy: f32 = a.iter().map(|v| v * v).sum::<f32>() + 1e-9;
        let alike = |hop: usize| {
            let b = &wide[offset(hop)..offset(hop) + SPAN];
            let (mut dot, mut own) = ([0.0f32; 8], [0.0f32; 8]);
            for (x, y) in a.chunks_exact(8).zip(b.chunks_exact(8)) {
                for k in 0..8 {
                    dot[k] += x[k] * y[k];
                    own[k] += y[k] * y[k];
                }
            }
            dot.iter().sum::<f32>() / (energy * (own.iter().sum::<f32>() + 1e-9)).sqrt()
        };
        let (mut best, mut score) = (HOP_MIN, f32::MIN);
        for hop in HOP_MIN..=HOP_MAX {
            // On a near tie take the longer hop, so there are fewer of them.
            let s = alike(hop) + 0.03 * hop as f32 / HOP_MAX as f32;
            if s > score {
                (best, score) = (hop, s);
            }
        }
        // The true cycle rarely lands on a whole sample.
        let mut exact = best as f32;
        let middle = alike(best);
        if best > HOP_MIN && best < HOP_MAX {
            let (l, r) = (alike(best - 1), alike(best + 1));
            let bend = l - 2.0 * middle + r;
            if bend < -1e-9 {
                exact += (0.5 * (l - r) / bend).clamp(-0.5, 0.5);
            }
        }
        self.old = Some((self.delay, FADE, middle.clamp(-0.5, 1.0)));
        self.delay += direction * exact;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voice(hz: f32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| {
                let p = (hz as f64 * i as f64 / 48_000.0).fract() as f32 * std::f32::consts::TAU;
                (1..20).map(|h| (p * h as f32).sin() / h as f32).sum::<f32>() * 0.2
            })
            .collect()
    }

    #[test]
    fn neutral_is_untouched() {
        assert_eq!(speed_for(50.0), 1.0);
        let mut p = Pitch::new();
        for x in voice(130.0, 48_000) {
            assert_eq!(p.step(x, speed_for(50.0)), x);
        }
        // ...and goes back to untouched after being used.
        let v = voice(130.0, 48_000);
        v.iter().for_each(|&x| _ = p.step(x, 1.3));
        v.iter().take(5000).for_each(|&x| _ = p.step(x, 1.0));
        assert!(v.iter().all(|&x| p.step(x, 1.0) == x));
    }

    /// Fits all harmonics of `hz` and returns what is left over, in dB below the signal.
    fn cleanliness(x: &[f32], hz: f64) -> f64 {
        let n = x.len() as f64;
        let mut rest: Vec<f64> = x.iter().map(|&v| v as f64).collect();
        let total: f64 = rest.iter().map(|v| v * v).sum();
        for h in 1..20 {
            let w = std::f64::consts::TAU * hz * h as f64 / 48_000.0;
            let (mut a, mut b) = (0.0, 0.0);
            for (i, v) in rest.iter().enumerate() {
                a += v * (w * i as f64).sin();
                b += v * (w * i as f64).cos();
            }
            let (a, b) = (2.0 * a / n, 2.0 * b / n);
            rest.iter_mut().enumerate().for_each(|(i, v)| *v -= a * (w * i as f64).sin() + b * (w * i as f64).cos());
        }
        10.0 * (total / rest.iter().map(|v| v * v).sum::<f64>()).log10()
    }

    #[test]
    fn pitch_lands_where_it_should_and_stays_clean() {
        for hz in [85.0, 130.0, 210.0, 300.0] {
            for slider in [0.0, 25.0, 45.0, 55.0, 75.0, 100.0] {
                let mut p = Pitch::new();
                let speed = speed_for(slider);
                let out: Vec<f32> = voice(hz, 96_000).into_iter().map(|x| p.step(x, speed)).collect();
                let part = &out[40_000..40_000 + 9600];
                let want = hz as f64 * speed as f64;
                let (mut best, mut at) = (f64::MIN, 0.0);
                for k in -40..=40 {
                    let f = want * (1.0 + k as f64 * 0.0005);
                    let c = cleanliness(part, f);
                    if c > best {
                        (best, at) = (c, f);
                    }
                }
                let cents = 1200.0 * (at / want).log2();
                eprintln!("{hz} Hz at {slider}: {at:.1} Hz ({cents:+.1} cents), {best:.0} dB clean");
                assert!(cents.abs() < 8.0 && best > 20.0);
            }
        }
    }

    #[test]
    fn survives_noise_silence_and_slider_wiggling() {
        let mut p = Pitch::new();
        let mut seed = 1u32;
        for i in 0..480_000u32 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let x = if i % 96_000 < 48_000 { (seed >> 16) as f32 / 65_536.0 - 0.5 } else { 0.0 };
            let slider = ((i / 3000) % 101) as f32;
            let y = p.step(x, speed_for(slider));
            assert!(y.is_finite() && y.abs() < 2.0, "{y}");
            assert!(p.delay > 8.0 && p.delay < 1500.0, "delay {}", p.delay);
            if let Some((from, ..)) = p.old {
                assert!(from > 8.0 && from < 1500.0, "old {from}");
            }
        }
    }
}
