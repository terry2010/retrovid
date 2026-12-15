#!/usr/bin/env python3
"""从 release-notes/vX.Y.Z.md 提取三语升级公告，打包为接口 notes 载荷。

格式契约（硬性——发版门禁由 tests/release_notes_structure.rs 执行）：
  每个语种区块内必须有配对标记（GitHub 渲染不可见）：
    <!-- announcement:en:start -->
    ...公告 markdown...
    <!-- announcement:en:end -->
  zh/ja 同理。

输出为单字符串，分段格式：
  [[en]]\n<en body>\n\n[[zh]]\n<zh body>\n\n[[ja]]\n<ja body>
客户端按 UI 语言选段显示（selfupdate localized_notes）。

用法: extract_announcement.py <notes-file>           —— 打印打包结果到 stdout
      extract_announcement.py --check <notes-file>   —— 只校验，结果打 stderr
退出码非零=契约违反（缺标记/空段/超预算）——publish 与测试门禁共用此判定。
"""
import re
import sys

# 服务端 PublishIn notes max_length=4000——打包载荷必须留余量（分段标记本身占位）
BUDGET = 3800

LANGS = ("en", "zh", "ja")


def extract(path: str) -> dict[str, str]:
    with open(path, encoding="utf-8") as f:
        text = f.read()
    out = {}
    missing = []
    for lang in LANGS:
        m = re.search(
            r"<!--\s*announcement:%s:start\s*-->(.*?)<!--\s*announcement:%s:end\s*-->" % (lang, lang),
            text, re.DOTALL)
        if not m:
            missing.append(lang)
            continue
        body = m.group(1).strip()
        if not body:
            missing.append(f"{lang}(empty)")
            continue
        out[lang] = body
    if missing:
        raise SystemExit(f"❌ {path}: 公告标记缺失或为空: {', '.join(missing)}"
                         "——契约见 scripts/extract_announcement.py  docstring")
    return out


def pack(sections: dict[str, str]) -> str:
    packed = "\n\n".join(f"[[{lang}]]\n{sections[lang]}" for lang in LANGS)
    if len(packed) > BUDGET:
        raise SystemExit(f"❌ 打包后 {len(packed)} 字符超预算 {BUDGET}（服务端上限 4000）——精简公告")
    return packed


def main() -> None:
    args = sys.argv[1:]
    check_only = "--check" in args
    as_json = "--json" in args
    args = [a for a in args if a not in ("--check", "--json")]
    if len(args) != 1:
        raise SystemExit("usage: extract_announcement.py [--check] [--json] <notes-file>")
    sections = extract(args[0])
    if as_json:
        # 结构化三语对象——publish 组装 notes_i18n 载荷用（v1.0.6 起 API 原生输出）
        import json as _json
        print(_json.dumps(sections, ensure_ascii=False))
        return
    packed = pack(sections)
    if check_only:
        print(f"✅ {args[0]}: 三语公告齐备，打包 {len(packed)} 字符", file=sys.stderr)
    else:
        print(packed)


if __name__ == "__main__":
    main()
