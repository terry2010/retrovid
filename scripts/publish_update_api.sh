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

# 升级公告提取——结构化三语进 notes_i18n（契约门禁=tests/release_notes_structure.rs
# 在 macOS CI 测试阶段先行执法；此处失败仅降级不阻塞发布，与 API 宕机同哲学）
# legacy `notes` 字段=en 段——1.0.5 及更早客户端只读单字符串的兼容兜底
notes_i18n_json="{}"
notes_legacy=""
notes_file="release-notes/v${VERSION}.md"
if [ -f "$notes_file" ]; then
  if notes_i18n_json=$(python3 scripts/extract_announcement.py --json "$notes_file" 2>/tmp/retrovid-ann-err.txt); then
    notes_legacy=$(python3 -c 'import json,sys; print(json.loads(sys.argv[1]).get("en",""))' "$notes_i18n_json")
    echo "==> 升级公告已提取（三语结构化 $(printf '%s' "$notes_i18n_json" | wc -c | tr -d ' ') 字节）"
  else
    echo "::warning::公告提取失败——$(cat /tmp/retrovid-ann-err.txt)（按无公告发布，不阻塞）"
    notes_i18n_json="{}"
  fi
else
  echo "::warning::$notes_file 不存在——按无公告发布（不阻塞）"
fi

payload=$(python3 - "$VERSION" "$TAG" "$assets_json" "$notes_legacy" "$notes_i18n_json" << 'PYEOF'
import json, sys
version, tag = sys.argv[1], sys.argv[2]
assets, notes, notes_i18n = json.loads(sys.argv[3]), sys.argv[4], json.loads(sys.argv[5])
print(json.dumps({
    "version": version,
    "url": f"https://github.com/terry2010/retrovid/releases/tag/{tag}",
    "notes": notes,
    "notes_i18n": notes_i18n,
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
