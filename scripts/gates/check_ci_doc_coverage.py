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

#: 判据 5 的三方真相源：默认 LANGS（构建入口）、文档里的目标数、workflow 步骤名。
BUILD_ALL = REPO / "docs" / "manual-latex" / "common" / "build-all.sh"
DOCS_MANUAL_WF = WORKFLOWS_DIR / "docs-manual.yml"
#: `LANGS="${YEBAN_MANUAL_LANGS:-zh en fr de es pt-BR ja ko ru}"` 里的默认值。
LANGS_RE = re.compile(r'LANGS="\$\{YEBAN_MANUAL_LANGS:-(?P<langs>[^}]*)\}"')
#: CI_CD.md 的表述：`5 卷 × 9 语 = 45 个构建目标`。
TARGETS_RE = re.compile(r"(\d+)\s*卷\s*×\s*(\d+)\s*语\s*=\s*(\d+)\s*个构建目标")
#: docs-manual.yml 的步骤/作业名：`Build 45 PDFs`、`Build all 45 manual PDFs`、`Upload 45 built PDFs`。
WF_TARGETS_RE = re.compile(r"\b(?:Build|Upload)\b[^\n]*?\b(?P<num>\d+)\s+(?:built\s+)?(?:manual\s+)?PDFs\b")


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


def build_targets_ok(doc: str) -> bool:
    """判据 5：`5 卷 × N 语 = M 个构建目标` 与默认 LANGS / docs-manual.yml 三处步骤名一致。

    真相源是 `docs/manual-latex/common/build-all.sh` 的默认 `LANGS`（九语定案）：
    目标数 = 卷数 × 语言数。文档或 workflow 里手抄的数只要与之不符就报红并点名，
    解析不到任何一处也报红 —— 不静默跳过。
    """
    if not BUILD_ALL.is_file() or not DOCS_MANUAL_WF.is_file():
        fail(f"缺少计数真相源：{BUILD_ALL} 或 {DOCS_MANUAL_WF}")
        return False
    langs_match = LANGS_RE.search(BUILD_ALL.read_text(encoding="utf-8"))
    if langs_match is None:
        fail("build-all.sh 里解析不到默认 `LANGS=\"${YEBAN_MANUAL_LANGS:-…}\"` —— 口径变了？")
        return False
    langs = langs_match.group("langs").split()

    targets_match = TARGETS_RE.search(doc)
    if targets_match is None:
        fail("docs/CI_CD.md 里找不到形如 `5 卷 × 9 语 = 45 个构建目标` 的表述")
        return False
    volumes, stated_langs, stated_total = (int(g) for g in targets_match.groups())
    expected = volumes * len(langs)
    ok = True
    if stated_langs != len(langs):
        ok = False
        fail(
            f"docs/CI_CD.md 写 {stated_langs} 语，而 build-all.sh 默认 LANGS 是 "
            f"{len(langs)} 语（{' '.join(langs)}）"
        )
    if stated_total != expected:
        ok = False
        fail(
            f"docs/CI_CD.md 写 {stated_total} 个构建目标，"
            f"实际应为 {volumes} 卷 × {len(langs)} 语 = {expected}"
        )

    wf_text = DOCS_MANUAL_WF.read_text(encoding="utf-8")
    wf_numbers = [int(m.group("num")) for m in WF_TARGETS_RE.finditer(wf_text)]
    if not wf_numbers:
        ok = False
        fail("docs-manual.yml 里找不到 `Build N PDFs` / `Upload N built PDFs` 这类步骤名")
    for number in wf_numbers:
        if number != expected:
            ok = False
            fail(f"docs-manual.yml 的步骤名写 {number} 份 PDF，实际应为 {expected}")
    if ok:
        print(
            f"[ok] 手册构建目标：{volumes} 卷 × {len(langs)} 语 = {expected} 个；"
            f"CI_CD.md 与 docs-manual.yml 的 {len(wf_numbers)} 处步骤名一致"
        )
    return ok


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

    # 判据 5：手册构建目标计数（`5 卷 × N 语 = M 个构建目标`）必须与默认 LANGS 和
    # docs-manual.yml 的步骤名一致。实测缺陷（T-FIX-2019697 / ISS-MXO3HYOE-7A612D，
    # 活尖端 `dddd0fae8`）：文档与 workflow 都写 40（5 卷 × 8 语），而 build-all.sh:18 的
    # 默认 LANGS 是九语（含 fr）⇒ 实际 45 个目标，上传 glob 会收 45 份 PDF。
    # 只借本脚本已有的 "CI_CD.md ↔ .github/workflows 对账" 职责，不另起第二套解析。
    if not build_targets_ok(doc):
        failed = True

    if failed:
        print("[fail] ci-doc-coverage: 文档的 workflow 表与 .github/workflows/ 脱节（见上）")
        return 1
    print("[ok] ci-doc-coverage: 文档的 workflow 表与 .github/workflows/ 完全对齐")
    return 0


if __name__ == "__main__":
    sys.exit(main())
