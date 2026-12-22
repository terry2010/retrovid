#!/bin/bash
# RetroVid Windows 打包（CI git-bash）：release 二进制+ffmpeg → zip
# 布局：retrovid.exe 与 bin/ffmpeg.exe 同级——bundled_dir() 向上逐级找 bin/ 即命中
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(grep '^version' Cargo.toml | head -1 | sed 's/.*"\(.*\)"/\1/')
STAGE="target/release/retrovid-windows-x64"
OUT="target/release/RetroVid-${VERSION}-windows-x64.zip"

echo "==> 组装 $STAGE"
rm -rf "$STAGE"
mkdir -p "$STAGE/bin"
cp target/release/retrovid.exe "$STAGE/"
cp bin/ffmpeg.exe bin/ffprobe.exe "$STAGE/bin/"
# yt-dlp 捆绑（URL Relay 在线观看——缺失视同致命，与 macOS 同纪律）
if [ -f bin/yt-dlp.exe ]; then
    cp bin/yt-dlp.exe "$STAGE/bin/"
    echo "    yt-dlp 已捆绑"
else
    echo "FATAL: bin/yt-dlp.exe 不存在——在线观看功能必须捆绑（先跑 fetch_ffmpeg_win.sh）"
    exit 1
fi
# 许可证随包分发
mkdir -p "$STAGE/licenses"
cp assets/fonts/OFL.txt "$STAGE/licenses/"
cp NOTICE "$STAGE/licenses/"
cp assets/licenses/ffmpeg-gplv3.txt "$STAGE/licenses/"

echo "==> 打 zip: $OUT"
rm -f "$OUT"
OUT_ABS="$(cd "$(dirname "$OUT")" && pwd)/$(basename "$OUT")"
# 系统 bsdtar 全路径+cygpath——-a 按 .zip 后缀自动选 zip 写格式（GNU tar 无此能力）
TAR=/c/Windows/System32/tar.exe
# 显式列文件而非 '.'——避免 zip 内 './' 前缀（部分解压工具会产生点目录困惑）
"$TAR" -a -c -f "$OUT_ABS" -C "$STAGE" retrovid.exe bin licenses
[ -f "$OUT" ] || { echo "FATAL: zip 未生成"; exit 1; }
echo "✅ 完成: $OUT ($(du -h "$OUT" | cut -f1))"
