#!/usr/bin/env python3
# 入口（T-FIX-2019670 登记，T-FIX-2019678 补齐 16 个锚点后接线）：人工：python3 scripts/gates/check_adr_criterion_ids.py。CI：.github/workflows/ci.yml 文档契约步直调。
"""ADR-0077 判据 ID 门禁（效果总线清单 I01）。

判据：`docs/adr/ADR-0077-sfz-effect-bus.md` 里登记的每一个判据 ID，
都必须在 `crates/` 的 Rust 源码**注释**里至少出现一次（测试 doc 锚点、
文件头对照表或断言注释均可）。只活在 ADR 表里、代码注释里一次都没提的
ID，就是「判据表挂着、代码里没有」——本门禁正是防这一类漂移
（作者在 r12 抓到的 SFX-11 即此型）。

覆盖只认注释（T-FIX-2019686）：字符串/字符字面量里的同形子串不算锚点
——音名字面量 `"A02"`/`"A03"`/`"A04"` 曾把 A 族判据误判为已覆盖
（假阳性）。扫描器跳过字符串、原始字符串与字符字面量，只收集
`//`/`///`/`//!` 行注释与 `/* */` 块注释（含嵌套）文本。

ID 抽取口径：
- `SFX-<n>` 与 `S-bus-<n>`：全文抽取（这两族只作判据 ID 用）。
- `<大写字母><两位数字>`（A01、E04、F01、G01 型）：只从表格行抽取，
  避免正文里的同形词被误收。

退出码：全覆盖 0；有缺失 1（缺失清单打到 stdout，逐条一行）。
用法：`python3 scripts/gates/check_adr_criterion_ids.py [--root <仓库根>]`
缺省 root 为脚本所在仓库根。`--self-test` 跑红对照样本（仅含音名子串
的样本必须判未覆盖、注释锚点样本必须判覆盖），全过 0、任一不符 1。
"""

from __future__ import annotations

import re
import sys
import tempfile
from pathlib import Path

ADR_REL = Path("docs/adr/ADR-0077-sfz-effect-bus.md")

FREE_ID = re.compile(r"\b(?:SFX-\d+|S-bus-\d+)\b")
TABLE_ID = re.compile(r"\b[AEFG]\d{2}\b")
RAW_STR_OPEN = re.compile(r'(?:br|r)(#*)"')


def extract_ids(adr_text: str) -> list[str]:
    ids: set[str] = set(FREE_ID.findall(adr_text))
    for line in adr_text.splitlines():
        if line.lstrip().startswith("|"):
            ids.update(TABLE_ID.findall(line))
    return sorted(ids)


def comment_text(src: str) -> str:
    """抽取 Rust 源码全部注释文本（字面量内的同形子串不进结果）。"""
    out: list[str] = []
    i, n = 0, len(src)
    while i < n:
        c = src[i]
        two = src[i : i + 2]
        if two == "//":
            j = src.find("\n", i)
            j = n if j < 0 else j
            out.append(src[i:j])
            i = j
        elif two == "/*":
            depth, j = 1, i + 2
            while j < n and depth:
                if src[j : j + 2] == "/*":
                    depth, j = depth + 1, j + 2
                elif src[j : j + 2] == "*/":
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            out.append(src[i:j])
            i = j
        elif c == '"':
            i += 1
            while i < n and src[i] != '"':
                i += 2 if src[i] == "\\" else 1
            i += 1
        elif (m := RAW_STR_OPEN.match(src, i)) and not (
            i > 0 and (src[i - 1].isalnum() or src[i - 1] == "_")
        ):
            close = '"' + m.group(1)
            j = src.find(close, m.end())
            i = n if j < 0 else j + len(close)
        elif c == "'":
            # 字符字面量 'x' / '\n' 跳过；生命周期 'a 不是字面量，留在代码态。
            j = i + 1
            if j < n and src[j] == "\\":
                j += 2
                while j < n and src[j] not in "'\n":
                    j += 1
            elif j < n:
                j += 1
            i = j + 1 if j < n and src[j] == "'" else i + 1
        else:
            i += 1
    return "\n".join(out)


def covered_ids(root: Path, ids: list[str]) -> dict[str, list[str]]:
    """返回 {id: [注释命中的相对路径, ...]}，只收录有命中的 ID。"""
    hits: dict[str, list[str]] = {i: [] for i in ids}
    pats = {i: re.compile(r"(?<![A-Za-z0-9])" + re.escape(i) + r"(?![0-9])") for i in ids}
    for rs in sorted((root / "crates").rglob("*.rs")):
        text = comment_text(rs.read_text(encoding="utf-8", errors="replace"))
        for i, pat in pats.items():
            if pat.search(text):
                hits[i].append(str(rs.relative_to(root)))
    return {i: v for i, v in hits.items() if v}


def self_test() -> int:
    """红对照：音名子串样本判未覆盖；注释锚点样本判覆盖。"""
    adr = "| A02 | 零重建 |\n| A04 | 基址隔离 |\nSFX-1 全 0 发送。\n"
    notes_only = (
        'const NOTES: &[(&str, u8)] = &[("A02", 60), ("A04", 62)];\n'
        "// 判据 SFX-1：全 0 发送逐位相同。\n"
        "const URL: &str = \"https://example.invalid/A02\";\n"
        "const RAW: &str = r#\"A04\"#;\n"
    )
    anchored = notes_only + "/// 判据 A02：零重建。\n/* 判据 A04：基址隔离。 */\n"
    ok = True
    with tempfile.TemporaryDirectory() as td:
        root = Path(td)
        (root / ADR_REL).parent.mkdir(parents=True)
        (root / ADR_REL).write_text(adr, encoding="utf-8")
        lib = root / "crates" / "x" / "src" / "lib.rs"
        lib.parent.mkdir(parents=True)
        ids = extract_ids(adr)
        lib.write_text(notes_only, encoding="utf-8")
        missing = [i for i in ids if i not in covered_ids(root, ids)]
        if missing != ["A02", "A04"]:
            print(f"FAIL self-test 红对照：音名样本缺失应为 A02,A04，实得 {missing}")
            ok = False
        lib.write_text(anchored, encoding="utf-8")
        missing = [i for i in ids if i not in covered_ids(root, ids)]
        if missing:
            print(f"FAIL self-test 绿对照：注释锚点样本仍缺失 {missing}")
            ok = False
    print("PASS self-test：音名子串判未覆盖、注释锚点判覆盖" if ok else "FAIL self-test")
    return 0 if ok else 1


def main(argv: list[str]) -> int:
    if "--self-test" in argv:
        return self_test()
    root = Path(__file__).resolve().parents[2]
    if "--root" in argv:
        root = Path(argv[argv.index("--root") + 1]).resolve()
    adr_path = root / ADR_REL
    if not adr_path.is_file():
        print(f"FAIL: ADR 文档不存在: {adr_path}")
        return 1
    ids = extract_ids(adr_path.read_text(encoding="utf-8"))
    if not ids:
        print("FAIL: ADR 里没有抽到任何判据 ID，抽取口径可能已失效")
        return 1
    hits = covered_ids(root, ids)
    missing = [i for i in ids if i not in hits]
    print(f"ADR-0077 判据 ID 共 {len(ids)} 个，crates/ 注释已覆盖 {len(hits)} 个")
    for i in ids:
        if i in hits:
            print(f"  OK      {i}  ({hits[i][0]})")
        else:
            print(f"  MISSING {i}")
    if missing:
        print(f"FAIL: {len(missing)} 个判据 ID 在 crates/ 注释里无锚点: {', '.join(missing)}")
        return 1
    print("PASS: 全部判据 ID 在 crates/ 注释里有锚点")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
