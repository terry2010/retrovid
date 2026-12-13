#!/bin/bash
# CI 用：发版后同步 homebrew-tap 的 cask（version+sha256）
# 用法: GH_TOKEN=xxx bash scripts/update_homebrew_tap.sh v0.9.20 path/to/RetroVid-0.9.20-macos.dmg
# token 需要 repo scope（classic）或 homebrew-tap 仓库写权限（fine-grained）——
# 缺失时调用方应跳过本脚本（CI 条件执行），不阻塞发布
set -euo pipefail
TAG="${1:?usage: update_homebrew_tap.sh vX.Y.Z dmg-path}"
DMG="${2:?dmg path required}"
VERSION="${TAG#v}"
SHA=$(shasum -a 256 "$DMG" | awk '{print $1}')
echo "==> tap 同步: $VERSION sha256=$SHA"

TMPD="$(mktemp -d)"
trap 'rm -rf "$TMPD"' EXIT
git clone -q "https://x-access-token:${GH_TOKEN}@github.com/terry2010/homebrew-tap.git" "$TMPD/tap"
cd "$TMPD/tap"

python3 - "$VERSION" "$SHA" << 'PYEOF'
import re, sys
version, sha = sys.argv[1], sys.argv[2]
p = 'Casks/retrovid.rb'
src = open(p).read()
src = re.sub(r'version "[^"]*"', f'version "{version}"', src, count=1)
src = re.sub(r'sha256 "[^"]*"', f'sha256 "{sha}"', src, count=1)
open(p, 'w').write(src)
print(f'cask updated: {version}')
PYEOF

git add -A
if git diff --cached --quiet; then
  echo "cask 已是最新——无变更"
  exit 0
fi
git -c user.name="retrovid-ci[bot]" -c user.email="noreply@github.com" commit -qm "retrovid $VERSION"
git push -q origin main
echo "✅ tap 已同步——brew upgrade --cask retrovid 即刻可用"
