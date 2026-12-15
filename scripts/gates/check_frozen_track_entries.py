#!/usr/bin/env python3
"""Check the track-freeze entry points and allow-list stay registered honestly.

Usage:
    python3 scripts/gates/check_frozen_track_entries.py [--root .]

Ruling 5083 (R1743-5 F1/F2, T-FIX-2019742). Two drifts had accumulated:

1. `docs/manual/03-tracks-clips.md` (compiled into the in-app help via
   `include_str!` in `crates/yeban-app/src/manual.rs`) still claimed "GUI, CLI,
   TUI have no freeze entry yet — no button in the UI", while the GUI has three
   entries: the transport-bar button (`workspace-freeze-track-button`), the
   transport overflow row (`transport-overflow-freeze-row`) and the main menu
   command (`command-execute("freeze-track")`).
2. The frozen-track allow-list was stated three different ways: the guard's
   detail text, the Markdown manual and the nine TeX chapters each listed a
   different subset. MoveTrack / SetTrackDelay / SetTrackPolarity were missing
   from the detail text, folder-parent / arm from the Markdown, and the three
   move/delay/polarity ops from all nine chapters.

This gate pins the agreed set so the three places cannot drift apart again.

Ruling 5263 (R1823-2 O6, T-FIX-2019972): ARCH §10.3 claimed "GUI ALS export
goes through the bake", attributing ALS export to the track-freeze bake
cache. In code the GUI ALS export bakes its own SFZ sidecars
(`cli::als_bake_sidecars`) and never reads `yeban-frozen-bake-<track>.wav`.
The gate now also rejects that phrasing in ARCH.

Exit 0 = consistent; 1 = any drift (each finding is named).
"""
from __future__ import annotations

import argparse
import sys
from pathlib import Path

MD = "docs/manual/03-tracks-clips.md"
OPS = "crates/yeban-model/src/ops.rs"
TRANSPORT = "crates/yeban-app/ui/transport_bar.slint"
APP = "crates/yeban-app/ui/app.slint"
TEX = "docs/manual-latex/user-guide/{lang}/chapters/ch03-tracks-clips.tex"
LANGS = ["de", "en", "es", "fr", "ja", "ko", "pt-BR", "ru", "zh"]

STALE_NEGATIVES = ["尚无冻结入口", "界面上找不到按钮"]
GUI_IDS = ["workspace-freeze-track-button", "transport-overflow-freeze-row"]
OPS_IN_DETAIL = ["MoveTrack", "SetTrackDelay", "SetTrackPolarity"]
OPS_IN_PROSE = ["MoveTrack", "SetTrackDelay", "SetTrackPolarity"]
ARCH = "docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md"
# Phrasings that wrongly attribute GUI ALS export to the track-freeze bake.
ARCH_ALS_STALE = ["GUI ALS 导出走烘焙", "ALS 导出走冻结烘焙", "ALS 导出读冻结烘焙"]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", default=".", help="仓库根（默认当前目录）")
    args = parser.parse_args()
    root = Path(args.root).resolve()
    problems: list[str] = []

    md_path = root / MD
    if not md_path.is_file():
        return _fail([f"{MD}: 缺失"])
    md = md_path.read_text(encoding="utf-8")
    for stale in STALE_NEGATIVES:
        if stale in md:
            problems.append(f"{MD}: 仍含过时负断言「{stale}」（GUI 已有三处冻结入口）")
    for tool in ("yeban_freeze_track", "yeban_unfreeze_track"):
        if tool not in md:
            problems.append(f"{MD}: 入口段未登记 MCP 工具 {tool}")
    for marker in ("文件夹父级", "arm", "移轨", "延迟", "极性"):
        if marker not in md:
            problems.append(f"{MD}: 放行清单缺「{marker}」（与 check_frozen_target 不一致）")

    transport = root / TRANSPORT
    if not transport.is_file():
        problems.append(f"{TRANSPORT}: 缺失")
    else:
        text = transport.read_text(encoding="utf-8")
        for gui_id in GUI_IDS:
            if gui_id not in text:
                problems.append(f"{TRANSPORT}: 缺 GUI 冻结入口 {gui_id}（md 与界面对不上）")

    app = root / APP
    if not app.is_file():
        problems.append(f"{APP}: 缺失")
    elif 'command-execute("freeze-track")' not in app.read_text(encoding="utf-8"):
        problems.append(f'{APP}: 主菜单不再 dispatch "freeze-track"')

    ops = root / OPS
    if not ops.is_file():
        problems.append(f"{OPS}: 缺失")
    else:
        ops_text = ops.read_text(encoding="utf-8")
        detail_line = next(
            (line for line in ops_text.splitlines() if "frozen tracks only accept" in line), ""
        )
        if not detail_line:
            problems.append(f"{OPS}: 找不到 reject_if_frozen 的 detail 文案")
        for op in OPS_IN_DETAIL:
            if op not in detail_line:
                problems.append(f"{OPS}: 冻结拒绝文案漏 {op}（放行集不完整）")

    for lang in LANGS:
        path = root / TEX.format(lang=lang)
        if not path.is_file():
            problems.append(f"{TEX.format(lang=lang)}: 缺失")
            continue
        text = path.read_text(encoding="utf-8")
        for op in OPS_IN_PROSE:
            if op not in text:
                problems.append(f"{TEX.format(lang=lang)}: 冻结放行句漏 {op}")

    arch_path = root / ARCH
    if not arch_path.is_file():
        problems.append(f"{ARCH}: 缺失")
    else:
        arch_text = arch_path.read_text(encoding="utf-8")
        for stale in ARCH_ALS_STALE:
            if stale in arch_text:
                problems.append(
                    f"{ARCH}: 仍含「{stale}」——GUI ALS 导出自带 SFZ sidecar 烘焙，"
                    "不读轨道冻结烘焙，不得把 ALS 导出归于冻结烘焙"
                )

    if problems:
        return _fail(problems)
    print(f"冻结入口与放行清单：OK（md 入口 + 2 个 GUI id + 主菜单命令 + 九语放行句 + detail 文案 + ARCH ALS 口径）")
    return 0


def _fail(problems: list[str]) -> int:
    print("冻结入口与放行清单：FAILED")
    for problem in problems:
        print(f"  - {problem}")
    return 1


if __name__ == "__main__":
    sys.exit(main())
