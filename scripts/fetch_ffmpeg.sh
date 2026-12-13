#!/bin/bash
# CI/本地通用：下载 martin-riedl release 静态 ffmpeg+ffprobe 到 bin/（mac+linux）
# 用法: bash scripts/fetch_ffmpeg.sh <macos|linux> <arm64|amd64>
# martin-riedl 构建全平台含 libass（字幕烧录铁律）——下载后实测验证，缺则失败
set -euo pipefail
OS="${1:?usage: fetch_ffmpeg.sh <macos|linux> <arm64|amd64>}"
ARCH="${2:?usage: fetch_ffmpeg.sh <macos|linux> <arm64|amd64>}"

mkdir -p bin
TMPD="$(mktemp -d)"
trap 'rm -rf "$TMPD"' EXIT

for tool in ffmpeg ffprobe; do
  url="https://ffmpeg.martin-riedl.de/redirect/latest/$OS/$ARCH/release/$tool.zip"
  echo "==> $url"
  curl -fsSL --retry 3 --max-time 300 "$url" -o "$TMPD/$tool.zip"
  unzip -o -q "$TMPD/$tool.zip" -d bin/
  chmod +x "bin/$tool" 2>/dev/null || true
done

[ -x bin/ffmpeg ] && [ -x bin/ffprobe ] || { echo "FATAL: bin/ binaries missing after fetch"; exit 1; }

# 能力门：subtitles 滤镜存在 = libass 在（铁律验证——缺失即构建失败）
filters_out="$(bin/ffmpeg -hide_banner -filters 2>/dev/null || true)"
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
echo "ffmpeg ready: $(bin/ffmpeg -version 2>/dev/null | head -1 | cut -c1-70)"
