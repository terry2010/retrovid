#!/usr/bin/env python3
"""从 release-notes/vX.Y.Z.md 提取三语升级公告，打包为接口 notes 载荷。

格式契约（硬性——发版门禁由 tests/release_notes_structure.rs 执行）：
  每个语种区块内必须有配对标记（GitHub 渲染不可见）：
    <!-- announcement:en:start -->
    ...公告 markdown...
    <!-- announcement:en:end -->
  zh/ja 同理。

输出两个通道：默认=分段单字符串（人读/校验用），--json=结构化三语对象
（publish 组装 notes_i18n 载荷——v1.0.6 起 API 原生输出，客户端按 UI 语言选段）。

**markdown→纯文本规范化（v1.0.10 彻底方案）**：公告以 markdown 撰写（GitHub
页面渲染需要），但弹窗是纯文本渲染——星号/链接/反引号等语法会原样泄漏。
提取即规范化（md_to_plain）是单点根治：API 携带干净文本，全部客户端
（含已发布旧版）看未来公告均受益，无需任何客户端升级。

用法: extract_announcement.py <notes-file>           —— 打印打包结果到 stdout
      extract_announcement.py --check <notes-file>   —— 只校验，结果打 stderr
退出码非零=契约违反（缺标记/空段/超预算）——publish 与测试门禁共用此判定。
"""
import re
import sys

# Windows GBK 控制台默认编码会让 ✅/❌/全角符 print 崩 UnicodeEncodeError
# （CI 在 macOS/Linux UTF-8 下从未暴露）——强制 UTF-8 输出，errors=replace 兜底
for _stream in (sys.stdout, sys.stderr):
    try:
        _stream.reconfigure(encoding="utf-8", errors="replace")
    except (AttributeError, ValueError):
        pass

# 服务端 PublishIn notes max_length=4000——打包载荷必须留余量（分段标记本身占位）
BUDGET = 3800

LANGS = ("en", "zh", "ja")


def md_to_plain(text: str) -> str:
    """markdown→纯文本规范化（v1.0.10 彻底方案）。

    规则集覆盖 release notes 公告的现实语法子集：
    - 行内代码**先占位保护**再还原——代码内容字面化，不被强调规则误伤
    - 链接 [t](u) → `t (u)`（t==u 时只留 u）；图片 ![alt](u) → alt
    - 强调 **x**/__x__/*x*/_x_/~~x~~ 剥标记留文字——underscore 变体要求
      非词边界（\\w 含 CJK），防 snake_case 标识符被误剥（markdown 自身
      flanking 规则的近似）
    - 行首标记：标题 #、引用 > 剥除；列表 `-` 保留（纯文本下本身就是项目符）
    - HTML 注释剥除（标记界桩本不该进正文，双重保险）

    未覆盖语法原样保留——门禁（tests/release_notes_structure.rs）断言
    无残留主标记，漏网=测试爆炸强制处理，不许静默带病。
    """
    import re as _re
    # 0. HTML 注释
    text = _re.sub(r"<!--.*?-->", "", text, flags=_re.DOTALL)
    # 1. 行内代码占位保护（双反引号先于单）
    codes: list[str] = []

    def _code_repl(m: _re.Match) -> str:
        codes.append(m.group(1))
        return "\x00C%d\x00" % (len(codes) - 1)

    text = _re.sub(r"``([^`]+?)``", _code_repl, text)
    text = _re.sub(r"`([^`\n]+?)`", _code_repl, text)
    # 2. 图片/链接
    text = _re.sub(r"!\[([^\]]*)\]\([^)\s]+\)", r"\1", text)

    def _link(m: _re.Match) -> str:
        t, u = m.group(1), m.group(2)
        return t if t == u else f"{t} ({u})"

    text = _re.sub(r"\[([^\]]+)\]\(([^)\s]+)\)", _link, text)
    # 3. 强调——bold+italic 组合先于 bold 先于 italic
    text = _re.sub(r"\*\*\*([^*]+?)\*\*\*", r"\1", text)
    text = _re.sub(r"\*\*([^*]+?)\*\*", r"\1", text)
    text = _re.sub(r"(?<![\w])__([^_]+?)__(?![\w])", r"\1", text)
    text = _re.sub(r"(?<![\w*])\*([^*\n]+?)\*(?![\w*])", r"\1", text)
    text = _re.sub(r"(?<![\w])_([^_\n]+?)_(?![\w])", r"\1", text)
    # 4. 删除线
    text = _re.sub(r"~~([^~]+?)~~", r"\1", text)
    # 5. 行首标题/引用标记
    lines = []
    for ln in text.split("\n"):
        ln = _re.sub(r"^\s{0,3}#{1,6}\s+", "", ln)
        ln = _re.sub(r"^\s{0,3}>\s?", "", ln)
        lines.append(ln)
    text = "\n".join(lines)
    # 6. 还原代码内容（backtick 已剥，纯文本）
    text = _re.sub(r"\x00C(\d+)\x00", lambda m: codes[int(m.group(1))], text)
    return text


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
        body = md_to_plain(m.group(1).strip())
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
