#!/usr/bin/env python3
"""Check that the nine manuals and the code agree on plugin load-gate roots.

Usage:
    python3 scripts/gates/check_manual_plugin_roots.py [--root .]

Ruling 4786 (and T-FIX-2019725 F1): the `.vst3` load gate admits only the VST3
platform defaults plus `YEBAN_VST3_PATHS`; `YEBAN_CLAP_PATHS` and the CLAP
platform defaults are scan roots only and must not admit a `.vst3` bundle.
`.clap` loading skips the root check entirely (extension/exists/canonicalize).

The manuals restate that contract in nine languages, so a wording edit can
silently contradict `host.rs`. This gate pins both sides together:

A. Code (`crates/yeban-plugin-host/src/host.rs`):
   - `validate_plugin_path` routes through `vst3_search_paths` and never
     `all_search_paths` (the latter is scan-only; using it re-opens the CLAP
     roots to `.vst3`);
   - `validate_plugin_path_in_roots` returns early for `is_clap_path`.
B. Manual (`docs/manual-latex/instruments/<lang>/chapters/07-plugin-instruments.tex`,
   nine languages): each file carries exactly one invisible LaTeX anchor
   `% plugin-roots: vst3-only` on the "Origin / 来源" item; the anchored line
   must name `YEBAN\\_VST3\\_PATHS` and must not name `YEBAN\\_CLAP\\_PATHS`.
   Each file must still document `YEBAN\\_CLAP\\_PATHS` and `.clap` elsewhere,
   so a fix cannot quietly drop CLAP support from the chapter.

Exit 0 = both sides consistent; 1 = any mismatch (details on stdout).
"""
from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

LANGS = ["de", "en", "es", "fr", "ja", "ko", "pt-BR", "ru", "zh"]
ANCHOR = "% plugin-roots: vst3-only"
VST3_TOKEN = r"YEBAN\_VST3\_PATHS"
CLAP_TOKEN = r"YEBAN\_CLAP\_PATHS"
CH07 = "docs/manual-latex/instruments/{lang}/chapters/07-plugin-instruments.tex"
HOST = "crates/yeban-plugin-host/src/host.rs"


def body_of(text: str, signature: str) -> str | None:
    """Return the brace-balanced body following `signature`, or None."""
    start = text.find(signature)
    if start < 0:
        return None
    open_brace = text.find("{", start)
    if open_brace < 0:
        return None
    depth = 0
    for index in range(open_brace, len(text)):
        char = text[index]
        if char == "{":
            depth += 1
        elif char == "}":
            depth -= 1
            if depth == 0:
                return text[open_brace : index + 1]
    return None


def check_code(root: Path) -> list[str]:
    problems: list[str] = []
    host = root / HOST
    if not host.is_file():
        return [f"{HOST}: 缺失"]
    text = host.read_text(encoding="utf-8")

    gate = body_of(text, "pub fn validate_plugin_path(path: &str) -> Result<PathBuf, HostError>")
    if gate is None:
        problems.append(f"{HOST}: 找不到 validate_plugin_path 函数体")
    else:
        if "vst3_search_paths" not in gate:
            problems.append(
                f"{HOST}: validate_plugin_path 未走 vst3_search_paths（VST3 装载门必须只认 VST3 根）"
            )
        if "all_search_paths" in gate:
            problems.append(
                f"{HOST}: validate_plugin_path 用了 all_search_paths（扫描全集，会让 CLAP 根放行 .vst3）"
            )

    in_roots = body_of(text, "fn validate_plugin_path_in_roots(")
    if in_roots is None:
        problems.append(f"{HOST}: 找不到 validate_plugin_path_in_roots 函数体")
    else:
        clap_at = in_roots.find("is_clap_path")
        roots_at = in_roots.find("canonical_roots_containing")
        if clap_at < 0:
            problems.append(f"{HOST}: validate_plugin_path_in_roots 缺 is_clap_path 早返回（CLAP 不查根）")
        elif 0 <= roots_at < clap_at:
            problems.append(f"{HOST}: validate_plugin_path_in_roots 先查根后判 CLAP（顺序反了）")
    return problems


def check_manual(root: Path) -> list[str]:
    problems: list[str] = []
    for lang in LANGS:
        path = root / CH07.format(lang=lang)
        if not path.is_file():
            problems.append(f"{CH07.format(lang=lang)}: 缺失")
            continue
        lines = path.read_text(encoding="utf-8").splitlines()
        anchored = [line for line in lines if ANCHOR in line]
        if len(anchored) != 1:
            problems.append(
                f"{CH07.format(lang=lang)}: 锚 `{ANCHOR}` 应有 1 条，实得 {len(anchored)} 条"
            )
            continue
        line = anchored[0]
        if VST3_TOKEN not in line:
            problems.append(
                f"{CH07.format(lang=lang)}: 锚行未登记 VST3 装载根（缺 {VST3_TOKEN}）"
            )
        if CLAP_TOKEN in line:
            problems.append(
                f"{CH07.format(lang=lang)}: 锚行把 CLAP 根写进了 VST3 装载根（含 {CLAP_TOKEN}）"
            )
        whole = "\n".join(lines)
        for token, what in ((CLAP_TOKEN, "CLAP 搜索根"), (".clap", "CLAP 装载门")):
            if token not in whole:
                problems.append(f"{CH07.format(lang=lang)}: 整章不再提 {what}（{token}）")
    return problems


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", default=".", help="仓库根（默认当前目录）")
    args = parser.parse_args()
    root = Path(args.root).resolve()

    problems = check_code(root) + check_manual(root)
    if problems:
        print("插件装载根一致性：FAILED")
        for problem in problems:
            print(f"  - {problem}")
        return 1
    print(
        f"插件装载根一致性：OK（host.rs 门 + {len(LANGS)} 语 ch07 锚）"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
