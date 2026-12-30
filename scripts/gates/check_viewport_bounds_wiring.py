#!/usr/bin/env python3
"""`[UI-NOTE-001]` 步骤 ① 的三方一致性守卫。

规范要求视口以 `min_tick` / `max_tick` / `min_pitch` / `max_pitch` 暴露给裁剪核心。
本守卫断言四个边界**三处都在**，缺一处即失败：

1. `ui/app.slint`：声明为 `in-out property <int> <name>`；(界面契约)
2. `src/host/*.rs`（host 模块化后拆分）：有 `set_<name>` 调用；(宿主真的写了)
3. `src/test_port_adapter.rs`：有 `get_<name>` 读取。(有判据在读, 不是"写了没人验证")

为什么需要它: 第 204 轮实测出现过"属性写了但**无人读取**"的状态 —— 那种缺口不会被任何
既有判据抓住, 因为两边单独看都"正常"。
"""

from __future__ import annotations

import pathlib
import sys

BOUNDS = ("roll-min-tick", "roll-max-tick", "roll-min-pitch", "roll-max-pitch")


def main() -> int:
    root = pathlib.Path(__file__).resolve().parents[2]
    slint = (root / "crates/yeban-app/ui/app.slint").read_text(encoding="utf-8")
    # host 已模块化为 host/*.rs（5a9c1856d）：拼接全组，保持原断言语义。
    host = "\n".join(
        f.read_text(encoding="utf-8")
        for f in sorted((root / "crates/yeban-app/src/host").glob("*.rs"))
    )
    crit = (root / "crates/yeban-app/src/test_port_adapter.rs").read_text(encoding="utf-8")
    # 泳道循环住在**卷帘**里, 不在 app.slint 里（守卫第一次写成搜错文件, 被自己的 FAIL 抓住）。
    roll = (root / "crates/yeban-app/ui/console/piano_roll.slint").read_text(encoding="utf-8")
    problems: list[str] = []
    for name in BOUNDS:
        if f"in-out property <int> {name}:" not in slint:
            problems.append(f"{name}: app.slint 未声明为 in-out property <int>")
        setter = "set_" + name.replace("-", "_")
        if f"{setter}(" not in host:
            problems.append(f"{name}: host/*.rs 没有 {setter}( 调用 ⇒ 宿主没写它")
        getter = "get_" + name.replace("-", "_")
        if f"{getter}(" not in crit:
            problems.append(f"{name}: 没有任何判据读它 ({getter}) ⇒ 写了没人验证")
    # 第五处：宿主常量 `ROLL_LANE_COUNT` 必须等于 `.slint` 里画出的泳道数。
    # 为什么：两处各自是"真相", 漂移后宿主发布的音高上下界会与实际画出的泳道**不一致**,
    # 而这种错在界面上看起来只是"少画了几条", 不会被任何既有判据抓住（账本第 202/462 轮）。
    import re

    # 2026-11-19 更正：卷帘不再用固定 `for lane_index in 16` 循环（下坞可拖高、行数随高度铺满），
    # 泳道数改由**音高映射数组**承载 ⇒ 数 `lane-is-white` 的元素个数，与宿主常量对账。
    m_slint = re.search(r"lane-is-white: \[(.*?)\]", roll, re.S)
    m_host = re.search(r"const ROLL_LANE_COUNT: i32 = (\d+);", host)
    if m_slint is None:
        problems.append("piano_roll.slint 里找不到 `lane-is-white: [...]` ⇒ 本判据失效, 需更新")
    elif m_host is None:
        problems.append("host/*.rs 里找不到 `const ROLL_LANE_COUNT: i32 = <N>;`")
    else:
        lanes = len([t for t in m_slint.group(1).replace("\n", " ").split(",") if t.strip()])
        if lanes != int(m_host.group(1)):
            problems.append(
                f"泳道数不一致: .slint 的 `lane-is-white` 有 {lanes} 项, 宿主常量是 {m_host.group(1)}"
                " ⇒ 发布的音高上下界与实际绘制不符"
            )
        else:
            lane_ok = str(lanes)

    # 第六处：宿主常量 `NOTE_HEIGHT_PX` 必须等于 `.slint` 里音符矩形的 `height` 基数。
    # 实测教训（第 501 轮）: 我写了 6.0 而 `.slint` 是 12px, 命中测试于是对下半截无效; 判据没抓到。
    # 2026-11-19 更正：块高与宽度之间允许夹注释行（卷帘在那里写"块高必须留在本行之内"）。
    # 2026-12-04 更正（T-FIX-2005348）: 音符框高改为 v-zoom 缩放形式
    # `height: 10px * Math.max(1.0, Math.min(2.0, root.v-zoom));`, 裸 `height: <N>px;` 的
    # 旧正则匹配不到 ⇒ 判据失效。本处接受裸形式与缩放形式：基数仍与 `NOTE_HEIGHT_PX` 对账；
    # 缩放表达式与 `row-height` 的做归一化文本比对（不一致即 fail, 防只放宽正则留盲区）；
    # 音符基数不得超过行高基数（`bridge.rs` 的 `NOTE_INSET_Y_PX + NOTE_BLOCK_HEIGHT_PX
    # <= PITCH_LANE_HEIGHT_PX` 是一条车道内的硬约束, 音符块跨过行底线就是第 501 轮同款缺陷）。
    def _norm_scale(expr: str | None) -> str | None:
        return None if expr is None else re.sub(r"\s+", "", expr)

    m_height = re.search(
        r"width: root\.note-widths\[[^\]]+\];(?:\s*\n\s*//[^\n]*)*\s*\n\s*height: (\d+)px"
        r"(?:\s*\*\s*([^;]+?))?;",
        roll,
    )
    m_height_raw = None
    if m_height is None:
        m_height_raw = re.search(
            r"property <length> raw-w: Math\.max\(1px,\s*root\.note-widths\[[^\]]+\]\);"
            r"(?:\s*\n\s*//[^\n]*)*\s*\n\s*property <length> raw-h: (\d+)px"
            r"(?:\s*\*\s*([^;]+?))?;",
            roll,
        )
        if m_height_raw is not None:
            if not re.search(
                r"height:\s*(?:self\.in-view\s*\?\s*self\.raw-h\s*:\s*0px|self\.raw-h)\s*;",
                roll,
            ):
                problems.append(
                    "piano_roll.slint 定义了 raw-h 但音符矩形的 `height:` 未引用 `self.raw-h`"
                )
            else:
                m_height = m_height_raw
    m_row = re.search(
        r"property <length> row-height: (\d+)px(?:\s*\*\s*([^;]+?))?;",
        roll,
    )
    m_const = re.search(r"const NOTE_HEIGHT_PX: f32 = (\d+)\.0;", host)
    if m_height is None:
        problems.append(
            "piano_roll.slint 里找不到音符矩形的 `height: <N>px[ * v-zoom 缩放];` ⇒ 本判据失效, 需更新"
        )
    elif m_const is None:
        problems.append("host/*.rs 里找不到 `const NOTE_HEIGHT_PX: f32 = <N>.0;`")
    elif m_row is None:
        problems.append(
            "piano_roll.slint 里找不到 `row-height: <N>px[ * v-zoom 缩放];` ⇒ 本判据失效, 需更新"
        )
    elif m_height.group(1) != m_const.group(1):
        problems.append(
            f"音符框高不一致: .slint 是 {m_height.group(1)}px, 宿主常量是 {m_const.group(1)}"
            " ⇒ 命中测试对下半截无效"
        )
    elif _norm_scale(m_height.group(2)) != _norm_scale(m_row.group(2)):
        problems.append(
            f"缩放语义不一致: 音符框高用 `{m_height.group(2) or '无缩放'}`,"
            f" row-height 用 `{m_row.group(2) or '无缩放'}`"
            " ⇒ v-zoom 下两者漂移, 音符块会错位或溢出行"
        )
    elif int(m_height.group(1)) > int(m_row.group(1)):
        problems.append(
            f"音符框高基数 {m_height.group(1)}px 超过 row-height 基数 {m_row.group(1)}px"
            " ⇒ 音符块跨过行底线（见 bridge.rs 的 NOTE_INSET_Y_PX + NOTE_BLOCK_HEIGHT_PX"
            " <= PITCH_LANE_HEIGHT_PX）"
        )
    else:
        height_ok = f"{m_height.group(1)}px" + (
            " × v-zoom 缩放, 与 row-height 同式" if m_height.group(2) else ""
        )

    # 第七处：`note-selected` —— 与可见数组**同一索引集**的第七个数组, 必须三级齐全且宿主真的设置。
    # 账本第 181/223 轮: 平行数组各写各的会错位; 只有"三处都在"才说明它真的被接上。
    tabs = (root / "crates/yeban-app/ui/lower_dock.slint").read_text(encoding="utf-8")
    for where, text, needle in (
        ("piano_roll.slint", roll, "in property <[bool]> note-selected: [];"),
        ("lower_dock.slint", tabs, "in-out property <[bool]> note-selected;"),
        ("app.slint", slint, "in-out property <[bool]> note-selected: [];"),
    ):
        if needle not in text:
            problems.append(f"note-selected 未在 {where} 声明（三级链缺一级）")
    if "set_note_selected(" not in host:
        problems.append("note-selected 没有任何 set_note_selected( 调用 ⇒ 宿主没注入它")
    if "flags_for_ids(" not in host:
        problems.append("host/*.rs 未用 flags_for_ids ⇒ 标志可能与可见集错位")

    # 第八处：`active-tool` 的三级镜像 + 宿主可读（第 258/561 轮）。
    # ⚠ 检查必须带**冒号**：第一版用裸名字, 于是 `active-tool-REMOVED` 也命中 ⇒ 守卫**无牙**（牙测当场发现）。
    # 与 `note-selected` 同一理由: 三级链掉一级只有在"属性被引用"时才编译报错, 而"处处声明却从不读"也不会被发现。
    if "in property <int> active-tool:" not in roll:
        problems.append("active-tool 未在 piano_roll.slint 声明（三级链缺一级）")
    if "in-out property <int> active-tool:" not in tabs:
        problems.append("active-tool 未在 lower_dock.slint 声明（三级链缺一级）")
    if (
        "in-out property <int> active-tool:" not in slint
        and "in-out property <string> active-tool:" not in slint
    ):
        problems.append("active-tool 未在 app.slint 声明（三级链缺一级）")
    if "get_active_tool(" not in host and "get_active_tool(" not in crit:
        problems.append("没有任何地方读 get_active_tool( ⇒ 镜像了但没人用（第 244 轮的缺口会重现）")

    if problems:
        print("[FAIL] viewport-bounds-wiring:")
        for p in problems:
            print(f"  - {p}")
        return 1
    print(
        f"[ok] viewport-bounds-wiring: {len(BOUNDS)} 个视口边界在三处齐全,"
        f"泳道数一致 ({lane_ok}), 音符框高一致 ({height_ok}), note-selected 三级齐全, active-tool 三级可达"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
