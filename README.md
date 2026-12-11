# RetroVid — Video Converter for Nintendo 3DS, PSP & PS Vita

**English** · [简体中文](README.zh-CN.md) · [日本語](README.ja.md)

RetroVid is a desktop video converter that turns ordinary videos into formats that play on the **Nintendo 3DS** (including 3D side-by-side video), **PSP**, and **PS Vita** — in one click. It bundles its own ffmpeg, so nothing else needs to be installed. It runs on macOS, Windows, and Linux, and is written in Rust with the egui GUI toolkit.

![RetroVid main window (English)](.github/screenshots/main-en.png)

## Features

- **3DS 3D video**: auto-detects 12 kinds of 3D sources (SBS / over-under / anaglyph / half-width variants) → 800×240 SBS MKV ready for the topos 3DS video player
- **PSP / PS Vita**: 480×272 MP4 (AVC baseline), 960×544 MKV (High profile)
- **Hardcoded subtitles**: external or embedded tracks (GBK/BIG5/UTF-8 auto-transcoded), dual-eye subtitles with 3D depth offset on SBS sources
- **Audio track selection**: pick any track from multi-audio sources
- **Test conversion window**: preview source and output with sound, test-convert any 3s/5s/10s/30s range, save sample clips
- **Batch queue**: drag & drop, sequential conversion, `.part` incomplete-file protection, automatic cleanup on failure
- **Bundled ffmpeg**: works out of the box — nothing to install
- **Trilingual UI**: English / 中文 / 日本語, auto-detects system language

## Download

See [Releases](../../releases): macOS (.dmg), Windows (.zip), Linux (tar.gz).

On macOS the app is ad-hoc signed — right-click → Open on first launch.

## Build

```bash
cargo build --release
# place static ffmpeg/ffprobe builds in bin/ — they are bundled automatically
./target/release/retrovid
```

## Test

```bash
cargo test                    # unit tests
cargo test --test e2e         # fully automatic e2e (synthetic sources → real conversion → pixel/parameter verification)
cargo llvm-cov                # coverage (gate: ≥90%)
```

## FAQ

### What is RetroVid?

RetroVid is a free, source-available desktop app that converts video files for Nintendo 3DS, PSP, and PS Vita. It supports 3DS 3D output, hardcoded subtitles, audio track selection, and batch conversion.

### Which devices and formats does RetroVid support?

- **Nintendo 3DS**: 3D video as 800×240 side-by-side (SBS) MKV, for the topos player
- **PSP and PS Vita**: 480×272 MP4 (AVC baseline) and 960×544 MKV (High profile)

### Do I need to install ffmpeg?

No. Release builds include a static ffmpeg. Only building from source requires placing static ffmpeg/ffprobe builds in `bin/`.

### Can it convert 3D videos for the 3DS?

Yes. RetroVid detects 12 kinds of 3D sources, including side-by-side, over-under, anaglyph, and half-width layouts, and outputs 800×240 SBS MKV.

### Can it burn subtitles into the video?

Yes. External and embedded subtitle tracks are hardcoded into the output. GBK, BIG5, and UTF-8 subtitles are transcoded automatically.

### Which operating systems are supported?

macOS (.dmg), Windows (.zip), and Linux (tar.gz). Pre-built packages are on the [Releases](../../releases) page.

### Is RetroVid free?

It is free for non-commercial use under the Business Source License 1.1. Commercial competition is not permitted. Each release converts automatically to Apache-2.0 four years after publication. See [LICENSE](LICENSE).

## License

**Business Source License 1.1** — source-available, free for non-commercial use; commercial competition prohibited.
Every release automatically converts to **Apache-2.0** (true open source) **4 years** after publication. See [LICENSE](LICENSE).

The bundled FFmpeg is a GPL-licensed separate program (mere aggregation); its sources and license information are in [NOTICE](NOTICE).
