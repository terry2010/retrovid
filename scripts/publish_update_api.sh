#!/bin/bash
# RetroVid 发版后推送版本元数据到检查升级 API（zhuikan-api /retrovid/v1/publish）
# 用法: publish_update_api.sh <tag> <dist_dir>
# 需要 env: PUSH_TOKEN（与 VPS ZK_RETROVID_PUBLISH_TOKEN 一致）
# 失败不阻塞发布——API 宕机代价仅是检查升级暂缺（用户裁决语义）
set -uo pipefail

TAG="${1:?usage: publish_update_api.sh <tag> <dist_dir>}"
DIST="${2:?need dist dir}"
API="https://api-site.zhuikan.com/retrovid/v1/publish"
VERSION="${TAG#v}"

[ -n "${PUSH_TOKEN:-}" ] || { echo "PUSH_TOKEN 未配置——跳过（不阻塞发布）"; exit 0; }

# 资产 sha256 汇总——自升级的下载验证根
assets_json=$(python3 - "$DIST" << 'PYEOF'
import hashlib, json, os, sys
out = {}
dist = sys.argv[1]
for root, _dirs, files in os.walk(dist):
    for f in files:
        if f.endswith((".dmg", ".zip", ".tar.gz")):
            h = hashlib.sha256()
            with open(os.path.join(root, f), "rb") as fh:
                for chunk in iter(lambda: fh.read(1 << 20), b""):
                    h.update(chunk)
            out[f] = h.hexdigest()
print(json.dumps(out))
PYEOF
)

payload=$(python3 - "$VERSION" "$TAG" "$assets_json" << 'PYEOF'
import json, sys
version, tag, assets = sys.argv[1], sys.argv[2], json.loads(sys.argv[3])
print(json.dumps({
    "version": version,
    "url": f"https://github.com/terry2010/retrovid/releases/tag/{tag}",
    "notes": "",
    "assets": assets,
}))
PYEOF
)

echo "==> 推送版本 $VERSION 到更新 API"
code=$(curl -sS -o /tmp/retrovid-push-resp.json -w "%{http_code}" \
  -X POST "$API" \
  -H "Authorization: Bearer $PUSH_TOKEN" \
  -H "Content-Type: application/json" \
  --max-time 20 \
  -d "$payload") || code="000"
if [ "$code" = "200" ]; then
  echo "✅ 更新 API 已发布: $(cat /tmp/retrovid-push-resp.json)"
else
  echo "::warning::更新 API 推送失败 HTTP $code——不阻塞发布（客户端按无新版处理）"
fi
exit 0
