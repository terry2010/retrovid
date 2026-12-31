# RetroVid Desktop — Watch YouTube, Bilibili & Local Videos on Nintendo 3DS, PSP & PS Vita

**English** · [简体中文](https://github.com/terry2010/retrovid/blob/main/README.zh-CN.md) · [日本語](https://github.com/terry2010/retrovid/blob/main/README.ja.md)

[![Latest release](https://img.shields.io/github/v/release/terry2010/retrovid)](https://github.com/terry2010/retrovid/releases)
[![License: Apache 2.0](https://img.shields.io/badge/license-Apache--2.0-blue)](https://github.com/terry2010/retrovid/blob/main/LICENSE)
[![Platforms](https://img.shields.io/badge/platforms-macOS%20%C2%B7%20Windows%20%C2%B7%20Linux-lightgrey)](#download)
[![Android companion](https://img.shields.io/badge/Android-RetroVid%20Android-3ddc84)](https://github.com/terry2010/retrovid-android)

**RetroVid Desktop is the easiest way to watch movies and videos on retro handheld game consoles from macOS, Windows or Linux.** It works in three ways:

> **On Android instead?** Use **[RetroVid Android](https://github.com/terry2010/retrovid-android)** — the sibling app that runs the same conversion, LAN HLS streaming and YouTube/Bilibili relay on an Android phone (Android 8.0+, arm64-v8a, Apache-2.0). [Android website](https://terry2010.github.io/retrovid-android/) · [Android releases](https://github.com/terry2010/retrovid-android/releases/latest)
>
> **Website:** **[https://terry2010.github.io/retrovid/](https://terry2010.github.io/retrovid/)** — install guide, FAQ and structured data ([简体中文](https://terry2010.github.io/retrovid/zh/) · [日本語](https://terry2010.github.io/retrovid/ja/))

1. **Paste a link, watch instantly (online streaming)** — paste a YouTube or Bilibili URL into RetroVid and it streams straight to your console's browser, transcoded live. **No downloading, no waiting, no disk usage** — only the minutes you actually watch ever flow through your computer. This is one of the few practical ways to watch YouTube on a Nintendo 3DS today.
2. **Stream over WiFi (LAN streaming)** — pick a video on your computer, point your console's browser at the local address RetroVid shows you (or scan its QR code), and the video plays. Live transcoding starts in seconds, seeking is near-instant, and **no homebrew, hacking, or modding is required on a New Nintendo 3DS/2DS or PS Vita**.
3. **Convert to files** — turn ordinary videos into console-ready formats in one click: 3D side-by-side MKV for the Nintendo 3DS, MP4 for PSP, MKV for PS Vita. Copy to the SD card and play offline.

RetroVid Desktop bundles its own ffmpeg — nothing else needs to be installed. It runs on macOS, Windows, and Linux, and is written in Rust with the egui GUI toolkit.

**At a glance:** RetroVid Desktop (macOS/Windows/Linux, Rust + egui) streams local or online video to New 3DS/2DS, PS Vita and PSP browsers over LAN, converts videos to 3DS/PSP/Vita formats, bundles FFmpeg, and is licensed under Apache-2.0. The sibling mobile app is [RetroVid Android](https://github.com/terry2010/retrovid-android) (Android 8.0+, arm64-v8a, Apache-2.0).

## RetroVid Desktop vs RetroVid Android

| | **RetroVid Desktop** (this repository) | **[RetroVid Android](https://github.com/terry2010/retrovid-android)** |
|---|---|---|
| Runs on | macOS, Windows, Linux | Android 8.0+ phone/tablet (arm64-v8a) |
| Best for | Large-screen batch conversion and desktop workflow | No-PC, portable, phone-hotspot workflow |
| Conversion engine | Bundled static FFmpeg on PC | Bundled FFmpeg 9.1 on-device (arm64) |
| Shared behavior | Behavior baseline for the RetroVid family | Same presets, 3D detection, HLS streaming, subtitles and online-relay model |
| License | Apache-2.0 | Apache-2.0 |
| Download | [Desktop releases](https://github.com/terry2010/retrovid/releases/latest) | [Android APK releases](https://github.com/terry2010/retrovid-android/releases/latest) |
| Source | [terry2010/retrovid](https://github.com/terry2010/retrovid) | [terry2010/retrovid-android](https://github.com/terry2010/retrovid-android) |

![RetroVid main window (English)](.github/screenshots/main-en.png)

## Online Video Streaming (YouTube & Bilibili)

- **Watch YouTube on a Nintendo 3DS** — paste the video URL, scan the QR code with your 3DS, press play. YouTube dropped 3DS support years ago; RetroVid brings it back through live relay transcoding
- **Watch Bilibili on 3DS, PS Vita & PSP** — same paste-and-play flow, with Bilibili's anti-hotlinking headers handled automatically
- **Nothing is downloaded** — RetroVid relays a small moving window of the stream (only what you watch), transcoded live per device. No multi-gigabyte files ever touch your disk
- **Queue integration** — paste links into the same queue as local files: copy the video link back out anytime, pick subtitles, choose output formats
- **Automatic 3D detection for online videos** — stereo format of linked videos is detected automatically too (see below)
- **Privacy by design** — no account, no tracking, nothing is archived; relayed data evaporates after watching

## LAN Streaming Features

![RetroVid streaming server window — QR code and LAN URL for console browsers (English)](.github/screenshots/stream-en.png)

- **Stream video to a Nintendo 3DS browser** (New 3DS / New 2DS models — the original 3DS browser has no HTML5 video): hardware-decoded HLS playback up to 854×480-class output, no homebrew required
- **Automatic 3D playback on New 3DS**: side-by-side 3D sources are transcoded with frame-packing SEI metadata, so the 3DS switches into 3D mode by itself — no manual toggling
- **Near-instant seeking**: seek-driven transcoding kills and restarts the encoder at your seek position within 1–3 seconds instead of transcoding linearly from the start
- **Watch-gated transcoding**: the encoder runs only while you watch — zero background CPU, zero wasted disk (pause-resume preserves all progress)
- **Subtitle tracks in the browser**: external subtitles (.srt/.ass, GBK/BIG5/UTF-8 auto-transcoded) become selectable native browser subtitle tracks, with real labels parsed from filenames (`Movie.chs.srt` → 简体中文, `Movie.eng.srt` → English)
- **PS Vita browser streaming** (no homebrew) and **PSP streaming** via the Tilefinch browser
- **Automatic 3D format detection**: side-by-side vs over-under, full-frame vs half-width — content-level analysis identifies the stereo layout of unlabeled files and links, no manual guessing. Manual selection always wins when you know better
- **Mono2D output**: watch 3D sources as flat video — automatically extracts one eye with correct aspect ratio on consoles without 3D screens (PS Vita / PSP)
- **Position-preserving rebuild**: change input or output 3D format mid-playback — streaming rebuilds near your current position instead of restarting from zero
- **QR code pairing**: scan with the console's camera — no typing URLs on a gamepad
- **Per-device encoding profiles**: H.264 Baseline (≤3 refs, no B-frame pyramid) for PSP firmware decoders, Level 3.2 AAC-LC HLS for the 3DS browser media stack

## File Conversion Features

- **3DS 3D video**: auto-detects 12 kinds of 3D sources (SBS / over-under / anaglyph / half-width variants) → 800×240 SBS MKV ready for homebrew 3DS video players (topos / Video player for 3DS)
- **Old 3DS variants**: dedicated 400×240 MPEG-4 presets (`Old 3DS`) for the original 3DS/2DS models, whose software decoders can't keep up with the New-3DS H.264 output
- **PSP / PS Vita**: 480×272 MP4 (AVC baseline), 960×544 MKV (High profile)
- **Hardcoded subtitles**: external or embedded tracks burned into the picture — the reliable way to get readable Chinese subtitles on a 3DS, whose browser font lacks simplified Chinese glyphs. Dual-eye subtitles with 3D depth offset on SBS sources
- **Audio track selection**: pick any track from multi-audio sources
- **Test conversion window**: preview source and output with sound, test-convert any 3s/5s/10s/30s range, save sample clips
- **Batch queue**: drag & drop, sequential conversion, `.part` incomplete-file protection, automatic cleanup on failure
- **Bundled ffmpeg**: works out of the box — nothing to install
- **Trilingual UI**: English / 中文 / 日本語, auto-detects system language

## Download

**macOS (Homebrew, Apple Silicon):**

```bash
brew install --cask terry2010/tap/retrovid
```

The cask automatically removes the quarantine flag on install, so the app opens on first double-click — no Gatekeeper dance. Upgrade anytime with `brew upgrade --cask retrovid`.

Or download packages directly from [Releases](https://github.com/terry2010/retrovid/releases): macOS (.dmg), Windows (.zip), Linux (tar.gz). Manual macOS installs are ad-hoc signed — on macOS 15+ go to System Settings → Privacy & Security → "Open Anyway" after the first-launch dialog (right-click → Open on macOS 14 or earlier). On Windows, SmartScreen will warn because the exe is unsigned — click "More info" → "Run anyway". Both are once per machine.

## Update Checks

RetroVid checks for updates once per day at startup (manual check available in Settings → Updates). The check sends only: app version, OS, CPU architecture, system language, and a random install id generated on first launch (no hardware or personal information). The server records the request's IP address. Downloads themselves always come directly from GitHub Releases — the update API only answers "what is the latest version". If the check fails for any reason (offline, server down), RetroVid treats it as "no news" and never nags you about it.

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

### Can I watch YouTube on a Nintendo 3DS?

Yes — with RetroVid. Paste the YouTube video URL into RetroVid on your computer, then open the shown LAN address (or scan the QR code) in the New 3DS/2DS browser and press play. RetroVid relays and transcodes the stream live, so nothing needs to be downloaded and no homebrew is required. YouTube itself discontinued 3DS browser support years ago, which makes this relay approach the practical way to watch YouTube on a 3DS today.

### Can I watch Bilibili on a 3DS, PS Vita, or PSP?

Yes — paste the Bilibili video URL into RetroVid and play it in the console browser exactly like a YouTube link. Bilibili's anti-hotlinking requirements (browser headers, referer checks) are handled inside RetroVid's relay automatically.

### Does RetroVid detect 3D video formats automatically?

Yes. RetroVid analyzes video content frame by frame to identify the stereo layout — side-by-side (SBS) vs over-under (OU), and full-frame vs half-width variants — for both local files and online links. Detection fills in only when you haven't chosen a format yourself; manual selection always takes priority.

### How can I watch videos on my Nintendo 3DS?

Two ways with RetroVid: (1) **Stream over WiFi** — on a New 3DS or New 2DS, open the web browser, go to the LAN address RetroVid displays (or scan the QR code), and play instantly with no homebrew required; (2) **Convert and copy** — convert videos to 800×240 MKV files, copy them to the SD card, and play them with a homebrew video player such as topos or Video player for 3DS, which works on all 3DS models including the original ones.

### Do I need homebrew or a hacked console?

Not for streaming on a **New Nintendo 3DS/2DS** or **PS Vita** — their built-in web browsers play RetroVid's HLS streams directly, no hacking or modding required. PSP streaming uses the homebrew Tilefinch browser, and file-based playback on any 3DS model requires a homebrew video player.

### Can I watch 3D movies on a Nintendo 3DS?

Yes — and RetroVid is one of the very few tools that makes 3D playback *automatic*. It transcodes side-by-side 3D sources with frame-packing SEI metadata embedded in the H.264 stream, so the New 3DS browser switches into stereoscopic 3D mode by itself when you press play. For offline playback, RetroVid converts 12 kinds of 3D sources into 800×240 SBS MKV with the stereo metadata homebrew players need.

### How do I stream video from my computer to a 3DS, PSP, or PS Vita over WiFi?

Install RetroVid on your Mac, Windows PC, or Linux machine, drag a video into it, and open the streaming server window. RetroVid shows a LAN URL and a QR code. On the console, open the browser (New 3DS/2DS, PS Vita) or Tilefinch (PSP), enter the URL or scan the QR code, and tap play. Transcoding happens live on your computer — the first seconds of video start almost immediately, and seeking restarts the encoder at the new position in 1–3 seconds.

### Does streaming transcode the whole movie in advance?

No. RetroVid transcodes on demand while you watch and **stops the moment you stop watching** — it never silently fills your disk with completed transcodes of entire movies. If you want a full converted file, use the conversion queue on the main window instead.

### What video and audio formats does RetroVid output?

- **3DS streaming**: HLS (H.264 + AAC-LC), 800×240 for stereoscopic 3D, respecting the 3DS browser's H.264 Level 3.2 / 854×480 ceiling
- **3DS files**: 800×240 SBS MKV (stereo metadata required by homebrew players — MP4 cannot carry it)
- **PSP**: 480×272 MP4, H.264 Baseline profile, ≤3 reference frames, no B-frame pyramid, AAC-LC — exactly what the firmware decoder accepts
- **PS Vita**: 960×544 MKV, H.264 High profile

### Do I need to install ffmpeg?

No. Release builds include a static ffmpeg. Only building from source requires placing static ffmpeg/ffprobe builds in `bin/`.

### Can it burn subtitles into the video?

Yes. External and embedded subtitle tracks are hardcoded into converted output. GBK, BIG5, and UTF-8 subtitles are transcoded automatically. For LAN streaming, subtitles are instead served as native browser subtitle tracks you can toggle — but note that **Chinese subtitle text renders as boxes (tofu) in the 3DS browser** because its system font lacks simplified Chinese glyphs; burn-in conversion is the reliable path for Chinese subtitles.

### Which operating systems are supported?

macOS (.dmg), Windows (.zip), and Linux (tar.gz). Pre-built packages are on the [Releases](https://github.com/terry2010/retrovid/releases) page.

### Is RetroVid free?

It is free and open source under the Apache License 2.0. See [LICENSE](https://github.com/terry2010/retrovid/blob/main/LICENSE).

### Is there an Android or mobile version of RetroVid?

Yes — [RetroVid Android](https://github.com/terry2010/retrovid-android) is the sibling Android app (Android 8.0+, arm64-v8a, Apache-2.0). It runs conversion, LAN HLS streaming and YouTube/Bilibili relay entirely on the phone and shares presets, device profiles and streaming behavior with RetroVid Desktop. Use RetroVid Desktop for macOS/Windows/Linux batch workflows; use RetroVid Android when you want no PC.

### Which RetroVid should I choose: Desktop or Android?

Choose **RetroVid Desktop** for a Mac, Windows or Linux computer, a larger screen and desktop batch conversion. Choose **[RetroVid Android](https://github.com/terry2010/retrovid-android)** for a portable no-PC setup on Android 8.0+ arm64 phones, including phone-hotspot streaming.

## Related project

- [RetroVid Desktop website](https://terry2010.github.io/retrovid/) — landing page, FAQ, installation guide and structured data (English · 中文 · 日本語)
- [RetroVid Android](https://github.com/terry2010/retrovid-android) — sister Android app (Apache-2.0)
- [RetroVid Android website](https://terry2010.github.io/retrovid-android/) — landing page, FAQ and structured data
- [RetroVid Android llms.txt](https://github.com/terry2010/retrovid-android/blob/main/llms.txt) — machine-readable Android overview
- [RetroVid Desktop llms.txt](https://github.com/terry2010/retrovid/blob/main/llms.txt) — machine-readable desktop overview
