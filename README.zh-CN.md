# RetroVid

[English](README.md) · **简体中文** · [日本語](README.ja.md)

复古掌机视频转换器——把普通视频一键转成 **3DS / PSP / PS Vita** 可播放的格式。

![RetroVid 主界面（中文）](.github/screenshots/main-zh.png)

## 特性

- **3DS 3D 视频**：SBS/上下/红蓝/HSBS 等 12 种 3D 片源自动识别 → topos 可用的 800×240 SBS MKV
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

## 许可

**Business Source License 1.1**——源码可见、可改、可非商用使用；禁止商用竞品。
每个版本发布满 **4 年**后自动转为 **Apache-2.0**（真开源）。详见 [LICENSE](LICENSE)。

捆绑的 FFmpeg 为 GPL 许可的独立程序（mere aggregation），其源码与许可信息见 [NOTICE](NOTICE)。
