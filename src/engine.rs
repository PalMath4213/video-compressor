//! The part that actually compresses videos, using ffmpeg. Knows nothing about the window.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Seek};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use std::{fmt, fs, io, thread};

use serde_json::Value;

use crate::bundle;

pub const MB: f64 = 1_000_000.0;

pub const VIDEO_EXTENSIONS: [&str; 15] = [
    "3gp", "avi", "flv", "m2ts", "m4v", "mkv", "mov", "mp4", "mpeg", "mpg", "mts", "ogv", "ts",
    "webm", "wmv",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    Mp4,
    Mkv,
    Mov,
}

impl Container {
    pub fn from_extension(extension: &str) -> Option<Self> {
        match extension.to_lowercase().as_str() {
            "mp4" => Some(Self::Mp4),
            "mkv" => Some(Self::Mkv),
            "mov" => Some(Self::Mov),
            _ => None,
        }
    }

    fn ffmpeg_name(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mkv => "matroska",
            Self::Mov => "mov",
        }
    }

    /// MP4 and MOV share a structure and a few special needs.
    fn is_mp4_like(self) -> bool {
        self != Self::Mkv
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    H265,
}

impl Codec {
    pub const ALL: [Self; 2] = [Self::H264, Self::H265];

    fn encoder(self, gpu: bool) -> &'static str {
        match (self, gpu) {
            (Self::H264, false) => "libx264",
            (Self::H265, false) => "libx265",
            (Self::H264, true) => "h264_vaapi",
            (Self::H265, true) => "hevc_vaapi",
        }
    }
}

#[derive(Debug)]
pub enum Error {
    Cancelled,
    /// A problem to show to the user as is.
    Message(String),
    /// ffmpeg failed: with the graphics card, it is worth trying again with the processor.
    Ffmpeg(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("Cancelled"),
            Self::Message(text) | Self::Ffmpeg(text) => f.write_str(text),
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Message(e.to_string())
    }
}

type Result<T> = std::result::Result<T, Error>;

fn message<T>(text: impl Into<String>) -> Result<T> {
    Err(Error::Message(text.into()))
}

#[derive(Clone, Copy, Debug)]
pub enum Goal {
    /// The final file never exceeds this many MB.
    MaxMb(f64),
    /// Constant quality: lower is better.
    Crf(u32),
}

#[derive(Clone, Debug)]
pub struct Options {
    pub codec: Codec,
    pub goal: Goal,
    /// Short side of the picture: 1080, 720...
    pub max_side: Option<u32>,
    pub max_fps: Option<u32>,
    /// None = automatic, 0 = no audio
    pub audio_kbps: Option<u32>,
    /// x264/x265 preset, ignored by the graphics card
    pub speed: &'static str,
    pub gpu: bool,
}

impl Options {
    pub fn new(codec: Codec, goal: Goal) -> Self {
        Self {
            codec,
            goal,
            max_side: None,
            max_fps: None,
            audio_kbps: None,
            speed: "medium",
            gpu: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Info {
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub bitrate: f64,
    pub video_index: u64,
    pub audio_index: Option<u64>,
    pub hdr: bool,
    pub size: u64,
}

fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    command.stdin(Stdio::null());
    #[cfg(windows)]
    {
        // Otherwise every ffmpeg call would flash a console window
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

fn executable(folder: &Path, name: &str) -> PathBuf {
    folder.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

/// A usable ffmpeg has ffprobe next to it and both encoders.
fn is_usable(folder: &Path) -> bool {
    executable(folder, "ffprobe").is_file()
        && command(executable(folder, "ffmpeg"))
            .args(["-hide_banner", "-encoders"])
            .output()
            .is_ok_and(|r| {
                let encoders = String::from_utf8_lossy(&r.stdout);
                Codec::ALL
                    .iter()
                    .all(|c| encoders.contains(c.encoder(false)))
            })
}

fn find_ffmpeg() -> Option<PathBuf> {
    // The system build comes first on Linux because it matches the installed GPU drivers
    if cfg!(target_os = "linux") && is_usable(Path::new("/usr/bin")) {
        return Some("/usr/bin".into());
    }
    if let Some(folder) = bundle::ffmpeg_folder(is_usable) {
        return Some(folder);
    }
    std::env::split_paths(&std::env::var_os("PATH")?).find(|folder| is_usable(folder))
}

fn program(name: &str) -> Result<PathBuf> {
    static FOLDER: OnceLock<Option<PathBuf>> = OnceLock::new();
    match FOLDER.get_or_init(find_ffmpeg) {
        Some(folder) => Ok(executable(folder, name)),
        None => message("ffmpeg with H.264 and H.265 support is missing"),
    }
}

/// The first card that can really encode H.264 and H.265. Slow the first time.
pub fn find_gpu() -> Option<&'static Path> {
    static GPU: OnceLock<Option<PathBuf>> = OnceLock::new();
    GPU.get_or_init(|| {
        let ffmpeg = program("ffmpeg").ok()?;
        let mut cards: Vec<PathBuf> = fs::read_dir("/dev/dri")
            .ok()?
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("renderD"))
            .map(|e| e.path())
            .collect();
        cards.sort();
        cards.into_iter().find(|card| {
            Codec::ALL
                .iter()
                .all(|codec| can_encode(&ffmpeg, card, *codec))
        })
    })
    .as_deref()
}

fn can_encode(ffmpeg: &Path, card: &Path, codec: Codec) -> bool {
    let child = command(ffmpeg)
        .args(["-nostdin", "-v", "error", "-vaapi_device"])
        .arg(card)
        .args(["-f", "lavfi", "-i", "color=s=640x360:d=0.2"])
        .args(["-vf", "format=nv12,hwupload", "-c:v", codec.encoder(true)])
        .args(["-f", "null", "-"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else { return false };
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}

/// ffprobe writes numbers as numbers, strings ("12.5") or fractions ("30000/1001").
fn number(value: &Value) -> f64 {
    let result = match value {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => match s.split_once('/') {
            Some((a, b)) => a.parse().unwrap_or(0.0) / b.parse().unwrap_or(0.0),
            None => s.parse().unwrap_or(0.0),
        },
        _ => 0.0,
    };
    if result.is_finite() { result } else { 0.0 }
}

fn first_positive(values: &[&Value]) -> f64 {
    values
        .iter()
        .map(|v| number(v))
        .find(|n| *n > 0.0)
        .unwrap_or(0.0)
}

pub fn probe(path: &Path) -> Result<Info> {
    let path = std::path::absolute(path)?;
    let size = fs::metadata(&path)?.len();
    let output = command(program("ffprobe")?)
        .args([
            "-v",
            "error",
            "-show_format",
            "-show_streams",
            "-of",
            "json",
        ])
        .arg(&path)
        .output()?;
    let data: Value = match output.status.success() {
        true => serde_json::from_str(&String::from_utf8_lossy(&output.stdout)).unwrap_or_default(),
        false => Value::Null,
    };
    parse_info(&data, size).ok_or_else(|| Error::Message("Not a readable video".into()))
}

fn parse_info(data: &Value, size: u64) -> Option<Info> {
    let streams = data["streams"].as_array()?;
    let video = streams
        .iter()
        .find(|s| s["codec_type"] == "video" && number(&s["disposition"]["attached_pic"]) == 0.0)?;
    let audio = streams.iter().find(|s| s["codec_type"] == "audio");
    let mut width = u32::try_from(video["width"].as_u64()?).ok()?;
    let mut height = u32::try_from(video["height"].as_u64()?).ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    let side_data = video["side_data_list"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    if side_data
        .iter()
        .any(|s| number(&s["rotation"]).abs() as i64 % 180 == 90)
    {
        (width, height) = (height, width);
    }
    let duration = first_positive(&[&data["format"]["duration"], &video["duration"]]);
    let fps = first_positive(&[&video["avg_frame_rate"], &video["r_frame_rate"]]);
    Some(Info {
        duration,
        width,
        height,
        fps: if fps > 0.0 { fps } else { 30.0 },
        bitrate: bitrate(size, duration),
        video_index: video["index"].as_u64()?,
        audio_index: audio.and_then(|a| a["index"].as_u64()),
        hdr: ["smpte2084", "arib-std-b67"]
            .iter()
            .any(|t| video["color_transfer"] == *t),
        size,
    })
}

fn bitrate(size: u64, duration: f64) -> f64 {
    if duration > 0.0 {
        size as f64 * 8.0 / duration
    } else {
        0.0
    }
}

/// Never overwrite: add (2), (3)... if the file already exists.
fn free_name(path: &Path) -> PathBuf {
    let part = |p: Option<&std::ffi::OsStr>| p.unwrap_or_default().to_string_lossy().into_owned();
    let (stem, extension) = (part(path.file_stem()), part(path.extension()));
    let mut candidate = path.to_path_buf();
    let mut n = 2;
    while candidate.symlink_metadata().is_ok() {
        candidate = path.with_file_name(format!("{stem} ({n}).{extension}"));
        n += 1;
    }
    candidate
}

/// A smaller but sharp video beats a large blocky one. Returns the short side and the frame rate.
fn pick_quality(info: &Info, bitrate: f64, codec: Codec, gpu: bool) -> (u32, f64) {
    let short = info.width.min(info.height);
    let ratio = f64::from(info.width.max(info.height)) / f64::from(short);
    let mut bits_per_pixel = if codec == Codec::H264 { 0.05 } else { 0.033 };
    if gpu {
        bits_per_pixel *= 1.4; // it compresses less efficiently, so it needs more bits
    }
    let rates = if info.fps <= 31.0 {
        vec![info.fps]
    } else {
        vec![info.fps, 30.0]
    };
    let smaller = [1440, 1080, 720, 480, 360]
        .into_iter()
        .filter(|side| *side < short);
    for side in std::iter::once(short).chain(smaller) {
        for fps in &rates {
            let pixels = f64::from(side) * f64::from(side) * ratio;
            if bitrate / (pixels * fps) >= bits_per_pixel {
                return (side, *fps);
            }
        }
    }
    (short.min(360), rates[rates.len() - 1])
}

fn automatic_audio(total_bitrate: f64) -> u32 {
    match total_bitrate {
        t if t >= 1_000_000.0 => 128,
        t if t >= 500_000.0 => 96,
        t if t >= 250_000.0 => 64,
        _ => 40,
    }
}

/// The lines of an ffmpeg log that are about a real problem.
fn real_errors(log: &str) -> impl Iterator<Item = &str> {
    log.lines()
        .filter(|l| !l.trim().is_empty() && !l.contains("vmaf"))
}

/// Stops a compression from another thread.
#[derive(Clone, Default)]
pub struct Stopper(Arc<StopperState>);

#[derive(Default)]
struct StopperState {
    stopped: AtomicBool,
    child: Mutex<Option<Child>>,
}

impl Stopper {
    pub fn stop(&self) {
        self.0.stopped.store(true, Ordering::SeqCst);
        if let Some(child) = self.0.child.lock().unwrap().as_mut() {
            let _ = child.kill();
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.0.stopped.load(Ordering::SeqCst)
    }

    fn check(&self) -> Result<()> {
        if self.is_stopped() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }

    /// Runs a program, giving every line it prints to `on_line`. Returns its errors if it fails.
    fn run(&self, command: &mut Command, mut on_line: impl FnMut(&str)) -> Result<Output> {
        let mut log = tempfile::tempfile()?;
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(log.try_clone()?)
            .spawn()?;
        let stdout = child.stdout.take();
        *self.0.child.lock().unwrap() = Some(child);
        if self.is_stopped() {
            self.stop(); // it was stopped just before the program was there to be killed
        }
        if let Some(stdout) = stdout {
            let mut reader = BufReader::new(stdout);
            let mut line = Vec::new();
            while reader.read_until(b'\n', &mut line).unwrap_or(0) > 0 {
                on_line(String::from_utf8_lossy(&line).trim_end());
                line.clear();
            }
        }
        // Never wait while holding the lock, or stopping would block the window
        let status = loop {
            if let Some(status) = self.0.child.lock().unwrap().as_mut().unwrap().try_wait()? {
                break status;
            }
            thread::sleep(Duration::from_millis(5));
        };
        *self.0.child.lock().unwrap() = None;
        self.check()?;
        let mut stderr = Vec::new();
        log.rewind()?;
        log.read_to_end(&mut stderr)?;
        Ok(Output {
            status,
            stdout: Vec::new(),
            stderr,
        })
    }
}

#[derive(Debug)]
pub struct Finished {
    pub path: PathBuf,
    /// The graphics card failed and the processor took over.
    pub fell_back: bool,
}

/// Compresses `source` into `target`, or into a free name next to it.
/// `progress` receives a fraction and what is being done.
pub fn compress(
    source: &Path,
    target: &Path,
    options: &Options,
    stopper: &Stopper,
    progress: &dyn Fn(f64, &'static str),
) -> Result<Finished> {
    let source = std::path::absolute(source)?;
    let target = std::path::absolute(target)?;
    let extension = target.extension().unwrap_or_default().to_string_lossy();
    let Some(container) = Container::from_extension(&extension) else {
        let shown = if extension.is_empty() {
            "none".into()
        } else {
            format!(".{extension}")
        };
        return message(format!("Unsupported format: {shown}"));
    };
    stopper.check()?;
    let mut info = probe(&source)?;
    let folder = target.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(folder)?;

    // Write to a temporary file, so a failure never leaves half a video behind
    let output = tempfile::Builder::new()
        .prefix(".video-compressor-")
        .tempfile_in(folder)?
        .into_temp_path();
    let workdir = tempfile::Builder::new()
        .prefix("video-compressor-")
        .tempdir()?;
    let mut options = options.clone();
    options.gpu &= find_gpu().is_some();
    if info.duration <= 0.0 {
        info.duration = slow_duration(&source, &info, stopper)?;
        info.bitrate = bitrate(info.size, info.duration);
    }

    let job = |options| Job {
        source: &source,
        info: &info,
        container,
        output: &output,
        workdir: workdir.path(),
        options,
        stopper,
        progress,
    };
    let mut fell_back = false;
    match job(options.clone()).run() {
        Err(Error::Ffmpeg(_)) if options.gpu => {
            fell_back = true;
            job(Options {
                gpu: false,
                ..options
            })
            .run()?;
        }
        result => result?,
    }
    stopper.check()?;

    #[cfg(unix)]
    {
        // Temporary files are private by default
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&output, fs::Permissions::from_mode(0o644));
    }
    let path = free_name(&target);
    output.persist(&path).map_err(|e| e.error)?;
    Ok(Finished { path, fell_back })
}

/// Some recordings (browser webm) do not declare their duration.
fn slow_duration(source: &Path, info: &Info, stopper: &Stopper) -> Result<f64> {
    let mut last = 0.0_f64;
    stopper.run(
        command(program("ffprobe")?)
            .args([
                "-v",
                "error",
                "-select_streams",
                &info.video_index.to_string(),
            ])
            .args(["-show_entries", "packet=pts_time", "-of", "csv=p=0"])
            .arg(source),
        |line| last = last.max(line.trim_matches(',').parse().unwrap_or(0.0)),
    )?;
    Ok(if last.is_finite() { last } else { 0.0 })
}

/// One attempt at compressing a video, with either the graphics card or the processor.
struct Job<'a> {
    source: &'a Path,
    info: &'a Info,
    container: Container,
    output: &'a Path,
    workdir: &'a Path,
    options: Options,
    stopper: &'a Stopper,
    progress: &'a dyn Fn(f64, &'static str),
}

/// What changes between one ffmpeg run and the next.
struct Pass {
    rate: Vec<String>,
    side: Option<u32>,
    fps: Option<f64>,
    audio_kbps: u32,
    kind: PassKind,
}

#[derive(Clone, Copy, PartialEq)]
enum PassKind {
    Only,
    First,
    Second,
}

fn args<const N: usize>(list: [&str; N]) -> Vec<String> {
    list.map(String::from).to_vec()
}

impl Job<'_> {
    fn run(&self) -> Result<()> {
        match self.options.goal {
            Goal::MaxMb(mb) => self.with_limit(mb)?,
            Goal::Crf(crf) => self.with_quality(crf)?,
        }
        if self.options.gpu {
            self.verify()?;
        }
        Ok(())
    }

    fn with_quality(&self, crf: u32) -> Result<()> {
        let rate = if self.options.gpu {
            // Measured: 5 points more brings size and sharpness closer to the processor's
            args(["-rc_mode", "CQP", "-qp", &(crf + 5).min(51).to_string()])
        } else {
            args(["-crf", &crf.to_string()])
        };
        self.ffmpeg(&Pass {
            rate,
            side: self.options.max_side,
            fps: self.options.max_fps.map(f64::from),
            audio_kbps: self.options.audio_kbps.unwrap_or(128),
            kind: PassKind::Only,
        })
    }

    fn with_limit(&self, mb: f64) -> Result<()> {
        let info = self.info;
        if info.duration <= 0.0 {
            return message("Unknown duration: use Custom with a quality setting");
        }
        let limit = mb * MB;
        // Even if the original is already below the limit, the result should be smaller
        let total = (limit * 0.97 * 8.0 / info.duration).min(info.bitrate * 0.9);
        let audio_kbps = match info.audio_index {
            None => 0,
            Some(_) => self
                .options
                .audio_kbps
                .unwrap_or_else(|| automatic_audio(total)),
        };
        let mut video = total - f64::from(audio_kbps) * 1000.0 - 5000.0;
        if video < 50_000.0 {
            return message(format!("Too long to fit in {mb} MB"));
        }

        for _ in 0..4 {
            let (mut side, mut fps) =
                pick_quality(info, video, self.options.codec, self.options.gpu);
            side = side.min(self.options.max_side.unwrap_or(side));
            fps = fps.min(self.options.max_fps.map_or(fps, f64::from));
            let pass = |rate, kind| Pass {
                rate,
                side: Some(side),
                fps: (fps < info.fps).then_some(fps),
                audio_kbps,
                kind,
            };
            let bits = |factor: f64| ((video * factor) as u64).to_string();
            if self.options.gpu {
                // Single pass; if it comes out too big, the next attempt uses fewer bits
                let mut rate = args(["-rc_mode", "VBR", "-b:v", &bits(1.0)]);
                rate.extend(args(["-maxrate", &bits(1.5), "-bufsize", &bits(2.0)]));
                self.ffmpeg(&pass(rate, PassKind::Only))?;
            } else {
                let rate = args(["-b:v", &bits(1.0)]);
                self.ffmpeg(&pass(rate.clone(), PassKind::First))?;
                self.ffmpeg(&pass(rate, PassKind::Second))?;
            }
            let size = fs::metadata(self.output)?.len() as f64;
            if size <= limit {
                return Ok(());
            }
            video *= limit / size * 0.95;
        }
        message(format!("Could not make it fit in {mb} MB"))
    }

    fn filters(&self, side: Option<u32>) -> String {
        let info = self.info;
        let mut filters = match side {
            Some(side) if side < info.width.min(info.height) => {
                let side = side / 2 * 2;
                match info.width >= info.height {
                    true => format!("scale=-2:{side}"),
                    false => format!("scale={side}:-2"),
                }
            }
            _ => "scale=trunc(iw/2)*2:trunc(ih/2)*2".into(),
        };
        if info.hdr {
            // Otherwise HDR phone videos look washed out
            filters += ",zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,\
                        tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv";
        }
        filters
            + if self.options.gpu {
                ",format=nv12,hwupload"
            } else {
                ",format=yuv420p"
            }
    }

    fn ffmpeg(&self, pass: &Pass) -> Result<()> {
        self.stopper.check()?;
        let Options {
            codec, gpu, speed, ..
        } = self.options;
        let first = pass.kind == PassKind::First;
        let mp4_like = self.container.is_mp4_like() && !first;
        let pass_number = match pass.kind {
            PassKind::Only => None,
            PassKind::First => Some(1),
            PassKind::Second => Some(2),
        };

        let mut command = command(program("ffmpeg")?);
        command.current_dir(self.workdir);
        command.args([
            "-hide_banner",
            "-nostdin",
            "-v",
            "error",
            "-y",
            "-progress",
            "pipe:1",
        ]);
        if let (true, Some(card)) = (gpu, find_gpu()) {
            command.arg("-vaapi_device").arg(card);
        }
        command.arg("-i").arg(self.source);
        command.args(["-map", &format!("0:{}", self.info.video_index)]);
        command.args(["-vf", &self.filters(pass.side), "-c:v", codec.encoder(gpu)]);
        if !gpu {
            command.args(["-preset", speed]);
        }
        command.args(&pass.rate);
        if let Some(fps) = pass.fps {
            command.args(["-fpsmax", &fps.to_string()]);
        }
        match (codec, pass_number) {
            (Codec::H264, Some(n)) => {
                command.args(["-pass", &n.to_string(), "-passlogfile", "passes"]);
            }
            (Codec::H265, n) if !gpu => {
                let passes = n
                    .map(|n| format!(":pass={n}:stats=passes.log"))
                    .unwrap_or_default();
                command.args(["-x265-params", &format!("log-level=error{passes}")]);
                // Apple devices need hvc1, but it makes videos encoded by AMD cards unreadable
                if mp4_like {
                    command.args(["-tag:v", "hvc1"]);
                }
            }
            _ => {}
        }
        if let (Some(index), true, false) = (self.info.audio_index, pass.audio_kbps > 0, first) {
            command.args(["-map", &format!("0:{index}"), "-c:a", "aac", "-ac", "2"]);
            command.args(["-b:a", &format!("{}k", pass.audio_kbps)]);
        }
        if mp4_like {
            command.args(["-movflags", "+faststart"]);
        }
        let (format, output) = match first {
            true => ("null", OsString::from("-")),
            false => (self.container.ffmpeg_name(), self.output.into()),
        };
        command.args(["-sn", "-dn", "-f", format]).arg(output);

        let (start, share, text) = match pass.kind {
            PassKind::Only => (0.0, 1.0, "Compressing"),
            PassKind::First => (0.0, 0.35, "Analyzing"),
            PassKind::Second => (0.35, 0.65, "Compressing"),
        };
        let result = self.stopper.run(&mut command, |line| {
            let time = line
                .strip_prefix("out_time_us=")
                .and_then(|t| t.parse::<f64>().ok());
            if let (Some(time), true) = (time, self.info.duration > 0.0) {
                let done = (time / 1e6 / self.info.duration).clamp(0.0, 1.0);
                (self.progress)(start + share * done, text);
            }
        })?;
        if !result.status.success() {
            let log = String::from_utf8_lossy(&result.stderr);
            let reason = real_errors(&log).last().map(String::from);
            let reason = reason.unwrap_or_else(|| result.status.to_string());
            return Err(Error::Ffmpeg(format!("ffmpeg: {reason}")));
        }
        Ok(())
    }

    /// Decode the start and middle of the result: the card can go wrong without reporting errors.
    fn verify(&self) -> Result<()> {
        for start in [0.0, self.info.duration / 2.0] {
            let result = self.stopper.run(
                command(program("ffmpeg")?)
                    .args([
                        "-nostdin",
                        "-v",
                        "error",
                        "-ss",
                        &start.to_string(),
                        "-t",
                        "2",
                        "-i",
                    ])
                    .arg(self.output)
                    .args(["-map", "0:v:0", "-f", "null", "-"]),
                |_| {},
            )?;
            let log = String::from_utf8_lossy(&result.stderr);
            if !result.status.success() || real_errors(&log).next().is_some() {
                return Err(Error::Ffmpeg(
                    "The graphics card produced a corrupted video".into(),
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(width: u32, height: u32, fps: f64) -> Info {
        Info {
            duration: 10.0,
            width,
            height,
            fps,
            bitrate: 0.0,
            video_index: 0,
            audio_index: None,
            hdr: false,
            size: 0,
        }
    }

    /// Makes a short video. `more` goes right before the output file.
    fn sample(folder: &Path, name: &str, seconds: u32, size: &str, more: &[&str]) -> PathBuf {
        let path = folder.join(name);
        let result = command(program("ffmpeg").unwrap())
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .arg(format!(
                "testsrc2=d={seconds}:s={size}:r=60,noise=alls=25:allf=t"
            ))
            .args(["-f", "lavfi", "-i", &format!("sine=d={seconds}")])
            .args(["-preset", "ultrafast"])
            .args(more)
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        path
    }

    fn run(source: &Path, target: &Path, options: &Options) -> Result<Finished> {
        compress(source, target, options, &Stopper::default(), &|_, _| {})
    }

    fn fast(codec: Codec, goal: Goal) -> Options {
        Options {
            speed: "ultrafast",
            ..Options::new(codec, goal)
        }
    }

    fn video_stream(path: &Path) -> Value {
        let r = command(program("ffprobe").unwrap())
            .args([
                "-v",
                "error",
                "-show_streams",
                "-show_format",
                "-of",
                "json",
            ])
            .arg(path)
            .output()
            .unwrap();
        serde_json::from_slice(&r.stdout).unwrap()
    }

    fn files(folder: &Path) -> usize {
        fs::read_dir(folder).unwrap().count()
    }

    #[test]
    fn numbers() {
        assert_eq!(number(&"30000/1001".into()), 30000.0 / 1001.0);
        assert_eq!(number(&"0/0".into()), 0.0);
        assert_eq!(number(&"N/A".into()), 0.0);
        assert_eq!(number(&serde_json::json!(-90)), -90.0);
        assert_eq!(number(&Value::Null), 0.0);
    }

    #[test]
    fn quality_adapts_to_the_bitrate() {
        let video = info(1920, 1080, 60.0);
        let pick = |bitrate| pick_quality(&video, bitrate, Codec::H264, false);
        assert_eq!(pick(20e6), (1080, 60.0));
        assert_eq!(pick(4e6), (1080, 30.0));
        assert_eq!(pick(1.5e6), (720, 30.0));
        assert_eq!(pick(1e3), (360, 30.0));
        assert_eq!(
            pick_quality(&info(200, 300, 25.0), 1.0, Codec::H265, true),
            (200, 25.0)
        );
    }

    #[test]
    fn stays_below_the_limit_in_every_format() {
        let dir = tempfile::tempdir().unwrap();
        let source = sample(
            dir.path(),
            "it's 100% [ok] ümlaut 日本.mp4",
            6,
            "1280x720",
            &[],
        );
        assert!(fs::metadata(&source).unwrap().len() as f64 > 2.0 * MB);
        for codec in Codec::ALL {
            for extension in ["mp4", "mkv", "mov"] {
                let target = dir.path().join(format!("new folder/{codec:?}.{extension}"));
                let result = run(&source, &target, &fast(codec, Goal::MaxMb(1.0))).unwrap();
                assert_eq!(result.path, target);
                let size = fs::metadata(&target).unwrap().len() as f64;
                assert!(
                    size <= MB && size > 0.4 * MB,
                    "{codec:?} {extension}: {size}"
                );
                let data = video_stream(&target);
                let name = if codec == Codec::H264 { "h264" } else { "hevc" };
                assert_eq!(data["streams"][0]["codec_name"], name);
                assert_eq!(data["streams"][1]["codec_name"], "aac");
                let formats = data["format"]["format_name"].as_str().unwrap();
                assert!(formats.contains(if extension == "mkv" {
                    "matroska"
                } else {
                    extension
                }));
                assert!((probe(&target).unwrap().duration - 6.0).abs() < 0.2);
            }
        }
    }

    #[test]
    fn never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let source = sample(dir.path(), "a.mp4", 1, "320x240", &[]);
        let before = fs::read(&source).unwrap();
        let result = run(&source, &source, &fast(Codec::H264, Goal::Crf(30))).unwrap();
        assert_eq!(result.path, dir.path().join("a (2).mp4"));
        assert_eq!(fs::read(&source).unwrap(), before);
        assert_eq!(files(dir.path()), 2);
    }

    #[test]
    fn custom_options() {
        let dir = tempfile::tempdir().unwrap();
        let source = sample(dir.path(), "a.mkv", 2, "853x481", &["-pix_fmt", "yuv444p"]);
        let options = Options {
            max_side: Some(360),
            max_fps: Some(24),
            audio_kbps: Some(0),
            ..fast(Codec::H264, Goal::Crf(30))
        };
        let result = run(&source, &dir.path().join("b.mp4"), &options).unwrap();
        let small = probe(&result.path).unwrap();
        assert_eq!((small.height, small.width % 2, small.fps), (360, 0, 24.0));
        assert!(small.audio_index.is_none());

        // Odd sides must be made even
        let same = run(
            &source,
            &dir.path().join("c.mp4"),
            &fast(Codec::H265, Goal::Crf(35)),
        );
        let same = probe(&same.unwrap().path).unwrap();
        assert_eq!((same.width, same.height), (852, 480));
    }

    #[test]
    fn rotated_hdr_and_missing_duration() {
        let dir = tempfile::tempdir().unwrap();
        let quality = fast(Codec::H264, Goal::Crf(32));

        let flat = sample(dir.path(), "flat.mp4", 1, "640x360", &[]);
        let rotated = dir.path().join("rotated.mp4");
        let r = command(program("ffmpeg").unwrap())
            .args(["-v", "error", "-display_rotation", "90", "-i"])
            .arg(&flat)
            .args(["-c", "copy"])
            .arg(&rotated)
            .output()
            .unwrap();
        assert!(r.status.success());
        let seen = probe(&rotated).unwrap();
        assert_eq!((seen.width, seen.height), (360, 640));
        let half = Options {
            max_side: Some(180),
            ..quality.clone()
        };
        let upright = run(&rotated, &dir.path().join("upright.mp4"), &half).unwrap();
        let upright = probe(&upright.path).unwrap();
        assert_eq!((upright.width, upright.height), (180, 320));

        let hdr = [
            "-c:v",
            "libx265",
            "-pix_fmt",
            "yuv420p10le",
            "-x265-params",
            "log-level=error:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc",
        ];
        let hdr = sample(dir.path(), "hdr.mkv", 1, "320x240", &hdr);
        assert!(probe(&hdr).unwrap().hdr);
        let sdr = run(&hdr, &dir.path().join("sdr.mp4"), &quality).unwrap();
        assert!(!probe(&sdr.path).unwrap().hdr);
        assert_eq!(video_stream(&sdr.path)["streams"][0]["pix_fmt"], "yuv420p");

        let live = sample(
            dir.path(),
            "live.mkv",
            2,
            "320x240",
            &["-f", "matroska", "-live", "1"],
        );
        assert_eq!(probe(&live).unwrap().duration, 0.0);
        let limited = fast(Codec::H264, Goal::MaxMb(0.3));
        let fixed = run(&live, &dir.path().join("fixed.mp4"), &limited).unwrap();
        assert!(fs::metadata(&fixed.path).unwrap().len() <= 300_000);
        assert!((probe(&fixed.path).unwrap().duration - 2.0).abs() < 0.2);
    }

    #[test]
    fn problems_leave_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let source = sample(dir.path(), "a.mp4", 4, "320x240", &[]);
        let fake = dir.path().join("fake.mp4");
        fs::write(&fake, "not a video").unwrap();
        let error = |source: &Path, name: &str, goal| {
            let options = fast(Codec::H264, goal);
            run(source, &dir.path().join(name), &options)
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            error(&source, "b.avi", Goal::Crf(30)),
            "Unsupported format: .avi"
        );
        assert_eq!(
            error(&source, "b", Goal::Crf(30)),
            "Unsupported format: none"
        );
        assert_eq!(error(&fake, "b.mp4", Goal::Crf(30)), "Not a readable video");
        assert_eq!(
            error(&source, "b.mp4", Goal::MaxMb(0.02)),
            "Too long to fit in 0.02 MB"
        );
        assert_eq!(files(dir.path()), 2);
    }

    #[test]
    fn stopping() {
        let dir = tempfile::tempdir().unwrap();
        let source = sample(dir.path(), "a.mp4", 10, "1280x720", &[]);
        let options = Options {
            speed: "veryslow",
            ..Options::new(Codec::H265, Goal::MaxMb(2.0))
        };
        let stopper = Stopper::default();
        let other = stopper.clone();
        let started = Instant::now();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(1500));
            other.stop();
        });
        let result = compress(
            &source,
            &dir.path().join("b.mp4"),
            &options,
            &stopper,
            &|_, _| {},
        );
        assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
        assert!(started.elapsed() < Duration::from_secs(4));
        assert_eq!(files(dir.path()), 1);
    }

    /// Only does something on computers with a supported graphics card.
    #[test]
    fn graphics_card() {
        if find_gpu().is_none() {
            eprintln!("no graphics card, skipped");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let source = sample(dir.path(), "a.mp4", 6, "1280x720", &[]);
        for codec in Codec::ALL {
            for goal in [Goal::MaxMb(2.0), Goal::Crf(28)] {
                let options = Options {
                    gpu: true,
                    ..Options::new(codec, goal)
                };
                let result = run(&source, &dir.path().join("b.mp4"), &options).unwrap();
                assert!(!result.fell_back);
                let size = fs::metadata(&result.path).unwrap().len() as f64;
                assert!(size > 0.0 && (matches!(goal, Goal::Crf(_)) || size <= 2.0 * MB));
            }
        }
    }
}
