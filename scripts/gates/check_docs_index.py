#!/usr/bin/env python3
"""docs 索引覆盖守卫（T-FIX-2019701，审计 R1722-2 残留）。

为什么值得一条门禁：`check_docs_links.py` 只验**已写下的**链接不断裂，
验不了**没写**的登记 —— 审计 R1722-2 实测 docs/ 12 个子目录只有 5 个被
`docs/README.md` 链接覆盖、根级 18 份 md 未被提及，全部静默漂移。
本守卫补覆盖面：

1. 5 个索引 README 的 markdown 相对链接逐条验存在（断裂即红）；
2. `docs/` 每个子目录必须被 `docs/README.md` 至少一条相对链接覆盖；
3. `docs/` 根级每份 md（README.md 本身除外）必须被 `docs/README.md`
   链接登记（只在散文里提名不算登记 —— research/ 曾只有正文提及无链接）。

豁免走显式 allowlist（逐条写理由）；allowlist 条目在树里已无对应对象
同样报错，防止 allowlist 本身腐烂成静默豁免。链接提取口径复用
`check_docs_links.py` 的 LINK_RE 与代码段剥离（同一逻辑只定义一次）。

用法:
    python3 scripts/gates/check_docs_index.py [--self-test]
"""

from __future__ import annotations

import argparse
import sys
import tempfile
from pathlib import Path
from urllib.parse import unquote

sys.path.insert(0, str(Path(__file__).resolve().parent))
from check_docs_links import LINK_RE, strip_fences, strip_inline_code  # noqa: E402

REPO = Path(__file__).resolve().parents[2]

#: 索引 README 清单（审计 R1722-2 口径）。新增索引 README 须同步登记到这里，
#: 缺失文件即红 —— 清单本身不许静默腐烂。
INDEX_READMES = (
    "docs/README.md",
    "docs/adr/README.md",
    "docs/manual/README.md",
    "docs/manual-latex/README.md",
    "docs/mcp/README.md",
)

#: 覆盖豁免：docs/ 子目录名或根级 md 文件名 -> 理由。默认空；新增豁免逐条写理由。
COVERAGE_ALLOWLIST: dict[str, str] = {}


def relative_links(readme: Path) -> list[tuple[int, str]]:
    """索引 README 里的相对链接 (行号, 目标)，口径与 check_docs_links 一致。"""
    body = strip_inline_code(
        strip_fences(readme.read_text(encoding="utf-8", errors="replace"))
    )
    links = []
    for match in LINK_RE.finditer(body):
        target = match.group(1)
        if target.startswith(("http://", "https://", "mailto:", "#", "data:")):
            continue
        links.append((body[: match.start()].count("\n") + 1, target))
    return links


def collect_problems(root: Path) -> tuple[list[str], dict[str, int]]:
    problems: list[str] = []
    stats = {"links": 0, "subdirs": 0, "root_md": 0}

    docs = root / "docs"
    index_links: dict[str, list[tuple[int, str]]] = {}
    for rel in INDEX_READMES:
        readme = root / rel
        if not readme.is_file():
            problems.append(f"{rel} 索引 README 缺失（清单登记与树不一致）")
            continue
        links = relative_links(readme)
        index_links[rel] = links
        stats["links"] += len(links)
        for line_no, target in links:
            clean = unquote(target.split("#")[0].split("?")[0])
            if not clean:
                continue
            if not (readme.parent / clean).exists():
                problems.append(f"{rel}:{line_no} 链接指向不存在的路径: {target}")

    # 防空转：一条相对链接都没抽到 ⇒ 提取口径已过期，不许以空集通过。
    if stats["links"] == 0:
        problems.append("索引 README 相对链接扫描为 0，提取口径疑似过期")

    # 覆盖面只看 docs/README.md 的链接目标（登记入口唯一）。
    covered_dirs: set[str] = set()
    covered_root_md: set[str] = set()
    for _line_no, target in index_links.get("docs/README.md", []):
        clean = unquote(target.split("#")[0].split("?")[0])
        parts = [p for p in clean.split("/") if p not in ("", ".", "..")]
        if not parts:
            continue
        if len(parts) == 1 and parts[0].endswith(".md"):
            covered_root_md.add(parts[0])
        else:
            covered_dirs.add(parts[0])

    subdirs = sorted(p.name for p in docs.iterdir() if p.is_dir())
    root_md = sorted(p.name for p in docs.glob("*.md") if p.name != "README.md")
    stats["subdirs"] = len(subdirs)
    stats["root_md"] = len(root_md)

    for name in subdirs:
        if name not in covered_dirs and name not in COVERAGE_ALLOWLIST:
            problems.append(f"docs/{name}/ 未被 docs/README.md 链接登记")
    for name in root_md:
        if name not in covered_root_md and name not in COVERAGE_ALLOWLIST:
            problems.append(f"docs/{name} 未被 docs/README.md 链接登记")
    for name in COVERAGE_ALLOWLIST:
        if name not in subdirs and name not in root_md:
            problems.append(f"allowlist 条目 {name} 在树里已无对应对象（防腐烂）")

    return problems, stats


def self_test() -> int:
    """红对照：合成断裂链接 + 未登记目录 + 未登记根级 md 必须全被抓。"""
    failures = []
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        for rel in INDEX_READMES:
            path = root / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("# index\n", encoding="utf-8")
        (root / "docs/adr").mkdir(parents=True, exist_ok=True)
        (root / "docs/orphan-dir").mkdir()
        (root / "docs/orphan.md").write_text("# orphan\n", encoding="utf-8")
        (root / "docs/README.md").write_text(
            "# index\n[adr](./adr) [broken](./no-such-file.md)\n", encoding="utf-8"
        )
        problems, _stats = collect_problems(root)
        joined = "\n".join(problems)
        for needle in ("no-such-file.md", "orphan-dir", "orphan.md"):
            if needle not in joined:
                failures.append(f"self-test 未抓到 {needle}: {problems}")

        # 绿对照：补齐登记后必须清零。
        (root / "docs/README.md").write_text(
            "# index\n[adr](./adr) [orphan-dir](./orphan-dir) "
            "[orphan](./orphan.md) [manual](./manual/README.md) "
            "[latex](./manual-latex/README.md) [mcp](./mcp/README.md)\n",
            encoding="utf-8",
        )
        problems, _stats = collect_problems(root)
        if problems:
            failures.append(f"self-test 绿对照仍有问题: {problems}")

    if failures:
        for failure in failures:
            print(f"[red] {failure}")
        return 1
    print("[ok] self-test: 断裂链接/未登记目录/未登记根级 md 全被抓，补齐后清零")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true", help="跑红/绿对照后退出")
    args = parser.parse_args()
    if args.self_test:
        return self_test()

    problems, stats = collect_problems(REPO)
    print(
        f"索引 README {len(INDEX_READMES)} 份，相对链接 {stats['links']} 条，"
        f"docs/ 子目录 {stats['subdirs']} 个，根级 md {stats['root_md']} 份"
    )
    if problems:
        for problem in problems:
            print(f"[red] {problem}")
        return 1
    print("[ok] 索引链接 0 断裂，子目录与根级 md 全登记")
    return 0


if __name__ == "__main__":
    sys.exit(main())
