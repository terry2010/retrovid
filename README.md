# RetroVid

**English** · [简体中文](README.zh-CN.md) · [日本語](README.ja.md)

Retro handheld video converter — turn ordinary videos into formats playable on **Nintendo 3DS**, **PSP**, and **PS Vita** with one click.

![RetroVid main window (English)](.github/screenshots/main-en.png)

## Features

- **3DS 3D video**: auto-detects 12 kinds of 3D sources (SBS / over-under / anaglyph / half-width variants) → 800×240 SBS MKV ready for topos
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

## License

**Business Source License 1.1** — source-available, free for non-commercial use; commercial competition prohibited.
Every release automatically converts to **Apache-2.0** (true open source) **4 years** after publication. See [LICENSE](LICENSE).

The bundled FFmpeg is a GPL-licensed separate program (mere aggregation); its sources and license information are in [NOTICE](NOTICE).
