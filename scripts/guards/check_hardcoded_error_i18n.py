#!/usr/bin/env python3
"""错误提示硬编码中文普查门禁（T-FIX-2019225，审计 T-AUDIT-20261213-045 残留第一期）。

口径（复用审计的「错误构造行」思路，机械可复跑）：
- 扫描 crates/*/src/**/*.rs；
- 一行同时满足：含错误构造 token（Err( / anyhow! / bail! / ok_or / map_err /
  Error:: / error: / error= / eprintln!）、含 CJK 汉字、且未走 i18n 宏
  （tr! / trf! / etr!），记为一条硬编码残留；
- 排除注释行与 #[cfg(test)] 之后的代码（测试断言串不算用户可见错误）；
- 内部 expect/panic 不在 token 面内，按任务口径不动。

基线钉在下方 BASELINE（总数 + 逐 crate）：只许降不许升。修掉一批后把基线
同步下调到新读数；任何 crate 读数高于基线即变红并逐 crate 点名。
审计原文读数 1267 条/133 文件（审计尖端、其口径含跨行构造归属）；本脚本
同行口径在基线尖端 60dc77757d18 复扫为 1201 条/116 文件，第一批修复
（yeban-app templates.rs）后钉 1176。两数口径不同，不可直接相减，趋势以
本脚本读数为准。

用法: python3 scripts/guards/check_hardcoded_error_i18n.py [--list]
退出码 0 = 未超基线；1 = 超基线（点名）；2 = 扫描面缺失。
"""
from __future__ import annotations

import collections
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CJK = re.compile(r"[一-鿿]")
ERROR_TOKEN = re.compile(
    r"\bErr\s*\(|anyhow!|bail!|ok_or|map_err|Error::|error\s*[:=]|eprintln!"
)
I18N_MACRO = re.compile(r"\b(?:tr|trf|etr)!")

# 基线（T-FIX-2019225 第一批修复后读数）：只许降不许升。
BASELINE_TOTAL = 1000  # lowered 1132->1008: phase-2 GUI batch (plugin_panel/sound_library/bridge/tracks_mixer + devices_transport user-visible), T-FIX-2019451
BASELINE_BY_CRATE = {
    "yeban-app": 299,
    "yeban-mcp": 315,
    "yeban-render": 101,
    "yeban-plugin-host": 91,
    "yeban-tui": 57,
    "yeban-otcp": 50,
    "yeban-midi": 30,
    "yeban-mix": 27,
    "yeban-model": 19,
    "yeban-ui-mcp": 6,
    "yeban-engine": 4,
    "yeban-diagnostics": 1,
}


def census(root: Path):
    counts: collections.Counter = collections.Counter()
    hits: list[tuple[str, int, str]] = []
    for path in sorted(root.glob("crates/*/src/**/*.rs")):
        crate = path.relative_to(root).parts[1]
        in_test = False
        for lineno, line in enumerate(
            path.read_text(encoding="utf-8", errors="ignore").splitlines(), 1
        ):
            if "#[cfg(test)]" in line:
                in_test = True
            if in_test or line.strip().startswith("//"):
                continue
            if (
                ERROR_TOKEN.search(line)
                and CJK.search(line)
                and not I18N_MACRO.search(line)
            ):
                counts[crate] += 1
                hits.append((str(path.relative_to(root)), lineno, line.strip()))
    return counts, hits


def self_test() -> None:
    """合成变异：硬编码写法必须被抓，trf! 写法必须放行。"""
    bad = 'return Err(format!("模板名不能为空"));'
    good = 'return Err(crate::trf!("模板名不能为空"));'
    comment = '// Err("注释里的中文不算")'
    for line, expect in ((bad, True), (good, False), (comment, False)):
        got = bool(
            ERROR_TOKEN.search(line)
            and CJK.search(line)
            and not I18N_MACRO.search(line)
            and not line.strip().startswith("//")
        )
        assert got == expect, f"self-test failed: {line!r}"


def main() -> int:
    if not (ROOT / "crates").is_dir():
        print(f"missing crates dir under {ROOT}", file=sys.stderr)
        return 2
    self_test()
    counts, hits = census(ROOT)
    total = sum(counts.values())
    files = len({h[0] for h in hits})
    print(f"hardcoded Chinese error lines: {total} in {files} files "
          f"(baseline {BASELINE_TOTAL}, only-down)")
    for crate, count in counts.most_common():
        base = BASELINE_BY_CRATE.get(crate, 0)
        print(f"  {crate}: {count} (baseline {base})")
    if "--list" in sys.argv[1:]:
        for path, lineno, line in hits:
            print(f"{path}:{lineno}: {line}")
    over = [
        (crate, counts[crate], BASELINE_BY_CRATE.get(crate, 0))
        for crate in counts
        if counts[crate] > BASELINE_BY_CRATE.get(crate, 0)
    ]
    if total > BASELINE_TOTAL or over:
        print("OVER BASELINE (hardcoded error i18n residuals may only go down):")
        for crate, count, base in over:
            print(f"  {crate}: {count} > baseline {base}")
        return 1
    if total < BASELINE_TOTAL:
        print(f"note: {BASELINE_TOTAL - total} below baseline; "
              "lower BASELINE_* in this script to pin the gain.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
