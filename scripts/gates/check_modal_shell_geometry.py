#!/usr/bin/env python3
"""模态外壳几何守卫（T-FIX-2003214 / `ISS-MX3GLABJ-64E710`）。

## 为什么需要这条判据

15 个模态/覆盖层面板把设计尺寸写成**定值**（`width: 920px`），坐标写成
`x = (root.width - 920px) / 2`。工作区逻辑尺寸小于设计尺寸时该式变负，面板顶部
（标题与右上 ✕）落到 root 之外，被每个对话框根节点自己的 `clip: true` 裁掉 ——
125/150/200% 缩放下笔记本屏正好落在这一档，而**当时没有任何判据能看见它**：
无头平台的 `scale_factor` 恒为 1.0，断点判据只测宽度 800–1920 的**逻辑**宽，
1920@150% 的等效逻辑宽是 1280、@200% 是 960，这两档在判据里根本不存在。

本守卫把"外壳必须收缩并夹取"变成**零编译**的机械判定：不需要窗口、不需要
`scale_factor`，只读 `.slint` 文本 + 对公式做穷举扫描。

## 五条判据

1. **收缩**：每个面板的宽/高绑定必须是
   `Math.max(inset, Math.min(<设计值>px, root.<w|h> - inset * 2))`；
2. **夹取**：每个面板的 `x`/`y` 必须是 `Math.max(inset, (root.<w|h> - self.<w|h>) / 2)`；
   唯一例外是 `modals.slint` 的命令面板 —— 它由两层 `alignment: center` 的布局居中，
   比父级小就自然居中，因此只要求第 1 条；
3. **无回归**：全库不得再出现无夹取的 `(root.width - <N>px) / 2` / `(root.height - <N>px) / 2`
   （新增面板照抄老写法会被当场拦下）；
4. **基准不缩水**：`DESIGN` 表里登记的设计尺寸必须与文件里的 `Math.min(<N>px, ...)`
   逐项相等 ⇒ 谁把 920 悄悄改成 640 都会红（任务单要求不得回退既有 UI 基准取值）；
5. **越界证明**：对 `avail ∈ [2·inset, 4000]` 的**每个整数**代入公式，断言
   `x ≥ inset` 且 `x + w ≤ avail`（y 同）—— 这比 6 档快照强：它不是抽样，
   而是覆盖全部可能的可用尺寸。

退出码：0 = 通过；1 = 有违例。
"""

from __future__ import annotations

import pathlib
import re
import sys

REPO = pathlib.Path(__file__).resolve().parents[2]
UI = REPO / "crates/yeban-app/ui"
INSET = 16  # 必须等于 tokens.slint 的 `modal-inset`

# 设计尺寸（上限）。改这里 = 改 UI 基准取值，必须是**有意**的决定。
DESIGN = [
    ("dialogs/help_manual.slint", 920, 620),
    ("dialogs/startup_chooser.slint", 880, 600),
    ("dialogs/help_shortcuts.slint", 760, 620),
    ("dialogs/preset_library.slint", 760, 600),
    ("dialogs/undo_tree_modal.slint", 720, 360),
    ("dialogs/drum_gen_dialog.slint", 680, 520),
    ("dialogs/otcp_dialog.slint", 680, 520),
    ("dialogs/template_chooser.slint", 640, 520),
    # T-FIX-2005451：472 -> 520。T-FIX-2005100 的缓冲档位选择器与 T-FIX-2005295
    # 的输入延迟手填把底部内容推到 y=508（文件内 659 行有同一读数）⇒ 旧 cap 472
    # 会裁掉状态行；小视口仍由 root.height - inset*2 收缩保护，故上调契约上限。
    # T-FIX-2006215：520 -> 604。1e7742be（T-FIX-2005424）的采样率区段（选择器
    # y=242、读数 y=274、不一致提示 y=292）把状态行及下方整组下推 84px，说明行
    # 落在 y=508、底边 508+84=592 ⇒ 旧 cap 520 会裁掉说明行 72px；小视口仍由
    # root.height - inset*2 收缩保护，故上调契约上限。
    ("dialogs/audio_settings_dialog.slint", 560, 604),
    ("dialogs/humanize_dialog.slint", 560, 460),
    ("dialogs/save_as_template.slint", 560, 400),
    # pack65：导出对话框新增通道选择与详细结果区，设计高度 440 -> 496；
    # 小视口仍由 root.height - inset*2 收缩保护，故上调契约上限。
    # T-FIX-2016096：f51e7421b 把结果行下移并加高（y 412 -> 438、h 32 -> 48，
    # 底边 444 -> 486），旧 cap 496 会让底部操作栏（顶边 H-56 = 440）盖住结果行
    # 46px；小视口仍由 root.height - inset*2 收缩保护，故上调契约上限。
    # T-FIX-2019951：高级展开时采样率行以下整组跟随展开差 44px 下移（声道标签
    # 原固定 y192 压进采样率输入 180..204），结果行底边 486 -> 530，旧 cap 560
    # 会让底部操作栏（顶边 504）盖住结果行 26px；小视口仍由收缩保护，上调上限。
    # Wave 26 (P1-5): result box 64 -> 84px so decoded lossy metrics and deltas fit without
    # clipping; panel height cap 604 -> 624px (collapsed 560 -> 580px), still clamped to viewport.
    # Upstream 7f6e3b78a added arbitrary tick range controls to export_wav_dialog.slint,
    # raising panel height cap 624 -> 678px (collapsed 580 -> 634px), still clamped to viewport.
    # 4ca1c5724 (localize GUI disclosures / fit long translated labels) raised the
    # expanded cap 678 -> 720px and collapsed cap 634 -> 676px, still clamped to viewport.
    ("dialogs/export_wav_dialog.slint", 560, 720),
    ("dialogs/phase_align_dialog.slint", 560, 330),
    # T-FIX-2005451：此前未登记，裸居中 + 固定 960px 宽在窄工作区被裁；
    # 纳入契约后按同一套收缩 / 夹取公式验收。
    ("dialogs/silence_checklist.slint", 960, 600),
]
# 布局居中：只要求尺寸项（见判据 2 的例外说明）
LAYOUT_CENTRED = [("modals.slint", 560, 400)]
# 按 zone 落位（新手引导）：不居中，但要求四边夹取，且尺寸项同样收缩。
ZONE_PLACED = [("dialogs/onboarding_overlay.slint", 480, 236)]

RAW_CENTRE = re.compile(r"(?:x|y)\s*:\s*\(\s*root\.(?:width|height)\s*-\s*(\d+)px\s*\)\s*/\s*2\s*;")


def clamp(w: int, h: int, avail_w: float, avail_h: float) -> tuple[float, float, float, float]:
    """与 .slint 表达式逐字等价的定值实现（判据 5 用它做穷举）。"""
    width = max(INSET, min(w, avail_w - INSET * 2))
    height = max(INSET, min(h, avail_h - INSET * 2))
    x = max(INSET, (avail_w - width) / 2)
    y = max(INSET, (avail_h - height) / 2)
    return width, height, x, y


def main() -> int:
    problems: list[str] = []

    tokens = (UI / "tokens.slint").read_text(encoding="utf-8")
    if f"out property <length> modal-inset: {INSET}px;" not in tokens:
        problems.append(
            f"tokens.slint 没有 `modal-inset: {INSET}px`（本守卫的 INSET 与它必须同值）"
        )

    # ---- 判据 1 / 2 / 4 -------------------------------------------------
    for rel, w, h in DESIGN + LAYOUT_CENTRED + ZONE_PLACED:
        path = UI / rel
        if not path.exists():
            problems.append(f"{rel}: 文件不存在（面板被删/改名 ⇒ 本守卫需同步）")
            continue
        text = path.read_text(encoding="utf-8")
        kw = f"Math.min({w}px, root.width - Tokens.modal-inset * 2)"
        kh = f"Math.min({h}px, root.height - Tokens.modal-inset * 2)"
        if f"width: Math.max(Tokens.modal-inset, {kw});" not in text:
            problems.append(f"{rel}: 宽度未按 `Math.max(inset, Math.min({w}px, root.width - inset*2))` 收缩")
        if f"height: Math.max(Tokens.modal-inset, {kh});" not in text:
            # T-FIX-2019951：折叠分组对话框展开/收起两档 cap（展开档 = 登记设计值，
            # 收起档更小）同样满足收缩公式，逐字形态：
            # Math.min(root.advanced-open ? <h>px : <smaller>px, root.height - inset*2)
            cond = re.search(
                r"height: Math\.max\(Tokens\.modal-inset, Math\.min\(root\.advanced-open \? (\d+)px : (\d+)px, root\.height - Tokens\.modal-inset \* 2\)\);",
                text,
            )
            if not cond or int(cond.group(1)) != h or int(cond.group(2)) >= h:
                problems.append(f"{rel}: 高度未按 `Math.max(inset, Math.min({h}px, root.height - inset*2))` 收缩")
        if (rel, w, h) in [(r, a, b) for r, a, b in DESIGN]:
            if "x: Math.max(Tokens.modal-inset, (root.width - self.width) / 2);" not in text:
                problems.append(f"{rel}: x 未夹取到 Tokens.modal-inset")
            if "y: Math.max(Tokens.modal-inset, (root.height - self.height) / 2);" not in text:
                problems.append(f"{rel}: y 未夹取到 Tokens.modal-inset")
        if (rel, w, h) in [(r, a, b) for r, a, b in ZONE_PLACED]:
            # zone 面板的落位由引导步骤决定，不居中 —— 但它必须**两端都夹**：
            # 左/上 `Math.max(inset, Math.min(预算, ...))`，右/下 `- inset`。
            for axis, size in (("width", "self.width"), ("height", "self.height")):
                pat = re.compile(
                    rf"^\s*[xy]: Math\.max\(Tokens\.modal-inset, Math\.min\(.+?root\.{axis} - {re.escape(size)} - Tokens\.modal-inset\)\);\s*$",
                    re.M,
                )
                if not pat.search(text):
                    problems.append(f"{rel}: {axis} 轴落位缺少四边夹取（右/下边未减 Tokens.modal-inset）")

    # ---- 判据 3：全库不得再有无夹取的居中 --------------------------------
    for path in sorted(UI.rglob("*.slint")):
        for lineno, line in enumerate(path.read_text(encoding="utf-8").split("\n"), 1):
            m = RAW_CENTRE.search(line)
            if m:
                rel = path.relative_to(UI).as_posix()
                problems.append(
                    f"{rel}:{lineno}: 仍是裸居中 `{m.group(0).strip()}` ⇒ 小工作区下会被裁"
                )

    # ---- 判据 5：穷举越界 ------------------------------------------------
    for avail in range(INSET * 2, 4001):
        for rel, w, h in DESIGN:
            width, height, x, y = clamp(w, h, avail, avail)
            if x < INSET - 0.001 or x + width > avail + 0.001:
                problems.append(f"{rel}: avail={avail} 横向越界 x={x:.1f} w={width:.1f}")
                break
            if y < INSET - 0.001 or y + height > avail + 0.001:
                problems.append(f"{rel}: avail={avail} 纵向越界 y={y:.1f} h={height:.1f}")
                break
        # zone 落位：预算值本身也可能是负数（zone 1/2 的公式在矮窗下为负），
        # 所以把预算在整个可能区间里扫一遍，证明夹取对**任意**预算都成立。
        for rel, w, h in ZONE_PLACED:
            width = max(INSET, min(w, avail - INSET * 2))
            height = max(INSET, min(h, avail - INSET * 2))
            for budget in range(-2000, 4001, 7):
                if not (INSET - 0.001 <= max(INSET, min(budget, avail - width - INSET))):
                    problems.append(f"{rel}: avail={avail} budget={budget} 横向越界")
                    break
                if max(INSET, min(budget, avail - width - INSET)) + width > avail + 0.001:
                    problems.append(f"{rel}: avail={avail} budget={budget} 右边界溢出")
                    break
                if max(INSET, min(budget, avail - height - INSET)) + height > avail + 0.001:
                    problems.append(f"{rel}: avail={avail} budget={budget} 下边界溢出")
                    break

    if problems:
        print("[FAIL] modal-shell-geometry:")
        for p in problems:
            print(f"  - {p}")
        return 1

    print(
        f"[ok] modal-shell-geometry: {len(DESIGN)} 个居中外壳 + {len(ZONE_PLACED)} 个 zone 落位"
        f" + {len(LAYOUT_CENTRED)} 个布局居中 = {len(DESIGN) + len(ZONE_PLACED) + len(LAYOUT_CENTRED)} 个面板，"
        f"收缩与四边夹取齐全；裸居中 0 处；"
        f"avail∈[{INSET * 2},4000] 共 {4001 - INSET * 2} 个取值全部在界内"
    )
    return 0


def table() -> None:  # 人读用，?--table 时才打
    print("\n六档 DPI 下的实测几何（工作区 = 屏/缩放，扣任务栏 48px、顶栏 40px、标题栏 30px）")
    tiers = [
        ("1920x1080", 1920, 1080, 1.25),
        ("1920x1080", 1920, 1080, 1.50),
        ("1920x1080", 1920, 1080, 2.00),
        ("1366x768", 1366, 768, 1.00),
        ("1366x768", 1366, 768, 1.50),
        ("1366x768", 1366, 768, 2.00),
    ]
    for name, sw, sh, scale in tiers:
        avail_w = min(1600.0, sw / scale)
        avail_h = min(920.0, (sh - 48) / scale) - 40 - 30
        print(f"\n  {name} @{int(scale * 100)}%  可用 {avail_w:.0f}x{avail_h:.0f}")
        for rel, w, h in DESIGN + LAYOUT_CENTRED:
            width, height, x, y = clamp(w, h, avail_w, avail_h)
            shrunk = "收缩" if (width < w or height < h) else "原尺寸"
            print(
                f"    {rel.split('/')[-1]:26s} {w}x{h} → {width:.0f}x{height:.0f}"
                f"  @({x:.0f},{y:.0f})  {shrunk}"
            )


if __name__ == "__main__":
    code = main()
    if "--table" in sys.argv:
        table()
    sys.exit(code)
