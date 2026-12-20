#!/bin/bash
# CI Windows（git-bash）：下载 windows 静态构建 ffmpeg+ffprobe 到 bin/
# 源=BtbN FFmpeg-Builds（gyan.dev 封锁 GitHub runner IP 后切换，详见下方注释）
# libass/zimg 下载后实测验证，缺则失败
set -euo pipefail

TMPD="$(mktemp -d)"
trap 'rm -rf "$TMPD"' EXIT

# 续传重试下载（v1.0.17 死亡螺旋根修）——curl --retry 的重试每次从零开始：
# 吞吐不足时单次 max-time 内下不完大包=数学上永远不可能完成（windows 腿
# 两轮烧穿实证）。-C - 断点续传让进度单调累积（gyan/martin-riedl 均实测
# 支持 Range 206）；--speed-limit/--speed-time 杀"连接活着但零吞吐"的假进展
download_resumable() {
  local url="$1" out="$2" maxtime="$3"
  local attempt
  for attempt in 1 2 3 4 5 6; do
    if curl -fsSL -C - --max-time "$maxtime" --speed-limit 10240 --speed-time 30 "$url" -o "$out"; then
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
# BtbN 构建托管于 GitHub releases=runner 自家 CDN（实测 24MB/s vs gyan 378KB/s）。
# 选型 n9.1 分支 gpl 静态版：与 gyan essentials 同代 ffmpeg 9.1+GPL 家族持平
# （x264 是 RetroVid 3ds 系预设硬依赖，lgpl 版无 x264 出局）；libass/zimg
# 已由 BtbN 构建脚本实证含入（50-libass.sh/50-zimg.sh）+下方能力门双保险。
url="https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-n9.1-latest-win64-gpl-9.1.zip"
expected_sha256="6fc0016f519369a9de7d580c2f5c114074087ac5e9cf03062559a37765ca54e4"
echo "==> $url"
download_resumable "$url" "$TMPD/ffwin.zip" 600
# BtbN 不提供 sha256 侧车，故在仓库固定已审查资产摘要。latest URL 若上游滚动
# 更新，摘要门会 fail closed；仅在人工核实版本/能力后更新此值，不能静默换二进制。
sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | awk '{print $1}'
  else shasum -a 256 "$1" | awk '{print $1}'; fi
}
actual_sha256="$(sha256_of "$TMPD/ffwin.zip")"
if [ "$actual_sha256" != "$expected_sha256" ]; then
  echo "FATAL: BtbN FFmpeg SHA-256 mismatch: expected=$expected_sha256 actual=$actual_sha256"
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
cp "$TMPD"/x/ffmpeg-*/bin/ffmpeg.exe bin/
cp "$TMPD"/x/ffmpeg-*/bin/ffprobe.exe bin/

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
