# Video Compressor

Make videos small enough for Discord and WhatsApp, on Linux and Windows. One file to open, nothing to install.

![The Video Compressor window with two videos in the list](screenshot.png)

- **Discord preset**: stay below 20, 50 or 500 MB.
- **WhatsApp preset**: stay below 64 MB.
- **Custom**: choose a quality or a maximum size, plus resolution, frame rate, audio and speed.
- **Rename freely**: double-click the name in the list. Type `.mkv` instead of `.mp4` and you really get an MKV.
  MP4, MKV and MOV are supported.
- **H.264 or H.265**, with any preset.
- **Several videos at once**: drop them all in the window.
- **Your originals are safe**: they are never changed, and existing files are never overwritten.

With a size limit, resolution and frame rate are lowered only when needed to keep the picture sharp.

## Download

Get the file for your system from the [Releases](../../releases/latest) page.

| System | File | How |
|---|---|---|
| Linux (64-bit) | `Video-Compressor-x86_64.AppImage` | make it executable (file properties, or `chmod +x`), then double-click |
| Windows 10/11 (64-bit) | `Video-Compressor.exe` | double-click |

Windows may show a SmartScreen warning because the file is not signed: choose **More info**, then **Run anyway**.
The exe unpacks itself every time it starts, so the window takes a few seconds to appear.

## Good to know

- For Discord and WhatsApp, `.mp4` with H.264 is the safest choice. H.265 is smaller but does not play everywhere.
- Encoding on the **graphics card** is much faster. It is available on Linux only, through VA-API, and has been tested
  on an AMD Radeon RX 9070. If the card fails, the processor takes over.
- H.265 videos made by the graphics card may not open on iPhone and Mac. Use the processor for those.
- Only the first audio track is kept. Subtitles are removed.

## Run from source

You need Python 3.10 or newer and ffmpeg with x264 and x265.

```bash
python3 -m venv .venv
.venv/bin/pip install -r requirements.txt
./run.sh
```

## License

[GPL-3.0](LICENSE). The downloads include [FFmpeg](https://ffmpeg.org) (GPL builds by
[BtbN](https://github.com/BtbN/FFmpeg-Builds)) and [Qt for Python](https://doc.qt.io/qtforpython-6/) (LGPL).
