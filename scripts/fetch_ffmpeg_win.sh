#!/bin/bash
# CI Windows（git-bash）：下载 windows 静态构建 ffmpeg+ffprobe 到 bin/
# 源=FFmpeg-Builds org（原 BtbN 仓库已迁移；gyan.dev 封锁 GitHub runner IP 后切换）
# libass/zimg 下载后实测验证，缺则失败
set -euo pipefail

TMPD="$(mktemp -d)"
trap 'rm -rf "$TMPD"' EXIT

# sha256 核验工具——mac/git-bash 双形（windows 有 sha256sum，mac 用 shasum）
sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | awk '{print $1}'
  else shasum -a 256 "$1" | awk '{print $1}'; fi
}

# 续传重试下载（v1.0.17 死亡螺旋根修）——curl --retry 的重试每次从零开始：
# 吞吐不足时单次 max-time 内下不完大包=数学上永远不可能完成（windows 腿
# 两轮烧穿实证）。-C - 断点续传让进度单调累积（gyan/martin-riedl/GitHub
# releases CDN 均实测支持 Range 206）；--speed-limit/--speed-time 杀"连接活着但零吞吐"的假进展
download_resumable() {
  local url="$1" out="$2" maxtime="$3"
  local attempt
  for attempt in 1 2 3 4 5 6; do
    if curl -fsSL -C - --max-time "$maxtime" --speed-limit 10240 --speed-time 30 "$url" -o "$out"; then
      return 0
    fi
    # curl 可能在写完最后一字节后被 max-time 判败；下一轮 -C - 又会因
    # offset=全长被服务器 416 秒拒。失败分支先核验已有文件——完整即成功。
    if [ -n "${4:-}" ] && [ -f "$out" ] && [ "$(sha256_of "$out")" = "${4:-}" ]; then
      echo "    download complete despite curl error — sha256 已核验"
      return 0
    fi
    echo "    download attempt $attempt incomplete — 断点续传重试"
    if [ "$attempt" = 6 ]; then
      echo "FATAL: download failed after 6 attempts: $url"
      return 1
    fi
    sleep 5
  done
}


# 源切换（2026-12-17 v1.0.17 实证）：gyan.dev 对 GitHub Actions runner IP
# 硬返 503（数据中心 IP 封锁——本机同 URL 200 正常，runner 秒拒六连）。
# FFmpeg-Builds 托管于 GitHub releases=runner 自家 CDN（实测 24MB/s vs gyan 378KB/s）。
# 上游仓库已从 BtbN/FFmpeg-Builds 迁移到 FFmpeg-Builds/FFmpeg-Builds；
# 必须使用迁移后的 canonical org URL，不依赖永久重定向。
#
# 钉版纪律（2026-12-20 审计根修）：autobuild 的 latest 是滚动标签，且 zip
# 非可复现构建——同一 ffmpeg revision 每天 zip 字节也会变。任何 latest+固定
# 摘要都会在 24h 内 fail closed。这里固定 dated autobuild-2026-12-30-12-43
# 资产；标签理论上仍可被上游删除/移动，但仓库内摘要保证任何变化 fail closed。
# 上游会定期清理旧 autobuild（2026-12-31 实证：2026-12-17 资产已 404，
# v1.3.2 Windows job 因下载失败）；发版前发现 404 时按本节流程人工换钉版。
# 摘要已按该 URL 实际下载核验（与上游 checksums.sha256 一致），zip 内
# ffmpeg.exe 含 libass/zscale/x264/subtitles 字符串，布局含
# bin/ffmpeg.exe+ffprobe.exe。升级时必须人工重新下载、核对
# 上游 checksums.sha256、检查能力后同步更新 URL+摘要，不能静默换二进制。
# 选型 n9.1 分支 gpl 静态版：x264 是 RetroVid 3ds 系预设硬依赖，lgpl 版出局。
url="https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-12-30-12-43/ffmpeg-n9.1-69-g8cae55430e-win64-gpl-9.1.zip"
expected_sha256="229037dcf5399c9b3b510bbbe32f8a4b01b975c4a27071c009c6fe8420efcf27"
echo "==> $url"
download_resumable "$url" "$TMPD/ffwin.zip" 600 "$expected_sha256"
# 上游在该 autobuild tag 提供 checksums.sha256，但仓库内摘要是独立固定值：
# 即使上游侧车被替换/标签误改，也不会静默进入构建。
actual_sha256="$(sha256_of "$TMPD/ffwin.zip")"
if [ "$actual_sha256" != "$expected_sha256" ]; then
  echo "FATAL: FFmpeg-Builds SHA-256 mismatch: expected=$expected_sha256 actual=$actual_sha256"
  exit 1
fi
echo "SHA-256 verified: ${actual_sha256:0:16}..."

# git-bash 三连环坑（CI 两轮实证）：无 unzip；git-bash 自带 tar 是 GNU tar
# 不识 zip；且 windows 原生程序不认 git-bash 的 /tmp unix 路径——
# 唯一正确解：系统 bsdtar 全路径（win10+ 内置，原生支持 zip）+cygpath 转 windows 路径
TAR=/c/Windows/System32/tar.exe
mkdir -p "$TMPD/x"
"$TAR" -xf "$(cygpath -w "$TMPD/ffwin.zip")" -C "$(cygpath -w "$TMPD/x")"

mkdir -p bin
shopt -s nullglob
roots=("$TMPD"/x/ffmpeg-*/)
[ "${#roots[@]}" -eq 1 ] || { echo "FATAL: unexpected FFmpeg archive root count: ${#roots[@]}"; exit 1; }
root_dir="${roots[0]}"
cp "${root_dir}bin/ffmpeg.exe" bin/
cp "${root_dir}bin/ffprobe.exe" bin/

[ -f bin/ffmpeg.exe ] && [ -f bin/ffprobe.exe ] || { echo "FATAL: bin/*.exe missing after fetch"; exit 1; }

filters_out="$(bin/ffmpeg.exe -hide_banner -filters 2>/dev/null || true)"
if grep -q subtitles <<< "$filters_out"; then
  echo "libass 验证通过（subtitles 滤镜存在）"
else
  echo "FATAL: libass missing — subtitles filter not found"
  exit 1
fi

# zimg 能力门：zscale 滤镜存在（转换画质链硬依赖——缺失即构建失败）
if grep -q zscale <<< "$filters_out"; then
  echo "zimg 验证通过（zscale 滤镜存在）"
else
  echo "FATAL: zimg missing — zscale filter not found"
  exit 1
fi
echo "ffmpeg ready: $(bin/ffmpeg.exe -version 2>/dev/null | head -1 | cut -c1-70)"

# ═══ yt-dlp 捆绑（URL Relay——钉版+sha256 同 ffmpeg 纪律）═══
# x64 资产；arm64 windows 未入 CI 矩阵（入矩时补 yt-dlp_arm64.exe 钉版）
YTDLP_VER="2026.12.12"
YTDLP_SHA256="4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6"
yurl="https://github.com/yt-dlp/yt-dlp/releases/download/$YTDLP_VER/yt-dlp.exe"
echo "==> $yurl"
download_resumable "$yurl" "$TMPD/yt-dlp.exe" 300 "$YTDLP_SHA256"
actual="$(sha256_of "$TMPD/yt-dlp.exe")"
[ "$YTDLP_SHA256" = "$actual" ] || { echo "FATAL: sha256 mismatch for yt-dlp.exe: expected=$YTDLP_SHA256 actual=$actual"; exit 1; }
echo "    sha256 verified: ${actual:0:16}..."
cp "$TMPD/yt-dlp.exe" bin/yt-dlp.exe
# 能力门：版本输出一致
yver="$(bin/yt-dlp.exe --version 2>/dev/null || true)"
if [ "$yver" = "$YTDLP_VER" ]; then
  echo "yt-dlp ready: $yver"
else
  echo "FATAL: yt-dlp.exe version mismatch or broken: got '$yver' want '$YTDLP_VER'"
  exit 1
fi
