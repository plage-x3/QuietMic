# Quiet Mic

Live noise suppression for your microphone, written in Rust.

## Setup

1. Install the free VB-CABLE from vb-audio.com/Cable and restart. Windows apps can't create a
   microphone without a driver, and this is the usual free one.
2. Get `QuietMic.exe`: double-click `build.bat` (needs Rust from rustup.rs).
3. Open Quiet Mic, pick your microphone, and leave "Send clean sound to" on CABLE Input.
4. In Discord or your game, choose **CABLE Output** as the microphone. Turn off Discord's own
   noise suppression so the two don't fight.

If installing VB-CABLE made it your default speakers, set them back in Windows sound settings.

## Controls

- **Noise suppression**: 0% leaves the sound untouched, 100% removes as much as it can.
- **Hear myself**: plays the cleaned sound in your headphones, about a tenth of a second late.
- **Volume**: up to 300%, with protection against clipping.
- **Pitch**: 50 is your normal voice, 0 is deeper, 100 is a bit chipmunky. Double-click to go
  back to 50. The ends are 5 semitones each way; change `RANGE` in `src/pitch.rs` for more or less.

To update, close the app, unzip the new version over the old folder and run `build.bat` again.
Your settings are kept.

Keep it open while you play. Minimizing is fine.

## How it works

microphone -> 80 Hz rumble cut -> knock and click remover -> DeepFilterNet3 -> pitch -> CABLE Input

| File | Job |
|---|---|
| `src/knocks.rs` | Desk taps, mouse and key clicks, stand bumps |
| `src/dsp.rs` | Speech model, resampling, clock matching |
| `src/pitch.rs` | Pitch slider |
| `src/engine.rs` | Devices and streams |
| `src/main.rs` | The window |

`cargo test --release` runs the tests. `cargo run --release --example clean_wav -- in.wav out.wav`
cleans a 48 kHz mono 16-bit recording.

DeepFilterNet3 is by Hendrik Schroeter and contributors, used through the `dfn3_rs` crate
(MIT or Apache-2.0).
