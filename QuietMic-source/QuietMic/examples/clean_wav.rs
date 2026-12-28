//! cargo run --release --example clean_wav -- in.wav out.wav [strength 0-1] [pitch 0-100]
//! Cleans a 48 kHz mono 16-bit WAV with exactly the code the live app uses.

use quietmic::dsp::{Shared, Suppressor, DELAY, FRAME};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let wav = std::fs::read(&a[0]).unwrap();
    let at = wav.windows(4).position(|w| w == b"data").expect("no data chunk") + 8;
    let shared = Shared::default();
    if let Some(s) = a.get(2) {
        shared.strength.set(s.parse().unwrap());
    }
    if let Some(p) = a.get(3) {
        shared.pitch.set(p.parse().unwrap());
    }
    let mut s = Suppressor::new(&shared);
    let mut out = Vec::new();
    let pcm: Vec<f32> = wav[at..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect();
    let start = std::time::Instant::now();
    for &x in pcm.iter().chain([0.0; DELAY + FRAME * 2].iter()) {
        s.push(x, &shared, |y| out.push(y));
    }
    let took = start.elapsed().as_secs_f64();
    let secs = pcm.len() as f64 / 48_000.0;
    eprintln!("{secs:.1} s of audio in {took:.3} s = {:.2} % of one core", took / secs * 100.0);
    // Skip the processing delay so input and output line up.
    let body: Vec<u8> = out[DELAY..DELAY + pcm.len()].iter().flat_map(|y| ((y * 32767.0) as i16).to_le_bytes()).collect();
    let mut f = Vec::new();
    f.extend(b"RIFF");
    f.extend((36 + body.len() as u32).to_le_bytes());
    f.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    f.extend(48_000u32.to_le_bytes());
    f.extend(96_000u32.to_le_bytes());
    f.extend(b"\x02\0\x10\0data");
    f.extend((body.len() as u32).to_le_bytes());
    f.extend(body);
    std::fs::write(&a[1], f).unwrap();
}
