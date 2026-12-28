//! Finds audio devices and runs the live microphone -> clean -> output connection.

use crate::dsp::{feeder, tap, Drain, Feeder, Plug, Shared, MAIN, MONITOR};
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    Data, Device, ErrorKind, FromSample, Sample, SampleFormat, SizedSample, Stream,
};
use std::sync::{Arc, Mutex};

pub struct Found {
    pub name: String,
    pub id: String,
    device: Device,
}

#[derive(Default)]
pub struct Devices {
    pub inputs: Vec<Found>,
    pub outputs: Vec<Found>,
}

/// Names used by the common virtual audio cables.
pub fn is_virtual(name: &str) -> bool {
    let n = name.to_lowercase();
    ["vb-audio", "cable input", "cable output", "voicemeeter", "virtual cable", "virtual audio"].iter().any(|v| n.contains(v))
}

impl Devices {
    pub fn scan() -> Self {
        let host = cpal::default_host();
        let list = |it: Vec<Device>| -> Vec<Found> {
            it.into_iter()
                .filter_map(|device| {
                    let name = device.description().ok()?.name().to_string();
                    let id = device.id().ok()?.to_string();
                    Some(Found { name, id, device })
                })
                .collect()
        };
        Self {
            inputs: list(host.input_devices().map(Iterator::collect).unwrap_or_default()),
            outputs: list(host.output_devices().map(Iterator::collect).unwrap_or_default()),
        }
    }

    /// Windows' default mic, unless that is the virtual cable itself.
    pub fn best_input(&self) -> Option<&Found> {
        let default = cpal::default_host().default_input_device().and_then(|d| d.id().ok()).map(|i| i.to_string());
        self.inputs
            .iter()
            .find(|d| Some(&d.id) == default.as_ref() && !is_virtual(&d.name))
            .or_else(|| self.inputs.iter().find(|d| !is_virtual(&d.name)))
    }

    /// Only ever a virtual cable: picking speakers by default would cause feedback.
    pub fn best_output(&self) -> Option<&Found> {
        self.outputs
            .iter()
            .find(|d| d.name.to_lowercase().contains("cable input"))
            .or_else(|| self.outputs.iter().find(|d| is_virtual(&d.name)))
    }

    /// Where "Hear myself" plays: whatever the PC normally plays sound through.
    pub fn best_monitor(&self) -> Option<&Found> {
        let default = cpal::default_host().default_output_device().and_then(|d| d.id().ok()).map(|i| i.to_string());
        self.outputs
            .iter()
            .find(|d| Some(&d.id) == default.as_ref() && !is_virtual(&d.name))
            .or_else(|| self.outputs.iter().find(|d| !is_virtual(&d.name)))
    }
}

type Failure = Arc<Mutex<Option<String>>>;

pub struct Engine {
    // Dropped first, so the microphone stops before the things it feeds.
    _input: Stream,
    plug: Plug,
    outputs: [Option<(Stream, Failure)>; 2],
    failure: Failure,
}

fn stream_config(cfg: &cpal::SupportedStreamConfig) -> cpal::StreamConfig {
    let mut c = cfg.config();
    // Windows already hands out 10 ms blocks. PulseAudio's default is up to two seconds.
    if cfg!(target_os = "linux") {
        c.buffer_size = cpal::BufferSize::Fixed(cfg.sample_rate() / 100);
    }
    c
}

fn explain(what: &str, name: &str, e: cpal::Error) -> String {
    match e.kind() {
        ErrorKind::PermissionDenied => format!(
            "Windows is blocking {what} \"{name}\". Turn on Settings > Privacy & security > Microphone > Let desktop apps access your microphone."
        ),
        ErrorKind::DeviceBusy => format!("Another app has taken over {what} \"{name}\". Close it and this will reconnect."),
        _ => format!("Couldn't open {what} \"{name}\": {e}"),
    }
}

fn on_error(what: &'static str, failure: &Failure) -> impl FnMut(cpal::Error) + Send + 'static {
    let failure = failure.clone();
    move |e| match e.kind() {
        // The stream carries on after these.
        ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged => {}
        _ => *failure.lock().unwrap() = Some(format!("Lost {what}. Reconnecting... ({e})")),
    }
}

impl Engine {
    /// Opens the microphone. Nothing is heard until an output is connected.
    pub fn start(input: &Found, shared: Arc<Shared>) -> Result<Self, String> {
        let err = |e| explain("the microphone", &input.name, e);
        let cfg = input.device.default_input_config().map_err(err)?;
        let (mut feeder, plug) = feeder(cfg.sample_rate(), &shared);
        let failure = Failure::default();
        let ch = cfg.channels().max(1) as usize;
        let stream = input
            .device
            .build_input_stream_raw(
                stream_config(&cfg),
                cfg.sample_format(),
                move |data: &Data, _: &_| read_mono(data, ch, &mut feeder, &shared),
                on_error("the microphone", &failure),
                None,
            )
            .map_err(err)?;
        stream.play().map_err(err)?;
        Ok(Self { _input: stream, plug, outputs: [None, None], failure })
    }

    /// Sends the cleaned sound to the virtual cable (or any device), or stops doing so.
    pub fn set_output(&mut self, to: Option<&Found>) -> Result<(), String> {
        self.connect(MAIN, "the output", to)
    }

    /// Plays the cleaned sound to the user as well, without interrupting the main output.
    pub fn set_monitor(&mut self, to: Option<&Found>) -> Result<(), String> {
        self.connect(MONITOR, "your headphones", to)
    }

    fn connect(&mut self, which: usize, what: &'static str, to: Option<&Found>) -> Result<(), String> {
        self.outputs[which] = None;
        let _ = self.plug.push((which, None));
        let Some(dev) = to else { return Ok(()) };
        // cpal's PulseAudio connection can only feed one device, so use a fresh one. Not a Windows issue.
        let fresh = if cfg!(target_os = "linux") { Devices::scan().outputs } else { Vec::new() };
        let dev = fresh.iter().find(|d| d.id == dev.id).unwrap_or(dev);
        let err = |e| explain(what, &dev.name, e);
        let cfg = dev.device.default_output_config().map_err(err)?;
        let (tap, mut drain) = tap(cfg.sample_rate());
        let failure = Failure::default();
        let ch = cfg.channels().max(1) as usize;
        let stream = dev
            .device
            .build_output_stream_raw(
                stream_config(&cfg),
                cfg.sample_format(),
                move |data: &mut Data, _: &_| write_all(data, ch, &mut drain),
                on_error(what, &failure),
                None,
            )
            .map_err(err)?;
        stream.play().map_err(err)?;
        let _ = self.plug.push((which, Some(tap)));
        self.outputs[which] = Some((stream, failure));
        Ok(())
    }

    /// Set once a device has gone away, e.g. unplugged.
    pub fn failure(&self) -> Option<String> {
        let read = |f: &Failure| f.lock().unwrap().clone();
        read(&self.failure).or_else(|| self.outputs.iter().flatten().find_map(|(_, f)| read(f)))
    }
}

macro_rules! by_format {
    ($fmt:expr, $f:ident($($a:expr),*)) => {
        match $fmt {
            SampleFormat::F32 => $f::<f32>($($a),*),
            SampleFormat::I16 => $f::<i16>($($a),*),
            SampleFormat::I24 => $f::<cpal::I24>($($a),*),
            SampleFormat::I32 => $f::<i32>($($a),*),
            SampleFormat::U8 => $f::<u8>($($a),*),
            SampleFormat::U16 => $f::<u16>($($a),*),
            SampleFormat::F64 => $f::<f64>($($a),*),
            _ => {}
        }
    };
}

fn read_mono(data: &Data, ch: usize, feeder: &mut Feeder, shared: &Shared) {
    fn go<T: SizedSample>(data: &Data, ch: usize, feeder: &mut Feeder, shared: &Shared)
    where
        f32: FromSample<T>,
    {
        if let Some(s) = data.as_slice::<T>() {
            let scale = 1.0 / ch as f32;
            feeder.feed(s.chunks_exact(ch).map(|f| f.iter().map(|&x| f32::from_sample(x)).sum::<f32>() * scale), shared);
        }
    }
    by_format!(data.sample_format(), go(data, ch, feeder, shared))
}

fn write_all(data: &mut Data, ch: usize, drain: &mut Drain) {
    fn go<T: SizedSample + FromSample<f32>>(data: &mut Data, ch: usize, drain: &mut Drain) {
        if let Some(s) = data.as_slice_mut::<T>() {
            let frames = s.len() / ch;
            let mut it = s.chunks_exact_mut(ch);
            drain.fill(frames, |y| {
                if let Some(f) = it.next() {
                    f.fill(T::from_sample(y));
                }
            });
        }
    }
    by_format!(data.sample_format(), go(data, ch, drain))
}
