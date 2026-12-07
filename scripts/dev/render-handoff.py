#!/usr/bin/env python3
"""把两份台账渲染成一份**交接快照** —— 数字与清单都取自唯一事实源, 不手写。

为什么需要它: `docs/ledger/gate-status.md` 与 `phase-status.md` 是权威, 但它们很长;
交接者需要一个"现在到底什么算绿、还差什么、需要人类做什么"的单页。手写这种页面必然腐烂
（本仓库已有过台账与事实脱节的教训）, 所以这里**每次由脚本重新生成**。

用法: python3 scripts/dev/render-handoff.py            # 写入 docs/ledger/handoff-snapshot.md
"""
from __future__ import annotations

import os
import pathlib
import re
import sys

REPO = pathlib.Path(__file__).resolve().parents[2]
OUT = pathlib.Path(
    os.environ.get("HANDOFF_OUT", str(REPO / "docs" / "ledger" / "handoff-snapshot.md"))
)

# 理由行截断上限（字）。实测：活尖端两条 PENDING 理由到"为什么仍 PENDING"那句
# 分别需 1326 字（BASELINE-003，到"已量到读数、读数未达标"那句句末）/ 338 字
# （BASELINE-006，全文）；上限 1500 让两者都不断句，句末截断 + "……" 兜底未来漂移。
MAX_REASON_CHARS = 1500

# 句末标点：中文 。！？；西文 . ! ? 只在后随空白/行末且不邻数字时才算句末
# （"2.440" 里的小数点、"api.rs:346" 里的点都不算）。中文分号 "；" 不是句末标点
# （"……；……" 只是句内并列），不作截断点。
_SENTENCE_END = re.compile(r"[。！？]|[.?!](?=\s|$)")
# 句末标点后可顺带收尾的符号（右括号类）；"*" 另见 truncate_reason 里的粗体配对处理。
_CLOSERS = "）」』”’\"'"


def truncate_reason(reason: str, limit: int = MAX_REASON_CHARS) -> str:
    """截断到句末标点，截断处标省略号；绝不在句中（尤其否定/转折处）断句。

    - 全文 ≤ limit：原样返回。
    - 否则取 limit 内最后一个句末标点（含其后收尾符号）处截断，并附 "……"。
    - limit 内无句末标点：顺延到下一个句末标点（宁可超限，不在句中断）。
    - 全文无句末标点：硬截 limit 并附 "……"（最后手段）。
    - 截断后粗体 `**` 若不成对，补一个收尾 `**`（不让半行变粗体）。
    """
    if len(reason) <= limit:
        return reason
    ends = [m.end() for m in _SENTENCE_END.finditer(reason)]
    if ends:
        inside = [e for e in ends if e <= limit]
        cut = inside[-1] if inside else ends[0]
    else:
        cut = limit
    while cut < len(reason) and reason[cut] in _CLOSERS:
        cut += 1
    if cut >= len(reason):
        return reason
    text = reason[:cut]
    if text.count("**") % 2 == 1:
        if reason[cut : cut + 2] == "**":
            text = reason[: cut + 2]
        else:
            text += "**"
    return text + "……"


def rows(path: pathlib.Path) -> list[tuple[str, str, str]]:
    """抽出台账里 `| `ID` | ... | **状态** | ... |` 形式的 (id, 状态)。"""
    out: list[tuple[str, str, str]] = []
    for line in path.read_text(encoding="utf-8").splitlines():
        if not line.startswith("| `"):
            continue
        cells = [c.strip() for c in line.strip("|").split("|")]
        if len(cells) < 3:
            continue
        ident = cells[0].strip("`")
        status = ""
        for c in cells[1:]:
            # 状态格里常带括号说明（如 `**PENDING（机器已就绪…）**`）⇒ 必须按前缀判定,
            # 否则会漏行（第一版就这样把 21 条数成了 17 条）。
            bare = c.strip("* ").strip()
            for word in ("已完成", "已接线", "部分", "PENDING"):
                if bare.startswith(word):
                    status = word
                    break
            if status:
                break
        if status:
            reason = cells[-1] if len(cells) > 3 else ""
            reason = truncate_reason(" ".join(reason.split()))
            out.append((ident, status, reason))
    return out


def summarize(items: list[tuple[str, str, str]]) -> dict[str, int]:
    d: dict[str, int] = {}
    for _i, s, _r in items:
        d[s] = d.get(s, 0) + 1
    return d


def main() -> int:
    gates = rows(REPO / "docs" / "ledger" / "gate-status.md")
    phases = rows(REPO / "docs" / "ledger" / "phase-status.md")
    if not gates or not phases:
        print("台账读取为空 —— 渲染中止(不产出空快照)", file=sys.stderr)
        return 1
    g, p = summarize(gates), summarize(phases)
    # "47 项"只计顶层阶段项（有状态的行）；全表另有不带状态的子行，实数以便读者核对。
    phase_table_rows = sum(
        1
        for line in (REPO / "docs" / "ledger" / "phase-status.md").read_text(
            encoding="utf-8"
        ).splitlines()
        if line.startswith("| `")
    )
    lines = [
        "# 交接快照（**由 `scripts/dev/render-handoff.py` 生成，请勿手改**）",
        "",
        "数字与清单都直接取自 `gate-status.md` / `phase-status.md`；「已决状态」「读这份快照的纪律」两节是生成器模板文字，不取自两台账。",
        "",
        "## 门禁（`docs/ledger/gate-status.md`）",
        "",
        f"- 已接线 **{g.get('已接线', 0)}** · 部分 **{g.get('部分', 0)}** · PENDING **{g.get('PENDING', 0)}**"
        f"（共 {len(gates)} 条）",
        "",
        "## 阶段项（`docs/ledger/phase-status.md`）",
        "",
        f"- 已完成 **{p.get('已完成', 0)}** · 部分 **{p.get('部分', 0)}** · PENDING **{p.get('PENDING', 0)}**"
        f"（共 {len(phases)} 项 = 顶层阶段项；全表 {phase_table_rows} 行）",
        "",
        "## 仍未闭环的门禁（逐条）",
        "",
    ]
    for ident, status, reason in gates:
        if status != "已接线":
            lines.append(f"- `{ident}` — **{status}**。理由：{reason}")
    lines += ["", "## 仍未闭环的阶段项（逐条）", ""]
    for ident, status, _reason in phases:
        if status != "已完成":
            lines.append(f"- `{ident}` — **{status}**")
    lines += [
        "",
        "## 已决状态（未闭环门禁的处置现状；无待选项）",
        "",
        "以下两条未闭环门禁的决策均已落定，无待选选项——",
        "",
        "- `BASELINE-003`：口径已由 `HD-59`（2026-10-07）裁定，优化由 `HD-60` 延后——等优化排期；`ADR-0002:38` 明写这不是「待人类裁决」。",
        "- `BASELINE-006`：`HD-48`（2026-10-18）已选选项 B（`bytes / 4` 显式近似）——近似值只是量级，若将来要真值另开一单裁决 tokenizer。",
        "",
        "若将来新增未闭环门禁且需人类裁决，在此补一条。",
        "",
        "## 读这份快照的纪律",
        "",
        "- **判决只能来自 CI**（`ci.yml` 自动档 / `gates-manual.yml` 手动档），本页的数字**不是**判决。",
        "- 逐腿要看 `conclusion` **与 `steps` 数**：`steps=0` 的 success 是空心绿。",
        "- 每条「已完成/已接线」的背后应当有一条**可复跑**的命令或 run id；没有就回 `gate-status.md`（门禁）/ `phase-status.md`（阶段项）要。",
        "",
    ]
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text("\n".join(lines), encoding="utf-8")
    try:
        shown = OUT.relative_to(REPO)
    except ValueError:      # HANDOFF_OUT 指向仓库外(检查脚本用临时目录)
        shown = OUT
    print(f"已写入 {shown}: 门禁 {len(gates)} 条 / 阶段项 {len(phases)} 项")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
