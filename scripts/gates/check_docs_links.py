#!/usr/bin/env python3
"""文档链接与 README 双语契约检查 (docs link-rot gate)。

为什么值得一条门禁：

这个仓库的主要产物是**文档**（Normative 规范（2026-10-06 起桌面 UI/UX 规范已降级为建议与参考） + 操作手册 + 账本），而 Agent 与人类都靠链接
在文档之间跳转。链接腐烂不会让任何测试变红，却会让"权威事实源"变成死路 —— 这正是 SKILL 说的
"文档漂移要机械化拦住，而不是靠自觉"。

两种严重度（因为红线 1 的现实约束）：

- **错误（让 CI 变红）**：相对路径链接指向不存在的文件；或**非**法务文件里出现 `file://` 绝对路径。
- **警告（只报告，不变红）**：`LICENSE` / `LEGAL.md` / `SECURITY.md` / `TRADEMARK.md` /
  `GOVERNANCE.md` / `NOTICE.md` 里的 `file://` 链接。AGENTS.md §2 红线 1 明令 Agent 不得修改这些文件，
  所以这里**不能**用一条永远红（或被迫关掉）的判据去逼 Agent 违规。它被报告出来，等人类负责人处理。

额外断言（README 双语契约，来自用户要求"中英文两份、默认英文、logo 在顶部"）：
  R1 `README.md` 与 `README.zh-CN.md` 必须同时存在
  R2 两份互相链接（语言切换）
  R3 两份都在顶部带品牌 logo（`<picture>` + 明暗两套源）
  R4 `README.md` 必须包含官网与联系邮箱

用法:
    python3 scripts/gates/check_docs_links.py
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]

SKIP_DIRS = {".git", "target", "node_modules", ".worktrees", "dist", ".cargo-home", ".cache", "artifacts"}


def rel_parts(path: Path) -> tuple[str, ...]:
    """相对**仓库根**的路径分量。

    为什么不能直接用 `path.parts`: 工作线是在 `<main>/.worktrees/<line>/` 里跑的, 于是
    绝对路径的每一段都含 `.worktrees` ⇒ 若用绝对分量做跳过判定, **工作线里所有文件都会被跳过**,
    本机门禁静默变成空跑（实测"扫描 0 个 markdown"）。
    这正是"本机绿、CI 红"的来源: engine-rt 第 1 轮的文档红点就是这么漏掉的。
    """
    try:
        return path.resolve().relative_to(REPO.resolve()).parts
    except ValueError:
        return path.parts

#: 红线 1 保护的文件：其内的 file:// 链接只报告，不阻断（Agent 不得修改它们）
PROTECTED_LEGAL = {
    "LICENSE",
    "LEGAL.md",
    "SECURITY.md",
    "TRADEMARK.md",
    "GOVERNANCE.md",
    "NOTICE.md",
}

FENCE_RE = re.compile(r"^\s*(```|~~~)")
LINK_RE = re.compile(r"\]\(([^)\s]+)(?:\s+\"[^\"]*\")?\)")
# 行内代码段（CommonMark：N 个反引号开、同数量闭，⛔ 不跨行）。替换成等长空格，
# 保留列位与行号，使 `body[: match.start()].count("\n") + 1` 的读数不受影响。
INLINE_CODE_RE = re.compile(r"(`+)(?!\s)(.+?)(?<!\s)\1")


def nested_worktree_dirs() -> set[str]:
    """git 登记的、落在仓库根目录下的 worktree 顶层目录名（主 worktree 本身除外）。

    为什么需要：已交付任务的遗留 worktree（例：T-FIX-2014317 里的 `wt-2006641` /
    `wt-2006657`，直接落在仓库根目录下）会被 `markdown_files()` 的 os.walk 当成主树文档
    扫进来；它们里面的 `file://` 链接指向别台机器的复核路径，门禁因此变红 —— 但那些
    文件根本不是主树跟踪内容，改链接目标也验证不了，只能移除 worktree 或跳过扫描。
    只跳过 **git 登记**的 worktree 目录：手写同名目录仍会被扫到（不静默放过未知内容）；
    `.worktrees/` 下的 worktree 已由 SKIP_DIRS 覆盖，这里只补根目录下的 `wt-*` 形态。
    git 调用失败时返回空集（fail-open：门禁退回旧口径，绝不因跳过逻辑本身变红）。
    """
    try:
        proc = subprocess.run(
            ["git", "-C", str(REPO), "worktree", "list", "--porcelain"],
            capture_output=True,
            text=True,
            timeout=30,
        )
    except (OSError, subprocess.SubprocessError):
        return set()
    if proc.returncode != 0:
        return set()
    out: set[str] = set()
    repo_resolved = REPO.resolve()
    for line in proc.stdout.splitlines():
        if not line.startswith("worktree "):
            continue
        try:
            rel = Path(line[len("worktree "):].strip()).resolve().relative_to(repo_resolved)
        except ValueError:
            continue  # 落在仓库根之外的 worktree 不可能被 os.walk 扫到
        if rel.parts:
            out.add(rel.parts[0])
    return out


def markdown_files() -> list[Path]:
    """遍历时剪枝 SKIP_DIRS（target/ 可有 11G / 3.6 万文件）。

    ⛔ 不能 `REPO.rglob("*.md")` 之后再过滤：rglob 会先把整棵树走一遍，
    本仓实测 target/ 11G ⇒ 门禁 60s 不返回。用 os.walk 在进入目录前剪枝。
    每个候选仍过 rel_parts()（内部 resolve），保留原有的去重语义。
    另剪掉嵌套 worktree 目录（见 nested_worktree_dirs）：只在仓库根这一层剪，
    深层同名目录不受影响。
    """
    nested = nested_worktree_dirs()
    out: list[Path] = []
    for dirpath, dirnames, filenames in os.walk(REPO):
        dirnames[:] = [d for d in dirnames if d not in SKIP_DIRS]
        if Path(dirpath).resolve() == REPO.resolve():
            dirnames[:] = [d for d in dirnames if d not in nested]
        for name in filenames:
            if not name.endswith(".md"):
                continue
            path = Path(dirpath) / name
            if any(part in SKIP_DIRS for part in rel_parts(path)):
                continue
            out.append(path)
    return sorted(out)


def strip_inline_code(text: str) -> str:
    """去掉行内代码段里的内容，避免把**写出来当例子**的 `[x](y)` 当真链接。

    本仓的台账与 ADR 大量用反引号引用链接写法（例：`` `[a](b.md)` ``）。按 CommonMark，
    代码段内的 `](` **不是链接**（渲染器不把它变成 `<a>`），所以门不该报它 —— 报了就是
    假红，而假红会把人推向"改散文来迁就门"。实测影响面（单位：处）＝本轮 **1**
    （`docs/DEVELOPMENT_LEDGER.md` 自己踩到的那一处），⇒ 这是**防将来**的口径修正，
    ⛔ 不是大批豁免。⚠ 逐行处理：行内代码段**永不跨行**，跨行匹配会误吞正文。
    """
    return "\n".join(
        INLINE_CODE_RE.sub(lambda m: " " * (m.end() - m.start()), line)
        for line in text.splitlines()
    )


def strip_fences(text: str) -> str:
    """去掉围栏代码块，避免把示例里的链接当成真链接。"""
    keep: list[str] = []
    inside = False
    for line in text.splitlines():
        if FENCE_RE.match(line):
            inside = not inside
            keep.append("")
            continue
        keep.append("" if inside else line)
    return "\n".join(keep)


def check_links() -> tuple[list[str], list[str], int]:
    errors: list[str] = []
    warnings: list[str] = []
    checked = 0

    for path in markdown_files():
        rel_file = path.relative_to(REPO)
        body = strip_inline_code(strip_fences(path.read_text(encoding="utf-8", errors="replace")))
        for match in LINK_RE.finditer(body):
            target = match.group(1)
            if target.startswith(("http://", "https://", "mailto:", "#", "data:")):
                continue
            checked += 1
            line_no = body[: match.start()].count("\n") + 1

            if target.startswith("file://"):
                msg = f"{rel_file}:{line_no} 使用 file:// 绝对路径: {target}"
                if str(rel_file) in PROTECTED_LEGAL:
                    warnings.append(msg + "  (红线 1 保护文件，需人类负责人修复)")
                else:
                    errors.append(msg)
                continue

            clean = target.split("#")[0].split("?")[0]
            if not clean:
                continue
            resolved = (path.parent / clean).resolve()
            if not resolved.exists():
                errors.append(f"{rel_file}:{line_no} 链接指向不存在的路径: {target}")

    return errors, warnings, checked


def _readme_logo_exists(text: str, filename: str) -> bool:
    """README 里引用 `filename` 的 logo 路径是否真实存在（相对仓库根解析）。

    只认 `src` / `srcset` 属性里的引用：字串在正文里出现过，不等于文件在。
    """
    for match in re.finditer(r"""(?:srcset|src)=["']([^"']+)["']""", text):
        target = match.group(1)
        if filename in target:
            clean = target.split("#")[0].split("?")[0]
            return (REPO / clean).is_file()
    return False


def check_readme_pair() -> list[str]:
    problems: list[str] = []
    en = REPO / "README.md"
    zh = REPO / "README.zh-CN.md"

    if not en.is_file():
        problems.append("R1 缺少 README.md（GitHub 默认展示英文版）")
    if not zh.is_file():
        problems.append("R1 缺少 README.zh-CN.md（中文版）")
    if problems:
        return problems

    en_text = en.read_text(encoding="utf-8")
    zh_text = zh.read_text(encoding="utf-8")

    if "README.zh-CN.md" not in en_text:
        problems.append("R2 README.md 没有链接到 README.zh-CN.md")
    if "README.md" not in zh_text:
        problems.append("R2 README.zh-CN.md 没有链接回 README.md")

    # R3 品牌图口径（T-FIX-2005357）：README 已按品牌决策改用 lockup 图
    #（`yeban-lockup-dark/light.png`），旧 256 文件名不再出现。R3 的立法本意是
    #「顶部 `<picture>` + 明暗两套源且文件真实存在」，所以接受任一命名家族，
    # 并校验被引用的文件确实落在仓库里 —— 光有字串不够。
    for name, text in (("README.md", en_text), ("README.zh-CN.md", zh_text)):
        if "<picture>" not in text:
            problems.append(f"R3 {name} 顶部缺少 <picture> 品牌 logo")
        for scheme, candidates in (
            ("暗色", ("yeban-lockup-dark.png", "yeban-dark-256.png")),
            ("亮色", ("yeban-lockup-light.png", "yeban-light-256.png")),
        ):
            found = next((c for c in candidates if c in text), None)
            if found is None:
                problems.append(
                    f"R3 {name} 缺少{scheme} logo 源（{' 或 '.join(candidates)}）"
                )
            elif not _readme_logo_exists(text, found):
                problems.append(f"R3 {name} 的{scheme} logo 源 {found} 指向不存在的文件")
        if not text.lstrip().startswith("<p align=\"center\">"):
            problems.append(f"R3 {name} 的 logo 不在文件顶部")

    for needle, label in (
        ("https://yeban.wangda.today", "官网地址"),
        ("yeban@wangda.today", "联系邮箱"),
    ):
        if needle not in en_text:
            problems.append(f"R4 README.md 缺少{label} {needle}")

    return problems


def main() -> int:
    parser = argparse.ArgumentParser(description="文档链接与 README 双语契约检查")
    parser.add_argument("--quiet", action="store_true")
    args = parser.parse_args()

    errors, warnings, checked = check_links()
    errors.extend(check_readme_pair())

    files_list = markdown_files()
    files = len(files_list)

    # ⭐ **防空（第 41 条）** —— ⚠ 本门原先的失效模式是**假绿**：
    # `markdown_files()` 返回空（REPO 解析错、或 SKIP_DIRS 口径过期）时，
    # `check_links()` 的循环一次都不进 ⇒ ⭐ **打印「文档检查通过（0 个文件）」并 return 0**
    # ⇒ 本门**什么都没查**。⛔ 不要靠"没有 errors"来兜底 —— 没有遍历就没有 errors。
    if files == 0:
        print(
            "抽取规则失效（⛔ 不是文档的问题）: 一个 markdown 文件都没扫到 —— "
            "`REPO` 解析或 `SKIP_DIRS` 口径已过期 ⇒ 本门会以空集通过。",
            file=sys.stderr,
        )
        return 1
    # ⭐ **正对照（第 42 条）**：已知存在的文件必须出现在扫描集里。
    # ⚠ 用 `README.md` 作样例是**安全的** —— `check_readme_pair()` 本来就要求它存在，
    # 故这条断言不会随文档演进而腐烂（R456 口径：⛔ 不写会腐烂的自述）。
    if not any(path.name == "README.md" for path in files_list):
        print(
            "抽取器看不见已知样例 `README.md` ⇒ 扫描口径有盲区（⛔ 不是文档的问题）。",
            file=sys.stderr,
        )
        return 1
    # ⭐ **防空（第 41 条）**：一条**非外链**都没抽到 ⇒ `LINK_RE` 或链接写法口径已过期。
    # ⚠ `checked` 计的是**非外链**（排除 http/https/mailto/#/data，含 `file://`）⇒
    # 本仓确有此类链接（`PROTECTED_LEGAL` 的 `file://` 警告处理就是为它们而设）。
    if checked == 0:
        print(
            "抽取规则失效（⛔ 不是文档的问题）: 一条非外链都没抽到 ⇒ "
            "`LINK_RE` 或链接写法口径已过期 ⇒ 本门会以空集通过。",
            file=sys.stderr,
        )
        return 1

    if not args.quiet:
        for w in warnings:
            print(f"[warn] {w}")
        print(f"note: 扫描 {files} 个 markdown 文件，检查 {checked} 个相对链接")

    if errors:
        print(f"\n文档检查未通过 ({len(errors)} 项):", file=sys.stderr)
        for e in errors:
            print(f"  - {e}", file=sys.stderr)
        if warnings:
            print(f"\n另有 {len(warnings)} 条 file:// 警告（保护文件，需人类处理）", file=sys.stderr)
        return 1

    extra = f"，{len(warnings)} 条保护文件警告（不阻断）" if warnings else ""
    print(f"文档检查通过（{files} 个文件{extra}）。")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
