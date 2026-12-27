#!/usr/bin/env python3
"""底部 Dock 乐器菜单滚动守卫（T-FIX-2016154 / `ISS-MXG6J0RI-13EE39`）。

## 为什么需要这条判据

乐器菜单（`lower_dock.slint` 的 `dock_inst_menu_col`）内容固定 11 行 + 标题，
preferred 高度 362px；而菜单容器高度取 `min(parent.height - 44px, preferred-height)`，
其中 parent 是底部 Dock，高度默认 320px（钢琴卷帘页签 338px），分割线范围 200–480px。
容器比内容矮时，末两行（混响半露、压缩器完全在窗口外）没有任何办法点到 ——
1600×920 下摸排实测（T-FIX-2016127 F-02）确认压缩器行不可点。
当时没有任何判据能看见它：无头判据不跑窗口几何，`.slint` 文本里"高度取 min"本身看起来合理。

本守卫把"内容超高时必须能滚动到末行"变成**零编译**的机械判定：只读 `.slint`
文本 + 对分割线全程做穷举证明。

## 三条判据

1. **有滚动容器**：菜单列必须是某个 `Flickable` 的后代，且该 Flickable 的
   `content-height` 绑定到菜单列的 `preferred-height`（内容驱动滚动范围），
   且 `interactive` 在内容超高时启用（与设备卡片条 `rack_device_scroll` 同款写法）；
2. **容器上限未变**：菜单高度仍为 `Math.min(parent.height - 44px, dock_inst_menu_col.preferred-height)`
   —— 修的是"够不到"，不是把菜单改大；
3. **穷举可达证明**：对 dock 高度 ∈ [200, 480] 的**每个整数**（分割线范围），
   断言末行（压缩器行下沿）在最大滚动量下仍落在 Dock 内：
   `menu_y + last_row_bottom - max_scroll ≤ dock_height - 6px`，
   其中 `max_scroll = content_height - container_height`（内容 ≤ 容器时为 0）；
   行按顺序排列，末行可达则全部行可达。

退出码：0 = 通过；1 = 有违例。
"""

from __future__ import annotations

import pathlib
import re
import sys

REPO = pathlib.Path(__file__).resolve().parents[2]
SLINT = REPO / "crates/yeban-app/ui/lower_dock.slint"

# 分割线范围（app.slint splitter 的 accessible-value-minimum/maximum）。
DOCK_MIN = 200
DOCK_MAX = 480
# 菜单在 Dock 内的 y 与滚动后末行距 Dock 底边的最小余量。
MENU_Y = 38
BOTTOM_MARGIN = 6


def find_block(text: str, start: int) -> str:
    """返回从 start 处 `{` 开始、括号配平的块（含首尾花括号）。"""
    open_idx = text.index("{", start)
    depth = 0
    for i in range(open_idx, len(text)):
        if text[i] == "{":
            depth += 1
        elif text[i] == "}":
            depth -= 1
            if depth == 0:
                return text[open_idx : i + 1]
    raise ValueError("括号未配平")


def parse_int(pattern: str, text: str, what: str, problems: list[str]) -> int | None:
    m = re.search(pattern, text)
    if m is None:
        problems.append(f"解析失败：{what}（{pattern!r}）未命中 ⇒ 本判据失效，需更新")
        return None
    return int(m.group(1))


def main() -> int:
    problems: list[str] = []
    text = SLINT.read_text(encoding="utf-8")

    menu_anchor = text.find("if root.dock-instrument-menu-open : Rectangle {")
    if menu_anchor < 0:
        print("FAIL: lower_dock.slint 里找不到乐器菜单 Rectangle ⇒ 本判据失效，需更新")
        return 1
    menu = find_block(text, menu_anchor)

    # --- 判据 2：容器上限公式未变 -------------------------------------------
    if "height: Math.min(parent.height - 44px, dock_inst_menu_col.preferred-height);" not in menu:
        problems.append(
            "菜单高度公式变了：应为 "
            "`height: Math.min(parent.height - 44px, dock_inst_menu_col.preferred-height);`"
        )

    # --- 菜单列几何：行数 / 行高 / 标题高 / padding / spacing ---------------
    col_anchor = menu.find("dock_inst_menu_col := VerticalLayout {")
    if col_anchor < 0:
        print("FAIL: 菜单里找不到 dock_inst_menu_col ⇒ 本判据失效，需更新")
        return 1
    col = find_block(menu, col_anchor)

    rows = re.findall(r'\{\s*id:\s*"[^"]+",\s*label:', col)
    n_rows = len(rows)
    if n_rows == 0:
        problems.append("菜单列里数不到任何 preset 行 ⇒ 本判据失效，需更新")
        n_rows = 0
    # 行高：`for preset[idx] in [...] : Rectangle {`（或无索引写法）后的第一个 height。
    row_h = None
    m_for = re.search(r"for preset(?:\[[^\]]+\])? in \[", col)
    if m_for is not None:
        m = re.search(r"height:\s*(\d+)px;", col[m_for.start() :])
        if m is not None:
            row_h = int(m.group(1))
    if row_h is None:
        problems.append("解析失败：菜单行高未命中 ⇒ 本判据失效，需更新")
    # 标题高：标题 Text（"切换轨道…"）后的第一个 height。
    header_h = None
    title_idx = col.find("切换轨道")
    if title_idx >= 0:
        m = re.search(r"height:\s*(\d+)px;", col[title_idx:])
        if m is not None:
            header_h = int(m.group(1))
    if header_h is None:
        problems.append("解析失败：菜单标题高未命中 ⇒ 本判据失效，需更新")
    padding = parse_int(r"padding:\s*(\d+)px;", col, "菜单列 padding", problems)
    spacing = parse_int(r"spacing:\s*(\d+)px;", col, "菜单列 spacing", problems)
    if any(v is None for v in (row_h, header_h, padding, spacing)):
        for p in problems:
            print(f"FAIL: {p}")
        return 1
    # 内容高 = 上下 padding + 标题 + N 行 + N 个间距（标题→行 1 与行间共 N 个）。
    content_h = 2 * padding + header_h + n_rows * row_h + n_rows * spacing
    last_row_bottom = content_h - padding  # 末行下沿（相对菜单顶）

    # --- 判据 1：滚动容器 ----------------------------------------------------
    flick_anchor = menu.rfind(":= Flickable {", 0, col_anchor)
    if flick_anchor < 0:
        problems.append(
            "菜单列不在任何 Flickable 内：内容超高时末行无法滚动到达 "
            "（T-FIX-2016154 回归）"
        )
    else:
        flick = find_block(menu, flick_anchor)
        if "content-height: dock_inst_menu_col.preferred-height;" not in flick:
            problems.append(
                "菜单 Flickable 的 content-height 未绑定 "
                "`dock_inst_menu_col.preferred-height` ⇒ 滚动范围不是内容高"
            )
        if "interactive:" not in flick or "content-height" not in flick.split("interactive:")[1].split("\n")[0]:
            problems.append(
                "菜单 Flickable 缺少 `interactive: self.content-height > self.height` "
                "⇒ 内容超高时滚动未启用"
            )

    # --- 判据 3：穷举可达证明 -----------------------------------------------
    if not problems:
        worst: tuple[int, int, int] | None = None
        for dock_h in range(DOCK_MIN, DOCK_MAX + 1):
            container = min(dock_h - 44, content_h)
            max_scroll = max(0, content_h - container)
            bottom = MENU_Y + last_row_bottom - max_scroll
            if bottom > dock_h - BOTTOM_MARGIN:
                worst = (dock_h, container, bottom)
                break
        if worst is not None:
            dock_h, container, bottom = worst
            problems.append(
                f"dock 高 {dock_h}px 时末行不可达：容器 {container}px，"
                f"最大滚动后末行下沿在 Dock 内 y={bottom}px，"
                f"超出 Dock 底边余量（要求 ≤ {dock_h - BOTTOM_MARGIN}px）"
            )

    if problems:
        for p in problems:
            print(f"FAIL: {p}")
        print(
            f"实测：{n_rows} 行，内容高 {content_h}px（行 {row_h}px + 标题 "
            f"{header_h}px + padding {padding}px + 间距 {spacing}px）"
        )
        return 1

    print(
        f"PASS: 乐器菜单 {n_rows} 行内容高 {content_h}px，Flickable 滚动在位；"
        f"dock 高 {DOCK_MIN}–{DOCK_MAX}px 穷举：末行最大滚动后下沿始终在 Dock 内"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
