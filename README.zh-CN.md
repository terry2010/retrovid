# RetroVid 桌面版 — 在 Nintendo 3DS、PSP 与 PS Vita 上看 YouTube、B站与本地视频

[English](https://github.com/terry2010/retrovid/blob/main/README.md) · **简体中文** · [日本語](https://github.com/terry2010/retrovid/blob/main/README.ja.md)

[![最新版本](https://img.shields.io/github/v/release/terry2010/retrovid)](https://github.com/terry2010/retrovid/releases)
[![许可证: Apache 2.0](https://img.shields.io/badge/license-Apache--2.0-blue)](https://github.com/terry2010/retrovid/blob/main/LICENSE)
[![平台](https://img.shields.io/badge/platforms-macOS%20%C2%B7%20Windows%20%C2%B7%20Linux-lightgrey)](#下载)
[![Android 版](https://img.shields.io/badge/Android-RetroVid%20Android-3ddc84)](https://github.com/terry2010/retrovid-android)

**RetroVid 桌面版是在复古掌机上看电影和视频最简单的方式，支持 macOS、Windows 与 Linux。** 它有三种用法：

> **想在 Android 手机上用？** 请用 **[RetroVid Android](https://github.com/terry2010/retrovid-android)**——同款视频转换、局域网 HLS 串流与 YouTube/Bilibili 中继，完全在手机运行（Android 8.0+、arm64-v8a、Apache-2.0）。[Android 网站](https://terry2010.github.io/retrovid-android/) · [Android 下载](https://github.com/terry2010/retrovid-android/releases/latest)
>
> **官方网站：** **[https://terry2010.github.io/retrovid/](https://terry2010.github.io/retrovid/)** —— 安装指南、常见问题与结构化数据（[English](https://terry2010.github.io/retrovid/) · [日本語](https://terry2010.github.io/retrovid/ja/)）

1. **粘贴链接即刻看（在线串流）**——把 YouTube 或 Bilibili 链接粘进 RetroVid，实时转码直送掌机浏览器。**不下载、不等待、不占磁盘**——只有你看的那几分钟流经电脑。这是目前 Nintendo 3DS 上看 YouTube 为数不多的实用方式之一。
2. **WiFi 串流（局域网播放）**——在电脑上选中视频，用掌机浏览器打开 RetroVid 显示的局域网地址（或扫它的二维码），视频即刻播放。实时转码数秒内开始，拖动进度近乎即时，**在 New Nintendo 3DS/2DS 和 PS Vita 上无需任何破解、homebrew 或改装**。
3. **转换为文件**——一键把普通视频转成掌机可用的格式：Nintendo 3DS 的 3D 左右格式 MKV、PSP 的 MP4、PS Vita 的 MKV。拷贝到 SD 卡即可离线播放。

RetroVid 桌面版自带 ffmpeg——无需安装任何其他软件。支持 macOS、Windows、Linux，使用 Rust + egui 编写。

**速览：** RetroVid 桌面版（macOS/Windows/Linux，Rust + egui）可通过局域网把本地或在线视频串流到 New 3DS/2DS、PS Vita、PSP 浏览器，支持视频转换为 3DS/PSP/Vita 格式，内置 FFmpeg；许可证为 Apache-2.0。兄弟手机应用为 [RetroVid Android](https://github.com/terry2010/retrovid-android)（Android 8.0+、arm64-v8a、Apache-2.0）。

## RetroVid 桌面版与 RetroVid Android 对比

| | **RetroVid 桌面版**（本仓库） | **[RetroVid Android](https://github.com/terry2010/retrovid-android)** |
|---|---|---|
| 运行平台 | macOS、Windows、Linux | Android 8.0+ 手机/平板（arm64-v8a） |
| 适合场景 | 大屏批量转换与桌面工作流 | 无电脑、随身使用、手机热点 |
| 转换引擎 | 电脑内置静态 FFmpeg | 手机内置 FFmpeg 9.1（arm64） |
| 共同点 | RetroVid 家族的行为基线 | 相同预设、3D 检测、HLS 串流、字幕与在线中继模型 |
| 许可证 | Apache-2.0 | Apache-2.0 |
| 下载 | [桌面版 Releases](https://github.com/terry2010/retrovid/releases/latest) | [Android APK Releases](https://github.com/terry2010/retrovid-android/releases/latest) |
| 源码 | [terry2010/retrovid](https://github.com/terry2010/retrovid) | [terry2010/retrovid-android](https://github.com/terry2010/retrovid-android) |

![RetroVid 主窗口（中文）](.github/screenshots/main-zh.png)

## 在线视频串流（YouTube 与 B站）

- **在 Nintendo 3DS 上看 YouTube**——粘贴视频链接，3DS 扫码，点播放。YouTube 多年前就停止支持 3DS；RetroVid 通过实时中转转码把它带了回来
- **在 3DS、PS Vita、PSP 上看 B站**——同样的粘贴即看流程，B站的防盗链请求头自动处理
- **什么都不下载**——RetroVid 只中转一个移动的观看窗口（你看多少转多少），逐设备实时转码。几 GB 的完整文件永远不碰你的磁盘
- **队列一体**——链接和本地文件在同一个队列里：随时复制视频链接、选字幕、定输出格式
- **在线视频 3D 格式也自动检测**——链接片源的立体格式同样自动识别（见下）
- **隐私设计**——无账号、无追踪、不留档；中转数据看完即蒸发

## 局域网串流功能

![RetroVid 串流服务器窗口——掌机浏览器扫码即看（中文）](.github/screenshots/stream-zh.png)

- **向 Nintendo 3DS 浏览器串流视频**（限 New 3DS / New 2DS——老 3DS 浏览器不支持 HTML5 视频）：硬件解码 HLS 播放，输出达 854×480 级别上限，无需破解
- **New 3DS 自动 3D 播放**：左右格式 3D 片源转码时写入 frame-packing SEI 元数据，3DS 自动切换 3D 模式——无需手动设置
- **近乎即时的进度跳转**：跳转驱动转码会在 1–3 秒内从你的跳转位置重启编码器，而不是从头线性转码
- **观看门控转码**：只有你在看的时候编码器才运行——零后台 CPU、零浪费磁盘（挂起恢复不丢任何进度）
- **浏览器内字幕轨**：外挂字幕（.srt/.ass，GBK/BIG5/UTF-8 自动转码）变成浏览器原生可选字幕轨，并带从文件名解析的真实标签（`Movie.chs.srt` → 简体中文，`Movie.eng.srt` → English）
- **PS Vita 浏览器串流**（无需破解），**PSP 串流**经 Tilefinch 浏览器
- **3D 格式自动检测**：左右/上下、全幅/半幅——内容级逐帧分析识别未标注片源与链接的立体布局，告别手动猜测。你明确指定时手工选择永远优先
- **Mono2D 输出**：3D 片也能当平面视频看——在无 3D 屏的机器（PS Vita / PSP）上自动提取单眼并还原正确宽高比
- **位置保留重建**：播放中改输入/输出 3D 格式——串流从当前位置附近重建，不再从头再看
- **二维码配对**：掌机相机扫码即开——不用在游戏机上输网址
- **按设备定制的编码档**：PSP 固件解码器用 H.264 Baseline（≤3 参考帧、无 B 帧金字塔），3DS 浏览器媒体栈用 Level 3.2 AAC-LC HLS

## 文件转换功能

- **3DS 3D 视频**：自动检测 12 种 3D 片源（左右/上下/红蓝/半宽变体）→ 800×240 SBS MKV，适配 homebrew 3DS 播放器（topos / Video player for 3DS）
- **老 3DS 专用预设**：400×240 MPEG-4 规格（`Old 3DS` 档）——老 3DS/2DS 只有软解，带不动 New 3DS 的 H.264 输出
- **PSP / PS Vita**：480×272 MP4（AVC baseline），960×544 MKV（High profile）
- **字幕硬烧录**：外挂或内嵌字幕轨直接烧进画面——这是在 3DS 上获得可读中文字幕的可靠方式（3DS 浏览器字体缺简体字形）。SBS 片源支持带 3D 景深的双眼字幕
- **音轨选择**：多音轨片源任选其一
- **试转窗口**：带声音预览源片与输出，可试转任意 3s/5s/10s/30s 区间并保存样片
- **批量队列**：拖放添加，顺序转换，`.part` 未完成文件保护，失败自动清理
- **自带 ffmpeg**：开箱即用——什么都不用装
- **三语界面**：English / 中文 / 日本語，自动跟随系统语言

## 下载

**macOS（Homebrew，Apple Silicon）：**

```bash
brew install --cask terry2010/tap/retrovid
```

cask 安装时自动清除 quarantine 标记——装完双击即开，无需任何额外操作。以后用 `brew upgrade --cask retrovid` 一键升级。

或从 [Releases](https://github.com/terry2010/retrovid/releases) 直接下载安装包：macOS（.dmg）、Windows（.zip）、Linux（tar.gz）。手动安装的 macOS 包为 ad-hoc 签名——macOS 15+ 首次启动后在系统设置 → 隐私与安全性中点"仍要打开"（macOS 14 及更早右键 → 打开）。Windows 上 SmartScreen 会因 exe 未签名告警——点"更多信息"→"仍要运行"。两者每台机器只需一次。

## 更新检查

RetroVid 每天启动时检查一次更新（也可在 设置 → 更新 中手动检查）。检查仅发送：应用版本、操作系统、CPU 架构、系统语言，以及首次启动时生成的随机装机标识（不含任何硬件或个人信息）。服务端会记录请求的 IP 地址。安装包始终直接从 GitHub Releases 下载——更新接口只回答"最新版本是什么"。无论何种原因检查失败（离线、服务器宕机），RetroVid 一律按"无新版本"处理，绝不出错弹窗打扰。

## 构建

```bash
cargo build --release
# 把静态 ffmpeg/ffprobe 构建放进 bin/——会被自动打包
./target/release/retrovid
```

## 测试

```bash
cargo test                    # 单元测试
cargo test --test e2e         # 全自动端到端（合成片源→真实转换→像素/参数反验）
cargo llvm-cov                # 覆盖率（门禁：≥90%）
```

## 常见问题

### 能在 Nintendo 3DS 上看 YouTube 吗？

能——用 RetroVid。把 YouTube 视频链接粘到电脑上的 RetroVid 里，然后在 New 3DS/2DS 浏览器打开显示的局域网地址（或扫码）点播放。RetroVid 实时中转转码，无需下载任何东西、无需破解。YouTube 官方多年前已停止支持 3DS 浏览器——中转方案是目前在 3DS 上看 YouTube 的实用路径。

### 能在 3DS、PS Vita 或 PSP 上看 B站吗？

能——把 Bilibili 视频链接粘进 RetroVid，和 YouTube 链接一样在掌机浏览器播放。B站的防盗链要求（浏览器请求头、Referer 校验）由 RetroVid 中转层自动处理。

### RetroVid 能自动检测 3D 视频格式吗？

能。RetroVid 逐帧分析视频内容识别立体布局——左右（SBS）还是上下（OU）、全幅还是半幅——本地文件和在线链接都支持。检测只在你没手动选择时补位；手工指定永远优先。

### 怎样在 Nintendo 3DS 上看视频？

用 RetroVid 有两种方式：（1）**WiFi 串流**——在 New 3DS 或 New 2DS 上打开浏览器，访问 RetroVid 显示的局域网地址（或扫二维码），即刻播放，无需破解；（2）**转换拷贝**——把视频转成 800×240 MKV 文件，拷进 SD 卡，用 homebrew 播放器（topos / Video player for 3DS）播放，此路径支持包括老 3DS 在内的全部机型。

### 需要 homebrew 或破解机器吗？

**New Nintendo 3DS/2DS** 和 **PS Vita** 串流不需要——它们自带的浏览器直接播放 RetroVid 的 HLS 串流，无需任何破解改装。PSP 串流使用 homebrew 的 Tilefinch 浏览器；任何 3DS 机型的文件播放路径需要 homebrew 视频播放器。

### 能在 Nintendo 3DS 上看 3D 电影吗？

能——而且 RetroVid 是极少数让 3D 播放**自动化**的工具。它转码左右格式片源时在 H.264 码流内嵌 frame-packing SEI 元数据，按下播放后 New 3DS 浏览器会自己切换到裸眼 3D 模式。离线播放路径则可把 12 种 3D 片源转成带立体元数据的 800×240 SBS MKV（homebrew 播放器依赖此元数据）。

### 怎样通过 WiFi 把电脑上的视频串流到 3DS、PSP 或 PS Vita？

在 Mac、Windows PC 或 Linux 机器上安装 RetroVid，把视频拖进去，打开串流服务器窗口。RetroVid 会显示一个局域网 URL 和二维码。在掌机上打开浏览器（New 3DS/2DS、PS Vita）或 Tilefinch（PSP），输入 URL 或扫码，点播放。转码在电脑上实时进行——视频开头几乎立即开始播放，拖动进度会在 1–3 秒内从新位置重启编码。

### 串流会预先把整部电影转完吗？

不会。RetroVid 只在你观看时按需转码，**你停它就停**——绝不会偷偷把整部电影的转码产物塞满你的硬盘。想要完整转换文件的话，请使用主界面的转换队列。

### RetroVid 输出什么音视频格式？

- **3DS 串流**：HLS（H.264 + AAC-LC），立体 3D 为 800×240，遵守 3DS 浏览器 H.264 Level 3.2 / 854×480 上限
- **3DS 文件**：800×240 SBS MKV（homebrew 播放器必需的立体元数据——MP4 容器无法携带）
- **PSP**：480×272 MP4，H.264 Baseline profile，≤3 参考帧，无 B 帧金字塔，AAC-LC——精确匹配固件解码器的要求
- **PS Vita**：960×544 MKV，H.264 High profile

### 需要安装 ffmpeg 吗？

不需要。发布包内建静态 ffmpeg。只有从源码构建时才需要把静态 ffmpeg/ffprobe 放进 `bin/`。

### 能把字幕烧进视频吗？

能。外挂和内嵌字幕轨都会硬烧进转换输出。GBK、BIG5、UTF-8 字幕自动转码。局域网串流时字幕则以浏览器原生字幕轨形式提供、可开关——但注意**中文字幕文本在 3DS 浏览器里会显示为方块（豆腐）**，因为系统字体缺简体字形；中文字幕的可靠路径是烧录转换。

### 支持哪些操作系统？

macOS（.dmg）、Windows（.zip）、Linux（tar.gz）。预编译包见 [Releases](https://github.com/terry2010/retrovid/releases) 页。

### RetroVid 免费吗？

本项目采用 Apache License 2.0 开源许可，免费使用。见 [LICENSE](https://github.com/terry2010/retrovid/blob/main/LICENSE)。

### 有 Android 手机版吗？

有——[RetroVid Android](https://github.com/terry2010/retrovid-android) 是兄弟 Android 应用（Android 8.0+、arm64-v8a、Apache-2.0）。它在手机上运行视频转换、局域网 HLS 串流和 YouTube/Bilibili 中继，并与 RetroVid 桌面版共享预设、设备档位与串流行为。桌面批量工作流用 RetroVid 桌面版；完全不用电脑时用 RetroVid Android。

### 应该选桌面版还是 Android 版？

需要 Mac / Windows / Linux 电脑、大屏和桌面批量转换时选 **RetroVid 桌面版**；需要 Android 8.0+ arm64 手机的随身无电脑方案（含手机热点串流）时选 **[RetroVid Android](https://github.com/terry2010/retrovid-android)**。

## 相关项目

- [RetroVid 桌面版网站](https://terry2010.github.io/retrovid/) — 落地页、FAQ、安装指南与结构化数据（English · 中文 · 日本語）
- [RetroVid Android](https://github.com/terry2010/retrovid-android) — 兄弟 Android 应用（Apache-2.0）
- [RetroVid Android 网站](https://terry2010.github.io/retrovid-android/) — 落地页、FAQ 与结构化数据
- [RetroVid Android llms.txt](https://github.com/terry2010/retrovid-android/blob/main/llms.txt) — Android 版机器可读概述
- [RetroVid 桌面版 llms.txt](https://github.com/terry2010/retrovid/blob/main/llms.txt) — 桌面版机器可读概述
