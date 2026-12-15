#!/usr/bin/env python3
"""活文档 `yeban_<crate>::<Name>` 引用守卫（T-FIX-2019709，审计 R1727-4）。

为什么值得一条门禁：审计 R1727-4 实测活文档面 `yeban_*::Name` 引用 329 次、
314 次命中 crate 根表面、活文档失效登记 0 —— 今天是干净的，但没有任何机械
防线：crate 根 re-export 改名/删除时，文档引用会静默漂移成照抄 `use` 即编译
失败的假登记（审计 F2 的深层简写就是这一族的历史样本）。本守卫把根表面
机械导出后逐条核活文档引用：

1. 解析每个 `crates/*/src/lib.rs` 的根表面：`pub use`（多行花括号展开、
   `as` 别名、`self`）、`pub mod`、lib.rs 直接 `pub` 项、
   `#[macro_export] macro_rules!`。`pub(crate)` 等受限可见性不入根表面；
   glob re-export（`pub use x::*`）使根表面不可静态枚举 —— 响亮失败，
   要求改显式登记，不许靠不查放行。`#[cfg]` 条件项按无条件计（与审计口径
   一致，偏保守：只会少报条件缺失，不会误报现行引用）。
2. 扫描活文档面（crates/README.md、crates/yeban-tui/README.md、根
   README/README.zh-CN、AGENTS.md、docs/ 下非 ledger 的 .md/.tex）中的
   `yeban_<crate>::<Name>` 与 `yeban_<crate>::{A, B}` 引用，Name 不在该
   crate 根表面即响亮失败，报文件:行号，并尽量给出真实深层路径
   （在该 crate src/ 内定位同名 pub 项的模块路径）。
   深层路径只核第一段（`yeban_dsp::channel_strip::ChannelStrip` 核
   `channel_strip` 是根表面模块；`yeban_model::Song::new` 核 `Song`）。

豁免口径（写明并自检）：
- `docs/ledger/**` 与 `docs/DEVELOPMENT_LEDGER.md` 是 dated 账本层，
  不纳入扫描（审计 F1/F2 历史条目不批量改写）；
- 省略号截断（`yeban_diagnostics::export_di…` / `...`）是明示省略，
  不误报；
- 提案/拟议示例若命中活文档面，走显式 allowlist 逐条登记理由；
  allowlist 条目在树里已无对应引用、或引用已能解析，同样报错，
  防止 allowlist 腐烂成静默豁免（形制同 check_docs_index.py）。

3. **路径形态**（T-FIX-2019720，审计 R1734-5 的 F1）：扫描 `crates/<目录>/`
   形式的路径引用，目录必须真的存在且带 `Cargo.toml`（根清单 `members =
   ["crates/*", "spikes/*"]` 的硬前提）。路径与符号引用不同 —— 目录不在，
  任何日期写它都是悬空引用，所以这一形态**不套 dated 账本豁免**，
  扫面包含 `docs/ledger/**` 与 `docs/DEVELOPMENT_LEDGER.md`。

与 `check_manual_code_refs.py` 分工不重复：那条核手册 `path.rs:行号`
文件引用存在性（T-FIX-2019702 另行承接），本条核 `crate::Name` 符号
引用与根表面一致性，两者解析对象不同，无共享逻辑可复用。

用法:
    python3 scripts/gates/check_docs_crate_refs.py [--self-test]
"""

from __future__ import annotations

import argparse
import re
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]

#: 活文档面固定文件（审计 R1727-4 口径）。缺失即红，清单不许静默腐烂。
FIXED_DOCS = (
    "crates/README.md",
    "crates/yeban-tui/README.md",
    "README.md",
    "README.zh-CN.md",
    "AGENTS.md",
)

#: dated 账本层豁免：docs/ 下这些相对路径不纳入扫描。
LEDGER_EXEMPT_PREFIX = "docs/ledger/"
LEDGER_EXEMPT_FILES = frozenset({"docs/DEVELOPMENT_LEDGER.md"})

#: 提案示例 allowlist：(文档相对路径, 引用原文) -> 理由。默认空；
#: 新增逐条写理由，条目失效（引用消失或已可解析）即红。
REF_ALLOWLIST: dict[tuple[str, str], str] = {}

#: `crates/<目录>/` 路径形态。路径是绝对事实，故与符号引用分开登记，且不套账本豁免。
CRATE_PATH_RE = re.compile(r"(?<![\w./-])crates/([a-z0-9][a-z0-9._-]*)(?![a-z0-9._-])")

#: 路径形态 allowlist：(文档相对路径, "crates/<目录>/") -> 理由。默认空；
#: 条目失效（目录已存在）即红，防 allowlist 腐烂成静默豁免。
PATH_ALLOWLIST: dict[tuple[str, str], str] = {
    ("docs/ledger/dsp-core-provenance.md", "crates/synth-core"): (
        "上游私有历史仓库 `synth` 的同名 crate 路径（出处登记），不是本仓 workspace 成员"
    ),
    ("docs/ledger/phase-status.md", "crates/zz-probe-crate"): (
        "dated 账本逐字记录的门禁**注入探针 crate**（测试时临时建、跑完即删），"
        "不是产品 crate 的登记，树里本就不该存在"
    ),
}

REF_RE = re.compile(
    r"(?<![\w:])(yeban_[a-z0-9_]+)::"
    r"(?:\{([^}]*)\}|([A-Za-z_][A-Za-z0-9_]*))"
)
IDENT_RE = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")
DIRECT_ITEM_RE = re.compile(
    r"^pub\s+(?:(?:async|unsafe|extern|const)\s+)*"
    r"(fn|struct|enum|trait|type|union|mod)\s+([A-Za-z_][A-Za-z0-9_]*)"
)
CONST_STATIC_RE = re.compile(
    r"^pub\s+(?:const|static)\s+(?:mut\s+)?([A-Za-z_][A-Za-z0-9_]*)"
)
MACRO_RULES_RE = re.compile(r"^macro_rules!\s*([A-Za-z_][A-Za-z0-9_]*)")


def strip_comments_and_strings(text: str) -> str:
    """剥注释/字符串/字符字面量，保留换行与列宽（空格填充），供结构解析。"""
    out: list[str] = []
    i, n = 0, len(text)
    while i < n:
        two = text[i : i + 2]
        if two == "//":
            j = text.find("\n", i)
            j = n if j < 0 else j
            out.append(" " * (j - i))
            i = j
        elif two == "/*":
            depth, j = 1, i + 2
            while j < n and depth:
                if text[j : j + 2] == "/*":
                    depth += 1
                    j += 2
                elif text[j : j + 2] == "*/":
                    depth -= 1
                    j += 2
                else:
                    j += 1
            out.append("".join(c if c == "\n" else " " for c in text[i:j]))
            i = j
        elif text[i] in "rb" and re.match(r'(?:r|br)(#+)"', text[i:]):
            hashes = re.match(r"(?:r|br)(#+)\"", text[i:]).group(1)
            end = text.find('"' + hashes, i)
            j = n if end < 0 else end + 1 + len(hashes)
            out.append("".join(c if c == "\n" else " " for c in text[i:j]))
            i = j
        elif text[i] == '"' or (text[i] == "b" and text[i + 1 : i + 2] == '"'):
            j = i + 1 if text[i] == '"' else i + 2
            while j < n:
                if text[j] == "\\":
                    j += 2
                elif text[j] == '"':
                    j += 1
                    break
                else:
                    j += 1
            out.append("".join(c if c == "\n" else " " for c in text[i:j]))
            i = j
        elif text[i] == "'" and re.match(r"'(?:\\.|[^\\'])'", text[i:]):
            j = i + len(re.match(r"'(?:\\.|[^\\'])'", text[i:]).group(0))
            out.append(" " * (j - i))
            i = j
        else:
            out.append(text[i])
            i += 1
    return "".join(out)


def top_level_items(text: str) -> list[tuple[str, str]]:
    """切顶层 item，返回 (属性文本, 头部文本)。头部止于首个 `{` 块或 `;`；
    `pub use` 的花括号是 use 树，整条取到 `;`。嵌套 item 不入列。"""
    items: list[tuple[str, str]] = []
    i, n = 0, len(text)
    while i < n:
        # 跳过空白与游离分号
        while i < n and text[i] in " \t\r\n;":
            i += 1
        if i >= n:
            break
        # 内层属性 #![...]（文件头 forbid/deny 等）不属任何 item，先跳过，
        # 否则会与紧随的首个 item 粘成一条假头部把真 item 吞掉。
        while text[i : i + 3] == "#![":
            depth = 0
            while i < n:
                if text[i] == "[":
                    depth += 1
                elif text[i] == "]":
                    depth -= 1
                    if depth == 0:
                        i += 1
                        break
                i += 1
            while i < n and text[i] in " \t\r\n;":
                i += 1
        if i >= n:
            break
        attrs_start = i
        # 属性 #[...]（可多条，括号配平）
        while text[i : i + 2] == "#[":
            depth = 0
            while i < n:
                if text[i] == "[":
                    depth += 1
                elif text[i] == "]":
                    depth -= 1
                    if depth == 0:
                        i += 1
                        break
                i += 1
            while i < n and text[i] in " \t\r\n":
                i += 1
        attrs = text[attrs_start:i]
        head_start = i
        is_use = re.match(r"pub\s+use\b", text[i:]) is not None
        depth = 0
        head_end = None
        while i < n:
            c = text[i]
            if c == "{":
                if depth == 0 and not is_use:
                    head_end = i
                    # 吃掉整个块
                    while i < n:
                        if text[i] == "{":
                            depth += 1
                        elif text[i] == "}":
                            depth -= 1
                            if depth == 0:
                                i += 1
                                break
                        i += 1
                    break
                depth += 1
            elif c == "}":
                depth -= 1
            elif c == ";" and depth == 0:
                head_end = i
                i += 1
                break
            i += 1
        if head_end is None:
            head_end = i
        header = text[head_start:head_end].strip()
        if header:
            items.append((attrs, header))
    return items


def split_top_level_commas(body: str) -> list[str]:
    parts, depth, start = [], 0, 0
    for idx, c in enumerate(body):
        if c == "{":
            depth += 1
        elif c == "}":
            depth -= 1
        elif c == "," and depth == 0:
            parts.append(body[start:idx])
            start = idx + 1
    parts.append(body[start:])
    return [p.strip() for p in parts if p.strip()]


def expand_use_tree(tree: str, names: set[str], problems: list[str], where: str) -> None:
    """展开 use 树叶子名入 names；glob 记 problem（表面不可枚举）。"""
    for part in split_top_level_commas(tree):
        brace = part.find("{")
        if brace >= 0:
            prefix = part[:brace].strip().removesuffix("::").strip()
            inner = part[brace + 1 : part.rfind("}")]
            for sub in split_top_level_commas(inner):
                expand_use_tree(
                    f"{prefix}::{sub}" if prefix else sub, names, problems, where
                )
            continue
        alias = re.split(r"\s+as\s+", part)
        leaf = alias[0].strip().split("::")[-1].strip()
        if len(alias) == 2:
            alias_name = alias[1].strip()
            if alias_name != "_":
                names.add(alias_name)
        elif leaf == "*":
            problems.append(
                f"{where} glob re-export `pub use {part}` 使根表面不可静态枚举，"
                "请改显式登记"
            )
        elif leaf == "self":
            segments = alias[0].strip().split("::")
            if len(segments) >= 2:
                names.add(segments[-2].strip())
        elif IDENT_RE.match(leaf):
            names.add(leaf)


def crate_root_surface(lib_rs: Path, where: str) -> tuple[set[str], list[str]]:
    """解析一份 lib.rs 的根表面名集。"""
    text = strip_comments_and_strings(
        lib_rs.read_text(encoding="utf-8", errors="replace")
    )
    names: set[str] = set()
    problems: list[str] = []
    for attrs, header in top_level_items(text):
        if re.match(r"pub\s+use\b", header):
            expand_use_tree(
                re.sub(r"^pub\s+use\s+", "", header), names, problems, where
            )
            continue
        match = DIRECT_ITEM_RE.match(header) or CONST_STATIC_RE.match(header)
        if match:
            names.add(match.group(match.lastindex))
            continue
        match = MACRO_RULES_RE.match(header)
        if match and "macro_export" in attrs:
            names.add(match.group(1))
    return names, problems


def deep_path_hint(root: Path, crate_dir: str, crate_ref: str, name: str) -> str:
    """在 crate src/ 内定位同名 pub 项，给真实深层路径候选（找不到则空）。"""
    src = root / "crates" / crate_dir / "src"
    if not src.is_dir():
        return ""
    decl = re.compile(
        r"^\s*pub\s+(?:(?:async|unsafe|extern|const)\s+)*"
        r"(?:fn|struct|enum|trait|type|union|mod|const|static)\s+(?:mut\s+)?"
        + re.escape(name)
        + r"\b"
    )
    hints = []
    for rs in sorted(src.rglob("*.rs")):
        if rs.name == "lib.rs" and rs.parent == src:
            continue
        try:
            lines = rs.read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError:
            continue
        if not any(decl.match(line) for line in lines):
            continue
        rel = rs.relative_to(src).with_suffix("")
        parts = [p for p in rel.parts if p != "mod"]
        hints.append(f"{crate_ref}::{'::'.join(parts)}::{name}")
    if not hints:
        return ""
    return "，真实深层路径候选: " + " / ".join(hints[:3])


def live_docs(root: Path) -> tuple[list[Path], list[str]]:
    problems: list[str] = []
    docs: list[Path] = []
    for rel in FIXED_DOCS:
        path = root / rel
        if not path.is_file():
            problems.append(f"{rel} 活文档面固定文件缺失（清单登记与树不一致）")
        else:
            docs.append(path)
    docs_root = root / "docs"
    if docs_root.is_dir():
        for path in sorted(docs_root.rglob("*")):
            if not path.is_file() or path.suffix not in (".md", ".tex"):
                continue
            rel = path.relative_to(root).as_posix()
            if rel.startswith(LEDGER_EXEMPT_PREFIX) or rel in LEDGER_EXEMPT_FILES:
                continue
            docs.append(path)
    return docs, problems


def ledger_docs(root: Path) -> list[Path]:
    """dated 账本层文档。符号引用豁免，但路径形态必须纳入（见模块文档第 3 条）。"""
    docs_root = root / "docs"
    if not docs_root.is_dir():
        return []
    docs: list[Path] = []
    for path in sorted(docs_root.rglob("*")):
        if not path.is_file() or path.suffix not in (".md", ".tex"):
            continue
        rel = path.relative_to(root).as_posix()
        if rel.startswith(LEDGER_EXEMPT_PREFIX) or rel in LEDGER_EXEMPT_FILES:
            docs.append(path)
    return docs


def collect_problems(root: Path) -> tuple[list[str], dict[str, int]]:
    problems: list[str] = []
    stats = {"crates": 0, "surface_names": 0, "docs": 0, "refs": 0, "crate_paths": 0}

    surfaces: dict[str, tuple[str, set[str]]] = {}
    crates_dir = root / "crates"
    if crates_dir.is_dir():
        for crate_dir in sorted(p for p in crates_dir.iterdir() if p.is_dir()):
            lib_rs = crate_dir / "src" / "lib.rs"
            if not lib_rs.is_file():
                problems.append(f"crates/{crate_dir.name}/src/lib.rs 缺失")
                continue
            names, parse_problems = crate_root_surface(
                lib_rs, f"crates/{crate_dir.name}/src/lib.rs"
            )
            problems.extend(parse_problems)
            surfaces[crate_dir.name.replace("-", "_")] = (crate_dir.name, names)
            stats["crates"] += 1
            stats["surface_names"] += len(names)
    if stats["crates"] == 0 or stats["surface_names"] == 0:
        problems.append("crate 根表面扫描为 0，解析口径疑似过期")

    docs, doc_problems = live_docs(root)
    problems.extend(doc_problems)
    stats["docs"] = len(docs)

    seen_allowlist: set[tuple[str, str]] = set()
    for doc in docs:
        rel = doc.relative_to(root).as_posix()
        text = doc.read_text(encoding="utf-8", errors="replace")
        # TeX 转义下划线（yeban\_model::Name）与 md 同口径还原，行号不变。
        text = text.replace("\\_", "_")
        for line_no, line in enumerate(text.splitlines(), start=1):
            for match in REF_RE.finditer(line):
                crate_ref = match.group(1)
                tail = line[match.end() :]
                if tail.startswith(("…", "...")):
                    continue  # 明示省略号截断，不误报
                if match.group(2) is not None:
                    names = [
                        n.strip().split("::")[0].strip()
                        for n in split_top_level_commas(match.group(2))
                    ]
                    names = [n for n in names if IDENT_RE.match(n)]
                else:
                    names = [match.group(3)]
                for name in names:
                    stats["refs"] += 1
                    ref = f"{crate_ref}::{name}"
                    entry = surfaces.get(crate_ref)
                    if entry is not None and name in entry[1]:
                        if (rel, ref) in REF_ALLOWLIST:
                            seen_allowlist.add((rel, ref))
                            problems.append(
                                f"{rel}:{line_no} allowlist 条目 {ref} 已可解析"
                                "（防腐烂，请删登记）"
                            )
                        continue
                    if (rel, ref) in REF_ALLOWLIST:
                        seen_allowlist.add((rel, ref))
                        continue
                    if entry is None:
                        problems.append(
                            f"{rel}:{line_no} 引用 {ref} 的 crate 不存在"
                            "（无此 crates/ 目录）"
                        )
                    else:
                        hint = deep_path_hint(root, entry[0], crate_ref, name)
                        problems.append(
                            f"{rel}:{line_no} 引用 {ref} 不在 "
                            f"crates/{entry[0]} 根表面{hint}"
                        )
    if stats["refs"] == 0:
        problems.append("活文档引用扫描为 0，提取口径疑似过期")
    for key in REF_ALLOWLIST:
        if key not in seen_allowlist:
            problems.append(f"allowlist 条目 {key} 在树里已无对应引用（防腐烂）")

    # 路径形态（T-FIX-19720）：活文档 + dated 账本一起扫。
    seen_path_allowlist: set[tuple[str, str]] = set()
    for doc in docs + ledger_docs(root):
        rel = doc.relative_to(root).as_posix()
        text = doc.read_text(encoding="utf-8", errors="replace").replace("\\_", "_")
        for line_no, line in enumerate(text.splitlines(), start=1):
            for match in CRATE_PATH_RE.finditer(line):
                path_ref = f"crates/{match.group(1)}"
                stats["crate_paths"] += 1
                exists = (root / path_ref).is_dir()
                if (rel, path_ref) in PATH_ALLOWLIST:
                    seen_path_allowlist.add((rel, path_ref))
                    if exists:
                        problems.append(
                            f"{rel}:{line_no} PATH_ALLOWLIST 条目 {path_ref} "
                            "目录已存在（防腐烂，请删登记）"
                        )
                    continue
                if not exists:
                    problems.append(
                        f"{rel}:{line_no} 引用 {path_ref} 的目录不存在（悬空 crate 路径）"
                    )
                elif not (root / path_ref / "Cargo.toml").is_file():
                    problems.append(
                        f"{rel}:{line_no} 引用 {path_ref} 缺 Cargo.toml"
                        "（根清单 crates/* glob 成员的硬前提）"
                    )
    if stats["crate_paths"] == 0:
        problems.append("crate 路径引用扫描为 0，提取口径疑似过期")
    for key in PATH_ALLOWLIST:
        if key not in seen_path_allowlist:
            problems.append(f"PATH_ALLOWLIST 条目 {key} 在树里已无对应引用（防腐烂）")
    return problems, stats


def self_test() -> int:
    """红对照：失效引用/未知 crate/glob 必须全被抓；绿对照：修正后清零。
    ledger 豁免、省略号、深层路径、allowlist 均须不误报。"""
    failures = []
    saved_path_allowlist = dict(PATH_ALLOWLIST)
    PATH_ALLOWLIST.clear()
    PATH_ALLOWLIST[("docs/live.md", "crates/yeban-allow")] = "夹具：允许引用的合成 crate"
    try:
        failures = _self_test_body(failures)
    finally:
        PATH_ALLOWLIST.clear()
        PATH_ALLOWLIST.update(saved_path_allowlist)
    if failures:
        for failure in failures:
            print(f"[red] {failure}")
        return 1
    print(
        "[ok] self-test: 失效引用/未知 crate/glob/悬空 crate 路径/缺 Cargo.toml 全被抓，"
        "ledger 符号豁免但路径不豁免，省略号/深层路径/allowlist 不误报，修正后清零"
    )
    return 0


def _self_test_body(failures: list[str]) -> list[str]:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        lib = root / "crates/yeban-alpha/src/lib.rs"
        lib.parent.mkdir(parents=True)
        lib.write_text(
            "#![forbid(unsafe_code)]\n#![deny(missing_docs)]\n"
            "pub mod inner;\n"
            "pub use inner::{\n    Widget,\n    Gadget as Gizmo,\n    self,\n};\n"
            "pub struct Direct;\n"
            "pub(crate) use inner::Hidden;\n"
            "#[macro_export]\nmacro_rules! alpha_macro { () => {} }\n"
            "mod tests { pub use super::inner::Nested; }\n",
            encoding="utf-8",
        )
        (root / "crates/yeban-alpha/src/inner.rs").write_text(
            "pub struct Widget;\npub struct Gadget;\npub struct DeepOnly;\n",
            encoding="utf-8",
        )
        for rel in FIXED_DOCS:
            path = root / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("# doc\n", encoding="utf-8")
        # FIXED_DOCS 含 crates/yeban-tui/README.md，该 crate 目录须有 lib.rs。
        tui_lib = root / "crates/yeban-tui/src/lib.rs"
        tui_lib.parent.mkdir(parents=True, exist_ok=True)
        tui_lib.write_text("#![deny(missing_docs)]\npub mod view;\n", encoding="utf-8")
        (root / "docs").mkdir(exist_ok=True)
        (root / "docs/live.md").write_text(
            "`yeban_alpha::Widget` `yeban_alpha::{Gizmo, Direct}` "
            "`yeban_alpha::inner::DeepOnly` `yeban_alpha::alpha_macro` "
            "`yeban_alpha::Widg…`\n"
            "`yeban_alpha::DeepOnly` `yeban_alpha::Hidden` "
            "`yeban_alpha::Nested` `yeban_ghost::Thing`\n",
            encoding="utf-8",
        )
        (root / "docs/live.md").write_text(
            (root / "docs/live.md").read_text(encoding="utf-8")
            + "`crates/yeban-alpha/src/lib.rs` `crates/yeban-ghost/`、"
            "`crates/yeban-nocargo`、`crates/yeban-allow`\n",
            encoding="utf-8",
        )
        # 有目录但缺 Cargo.toml ⇒ glob 成员前提不成立，必须红。
        (root / "crates/yeban-nocargo").mkdir(parents=True)
        # 真实 crate 目录都带 Cargo.toml（glob 成员前提），否则路径形态会误报缺清单。
        for crate in ("yeban-alpha", "yeban-tui"):
            (root / "crates" / crate / "Cargo.toml").write_text(
                '[package]\nname = "%s"\nversion = "0.1.0"\n' % crate, encoding="utf-8"
            )
        ledger = root / "docs/ledger/old.md"
        ledger.parent.mkdir(parents=True)
        ledger.write_text(
            "`yeban_alpha::DeepOnly`\n`crates/yeban-stale`\n",
            encoding="utf-8",
        )
        (root / "docs/DEVELOPMENT_LEDGER.md").write_text(
            "`yeban_alpha::DeepOnly`\n", encoding="utf-8"
        )
        problems, _stats = collect_problems(root)
        joined = "\n".join(problems)
        for needle in (
            "crates/yeban-ghost 的目录不存在",
            "crates/yeban-nocargo 缺 Cargo.toml",
            "docs/ledger/old.md:2 引用 crates/yeban-stale 的目录不存在",
            "yeban_alpha::DeepOnly 不在",
            "yeban_alpha::inner::DeepOnly",
            "yeban_alpha::Hidden 不在",
            "yeban_alpha::Nested 不在",
            "yeban_ghost::Thing 的 crate 不存在",
        ):
            if needle not in joined:
                failures.append(f"self-test 未抓到 {needle}: {problems}")
        if "crates/yeban-allow" in joined:
            failures.append(f"self-test PATH_ALLOWLIST 未生效: {problems}")
        if joined.count("DeepOnly 不在") != 1:
            failures.append(f"self-test ledger 豁免失效: {problems}")

        # glob 必须响亮失败。
        lib.write_text(
            lib.read_text(encoding="utf-8") + "pub use inner::*;\n",
            encoding="utf-8",
        )
        problems, _stats = collect_problems(root)
        if "glob re-export" not in "\n".join(problems):
            failures.append(f"self-test 未抓到 glob: {problems}")

        # 绿对照：去掉 glob 与失效引用后必须清零（allowlist 条目此时也一并撤掉，
        # 否则会以"已无对应引用"的腐烂判据把绿对照顶红）。
        PATH_ALLOWLIST.clear()
        lib.write_text(
            lib.read_text(encoding="utf-8").replace("pub use inner::*;\n", ""),
            encoding="utf-8",
        )
        (root / "docs/live.md").write_text(
            "`yeban_alpha::Widget` `yeban_alpha::inner::DeepOnly` `crates/yeban-alpha/`\n",
            encoding="utf-8",
        )
        # 路径形态同样回到零：删掉悬空/缺 Cargo.toml 的夹具。
        (root / "docs/ledger/old.md").write_text(
            "`yeban_alpha::DeepOnly`\n", encoding="utf-8"
        )
        (root / "crates/yeban-nocargo").rmdir()
        problems, _stats = collect_problems(root)
        if problems:
            failures.append(f"self-test 绿对照仍有问题: {problems}")

    return failures


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true", help="跑红/绿对照后退出")
    args = parser.parse_args()
    if args.self_test:
        return self_test()

    problems, stats = collect_problems(REPO)
    print(
        f"crate {stats['crates']} 个，根表面名 {stats['surface_names']} 个，"
        f"活文档 {stats['docs']} 份，引用 {stats['refs']} 次"
    )
    if problems:
        for problem in problems:
            print(f"[red] {problem}")
        return 1
    print("[ok] 活文档 yeban_*::Name 引用全命中 crate 根表面")
    return 0


if __name__ == "__main__":
    sys.exit(main())
