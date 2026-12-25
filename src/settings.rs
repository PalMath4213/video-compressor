//! The choices remembered from one start to the next.

use std::path::PathBuf;
use std::{env, fs, io};

use serde::{Deserialize, Serialize};

use crate::engine::{Codec, Goal, Options};

pub const WHATSAPP_MB: f64 = 64.0;

pub type Choices<T, const N: usize> = [(&'static str, T); N];

pub const DISCORD_LIMITS: Choices<u32, 3> = [
    ("20 MB (free)", 20),
    ("50 MB (Nitro Basic)", 50),
    ("500 MB (Nitro)", 500),
];
pub const BY_SIZE: Choices<bool, 2> = [
    ("Choose the quality", false),
    ("Choose the maximum size", true),
];
pub const QUALITIES: Choices<u32, 5> = [
    ("Very high", 18),
    ("High", 22),
    ("Medium", 26),
    ("Low", 30),
    ("Lowest", 35),
];
pub const SPEEDS: Choices<Speed, 3> = [
    ("Fast", Speed::Fast),
    ("Normal", Speed::Normal),
    ("Slow, compresses better", Speed::Slow),
];
pub const RESOLUTIONS: Choices<Option<u32>, 6> = [
    ("Same as original", None),
    ("1440p", Some(1440)),
    ("1080p", Some(1080)),
    ("720p", Some(720)),
    ("480p", Some(480)),
    ("360p", Some(360)),
];
pub const FRAME_RATES: Choices<Option<u32>, 4> = [
    ("Same as original", None),
    ("60 fps", Some(60)),
    ("30 fps", Some(30)),
    ("24 fps", Some(24)),
];
pub const AUDIO: Choices<Option<u32>, 6> = [
    ("Automatic", None),
    ("192 kbps", Some(192)),
    ("128 kbps", Some(128)),
    ("96 kbps", Some(96)),
    ("64 kbps", Some(64)),
    ("No audio", Some(0)),
];
pub const FORMATS: Choices<Format, 3> = [
    (".mp4", Format::Mp4),
    (".mkv", Format::Mkv),
    (".mov", Format::Mov),
];
pub const CODECS: Choices<bool, 2> = [("H.264 (compatible)", false), ("H.265 (smaller)", true)];
pub const DEVICES: Choices<bool, 2> = [("Processor", false), ("Graphics card", true)];

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Preset {
    Discord,
    WhatsApp,
    Custom,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Speed {
    Fast,
    Normal,
    Slow,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Format {
    Mp4,
    Mkv,
    Mov,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mkv => "mkv",
            Self::Mov => "mov",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub preset: Preset,
    pub discord_mb: u32,
    pub by_size: bool,
    pub quality: u32,
    pub max_mb: f64,
    pub speed: Speed,
    pub resolution: Option<u32>,
    pub frame_rate: Option<u32>,
    pub audio_kbps: Option<u32>,
    pub format: Format,
    pub h265: bool,
    pub gpu: bool,
    /// Where to save. None = next to the original.
    pub folder: Option<PathBuf>,
    /// Where the last videos were chosen.
    pub last_folder: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            preset: Preset::Discord,
            discord_mb: 20,
            by_size: false,
            quality: 26,
            max_mb: 25.0,
            speed: Speed::Normal,
            resolution: None,
            frame_rate: None,
            audio_kbps: None,
            format: Format::Mp4,
            h265: false,
            gpu: false,
            folder: None,
            last_folder: None,
        }
    }
}

/// Replaces a value that is not among the choices, for example from another version of the app.
fn repair<T: PartialEq + Copy>(value: &mut T, choices: &[(&str, T)], default: T) {
    if !choices.iter().any(|(_, v)| v == value) {
        *value = default;
    }
}

impl Settings {
    fn file() -> Option<PathBuf> {
        let folder = if cfg!(windows) {
            PathBuf::from(env::var_os("APPDATA")?)
        } else {
            env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| Some(PathBuf::from(env::var_os("HOME")?).join(".config")))?
        };
        Some(folder.join("video-compressor").join("settings.json"))
    }

    pub fn load() -> Self {
        let text = Self::file()
            .and_then(|f| fs::read_to_string(f).ok())
            .unwrap_or_default();
        Self::parse(&text)
    }

    fn parse(text: &str) -> Self {
        let mut s: Self = serde_json::from_str(text).unwrap_or_default();
        let default = Self::default();
        repair(&mut s.discord_mb, &DISCORD_LIMITS, default.discord_mb);
        repair(&mut s.quality, &QUALITIES, default.quality);
        repair(&mut s.resolution, &RESOLUTIONS, default.resolution);
        repair(&mut s.frame_rate, &FRAME_RATES, default.frame_rate);
        repair(&mut s.audio_kbps, &AUDIO, default.audio_kbps);
        s.max_mb = s.max_mb.clamp(1.0, 100_000.0);
        s.folder = s.folder.filter(|f| f.is_dir());
        s.last_folder = s.last_folder.filter(|f| f.is_dir());
        s
    }

    pub fn save(&self) -> io::Result<()> {
        let Some(file) = Self::file() else {
            return Ok(());
        };
        fs::create_dir_all(file.parent().unwrap())?;
        fs::write(file, serde_json::to_string_pretty(self)?)
    }

    /// What the compression engine must do. `gpu` says whether a usable card is there.
    pub fn options(&self, gpu: bool) -> Options {
        let codec = if self.h265 { Codec::H265 } else { Codec::H264 };
        // At the same number, H.265 is about 3 points less compressed than H.264
        let crf = self.quality + if self.h265 { 3 } else { 0 };
        let goal = match self.preset {
            Preset::Discord => Goal::MaxMb(self.discord_mb.into()),
            Preset::WhatsApp => Goal::MaxMb(WHATSAPP_MB),
            Preset::Custom if self.by_size => Goal::MaxMb(self.max_mb),
            Preset::Custom => Goal::Crf(crf),
        };
        let mut options = Options::new(codec, goal);
        options.gpu = self.gpu && gpu;
        if self.preset == Preset::Custom {
            options.max_side = self.resolution;
            options.max_fps = self.frame_rate;
            options.audio_kbps = self.audio_kbps;
            options.speed = match self.speed {
                Speed::Fast => "veryfast",
                Speed::Normal => "medium",
                Speed::Slow => "slow",
            };
        }
        options
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets() {
        let mut s = Settings {
            resolution: Some(480),
            speed: Speed::Slow,
            ..Default::default()
        };
        let discord = s.options(false);
        assert!(matches!(discord.goal, Goal::MaxMb(20.0)));
        assert_eq!((discord.max_side, discord.speed), (None, "medium"));
        s.preset = Preset::WhatsApp;
        assert!(matches!(s.options(false).goal, Goal::MaxMb(64.0)));
        s.preset = Preset::Custom;
        s.h265 = true;
        s.gpu = true;
        let custom = s.options(false);
        assert!(matches!(custom.goal, Goal::Crf(29)));
        assert_eq!(
            (custom.max_side, custom.speed, custom.gpu),
            (Some(480), "slow", false)
        );
        s.by_size = true;
        assert!(matches!(s.options(true).goal, Goal::MaxMb(25.0)));
        assert!(s.options(true).gpu);
    }

    #[test]
    fn unreadable_settings() {
        assert_eq!(Settings::parse(""), Settings::default());
        assert_eq!(
            Settings::parse(r#"{"preset": "Telegram"}"#),
            Settings::default()
        );
        let odd = r#"{"quality": 7, "max_mb": -3, "h265": true, "folder": "/does/not/exist"}"#;
        let expected = Settings {
            max_mb: 1.0,
            h265: true,
            ..Settings::default()
        };
        assert_eq!(Settings::parse(odd), expected);
        let text = serde_json::to_string(&expected).unwrap();
        assert_eq!(Settings::parse(&text), expected);
    }
}
