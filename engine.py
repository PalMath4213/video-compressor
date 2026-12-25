"""The part that actually compresses videos, using ffmpeg. Knows nothing about the window."""

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from dataclasses import dataclass, replace
from functools import lru_cache
from pathlib import Path

MB = 1_000_000

# extension -> ffmpeg container name
CONTAINERS = {".mp4": "mp4", ".mkv": "matroska", ".mov": "mov"}
ENCODERS = {"h264": "libx264", "h265": "libx265"}
GPU_ENCODERS = {"h264": "h264_vaapi", "h265": "hevc_vaapi"}
VIDEO_EXTENSIONS = {
    ".mp4", ".mkv", ".mov", ".avi", ".webm", ".m4v", ".mpg", ".mpeg",
    ".ts", ".mts", ".m2ts", ".wmv", ".flv", ".3gp", ".ogv",
}


class CompressorError(Exception):
    """A problem to show to the user as is."""


class FfmpegError(CompressorError):
    pass


class Cancelled(Exception):
    pass


@dataclass
class Options:
    codec: str = "h264"
    limit_mb: float | None = None  # if set, the final file never exceeds it
    crf: int = 25                   # only used without a limit
    max_side: int | None = None     # short side: 1080, 720...
    max_fps: int | None = None
    audio_kbps: int | None = None   # None = automatic, 0 = no audio
    speed: str = "medium"        # ignored by the graphics card
    gpu: bool = False            # compress with the graphics card


@dataclass
class Info:
    duration: float
    width: int
    height: int
    fps: float
    bitrate: float
    video_index: int
    audio_index: int | None
    hdr: bool
    size: int


def _popen_options():
    # On Windows every ffmpeg call would otherwise flash a console window
    return {"creationflags": subprocess.CREATE_NO_WINDOW} if os.name == "nt" else {}


@lru_cache
def _ffmpeg_folder():
    """Folder of an ffmpeg that has both encoders: the system's first, then the bundled one."""
    exe = ".exe" if os.name == "nt" else ""
    bundled = Path(getattr(sys, "_MEIPASS", Path(__file__).resolve().parent)) / "ffmpeg" / "bin"
    # The system build comes first on Linux because it matches the installed GPU drivers
    folders = [] if os.name == "nt" else [Path("/usr/bin")]
    folders.append(bundled)
    found = shutil.which("ffmpeg")
    if found:
        folders.append(Path(found).parent)
    for folder in folders:
        if not all((folder / (name + exe)).is_file() for name in ("ffmpeg", "ffprobe")):
            continue
        try:
            r = subprocess.run([str(folder / ("ffmpeg" + exe)), "-hide_banner", "-encoders"],
                               capture_output=True, encoding="utf-8", errors="replace", **_popen_options())
        except OSError:
            continue
        if all(encoder in r.stdout for encoder in ENCODERS.values()):
            return folder
    raise CompressorError("ffmpeg with H.264 and H.265 support is missing")


def _program(name):
    return str(_ffmpeg_folder() / (name + (".exe" if os.name == "nt" else "")))


@lru_cache
def find_gpu():
    """Path of the first card that can really encode H.264 and H.265, or None."""
    for gpu in sorted(Path("/dev/dri").glob("renderD*")):
        try:
            if all(subprocess.run(
                    [_program("ffmpeg"), "-nostdin", "-v", "error", "-vaapi_device", str(gpu),
                     "-f", "lavfi", "-i", "color=s=640x360:d=0.2", "-vf", "format=nv12,hwupload",
                     "-c:v", codec, "-f", "null", "-"],
                    capture_output=True, timeout=10).returncode == 0
                   for codec in GPU_ENCODERS.values()):
                return str(gpu)
        except (OSError, subprocess.TimeoutExpired, CompressorError):
            pass
    return None


def _number(text):
    try:
        if "/" in str(text):
            a, b = str(text).split("/")
            return float(a) / float(b)
        return float(text)
    except (TypeError, ValueError, ZeroDivisionError):
        return 0.0


def probe(path):
    path = Path(path).absolute()
    r = subprocess.run(
        [_program("ffprobe"), "-v", "error", "-show_format", "-show_streams",
         "-of", "json", str(path)],
        capture_output=True, encoding="utf-8", errors="replace", **_popen_options())
    try:
        data = json.loads(r.stdout) if r.returncode == 0 else {}
    except json.JSONDecodeError:
        data = {}
    streams = data.get("streams", [])
    video = next((t for t in streams if t.get("codec_type") == "video"
                  and not t.get("disposition", {}).get("attached_pic")), None)
    if not video or not video.get("width"):
        raise CompressorError("Not a readable video")
    audio = next((t for t in streams if t.get("codec_type") == "audio"), None)
    container = data.get("format", {})
    size = path.stat().st_size
    duration = _number(container.get("duration")) or _number(video.get("duration"))
    width, height = video["width"], video["height"]
    for side in video.get("side_data_list", []):
        if abs(int(_number(side.get("rotation")))) % 180 == 90:
            width, height = height, width
    fps = _number(video.get("avg_frame_rate")) or _number(video.get("r_frame_rate")) or 30
    return Info(
        duration=duration, width=width, height=height, fps=fps,
        bitrate=size * 8 / duration if duration else 0,
        video_index=video["index"],
        audio_index=audio["index"] if audio else None,
        hdr=video.get("color_transfer") in ("smpte2084", "arib-std-b67"),
        size=size)


def _slow_duration(path, info):
    """Some recordings (browser webm) do not declare their duration."""
    r = subprocess.run(
        [_program("ffprobe"), "-v", "error", "-select_streams", str(info.video_index),
         "-show_entries", "packet=pts_time", "-of", "csv=p=0", str(path)],
        capture_output=True, encoding="utf-8", errors="replace", **_popen_options())
    return max((_number(x.strip(",")) for x in r.stdout.split()), default=0.0)


def free_name(path):
    """Never overwrite: add (2), (3)... if the file already exists."""
    path = Path(path)
    n, candidate = 2, path
    while candidate.exists():
        candidate = path.with_name(f"{path.stem} ({n}){path.suffix}")
        n += 1
    return candidate


def _pick_quality(info, bitrate, codec, gpu):
    """A smaller but sharp video beats a large blocky one."""
    short, long = sorted((info.width, info.height))
    minimum = 0.05 if codec == "h264" else 0.033  # bits per pixel
    if gpu:  # it compresses less efficiently, so it needs more bits
        minimum *= 1.4
    rates = [info.fps] if info.fps <= 31 else [info.fps, 30]
    for side in [short] + [x for x in (1440, 1080, 720, 480, 360) if x < short]:
        for fps in rates:
            if bitrate / (side * (long * side / short) * fps) >= minimum:
                return side, fps
    return min(short, 360), rates[-1]


class Compression:
    def __init__(self, source, target, options, progress=lambda p, text: None):
        self.source = Path(source).absolute()
        self.target = Path(target).absolute()
        self.options = options
        self.progress = progress
        self.cancelled = False
        self.process = None
        self.fell_back = False  # True if the graphics card failed and the processor took over

    def cancel(self):
        self.cancelled = True
        p = self.process
        if p and p.poll() is None:
            p.kill()

    def run(self):
        container = CONTAINERS.get(self.target.suffix.lower())
        if not container:
            raise CompressorError(f"Unsupported format: {self.target.suffix or 'none'}")
        info = probe(self.source)
        if not info.duration:
            info.duration = _slow_duration(self.source, info)
            info.bitrate = info.size * 8 / info.duration if info.duration else 0
        self.target.parent.mkdir(parents=True, exist_ok=True)

        # Write to a temporary file, so a failure never leaves half a video behind
        fd, temp_path = tempfile.mkstemp(prefix=".video-compressor-", dir=self.target.parent)
        os.close(fd)
        try:
            with tempfile.TemporaryDirectory(prefix="video-compressor-") as workdir:
                try:
                    self._compress(info, container, temp_path, workdir)
                except FfmpegError:
                    if not self.options.gpu:
                        raise
                    self.options = replace(self.options, gpu=False)
                    self.fell_back = True
                    self._compress(info, container, temp_path, workdir)
            if self.cancelled:
                raise Cancelled()
            os.chmod(temp_path, 0o644)
            final = free_name(self.target)
            os.replace(temp_path, final)
            return final
        finally:
            if os.path.exists(temp_path):
                os.unlink(temp_path)

    # --- the two ways to compress ---

    def _compress(self, *data):
        if self.options.limit_mb:
            self._with_limit(*data)
        else:
            self._with_quality(*data)
        if self.options.gpu and not self.cancelled:
            self._verify(data[2], data[0].duration)

    def _verify(self, path, duration):
        """Decode the start and middle of the result: the card can go wrong without reporting errors."""
        for start in (0, duration / 2):
            r = subprocess.run(
                [_program("ffmpeg"), "-nostdin", "-v", "error", "-ss", str(start), "-t", "2",
                 "-i", str(path), "-map", "0:v:0", "-f", "null", "-"],
                capture_output=True, encoding="utf-8", errors="replace", **_popen_options())
            errors = [x for x in r.stderr.splitlines() if x.strip() and "vmaf" not in x]
            if r.returncode or errors:
                raise FfmpegError("The graphics card produced a corrupted video")

    def _with_quality(self, info, container, output, workdir):
        audio = 128 if self.options.audio_kbps is None else self.options.audio_kbps
        if self.options.gpu:
            # Measured: 5 points more brings size and sharpness closer to the processor's
            args = ["-rc_mode", "CQP", "-qp", str(min(self.options.crf + 5, 51))]
        else:
            args = ["-crf", str(self.options.crf)]
        self._ffmpeg(info, args, self.options.max_side, self.options.max_fps, audio,
                     container, output, workdir, 0, 1, "Compressing")

    def _with_limit(self, info, container, output, workdir):
        if not info.duration:
            raise CompressorError("Unknown duration: use Custom with a quality setting")
        limit = self.options.limit_mb * MB
        # Even if the original is already below the limit, the result should be smaller
        total = min(limit * 0.97 * 8 / info.duration, info.bitrate * 0.9)
        audio = self.options.audio_kbps
        if info.audio_index is None:
            audio = 0
        elif audio is None:
            audio = next(k for threshold, k in ((1_000_000, 128), (500_000, 96), (250_000, 64), (0, 40))
                         if total >= threshold)
        video = total - audio * 1000 - 5000
        if video < 50_000:
            raise CompressorError(f"Too long to fit in {self.options.limit_mb:g} MB")

        for attempt in range(4):
            side, fps = _pick_quality(info, video, self.options.codec, self.options.gpu)
            if self.options.max_side:
                side = min(side, self.options.max_side)
            if self.options.max_fps:
                fps = min(fps, self.options.max_fps)
            fps = None if fps >= info.fps else fps
            if self.options.gpu:  # single pass; if too big, retry with fewer bits
                args = ["-rc_mode", "VBR", "-b:v", str(int(video)),
                           "-maxrate", str(int(video * 1.5)), "-bufsize", str(int(video * 2))]
                self._ffmpeg(info, args, side, fps, audio, container, output,
                             workdir, 0, 1, "Compressing")
            for pass_no in () if self.options.gpu else (1, 2):
                args = ["-b:v", str(int(video))]
                if self.options.codec == "h264":
                    args += ["-pass", str(pass_no), "-passlogfile", "pass_no"]
                self._ffmpeg(info, args, side, fps, audio if pass_no == 2 else 0,
                             container if pass_no == 2 else "null",
                             output if pass_no == 2 else os.devnull, workdir,
                             (0, 0.35)[pass_no - 1], (0.35, 0.65)[pass_no - 1],
                             "Analyzing" if pass_no == 1 else "Compressing", pass_no)
            result_size = os.path.getsize(output)
            if result_size <= limit:
                return
            video *= limit / result_size * 0.95
        raise CompressorError(f"Could not make it fit in {self.options.limit_mb:g} MB")

    def _ffmpeg(self, info, args, side, fps, audio, container, output,
                workdir, start, share, text, pass_no=0):
        if self.cancelled:
            raise Cancelled()
        filters = []
        if side and side < min(info.width, info.height):
            side = side // 2 * 2
            filters.append(f"scale=-2:{side}" if info.width >= info.height else f"scale={side}:-2")
        else:
            filters.append("scale=trunc(iw/2)*2:trunc(ih/2)*2")
        if info.hdr:  # otherwise HDR phone videos look washed out
            filters.append("zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,"
                          "tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv")
        filters.append("format=nv12,hwupload" if self.options.gpu else "format=yuv420p")

        cmd = [_program("ffmpeg"), "-hide_banner", "-nostdin", "-v", "error", "-y",
               "-progress", "pipe:1",
               *(["-vaapi_device", find_gpu() or ""] if self.options.gpu else []), "-i", str(self.source),
               "-map", f"0:{info.video_index}", "-vf", ",".join(filters),
               "-c:v", (GPU_ENCODERS if self.options.gpu else ENCODERS)[self.options.codec],
               *([] if self.options.gpu else ["-preset", self.options.speed]), *args]
        if fps:
            cmd += ["-fpsmax", str(fps)]
        if self.options.codec == "h265":
            if not self.options.gpu:
                params = "log-level=error"
                if pass_no:
                    params += f":pass={pass_no}:stats=pass_no.log"
                cmd += ["-x265-params", params]
            # Apple devices need hvc1, but it makes videos encoded by AMD cards unreadable
            if container in ("mp4", "mov") and not self.options.gpu:
                cmd += ["-tag:v", "hvc1"]
        if audio and info.audio_index is not None:
            cmd += ["-map", f"0:{info.audio_index}", "-c:a", "aac", "-b:a", f"{audio}k", "-ac", "2"]
        if container in ("mp4", "mov"):
            cmd += ["-movflags", "+faststart"]
        cmd += ["-sn", "-dn", "-f", container, str(output)]

        with tempfile.TemporaryFile("w+", encoding="utf-8", errors="replace") as errors:
            self.process = subprocess.Popen(cmd, cwd=workdir, stdout=subprocess.PIPE,
                                             stderr=errors, encoding="utf-8",
                                            errors="replace", **_popen_options())
            if self.cancelled:
                self.process.kill()
            for line in self.process.stdout:
                m = re.match(r"out_time_us=(\d+)", line)
                if m and info.duration:
                    done = min(int(m[1]) / 1e6 / info.duration, 1)
                    self.progress(start + share * done, text)
            code = self.process.wait()
            if self.cancelled:
                raise Cancelled()
            if code:
                errors.seek(0)
                lines = [r for r in errors.read().splitlines() if r.strip() and "vmaf" not in r]
                raise FfmpegError("ffmpeg: " + (lines[-1] if lines else f"error {code}"))
