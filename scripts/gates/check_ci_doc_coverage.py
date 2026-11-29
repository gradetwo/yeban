#!/usr/bin/env python3
"""守卫 `docs/CI_CD.md` 的 workflow 表与实际 `.github/workflows/` 不脱节。

## 为什么需要这条判据（M7 架构治理与资产 · 模块7 复核）

实测缺陷（活尖端 `495f9102`）：`docs/CI_CD.md:8` 写的是「## 1. 四个 workflow」，
表里只有 **3** 行（`ci.yml` / `gates-manual.yml` / `site-deploy.yml`），而
`.github/workflows/` 里实际有 **5** 个 —— `nightly.yml` 与 `release.yml` **整行缺失**。
更刺眼的是同一份文档 `docs/CI_CD.md:176` 还在讲 `release.yml` 的「发布隐私门」，
即**文档自己引用了一个自己表里不存在的 workflow**。

这类腐烂不会让任何现有门禁变红：`check_docs_links.py` 只查链接目标存在，
不查"文档有没有覆盖仓库里的每个 workflow"。于是"照着文档以为 CI 只有三条腿"
的下一个人会漏掉发布档与 nightly 档的判决含义。

## 四条机械判据

1. **正向完整性**：`.github/workflows/` 下每个 `*.yml`（以及 `*.yaml`）都必须在
   `docs/CI_CD.md` 的表里**作为一行**被逐字点名。
2. **反向无幽灵**：表里点名的每个 `.github/workflows/<name>` 必须真的存在于磁盘
   （防"文档写了、文件早删"的另一种腐烂）。
3. **计数一致**：表行数 == 目录里的 workflow 文件数 —— 这是"四个 workflow"
   这种标题数字腐烂的机械替身（标题本身也查，见判据 4）。
4. **标题数字**：`## N. X 个 workflow` 里的 X 必须等于实际文件数（中文数字表）。

语义是否正确（每个 workflow 的"触发/用途"写得准不准）仍要人看；本脚本只钉
"覆盖、无幽灵、计数、标题"四件机械事。

退出码：0 = 通过；1 = 判据失败；2 = 仓库结构异常（找不到目录/文档）。
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
WORKFLOWS_DIR = REPO / ".github" / "workflows"
CI_DOC = REPO / "docs" / "CI_CD.md"

# 表里可能出现的工作流文件名引用形态（逐字路径，允许被反引号包住）。
ROW_RE = re.compile(r"^\|\s*`?\.github/workflows/(?P<name>[A-Za-z0-9_.-]+\.ya?ml)`?\s*\|")
TITLE_RE = re.compile(r"^##\s*\d+\.\s*(?P<num>[一二三四五六七八九十两]+)\s*个\s*workflow", re.M)

CN_DIGITS = {
    "一": 1, "二": 2, "两": 2, "三": 3, "四": 4, "五": 5,
    "六": 6, "七": 7, "八": 8, "九": 9, "十": 10,
}


def cn_to_int(text: str) -> int | None:
    """把 `四` / `十二` / `二十` 这类小数中文数字转成整数（只覆盖本仓库可能的值）。"""
    if not text:
        return None
    if text == "十":
        return 10
    if "十" in text:
        left, _, right = text.partition("十")
        tens = CN_DIGITS.get(left, 1 if left == "" else None)
        ones = CN_DIGITS.get(right, 0 if right == "" else None)
        if tens is None or ones is None:
            return None
        return tens * 10 + ones
    return CN_DIGITS.get(text)


def fail(msg: str) -> None:
    print(f"[fail] {msg}")


def main() -> int:
    if not WORKFLOWS_DIR.is_dir():
        print(f"[error] 找不到 workflow 目录：{WORKFLOWS_DIR}", file=sys.stderr)
        return 2
    if not CI_DOC.is_file():
        print(f"[error] 找不到文档：{CI_DOC}", file=sys.stderr)
        return 2

    on_disk = sorted(
        p.name
        for p in WORKFLOWS_DIR.iterdir()
        if p.is_file() and p.suffix in {".yml", ".yaml"}
    )
    if not on_disk:
        print(f"[error] {WORKFLOWS_DIR} 里没有任何 workflow 文件", file=sys.stderr)
        return 2

    doc = CI_DOC.read_text(encoding="utf-8")
    rows: list[tuple[int, str]] = []
    for lineno, line in enumerate(doc.splitlines(), start=1):
        m = ROW_RE.match(line)
        if m:
            rows.append((lineno, m.group("name")))
    mentioned = [name for _, name in rows]

    failed = False

    # 判据 1：磁盘上的每个 workflow 都要在表里有一行。
    missing = [name for name in on_disk if name not in mentioned]
    if missing:
        failed = True
        fail(
            "以下 workflow 在 docs/CI_CD.md 的表里没有行："
            + "、".join(f".github/workflows/{n}" for n in missing)
            + " ⇒ 去补一行（文件 | 触发 | 用途），不要让它只活在目录里"
        )
    else:
        print(f"[ok] 正向完整性：{len(on_disk)} 个 workflow 全部在表里有行")

    # 判据 2：表里的行不许指向不存在的文件。
    ghosts = [name for name in mentioned if name not in on_disk]
    if ghosts:
        failed = True
        fail(
            "docs/CI_CD.md 的表点名了不存在的 workflow："
            + "、".join(f".github/workflows/{n}" for n in ghosts)
        )
    else:
        print("[ok] 反向无幽灵：表里点名的 workflow 都在磁盘上")

    # 判据 3：行数一致（同一文件被写两行也算不一致，重复行本身是腐烂）。
    dupes = sorted({n for n in mentioned if mentioned.count(n) > 1})
    if dupes:
        failed = True
        fail("docs/CI_CD.md 的表里重复点名了：" + "、".join(dupes))
    if len(rows) != len(on_disk):
        failed = True
        fail(
            f"表行数与 workflow 文件数不一致：表 {len(rows)} 行 / 目录 {len(on_disk)} 个"
            "（缺行或多行都会被这条抓住）"
        )
    else:
        print(f"[ok] 计数一致：表 {len(rows)} 行 == 目录 {len(on_disk)} 个 workflow")

    # 判据 4：标题里的中文数字必须等于实际文件数。
    title = TITLE_RE.search(doc)
    if title is None:
        failed = True
        fail("docs/CI_CD.md 缺少形如 `## 1. N 个 workflow` 的小节标题")
    else:
        got = cn_to_int(title.group("num"))
        if got != len(on_disk):
            failed = True
            fail(
                f"标题数字腐烂：`{title.group(0).lstrip('# ')}` 写的是 {got} 个，"
                f"实际有 {len(on_disk)} 个 workflow"
            )
        else:
            print(f"[ok] 标题数字：`{title.group(0).lstrip('# ')}` 与实际一致（{len(on_disk)}）")

    if failed:
        print("[fail] ci-doc-coverage: 文档的 workflow 表与 .github/workflows/ 脱节（见上）")
        return 1
    print("[ok] ci-doc-coverage: 文档的 workflow 表与 .github/workflows/ 完全对齐")
    return 0


if __name__ == "__main__":
    sys.exit(main())
