#!/usr/bin/env python3
"""文档链接与 README 双语契约检查 (docs link-rot gate)。

为什么值得一条门禁：

这个仓库的主要产物是**文档**（Normative 规范（2026-10-06 起桌面 UI/UX 规范已降级为建议与参考） + 操作手册 + 账本），而 Agent 与人类都靠链接
在文档之间跳转。链接腐烂不会让任何测试变红，却会让"权威事实源"变成死路 —— 这正是 SKILL 说的
"文档漂移要机械化拦住，而不是靠自觉"。

两种严重度（因为红线 1 的现实约束）：

- **错误（让 CI 变红）**：相对路径链接指向不存在的文件；**非**法务文件里出现 `file://`
  绝对路径；或**活文档**正文内联的仓库全路径引用（`crates/`、`scripts/`、`docs/`、
  `assets/`、`tools/`、`xtask/` 开头）指向不存在的路径（T-FIX-2019655，审计 R1685-4 残留：
  此前只查 markdown 相对链接与 `file://`，正文里反引号写死的仓库路径腐烂无门禁拦截）。
  活文档 = `docs/` 下 `.md`/`.tex`/`.tsv`，排除 historical 面（`docs/ledger/`、
  `docs/adr/`、`docs/audits/`、`docs/audit-*/`、`docs/DEVELOPMENT_LEDGER.md` —— 台账/ADR/
  审计快照里的旧路径是历史记录，⛔ 不追改）。占位符/示例/他分支路径走显式 allowlist
  （`INLINE_PATH_ALLOWLIST` / `NON_PATH_TOKENS`，逐条写理由；allowlist 条目若在树里
  已无对应引用同样报错，防止 allowlist 本身腐烂成静默豁免）。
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

# --- 活文档内联仓库全路径引用（T-FIX-2019655） -----------------------------------
# 提取口径（与自扫脚本同一定义，⛔ 不另写第二份扫描器）：
# - 前缀限定 crates/ scripts/ docs/ assets/ tools/ xtask/，且前一字符不是词字符/斜杠/
#   点/连字符（URL 内部的 .../main/crates/... 不算内联引用）；
# - LaTeX 转义 `\_` 先还原为 `_`（否则 host/tracks\_mixer.rs 被截断成假失效）；
# - markdown 链接目标 `](...)` 不算内联引用（相对链接由 check_links 按相对路径查，
#   例：docs/mcp/README.md 的 tools/yeban_*.md 相对 docs/mcp/ 存在）；
# - 紧跟 `*`（glob，如 scripts/gates/check_manual_*.py）或 `<`（占位符，如
#   assets/samples/<prefix>/...）的是模式不是路径，跳过并计数报告，不静默。
INLINE_PATH_RE = re.compile(
    r"(?<![\w/.-])((?:crates|scripts|docs|assets|tools|xtask)/[A-Za-z0-9_.\-/]+)"
)
LINK_TARGET_RE = re.compile(r"\]\([^)]*\)")
LIVE_DOC_SUFFIXES = (".md", ".tex", ".tsv")
# historical 豁免面（显式清单）：台账 / ADR / 审计快照里的旧路径是历史记录，不追改。
HISTORICAL_DOC_DIRS = ("docs/ledger/", "docs/adr/", "docs/audits/")
HISTORICAL_DOC_FILES = {"docs/DEVELOPMENT_LEDGER.md"}


def _is_historical_doc(rel: str) -> bool:
    if rel in HISTORICAL_DOC_FILES:
        return True
    if rel.startswith(HISTORICAL_DOC_DIRS):
        return True
    parts = rel.split("/")
    return len(parts) > 1 and parts[1].startswith("audit-")


# 不是路径的字面量（逐条写理由；出现即豁免，但条目无引用时报错防腐烂）
NON_PATH_TOKENS = {
    "tools/call": "MCP JSON-RPC 方法名，不是仓库路径",
    "tools/list": "MCP JSON-RPC 方法名，不是仓库路径",
}

# 占位符/示例/他分支路径 allowlist：(活文档相对路径, 引用) -> 理由，逐条登记。
# ⛔ 新增条目必须写清为什么这个不存在的路径在活文档里是合法的；能改指现存文件
# 或删去失效断言的，一律不进 allowlist。
INLINE_PATH_ALLOWLIST = {
    ("docs/CI_CD.md", "scripts/check-site.mjs"):
        "官网门禁脚本住在 website 分支（§3.1 标题已注明），main 树内不存在",
    ("docs/CI_CD.md", "scripts/visual-check.mjs"):
        "官网门禁脚本住在 website 分支（§3.1 标题已注明），main 树内不存在",
    ("docs/manual-latex/common/WEBSITE-HELP-SYNC.md", "scripts/build-help-html.py"):
        "站点侧脚本住在 website 分支，正文已注明",
    ("docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md", "crates/yeban-model/src/migration/"):
        "预留路径，正文明确写「不存在、仅预留、不建模块」（ROAD-M1-005 有意不做）",
    ("docs/sfz-support-matrix.md", "crates/yeban-engine/tests/sfz_instrument.rs"):
        "§6 复算命令钉在历史提交 f6cc5399 上，该路径在该提交存在；现行文件已移至 src/",
    ("docs/manual-latex/user-guide/de/chapters/ch11-troubleshooting.tex", "docs/manual-Kapitel"):
        "德语复合词（手册章节），不是仓库路径",
    # 九语 instruments ch04：历史 demo 工程的旧 SFZ 路径是重定向表的源示例，
    # 故意引用已不存在的旧路径，改指新路径会让重定向示例失去意义。
    **{
        (f"docs/manual-latex/instruments/{lang}/chapters/04-sampling-sfz.tex",
         "assets/samples/_suite/emily_basic.sfz"):
            "历史 demo 工程旧路径，作精确重定向表的源示例，故意引用已不存在的旧路径"
        for lang in ("zh", "en", "de", "es", "fr", "ja", "ko", "pt-BR", "ru")
    },
}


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


def live_doc_files() -> list[Path]:
    """活文档扫描集：docs/ 下 .md/.tex/.tsv，排除 historical 豁免面。"""
    docs = REPO / "docs"
    out: list[Path] = []
    for dirpath, dirnames, filenames in os.walk(docs):
        dirnames[:] = [d for d in dirnames if d not in SKIP_DIRS]
        for name in filenames:
            if not name.endswith(LIVE_DOC_SUFFIXES):
                continue
            path = Path(dirpath) / name
            rel = path.relative_to(REPO).as_posix()
            if _is_historical_doc(rel):
                continue
            out.append(path)
    return sorted(out)


def inline_path_refs(line: str) -> list[tuple[str, int, str]]:
    """一行文本里的内联仓库全路径引用：[(引用, 引用在行内的结束偏移, 紧跟字符)]。

    这是内联路径提取口径的**单一定义**：活文档门禁（check_inline_paths）与
    活表证据列门禁（check_live_table_evidence，T-FIX-2019692）共用，
    ⛔ 不另写第二份扫描器。markdown 链接目标先挖空（由 check_links 按相对路径查）。
    调用方负责 LaTeX `\\_` 还原与 glob/占位符/非路径 token 的处置计数。
    """
    line = LINK_TARGET_RE.sub(lambda m: " " * len(m.group(0)), line)
    return [
        (match.group(1).rstrip("."), match.end(), line[match.end():match.end() + 1])
        for match in INLINE_PATH_RE.finditer(line)
    ]


def check_inline_paths() -> tuple[list[str], int, int, int, list[Path]]:
    """活文档正文内联仓库全路径引用必须指向存在的路径。

    返回 (errors, checked, allowlisted, pattern_skipped, files)。
    allowlist / 非路径 token 条目若在扫描集里已无对应引用，同样报错 ——
    豁免清单不许腐烂成静默放行。
    """
    errors: list[str] = []
    checked = 0
    allowlisted = 0
    pattern_skipped = 0
    files = live_doc_files()
    seen_allowlist: set[tuple[str, str]] = set()
    seen_tokens: set[str] = set()

    for path in files:
        rel = path.relative_to(REPO).as_posix()
        text = path.read_text(encoding="utf-8", errors="replace").replace("\\_", "_")
        for line_no, line in enumerate(text.splitlines(), 1):
            for ref, _end, following in inline_path_refs(line):
                if following in ("*", "<"):
                    pattern_skipped += 1  # glob / 占位符模式，不是路径
                    continue
                if ref in NON_PATH_TOKENS:
                    seen_tokens.add(ref)
                    allowlisted += 1
                    continue
                checked += 1
                if (REPO / ref.rstrip("/")).exists():
                    continue
                if (rel, ref) in INLINE_PATH_ALLOWLIST:
                    seen_allowlist.add((rel, ref))
                    allowlisted += 1
                    continue
                errors.append(
                    f"{rel}:{line_no} 内联仓库路径引用指向不存在的路径: {ref}"
                    "（改指现存文件、删去失效断言，或带理由登记 INLINE_PATH_ALLOWLIST）"
                )

    for key in sorted(INLINE_PATH_ALLOWLIST):
        if key not in seen_allowlist:
            errors.append(
                f"INLINE_PATH_ALLOWLIST 条目已无对应引用（豁免腐烂）: {key[0]} -> {key[1]}"
                "，请删除该条目"
            )
    for token in sorted(NON_PATH_TOKENS):
        if token not in seen_tokens:
            errors.append(
                f"NON_PATH_TOKENS 条目已无对应引用（豁免腐烂）: {token}，请删除该条目"
            )
    return errors, checked, allowlisted, pattern_skipped, files


# --- 活表状态行证据列路径存在性（T-FIX-2019692，审计 R1712-1 F2） ----------------
# 四张活表在 docs/ledger/ 里，被上面的 historical 豁免整表放过；但它们的
# 状态行证据列声称「可复跑判据」，被引判据文件随测试剪枝删除后证据即失效，
# 此前没有任何守卫复核。这里只查**状态行证据列**：叙事/历史附录段与
# *-notes.md（dated record）不在射程，⛔ 不追改。提取口径复用
# inline_path_refs（单一定义），四张表各自的守卫 import 本函数并报计数。
#
# 失效引用的合法处置只有三类：
# 1. 改指现存文件（证据列直接改路径）；
# 2. 判据已删：就地紧邻标注「（判据已删、不可复跑：<删除依据>）」
#    （仿 MUST-GATE-010 订正先例；标注指向已存在路径时报错防腐烂）；
# 3. 历史/占位/外部样本进 LIVE_TABLE_ALLOWLIST 逐条写理由
#    （条目无对应引用时报错，仿 INLINE_PATH_ALLOWLIST）。
# ⛔ 不许为过门禁把状态词改弱或删证据。

#: 判据已删标注形态：紧跟在失效引用之后（容忍 `:行号` / `::判据名` / 反引号，
#: 其后必须**立即**是标注 —— 窗口式搜索会把邻近引用的标注误绑到本引用上）。
DELETED_ANNOTATION_RE = re.compile(
    r"(?:::[\w]+|:\d+(?:-\d+)?)?`?（(?:判据)?已删、不可复跑"
)

_CELL_SPLIT_RE = re.compile(r"(?<!\\)\|")


def _table_cells(line: str) -> list[str]:
    """markdown 表格行拆单元格（处理 `\\|` 转义，与活表守卫同一口径）。"""
    body = line.strip()
    if body.startswith("|"):
        body = body[1:]
    if body.endswith("|") and not body.endswith("\\|"):
        body = body[:-1]
    return [cell.strip().replace("\\|", "|") for cell in _CELL_SPLIT_RE.split(body)]


#: 活表登记：表相对路径 -> (状态行首列 ID 正则或 None, 证据列选择器)。
#: feature-alignment 行首是功能名无编号，状态行靠系统列的全角分隔符识别，
#: 证据面是系统/GUI/MCP/TUI/状态五列（载体即证据）。
LIVE_TABLES = {
    "docs/ledger/gate-status.md": (
        re.compile(r"^\| `((?:MUST-GATE|BASELINE)-\d+)`"),
        lambda cells: " | ".join(cells[3:]),
    ),
    "docs/ledger/phase-status.md": (
        re.compile(r"^\| `(ROAD-[\w-]+)`"),
        lambda cells: cells[3] if len(cells) > 3 else "",
    ),
    "docs/ledger/feature-alignment.md": (
        None,
        lambda cells: " | ".join(cells[1:]),
    ),
    "docs/ledger/human-decisions.md": (
        re.compile(r"^\| `(HD-\d+)`"),
        lambda cells: cells[4] if len(cells) > 4 else "",
    ),
}

# 历史/占位/外部样本 allowlist：(活表相对路径, 引用) -> 理由，逐条登记。
LIVE_TABLE_ALLOWLIST = {
    ("docs/ledger/phase-status.md", "crates/yeban-model/src/migration/"):
        "预留路径，正文明确写「不存在、仅预留、不建模块」（ROAD-M1-005 有意不做）",
    ("docs/ledger/human-decisions.md", "crates/yeban-model/src/migration/"):
        "预留路径，HD-64 选项 A 保留路径预留、⛔ 不建模块",
    ("docs/ledger/phase-status.md", "assets/logic-donor/"):
        "外部 Logic 供体素材目录，不在仓内（负责人产出、免上游许可）",
    (
        "docs/ledger/gate-status.md",
        "assets/samples/karoryfer-big-rusty-drums/Programs/mappings/hihat_14/hmuteg_oh.bak.sfz",
    ):
        "证据列记录删除该 stray 样本的动作本身，文件已删是预期结果",
    ("docs/ledger/feature-alignment.md", "crates/yeban-engine/src/diagnostics.rs"):
        "历史提及：该行已就地更正采集器移入 yeban-diagnostics（e78b8f40c），旧路径作更正对照保留",
}


def check_live_table_evidence(table_rel: str) -> tuple[list[str], dict[str, int]]:
    """一张活表状态行证据列的路径存在性校验。

    返回 (errors, counts)；counts 含 rows/refs/dead_annotated/allowlisted/
    pattern_skipped。扫描行数或引用数为 0 是抽取口径失效，响亮报错（防空转）。
    """
    row_re, evidence_of = LIVE_TABLES[table_rel]
    path = REPO / table_rel
    errors: list[str] = []
    counts = {"rows": 0, "refs": 0, "dead_annotated": 0,
              "allowlisted": 0, "pattern_skipped": 0}
    if not path.is_file():
        return [f"缺少活表 {table_rel}（证据列路径守卫无法对账）"], counts
    seen_allowlist: set[tuple[str, str]] = set()
    text = path.read_text(encoding="utf-8", errors="replace").replace("\\_", "_")
    for line_no, line in enumerate(text.splitlines(), 1):
        if not line.startswith("|"):
            continue
        cells = _table_cells(line)
        if row_re is not None:
            if not row_re.match(line):
                continue
        elif len(cells) < 6 or "｜" not in cells[1]:
            continue
        counts["rows"] += 1
        evidence = evidence_of(cells)
        for ref, end, following in inline_path_refs(evidence):
            if following in ("*", "<"):
                counts["pattern_skipped"] += 1  # glob / 占位符模式，不是路径
                continue
            if ref in NON_PATH_TOKENS:
                counts["allowlisted"] += 1
                continue
            counts["refs"] += 1
            annotated = bool(DELETED_ANNOTATION_RE.match(evidence[end:end + 200]))
            if (REPO / ref.rstrip("/")).exists():
                if annotated:
                    errors.append(
                        f"{table_rel}:{line_no} 已删标注指向现存路径: {ref}"
                        "（标注已腐烂，请删标注或改指）"
                    )
                continue
            if annotated:
                counts["dead_annotated"] += 1
                continue
            if (table_rel, ref) in LIVE_TABLE_ALLOWLIST:
                seen_allowlist.add((table_rel, ref))
                counts["allowlisted"] += 1
                continue
            errors.append(
                f"{table_rel}:{line_no} 证据列引用指向不存在的路径: {ref}"
                "（改指现存文件、就地标注「（判据已删、不可复跑：<依据>）」，"
                "或带理由登记 LIVE_TABLE_ALLOWLIST）"
            )
    for key in sorted(k for k in LIVE_TABLE_ALLOWLIST if k[0] == table_rel):
        if key not in seen_allowlist:
            errors.append(
                f"LIVE_TABLE_ALLOWLIST 条目已无对应引用（豁免腐烂）: {key[0]} -> {key[1]}"
                "，请删除该条目"
            )
    if counts["rows"] == 0 or counts["refs"] == 0:
        errors.append(
            f"抽取规则失效（⛔ 不是文档的问题）: {table_rel} 状态行 {counts['rows']} 行、"
            f"证据列引用 {counts['refs']} 处 ⇒ 行/列口径已过期 ⇒ 本门会以空集通过。"
        )
    return errors, counts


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
    inline_errors, inline_checked, inline_allowlisted, pattern_skipped, live_files = (
        check_inline_paths()
    )
    errors.extend(inline_errors)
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
    # ⭐ 同款防空：活文档集为空 / 一条内联全路径引用都没抽到 ⇒ 提取口径过期，假绿。
    if not live_files or inline_checked == 0:
        print(
            "抽取规则失效（⛔ 不是文档的问题）: 活文档集为空或一条内联仓库全路径"
            "引用都没抽到 ⇒ `INLINE_PATH_RE` 或活文档口径已过期 ⇒ 本门会以空集通过。",
            file=sys.stderr,
        )
        return 1
    # ⭐ 正对照：已知活文档必须在扫描集里（docs/mcp/README.md 是 MCP 工具索引，
    # 其 tools/*.md 相对链接正是提取口径要区分的形态）。
    if not any(
        path.relative_to(REPO).as_posix() == "docs/mcp/README.md" for path in live_files
    ):
        print(
            "抽取器看不见已知样例 `docs/mcp/README.md` ⇒ 活文档扫描口径有盲区"
            "（⛔ 不是文档的问题）。",
            file=sys.stderr,
        )
        return 1

    if not args.quiet:
        for w in warnings:
            print(f"[warn] {w}")
        print(f"note: 扫描 {files} 个 markdown 文件，检查 {checked} 个相对链接")
        print(
            f"note: 活文档 {len(live_files)} 个，检查 {inline_checked} 处内联仓库全路径引用"
            f"（allowlist/非路径 token 豁免 {inline_allowlisted} 处，"
            f"glob/占位符模式跳过 {pattern_skipped} 处）"
        )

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
