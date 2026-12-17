#!/bin/bash
# CI Windows（git-bash）：下载 gyan.dev release essentials 静态构建到 bin/
# essentials 含 libass——下载后实测验证，缺则失败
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


url="https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip"
echo "==> $url"
download_resumable "$url" "$TMPD/ffwin.zip" 600
# 完整性核验（2026-12-16 五轮审计修复）——gyan.dev 提供 sha256 侧车
# （纯哈希格式）。覆盖 CDN/镜像/损坏；同源攻陷为固有残余（哈希同源）
curl -fsSL --retry 3 --max-time 60 "$url.sha256" -o "$TMPD/ffwin.zip.sha256" \
  || { echo "FATAL: sha256 sidecar unavailable"; exit 1; }
expected="$(awk '{print $1}' "$TMPD/ffwin.zip.sha256" | tr -d '[:space:]')"
actual="$(sha256sum "$TMPD/ffwin.zip" 2>/dev/null | awk '{print $1}' || shasum -a 256 "$TMPD/ffwin.zip" | awk '{print $1}')"
[ -n "$expected" ] && [ "$expected" = "$actual" ] || { echo "FATAL: sha256 mismatch: expected=$expected actual=$actual"; exit 1; }
echo "    sha256 verified: ${actual:0:16}..."
# git-bash 三连环坑（CI 两轮实证）：无 unzip；git-bash 自带 tar 是 GNU tar
# 不识 zip；且 windows 原生程序不认 git-bash 的 /tmp unix 路径——
# 唯一正确解：系统 bsdtar 全路径（win10+ 内置，原生支持 zip）+cygpath 转 windows 路径
TAR=/c/Windows/System32/tar.exe
mkdir -p "$TMPD/x"
"$TAR" -xf "$(cygpath -w "$TMPD/ffwin.zip")" -C "$(cygpath -w "$TMPD/x")"

mkdir -p bin
cp "$TMPD"/x/ffmpeg-*-essentials_build/bin/ffmpeg.exe bin/
cp "$TMPD"/x/ffmpeg-*-essentials_build/bin/ffprobe.exe bin/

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
