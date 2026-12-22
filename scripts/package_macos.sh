#!/bin/bash
# RetroVid macOS 打包：release 构建 → .app bundle → .dmg
set -euo pipefail
cd "$(dirname "$0")/.."

APP_NAME="RetroVid"
BUNDLE_ID="com.retrovid.app"
VERSION=$(grep '^version' Cargo.toml | head -1 | sed 's/.*"\(.*\)"/\1/')

echo "==> 1/4 release 构建"
cargo build --release

echo "==> 2/4 组装 .app"
APP_DIR="target/release/${APP_NAME}.app"
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources/bin"

cp target/release/retrovid "$APP_DIR/Contents/MacOS/retrovid"
# 开源字体许可证随包分发（OFL 合规）
mkdir -p "$APP_DIR/Contents/Resources/licenses"
cp assets/fonts/OFL.txt "$APP_DIR/Contents/Resources/licenses/"
cp NOTICE "$APP_DIR/Contents/Resources/licenses/"
cp assets/licenses/ffmpeg-gplv3.txt "$APP_DIR/Contents/Resources/licenses/"
# 捆绑 ffmpeg/ffprobe（开发者需先下载静态构建到 bin/）
if [ -f bin/ffmpeg ] && [ -f bin/ffprobe ]; then
    cp bin/ffmpeg bin/ffprobe "$APP_DIR/Contents/Resources/bin/"
    echo "    ffmpeg 已捆绑"
else
    echo "FATAL: bin/ffmpeg|ffprobe 不存在——发布包必须捆绑静态 ffmpeg（先跑 scripts/fetch_ffmpeg.sh）"
    exit 1
fi
# yt-dlp 捆绑（URL Relay 在线观看——缺失=在线功能整体死亡，视同致命）
if [ -f bin/yt-dlp ]; then
    cp bin/yt-dlp "$APP_DIR/Contents/Resources/bin/"
    echo "    yt-dlp 已捆绑"
else
    echo "FATAL: bin/yt-dlp 不存在——在线观看功能必须捆绑（先跑 scripts/fetch_ffmpeg.sh）"
    exit 1
fi
chmod +x "$APP_DIR/Contents/Resources/bin/"*

# 图标（可选）
if [ -f assets/icon.icns ]; then
    cp assets/icon.icns "$APP_DIR/Contents/Resources/icon.icns"
fi

cat > "$APP_DIR/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>${APP_NAME}</string>
    <key>CFBundleDisplayName</key><string>${APP_NAME}</string>
    <key>CFBundleIdentifier</key><string>${BUNDLE_ID}</string>
    <key>CFBundleVersion</key><string>${VERSION}</string>
    <key>CFBundleShortVersionString</key><string>${VERSION}</string>
    <key>CFBundleExecutable</key><string>retrovid</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleIconFile</key><string>icon</string>
    <key>LSMinimumSystemVersion</key><string>12.0</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

# ad-hoc 签名（无开发者账号时的本机可用签名；公证需开发者账号）
echo "==> 3/4 ad-hoc 签名"
codesign --force --deep --sign - "$APP_DIR" 2>/dev/null || echo "    签名跳过（无 codesign 环境）"

echo "==> 4/4 打 .dmg"
DMG="target/release/${APP_NAME}-${VERSION}-macos.dmg"
rm -f "$DMG"
hdiutil create -volname "$APP_NAME" -srcfolder "$APP_DIR" -ov -format UDZO "$DMG" 2>/dev/null || {
    echo "    hdiutil 不可用，仅产出 .app"
}
echo ""
echo "✅ 完成: $APP_DIR"
[ -f "$DMG" ] && echo "✅ 完成: $DMG"
