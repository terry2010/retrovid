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
# 两轮烧穿实证）。-C - 断点续传让进度单调累积（martin-riedl 实测支持
# Range 206）；--speed-limit/--speed-time 杀"连接活着但零吞吐"的假进展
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

# sha256 核验工具——mac 无 sha256sum 用 shasum（跨平台）
sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | awk '{print $1}';
  else shasum -a 256 "$1" | awk '{print $1}'; fi
}

# 钉版供应链（2026-12-20 审计根修）：此前解析 redirect/latest 再用同源
# .sha256 侧车核验——能发现传输损坏，但上游每次滚动 latest 都会静默换入
# 未审查二进制。此处固定版本化 URL+仓库内摘要：上游滚动不影响 CI，人工
# 审核新版本时才同步更新 URL 与摘要。四组摘要均从上游 .sha256 侧车核对；
# macos/arm64 ffmpeg 另在本机实跑验证 subtitles+zscale 能力。
case "$OS/$ARCH" in
  macos/arm64)
    VER="1795207104_9.1"
    FFMPEG_SHA256="1f66e9a690a7f1c9e60b012379f8869c11818d1797f45b21dbb2f2564ba61ae1"
    FFPROBE_SHA256="6ef2df5f575042923a28537ab37adf936f28bf3e7b85de23a1447ed447ec1dbd"
    ;;
  macos/amd64)
    VER="1795212433_9.1"
    FFMPEG_SHA256="35b3d82cccc2c1d644d49d15f5e57eb913a08ef68f798042c90eecec62c51f1e"
    FFPROBE_SHA256="41ca7b7cba7992e33f1da3f1bf54db8ec103a4d387b1bfac3162062e8b1074ad"
    ;;
  linux/arm64)
    VER="1795204341_9.1"
    FFMPEG_SHA256="e42242dd20b01cf9fe6cff1902b6e5e72be07c2b551d95abc8f332cdb0ff7d86"
    FFPROBE_SHA256="a1561aa2136bce9f51dac9b13be4480466a3031f82907d551619dcdc3b867ccc"
    ;;
  linux/amd64)
    VER="1795205506_9.1"
    FFMPEG_SHA256="707d4fa675932cc310e39e1506ac9224049786119689e345fed1c453a8a0896e"
    FFPROBE_SHA256="5e4c53c9c86d6371027efa83d62c2cea00e02ded0234d8cc952d06c9259e4b33"
    ;;
  *)
    echo "FATAL: unsupported ffmpeg pin matrix entry: $OS/$ARCH"
    exit 1
    ;;
esac

for tool in ffmpeg ffprobe; do
  url="https://ffmpeg.martin-riedl.de/download/$OS/$ARCH/$VER/$tool.zip"
  if [ "$tool" = ffmpeg ]; then expected="$FFMPEG_SHA256"; else expected="$FFPROBE_SHA256"; fi
  echo "==> $url"
  download_resumable "$url" "$TMPD/$tool.zip" 300 "$expected"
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

# ═══ yt-dlp 捆绑（URL Relay——docs/URL_RELAY.md 裁决：绑定本地二进制，
# 不做运行时自更新；失效窗口=hotfix 发版响应）═══
# 钉版供应链同 ffmpeg 纪律：版本固定+仓库内 sha256 核验。摘要对照上游
# release SHA2-256SUMS（2026.12.12）；升级=人工审核后同步版本与摘要
YTDLP_VER="2026.12.12"
case "$OS/$ARCH" in
  macos/*)        YTDLP_ASSET="yt-dlp_macos";        YTDLP_SHA256="1f5896e8d8f6a29c97ce1b9831923284cbe852d086a52b9d7286065e5bbed619" ;;
  linux/amd64)    YTDLP_ASSET="yt-dlp_linux";        YTDLP_SHA256="57fb976d662123be366065e364f0f4a8924007c2988c7b1ca3b309201333cc7a" ;;
  linux/arm64)    YTDLP_ASSET="yt-dlp_linux_aarch64"; YTDLP_SHA256="13bfe554bc33a4c476a57f95484ddc3003a67d57381002ce2193005b84cbb81a" ;;
  *) echo "FATAL: no yt-dlp asset for $OS/$ARCH"; exit 1 ;;
esac
yurl="https://github.com/yt-dlp/yt-dlp/releases/download/$YTDLP_VER/$YTDLP_ASSET"
echo "==> $yurl"
download_resumable "$yurl" "$TMPD/yt-dlp" 300 "$YTDLP_SHA256"
actual="$(sha256_of "$TMPD/yt-dlp")"
[ "$YTDLP_SHA256" = "$actual" ] || { echo "FATAL: sha256 mismatch for yt-dlp: expected=$YTDLP_SHA256 actual=$actual"; exit 1; }
echo "    sha256 verified: ${actual:0:16}..."
cp "$TMPD/yt-dlp" bin/yt-dlp
chmod +x bin/yt-dlp
# 能力门：版本输出一致（二进制健康证据——损坏/架构错配即失败）
yver="$(bin/yt-dlp --version 2>/dev/null || true)"
if [ "$yver" = "$YTDLP_VER" ]; then
  echo "yt-dlp ready: $yver"
else
  echo "FATAL: yt-dlp version mismatch or broken binary: got '$yver' want '$YTDLP_VER'"
  exit 1
fi
