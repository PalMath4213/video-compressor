#!/bin/bash
# Builds dist/Video-Compressor.exe, with ffmpeg inside. Needs Python for the archives.
# TARGET chooses another toolchain, for example x86_64-pc-windows-gnu to build from Linux.
set -euo pipefail
cd "$(dirname "$0")/.."
ffmpeg=https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-n9.1-latest-win64-gpl-shared-9.1.zip
target=${TARGET:-x86_64-pc-windows-msvc}

mkdir -p dist
curl -fL --retry 3 -o dist/ffmpeg.zip "$ffmpeg"
python3 - <<'END' || exit 1
import pathlib, tarfile, zipfile
wanted = (".dll", "ffmpeg.exe", "ffprobe.exe")
folder = pathlib.Path("dist/ffmpeg")
folder.mkdir(exist_ok=True)
with zipfile.ZipFile("dist/ffmpeg.zip") as z, tarfile.open("dist/ffmpeg.tar.xz", "w:xz", preset=9) as tar:
    for name in z.namelist():
        if "/bin/" in name and name.endswith(wanted):
            file = folder / name.rsplit("/", 1)[1]
            file.write_bytes(z.read(name))
            tar.add(file, file.name)
END
# The C runtime goes inside too, or some PCs would ask for the Visual C++ package
export RUSTFLAGS="-C target-feature=+crt-static" FFMPEG_ARCHIVE=dist/ffmpeg.tar.xz
cargo build --release --locked --target "$target"
cp "${CARGO_TARGET_DIR:-target}/$target/release/video-compressor.exe" dist/Video-Compressor.exe
