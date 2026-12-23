#!/usr/bin/env python3
"""覆盖率门禁（v1.0.10 后审计修复——原 CI 步骤名为门禁实则只 echo 无 enforcement）。

规则（v1.2.2 用户裁决升位——总体/关键双 90% 硬门）：
  ①总体行覆盖 ≥ 90%（v1.2.2 战役后实测 91.23%）
  ②关键模块白名单行覆盖 ≥ 90%——转换/串流/升级核心链路
    （实测最薄 worker 91.67%；结构性低覆盖模块 main/procx/UI 不在列）

用法: check_coverage.py <cov-summary-file>
退出码非零=门禁失败——输出全部违规项而非首个。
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

TOTAL_MIN = 90.0
KEY_MIN = 90.0
KEY_MODULES = [
    "ffmpeg/command.rs",
    "ffmpeg/probe.rs",
    "ffmpeg/progress.rs",
    "input3d.rs",
    "worker.rs",
    "lanserver/transcode.rs",
    "selfupdate.rs",
    "queue.rs",
    "subtitles/ass_generate.rs",
]


def parse_covtxt(path: str) -> dict[str, float]:
    """解析 cargo llvm-cov --summary-only 输出——行覆盖率在第 10 列。

    行格式: <name> <regions> <missed> <cover%> <funcs> <missed> <exec%> <lines> <missed> <cover%> ...
    """
    rows: dict[str, float] = {}
    for ln in open(path, encoding="utf-8"):
        m = re.match(r"^(\S+)\s+(\d+)\s+(\d+)\s+([\d.]+)%\s+(\d+)\s+(\d+)\s+([\d.]+)%\s+(\d+)\s+(\d+)\s+([\d.]+)%", ln)
        if not m:
            continue
        rows[m.group(1)] = float(m.group(10))
    return rows


def main() -> None:
    if len(sys.argv) != 2:
        raise SystemExit("usage: check_coverage.py <cov-summary-file>")
    rows = parse_covtxt(sys.argv[1])
    if "TOTAL" not in rows:
        raise SystemExit("❌ cov 文件无 TOTAL 行——格式不符或提取失败")
    fails = []
    total = rows["TOTAL"]
    print(f"总体行覆盖: {total}%（门禁 ≥{TOTAL_MIN}%）")
    if total < TOTAL_MIN:
        fails.append(f"总体 {total}% < {TOTAL_MIN}%")
    for mod in KEY_MODULES:
        v = rows.get(mod)
        if v is None:
            fails.append(f"{mod}: 行缺失——文件改名/移除后门禁清单未同步")
            continue
        mark = "✅" if v >= KEY_MIN else "❌"
        print(f"  {mark} {mod}: {v}%（≥{KEY_MIN}%）")
        if v < KEY_MIN:
            fails.append(f"{mod} {v}% < {KEY_MIN}%")
    if fails:
        print(f"\n❌ 覆盖率门禁失败 {len(fails)} 项:", file=sys.stderr)
        for f in fails:
            print(f"  - {f}", file=sys.stderr)
        raise SystemExit(1)
    print("\n✅ 覆盖率门禁通过")


if __name__ == "__main__":
    main()
