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


# sha256 核验工具——mac 无 sha256sum 用 shasum（跨平台）
sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | awk '{print $1}';
  else shasum -a 256 "$1" | awk '{print $1}'; fi
}

for tool in ffmpeg ffprobe; do
  url="https://ffmpeg.martin-riedl.de/redirect/latest/$OS/$ARCH/release/$tool.zip"
  echo "==> $url"
  # 完整性核验（2026-12-16 五轮审计修复——供应链硬ening）：
  # 裸 TLS 信任单服务器+CDN 全路径是二进制供应链缺口——ffmpeg 随发布
  # 分发进所有用户机器，被污染=全用户端 RCE。上游在版本化树提供
  # .sha256 侧车：截获 307 的 location（相对路径拼主机），同源取侧车核验。
  # 覆盖威胁=CDN 边缘污染/下载损坏/镜像劫持；同源服务器完全攻陷不在
  # 覆盖范围（哈希同源分发）——那是上游签名缺位的固有残余风险
  # HEAD 对该端点行为不稳（cloudflare 边缘节点间歇丢 location 头——
  # 实证同一分钟内成败交替）——用 GET+Range 首字节探测+%{redirect_url}
  # 截获（curl 自动解相对 location 为绝对 URL，免手工拼主机）
  vurl="$(curl -s -o /dev/null -r 0-0 -w '%{redirect_url}' --max-time 60 "$url")"
  [ -n "$vurl" ] || { echo "FATAL: redirect resolution failed for $url"; exit 1; }
  download_resumable "$vurl" "$TMPD/$tool.zip" 300
  curl -fsSL --retry 3 --max-time 60 "$vurl.sha256" -o "$TMPD/$tool.zip.sha256" \
    || { echo "FATAL: sha256 sidecar unavailable for $tool"; exit 1; }
  expected="$(awk '{print $1}' "$TMPD/$tool.zip.sha256")"
  actual="$(sha256_of "$TMPD/$tool.zip")"
  [ "$expected" = "$actual" ] || { echo "FATAL: sha256 mismatch for $tool: expected=$expected actual=$actual"; exit 1; }
  echo "    sha256 verified: ${actual:0:16}..."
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
