#!/bin/bash
# RetroVid Linux 打包（CI）：release 二进制+ffmpeg → tar.gz
# 布局：retrovid 与 bin/ffmpeg 同级——bundled_dir() 向上逐级找 bin/ 即命中
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(grep '^version' Cargo.toml | head -1 | sed 's/.*"\(.*\)"/\1/')
STAGE="target/release/retrovid-linux-x64"
OUT="target/release/RetroVid-${VERSION}-linux-x64.tar.gz"

echo "==> 组装 $STAGE"
rm -rf "$STAGE"
mkdir -p "$STAGE/bin"
cp target/release/retrovid "$STAGE/"
cp bin/ffmpeg bin/ffprobe "$STAGE/bin/"
# yt-dlp 捆绑（URL Relay 在线观看——缺失视同致命）
if [ -f bin/yt-dlp ]; then
    cp bin/yt-dlp "$STAGE/bin/"
    echo "    yt-dlp 已捆绑"
else
    echo "FATAL: bin/yt-dlp 不存在——在线观看功能必须捆绑（先跑 scripts/fetch_ffmpeg.sh）"
    exit 1
fi
chmod +x "$STAGE/bin/"*
mkdir -p "$STAGE/licenses"
cp assets/fonts/OFL.txt "$STAGE/licenses/"
cp NOTICE "$STAGE/licenses/"
cp assets/licenses/ffmpeg-gplv3.txt "$STAGE/licenses/"

echo "==> 打 tar.gz: $OUT"
rm -f "$OUT"
tar -czf "$OUT" -C target/release "$(basename "$STAGE")"
[ -f "$OUT" ] || { echo "FATAL: tar.gz 未生成"; exit 1; }
echo "✅ 完成: $OUT ($(du -h "$OUT" | cut -f1))"
