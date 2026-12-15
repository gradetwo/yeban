#!/usr/bin/env python3
"""导出路径输入框「尾段可见」守卫（T-FIX-2019773 / 审计 R1662-3 F2）。

## 为什么需要这条判据

导出对话框「输出路径」输入框（`export_wav_dialog.slint` 的
`export-wav-path-input`）宽 `parent.width - 48px - 84px`，右侧还留 76px 给
「浏览…」按钮；字体是等宽 `font-mono` 11px。中等长度以上路径（例如
`/Users/someone/Music/yeban/exports/夜半-第三乐章-最终版.wav`）宽度就超过输入框，
默认左对齐 + 尾部硬裁剪，用户看到的是开头的目录前缀，**文件名与扩展名恰好被切掉**
——字段值本身正确，但确认"落点对不对、扩展名是不是 .wav"要整条路径读一遍，
这是纯粹的显示确认成本（审计 R1662-3 F2）。

显示层没有判据看得到它：`.slint` 里"只有一个 TextInput、text 绑 root.path"看起来
完全合理，Kittest/无头判据也不断言文字基线对齐方式。

## 三条判据

1. **尾段优先**：`export-wav-path-input` 块内 `horizontal-alignment` 必须是 `right`
   （右对齐让溢出发生在左端，尾段贴右边界可见）。缺失、`left` 或 `center` 均判红。
2. **值不被加工**：块内 `text` 必须是 `<=> root.path` 双向直绑，不得出现
   `substr`/`elide`/`overflow` 之类对**值**的截断 —— 修的是显示，不是把路径改短。
3. **编辑语义仍在**：`single-line: true`、`accepted` 回调、`accessible-value: root.path`
   三条都在（回车导出、读屏读全路径不被本修动过）。

退出码：0 = 通过；1 = 有违例。
"""

from __future__ import annotations

import pathlib
import re
import sys

REPO = pathlib.Path(__file__).resolve().parents[2]
SLINT = REPO / "crates/yeban-app/ui/dialogs/export_wav_dialog.slint"

ANCHOR = "export-wav-path-input := ImeAwareTextInput {"


def block_of(text: str) -> str | None:
    """取 `export-wav-path-input := ...{` 之后的大括号配平块。"""
    start = text.find(ANCHOR)
    if start < 0:
        return None
    i = text.find("{", start)
    depth = 0
    for j in range(i, len(text)):
        if text[j] == "{":
            depth += 1
        elif text[j] == "}":
            depth -= 1
            if depth == 0:
                return text[i : j + 1]
    return None


def check(text: str) -> list[str]:
    bad: list[str] = []
    block = block_of(text)
    if block is None:
        return [f"{SLINT.name}: 找不到 `{ANCHOR}`，判据失效（先修判据再谈实现）"]

    align = re.search(r"horizontal-alignment:\s*([A-Za-z-]+)\s*;", block)
    if align is None:
        bad.append(
            "export-wav-path-input 没有 horizontal-alignment：长路径会左对齐+尾部硬裁剪，"
            "文件名与扩展名被切掉（应写 right，让溢出发生在左端）"
        )
    elif align.group(1) != "right":
        bad.append(
            f"export-wav-path-input 的 horizontal-alignment 是 {align.group(1)}，不是 right："
            "尾段（文件名/扩展名）又被推到裁剪侧"
        )

    if not re.search(r"text\s*<=>\s*root\.path\s*;", block):
        bad.append("export-wav-path-input 的 text 不再是 `<=> root.path` 直绑：值被改写就不再是显示问题")
    for token in ("substr", "overflow", "elide"):
        if re.search(rf"\b{token}\b", block):
            bad.append(f"export-wav-path-input 块内出现 `{token}`：路径值被截断，属改语义")

    if "single-line: true" not in block:
        bad.append("export-wav-path-input 丢了 single-line: true")
    if "accepted" not in block:
        bad.append("export-wav-path-input 丢了 accepted（回车导出）")
    if "accessible-value: root.path" not in block:
        bad.append("export-wav-path-input 丢了 accessible-value: root.path（读屏读全路径）")
    return bad


def main() -> int:
    if "--self-test" in sys.argv:
        text = SLINT.read_text(encoding="utf-8")
        poisoned = text.replace("horizontal-alignment: right;", "horizontal-alignment: center;")
        if poisoned == text:
            print("self-test: 未能毒化（找不到 right），判据不可信", file=sys.stderr)
            return 1
        bad = check(poisoned)
        if not bad:
            print("self-test: 把 right 改成 center 后仍绿，判据不可信", file=sys.stderr)
            return 1
        print(f"self-test ok（毒化后 {len(bad)} 条违例）：{bad[0]}")
        return 0

    bad = check(SLINT.read_text(encoding="utf-8"))
    if bad:
        for b in bad:
            print(f"FAIL {b}", file=sys.stderr)
        return 1
    print("export-wav-path-input 尾段可见：右对齐 + 值直绑 + 编辑语义在位")
    return 0


if __name__ == "__main__":
    sys.exit(main())
