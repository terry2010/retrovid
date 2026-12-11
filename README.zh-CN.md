# RetroVid — 3DS / PSP / PS Vita 视频转换器

[English](README.md) · **简体中文** · [日本語](README.ja.md)

RetroVid 是一款桌面视频转换工具，可把普通视频一键转成 **Nintendo 3DS**（含 3D 左右格式）、**PSP** 和 **PS Vita** 可播放的格式。内置 ffmpeg，无需安装任何其他依赖。支持 macOS、Windows 和 Linux，使用 Rust 与 egui 图形界面框架开发。

![RetroVid 主界面（中文）](.github/screenshots/main-zh.png)

## 特性

- **3DS 3D 视频**：自动识别 12 种 3D 片源（SBS / 上下 / 红蓝 / 半宽变体）→ 可供 topos 3DS 视频播放器使用的 800×240 SBS MKV
- **PSP / PS Vita**：480×272 MP4（AVC baseline）、960×544 MKV（High profile）
- **硬字幕烧录**：外挂/内嵌字幕（GBK/BIG5/UTF-8 自动转码），SBS 片源支持双眼字幕+3D 深度偏移
- **音轨选择**：多音轨源任意选轨
- **测试转换弹窗**：有声预览原片+成品、任意选段试转 3s/5s/10s/30s、样片另存为
- **批量队列**：拖拽入队、顺序转换、`.part` 半成品保护、失败自动清理
- **内置 ffmpeg**：开箱即用，无需安装任何依赖
- **三语界面**：English / 中文 / 日本語，自动跟随系统语言

## 下载

见 [Releases](../../releases) 页面：macOS（.dmg）、Windows（.zip）、Linux（tar.gz）。

macOS 版本为 ad-hoc 签名——首次打开请右键 → 打开。

## 构建

```bash
cargo build --release
# ffmpeg/ffprobe 静态构建放入 bin/ 目录即自动捆绑识别
./target/release/retrovid
```

## 测试

```bash
cargo test                    # 单元测试
cargo test --test e2e         # 全自动 e2e（合成片源→真实转换→像素/参数反验）
cargo llvm-cov                # 覆盖率（门禁 ≥90%）
```

## 常见问题

### RetroVid 是什么？

RetroVid 是一款免费、源码可见的桌面应用，用于把视频文件转换为 Nintendo 3DS、PSP 和 PS Vita 可播放的格式。支持 3DS 3D 输出、硬字幕烧录、音轨选择和批量转换。

### 支持哪些设备和格式？

- **Nintendo 3DS**：3D 视频输出为 800×240 左右并排（SBS）MKV，适用于 topos 播放器
- **PSP 和 PS Vita**：480×272 MP4（AVC baseline）与 960×544 MKV（High profile）

### 需要安装 ffmpeg 吗？

不需要。发布版已内置静态 ffmpeg。只有从源码构建时才需要把静态版 ffmpeg/ffprobe 放入 `bin/` 目录。

### 能把 3D 视频转成 3DS 格式吗？

可以。RetroVid 能识别 12 种 3D 片源，包括左右、上下、红蓝和半宽布局，并输出 800×240 SBS MKV。

### 能把字幕烧录进视频吗？

可以。外挂与内嵌字幕都会硬烧录到输出视频中，GBK、BIG5 和 UTF-8 字幕会自动转码。

### 支持哪些操作系统？

macOS（.dmg）、Windows（.zip）和 Linux（tar.gz）。预编译安装包见 [Releases](../../releases) 页面。

### RetroVid 免费吗？

非商用免费使用，许可证为 Business Source License 1.1，禁止商用竞品。每个版本发布满 4 年后自动转为 Apache-2.0。详见 [LICENSE](LICENSE)。

## 许可

**Business Source License 1.1**——源码可见、可改、可非商用使用；禁止商用竞品。
每个版本发布满 **4 年**后自动转为 **Apache-2.0**（真开源）。详见 [LICENSE](LICENSE)。

捆绑的 FFmpeg 为 GPL 许可的独立程序（mere aggregation），其源码与许可信息见 [NOTICE](NOTICE)。
