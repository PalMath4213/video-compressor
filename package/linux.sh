#!/bin/bash
# Builds dist/Video-Compressor-x86_64.AppImage, with ffmpeg inside.
set -euo pipefail
cd "$(dirname "$0")/.."
ffmpeg=https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-n9.1-latest-linux64-gpl-shared-9.1.tar.xz
tool=https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage

cargo build --release --locked
rm -rf dist/AppDir
mkdir -p dist/AppDir/ffmpeg
cp "${CARGO_TARGET_DIR:-target}/release/video-compressor" dist/AppDir/
curl -fL --retry 3 "$ffmpeg" | tar -xJ --no-same-owner --strip-components=1 -C dist/AppDir/ffmpeg
(cd dist/AppDir/ffmpeg && rm -rf include doc man lib/pkgconfig bin/ffplay)
cp assets/icon.png dist/AppDir/video-compressor.png
cp LICENSE assets/OFL.txt dist/AppDir/
ln -s video-compressor dist/AppDir/AppRun
cat > dist/AppDir/video-compressor.desktop <<'END'
[Desktop Entry]
Type=Application
Name=Video Compressor
Exec=video-compressor %F
Icon=video-compressor
Terminal=false
Categories=AudioVideo;Video;
END
curl -fL --retry 3 -o dist/appimagetool "$tool"
chmod +x dist/appimagetool
ARCH=x86_64 dist/appimagetool --appimage-extract-and-run dist/AppDir dist/Video-Compressor-x86_64.AppImage
