//! A plain "key=value" text file in the user's config folder.

use std::{fs, path::PathBuf};

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    pub input: String,
    pub output: String,
    /// Headphones for "Hear myself". Whether it is on is not saved, so it never starts by surprise.
    pub monitor: String,
    pub on: bool,
    pub strength: f32,
    pub pitch: f32,
    pub volume: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self { input: String::new(), output: String::new(), monitor: String::new(), on: true, strength: 1.0, pitch: 50.0, volume: 1.0 }
    }
}

pub fn folder() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?)
    } else {
        PathBuf::from(std::env::var_os("HOME")?).join(".config")
    };
    let dir = base.join("QuietMic");
    fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

impl Settings {
    pub fn load() -> Self {
        folder().and_then(|d| fs::read_to_string(d.join("settings.txt")).ok()).map_or_else(Self::default, |t| Self::parse(&t))
    }

    pub fn save(&self) {
        if let Some(d) = folder() {
            let _ = fs::write(d.join("settings.txt"), self.to_text());
        }
    }

    fn parse(text: &str) -> Self {
        let mut s = Self::default();
        let num = |v: &str, lo: f32, hi: f32, old: f32| v.parse::<f32>().ok().filter(|x| x.is_finite()).map_or(old, |x| x.clamp(lo, hi));
        for (k, v) in text.lines().filter_map(|l| l.split_once('=')) {
            match k {
                "input" => s.input = v.into(),
                "output" => s.output = v.into(),
                "monitor" => s.monitor = v.into(),
                "on" => s.on = v == "true",
                "strength" => s.strength = num(v, 0.0, 1.0, s.strength),
                "pitch" => s.pitch = num(v, 0.0, 100.0, s.pitch),
                "volume" => s.volume = num(v, 0.0, 4.0, s.volume),
                _ => {}
            }
        }
        s
    }

    fn to_text(&self) -> String {
        format!(
            "input={}\noutput={}\nmonitor={}\non={}\nstrength={}\npitch={}\nvolume={}\n",
            self.input, self.output, self.monitor, self.on, self.strength, self.pitch, self.volume
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_junk() {
        let s = Settings { input: "wasapi:{0.0.1}=x".into(), strength: 0.7, pitch: 62.0, on: false, ..Default::default() };
        assert_eq!(Settings::parse(&s.to_text()), s);
        assert_eq!(Settings::parse("strength=NaN\nvolume=999\nnonsense"), Settings { volume: 4.0, ..Default::default() });
    }
}
