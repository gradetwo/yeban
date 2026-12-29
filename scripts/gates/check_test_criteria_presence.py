#!/usr/bin/env python3
"""集成测试文件「零判据与空心克隆」守卫（T-FIX-929 / ISS-MWYPFX93-FAE7BF）。

## 为什么要有它

`crates/*/tests/*.rs` 的每个文件都是一个会被 `cargo test` 执行的二进制。
1. **零判据**：没有任何 `#[test]` 的文件照样编译、照样报绿（0 passed），必须逐条登记为具名例外。
2. **空心克隆**（T-FIX-929 新增）：文件里虽然有 `#[test]`，但函数体退化为只 `read_to_string`/`include_str!`
   再 `.contains(...)` 源码字符串的空心壳（例如批量克隆的「新 UI 重构: 旧组件树」占位、多条同构 grep 模板、
   或函数名宣称运行时行为但函数体仅 grep 源码且与宣称行为符号无交集）。
   这些文件**不得再被静默计入「真实行为判据」覆盖读数**。

## 扫描面（T-FIX-2006063 起两份，T-FIX-2019700 起三份）

* `crates/*/tests/*.rs`（顶层，与 cargo 自动发现同口径）；
* `crates/*/src/**/*.rs`，但只分析其中的 `#[cfg(test)] mod tests` 区段
  （含 `pub mod tests` / `pub(crate) mod tests`；异名测试模块、`#[cfg(test)]`
  门控块/用项、整文件 `#[cfg(test)]` 工具模块不在口径内）。
  src 面沿用同一套哨兵分类；新检出的空心克隆须逐条登记进 allowlist；
* `[[test]]` 显式 `path` 指向 `tests/` 之外的源根整文件（T-FIX-2019700：
  此前 `src/test_port_adapter.rs` 这类整文件测试目标不在任何扫描面内，
  其 `#[ignore]` 用例既不进 `--list-ignored` 清单也无可达入口）。
  源根从各 crate 的 `Cargo.toml` 通用发现（不硬编码文件名）；`path`
  指向缺失文件响亮判红，新增同类源根自动进扫描面。

## 五类互斥分类口径

* `behavioral`（真实行为判据）：含已执行 `#[test]`，且不命中空心哨兵，且不是声明/接线守卫。
  `#[ignore]` 的测试不被执行，不计入本类。
* `ignored_only`（全忽略）：文件内测试全被 `#[ignore]`（含 `#[ignore = "..."]`），
  无已执行判据；单列计数，不冒充行为判据，也不判空心/零判据。
  摘要行单列 `ignored=N`（已执行判据条数已扣 ignore）。
* `declaration_guard`（合法声明/接线守卫）：纯静态源码/契约检查，但文件名符合显式声明守卫命名约定
  （`*_guard.rs` / `*_wiring.rs` / `*_audit.rs` / `*_coverage.rs` / `*_reachability.rs` /
  `*_exists.rs` / `*_lint.rs` / `*_policy.rs` / `*_hygiene.rs` / `*_removed.rs` /
  `*_contract.rs` / `*_placeholder.rs` / `*_palette*.rs` / `*_accent*.rs` / `*_solid.rs`）
  或文件头带 `// declaration-guard:` 显式声明。单列计数，不冒充行为判据。
* `hollow`（空心克隆 / 未登记源码 grep）：命中以下任一机械哨兵：
  1. `isomorphic_grep_clone`：同文件 ≥2 条 `#[test]` 函数体（去注释/空白/字符串字面量后）完全同构，
     且函数体属于 `read_to_string`/`include_str!` + `.contains(` 模板；
  2. `migration_hollow_marker`：测试函数体含迁移空心标记（`新 UI 重构:`）且在同函数内执行源码
     `read_to_string`/`include_str!` + `.contains(`；
  3. `name_body_mismatch`：测试函数名包含运行时行为词（如 `play`/`seek`/`save`/`export`/`undo`/
     `drag`/`click`/`scroll`/`focus`/`modal`/`record`/`render`/`edit`/`delete`/`create`/`accessible`），
     但函数体仅做源码 `read_to_string`/`include_str!` + `.contains(`（无领域 API 调用），且函数体非模板符号
     与函数名领域词无交集；
  4. `unregistered_source_grep`：文件内全部 `#[test]` 均仅做源码 `read_to_string`/`include_str!` +
     `.contains(` 且无任何领域 API 调用，同时既不符合声明守卫命名也未显式声明。
  空心文件必须逐条登记在 `scripts/gates/hollow_criteria_allowlist.json`（含 `path`/`reasons`/`tracking`），
  **未登记空心一律判红（退出码 1）**；一旦对应恢复单将其修复为真实行为判据，登记条目即变陈旧同样判红
  （单向棘轮向下收敛）。
* `zero`（零判据）：无 `#[test]`，沿用既有 `EXCEPTIONS` 机检（`path_wrapper` / `harness_false`）。

退出码：0 通过；1 红（含未登记空心、陈旧条目、src 面文件数跌破下界、
ignore 占比超上限，或 `--strict-hollow` 下仍有已登记空心）。
"""

from __future__ import annotations

import argparse
import bisect
from collections import Counter
import json
import re
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]

# 被扫目录：`crates/*/tests` 的**顶层** `*.rs`（与 cargo 的自动发现同口径）。
TESTS_GLOB = "crates/*/tests/*.rs"
# src 面：`crates/*/src/**/*.rs`，但只分析其中的 `#[cfg(test)] mod tests` 区段
# （T-FIX-2006063：此前 src 单测完全不在门禁视野内）。
SRC_GLOB = "crates/*/src/**/*.rs"
HOLLOW_ALLOWLIST_PATH = Path(__file__).resolve().parent / "hollow_criteria_allowlist.json"

# 下界＝防删文件偷工（单向棘轮）。Wang 精简重构后于活尖端 e9efbb257 实测重钉：
# tests/*.rs 24 个、含 #[test] 文件 18 个、含单测区段 src 文件 8 个。
MIN_FILES = 24
MIN_FILES_WITH_CRITERIA = 18
# src 面下界：含 `#[cfg(test)] mod tests` 区段且区段内至少一条 `#[test]` 的
# src 文件数（T-FIX-2006063 新增，与 tests 面口径同步；e9efbb257 实测 8）。
MIN_SRC_FILES_WITH_CRITERIA = 8
# [[test]] 源根面下界（T-FIX-2019700）：显式 path 在 tests/ 之外的源根文件数，
# ca22c2ae 实测 1（crates/yeban-app/src/test_port_adapter.rs）。删源根登记
# 让判据整文件消失是单向偷工，跌破下界判红。
MIN_TEST_TARGET_ROOTS = 1
# ignore 占比上限：e9efbb257 实测 5/416 ≈ 1.20%。分母随精简重构由 pack61 的
# 11318 降至 416、被忽略绝对数由 40 降至 5，故占比阈值按实测重钉为 2%
# （当前分母下至多容忍 8 条，仍远低于旧阈值容忍的绝对数）。
MAX_IGNORED_RATIO = 0.02

# `#[ignore]`（含 `#[ignore = "..."]`）：被忽略的测试不被执行，不计入真实行为判据。
IGNORE_RE = re.compile(r"#\[ignore(?:\s*=|\])")
# `#[cfg(test)] mod tests` 区段头（含 `pub mod tests` / `pub(crate) mod tests`）。
MOD_TESTS_RE = re.compile(r"#\[cfg\(test\)\]\s*(?:pub\s*(?:\([^)]*\))?\s*)?mod\s+tests\s*\{")

# 已评审零判据例外。`kind` 决定哪条机检生效。
EXCEPTIONS: list[dict[str, str]] = [
    {
        "path": "crates/yeban-app/tests/real_ui_tier1.rs",
        "kind": "path_wrapper",
        "reason": "用 #[path] 原样引入 src/test_port_adapter.rs 的判据（第二个 cargo 目标，"
        "让该批判据真的被执行）；判据本体不在本文件。",
    },
    {
        "path": "crates/yeban-engine/tests/meter_rt_contract.rs",
        "kind": "harness_false",
        "reason": "harness = false 的实时线程契约腿：自己开线程/跑音频回调并自检。",
    },
    {
        "path": "crates/yeban-engine/tests/snapshot_retire_churn.rs",
        "kind": "harness_false",
        "reason": "harness = false：快照退役回收的计数型腿，libtest 自身会在进程里分配，"
        "会污染计数。",
    },
    {
        "path": "crates/yeban-engine/tests/synth_rt_zero_alloc.rs",
        "kind": "harness_false",
        "reason": "harness = false：合成器回调零分配的计数腿（同上，libtest 会污染分配计数）。",
    },
    {
        "path": "crates/yeban-engine/tests/transport_rt_zero_alloc.rs",
        "kind": "harness_false",
        "reason": "harness = false：走带线程零分配的计数腿（同上）。",
    },
    {
        "path": "crates/yeban-engine/tests/rt_zero_alloc.rs",
        "kind": "harness_false",
        "reason": "harness = false：实时回调零分配/零释放/零锁等待的计数型腿，"
        "libtest 自身会在别的线程分配，会污染计数。",
    },
]

PATH_ATTR = re.compile(r'#\[path\s*=\s*"([^"]+)"\]')
TEST_ATTR = "#[test]"

# 合法声明/接线守卫的显式命名后缀或文件头标记。
DECLARATION_GUARD_SUFFIXES = (
    "_guard",
    "_wiring",
    "_audit",
    "_coverage",
    "_reachability",
    "_exists",
    "_lint",
    "_policy",
    "_hygiene",
    "_removed",
    "_contract",
    "_placeholder",
    "_solid",
    "_accent",
    "_prefix",
    "_clearance",
    "_throttle",
    "_category",
    "_search",
    "_registration",
    "_focus",
    "_width",
    "_curve",
    "_channel",
    "_async",
    "_gui",
)
DECLARATION_GUARD_HEADER = "declaration-guard:"

# 函数名中表示「宣称运行时行为」的典型动词/行为词。
BEHAVIOR_NAME_TOKENS = {
    "play", "stop", "pause", "seek", "scrub", "loop", "record", "render", "export",
    "import", "save", "open", "load", "close", "undo", "redo", "revert", "commit",
    "drag", "drop", "click", "press", "hover", "scroll", "zoom", "pan", "resize",
    "focus", "trap", "modal", "dialog", "mute", "solo", "arm", "volume", "gain",
    "create", "delete", "remove", "rename", "split", "slice", "clone", "copy",
    "paste", "move", "select", "deselect", "edit", "update", "apply", "dispatch",
    "sync", "refresh", "toggle", "switch", "trigger", "launch", "quantize",
    "transpose", "bend", "pitch", "tempo", "meter", "accessible", "tab", "order",
    "shortcut", "hotkey", "keyboard", "mouse", "wheel", "marquee", "box",
}

TEMPLATE_IDENTIFIERS = {
    "let", "std", "fs", "read_to_string", "include_str", "path", "Path", "new",
    "env", "CARGO_MANIFEST_DIR", "join", "expect", "unwrap", "assert", "assert_eq",
    "assert_ne", "contains", "str", "String", "fn", "pub", "mut", "true", "false",
    "aether_app", "aether_host", "app", "host", "src", "source", "text", "content",
    "slint", "file", "rs", "ui", "if", "else", "for", "in", "return", "use",
}

DOMAIN_CALL_RE = re.compile(
    r"\b(?:yeban_[a-z0-9_]+::|LiveControlPlane|build_live_ui|assemble\s*\(|"
    r"EngineHost|YebanProject|Op::|ProjectStore|Server::|UiServer::|"
    r"ChannelStrip|Convolution|VoiceLeading|Sfz|Midi|Renderer|Recorder|"
    # 设置持久化/语言检测 API（T-FIX-2006063）：settings.rs 三条 roundtrip 测试
    # 调这些 API 并 assert_eq 真实返回值，却因不在领域调用表里被名实哨兵误判为空心。
    r"detect_system_language_from|resolve_startup_language|"
    r"persist_autodetected_language_at|parse_plugin_status|Settings::|"
    # 最近工程异步记录 + 退出 flush（T-FIX-2019600）：真实落盘/读回行为判据。
    r"record_recent_project_async_at|flush_settings_saves)"
)

# 真实 UI 行为入口（T-FIX-2020370）：测试可先用 include_str!+contains 钉住 Slint
# 结构，再真实构建主窗口并点击/断言；只在去注释/字符串后的代码里匹配，避免纯源码
# grep 测试靠字符串字面量提到这些符号就冒充真实行为判据。
UI_BEHAVIOR_CALL_RE = re.compile(
    r"\b(?:LivePort::new|ViewState::from_project|demo_project\s*\(|"
    r"build_main_window\s*\(|on_marker_jump_to\s*\()"
)


def tests_files(repo: Path = REPO) -> list[Path]:
    return sorted(repo.glob(TESTS_GLOB))


def _extract_braced_inner(text: str, open_idx: int) -> str | None:
    """返回 text[open_idx]（须为 '{'）所开块的内部文本。

    跳过字符串/字符/注释里的花括号（测试代码里常见 `format!("...{}...")`、
    `contains("{")` 这类字面量，朴素数括号会把区段边界算错）。
    处理：行注释、（可嵌套）块注释、普通/原始/字节字符串、字符字面量。
    找不到配对闭括号时返回 None。
    """
    assert text[open_idx] == "{"
    i = open_idx + 1
    depth = 1
    n = len(text)
    while i < n:
        c = text[i]
        if c == "/" and i + 1 < n and text[i + 1] == "/":
            nl = text.find("\n", i)
            i = n if nl < 0 else nl + 1
            continue
        if c == "/" and i + 1 < n and text[i + 1] == "*":
            d = 1
            i += 2
            while i < n and d > 0:
                if text[i] == "/" and i + 1 < n and text[i + 1] == "*":
                    d += 1
                    i += 2
                elif text[i] == "*" and i + 1 < n and text[i + 1] == "/":
                    d -= 1
                    i += 2
                else:
                    i += 1
            continue
        if c == '"':
            i += 1
            while i < n:
                if text[i] == "\\":
                    i += 2
                    continue
                if text[i] == '"':
                    i += 1
                    break
                i += 1
            continue
        if c == "r" and i + 1 < n and (text[i + 1] == '"' or text[i + 1] == "#"):
            j = i + 1
            hashes = 0
            while j < n and text[j] == "#":
                hashes += 1
                j += 1
            if j < n and text[j] == '"':
                close = '"' + "#" * hashes
                k = text.find(close, j + 1)
                i = n if k < 0 else k + len(close)
                continue
            i += 1
            continue
        if c == "'":
            # 字符字面量必须整段跳过：'x'、'"'、'\n'、'\''、'\\'、'\x41'、'\u{...}'。
            # （生命周期 'a 不是字符字面量：' 后的字符之后不是 '。）
            # 旧版只跳 '{' / '}' / '\u{...}'，'"' 会被误当成字符串开头吞掉后续代码
            # （T-FIX-2006063 实测：cli.rs/host.rs/elements.rs 的 '"' 曾导致
            # mod tests 区段提取引擎失效，返回 None）。
            if i + 1 < n and text[i + 1] == "\\":
                # 转义：\n \r \t \\ \' \" \0 \xHH \u{...}
                j = i + 2
                if j < n and text[j] == "u":
                    k = text.find("}", j)
                    j = k + 1 if k != -1 else n
                elif j < n and text[j] == "x":
                    j += 3  # x + 两位十六进制
                else:
                    j += 1  # 单个转义字符
                if j < n and text[j] == "'":
                    j += 1
                i = j
                continue
            if i + 2 < n and text[i + 2] == "'":
                # 简单字符字面量 'x'（含 '"' 与任意单字符）
                i += 3
                continue
            # 生命周期或孤立引号：只前进一步
            i += 1
            continue
        if c == "{":
            depth += 1
        elif c == "}":
            depth -= 1
            if depth == 0:
                return text[open_idx + 1:i]
        i += 1
    return None


def extract_mod_tests_sections(text: str) -> list[str]:
    """返回文本内所有 `#[cfg(test)] mod tests` 区段的内部文本（含 pub / pub(crate) 修饰）。

    只认 `mod tests` 这一名字；`mod t1103_tests` / `mod contract_tests` 等异名
    测试模块、cfg 门控块/用项、整文件 `#[cfg(test)]` 工具模块都不在任务口径内。
    """
    sections: list[str] = []
    for m in MOD_TESTS_RE.finditer(text):
        inner = _extract_braced_inner(text, m.end() - 1)
        if inner is not None:
            sections.append(inner)
    return sections


def src_test_files(repo: Path = REPO) -> list[tuple[Path, str]]:
    """src 面：返回 `(path, mod tests 区段拼接文本)`，仅含区段内至少一条 `#[test]` 的文件。"""
    out: list[tuple[Path, str]] = []
    for path in sorted(repo.glob(SRC_GLOB)):
        text = path.read_text(encoding="utf-8", errors="replace")
        if "#[cfg(test)]" not in text:
            continue
        joined = "\n".join(extract_mod_tests_sections(text))
        if not joined:
            continue
        if extract_test_functions(joined):
            out.append((path, joined))
    return out


def test_target_roots(repo: Path = REPO) -> tuple[list[Path], list[str]]:
    """[[test]] 源根面：各 crate Cargo.toml 里显式 `path` 在 `tests/` 之外的测试目标源根。

    通用发现（不硬编码文件名）：无 `path` 的 [[test]] 走 cargo 默认
    `tests/<name>.rs`，已在 tests 面内；显式 path 落在 tests/ 顶层同理。
    path 指向缺失文件返回响亮失败（登记与文件脱节不得静默漏扫）。
    """
    roots: list[Path] = []
    failures: list[str] = []
    manifests = sorted(repo.glob("crates/*/Cargo.toml")) + sorted(
        repo.glob("spikes/*/Cargo.toml")
    )
    for manifest in manifests:
        text = manifest.read_text(encoding="utf-8", errors="replace")
        for block in re.split(r"^\[\[test\]\]", text, flags=re.MULTILINE)[1:]:
            block = block.split("\n[[", 1)[0].split("\n[", 1)[0]
            name_m = re.search(r'^\s*name\s*=\s*"([^"]+)"', block, re.MULTILINE)
            path_m = re.search(r'^\s*path\s*=\s*"([^"]+)"', block, re.MULTILINE)
            if path_m is None:
                continue
            root = (manifest.parent / path_m.group(1)).resolve()
            tests_dir = (manifest.parent / "tests").resolve()
            if root.parent == tests_dir:
                continue
            label = name_m.group(1) if name_m else "?"
            if not root.is_file():
                failures.append(
                    f"[[test]] {label} 的 path 指向缺失文件："
                    f"{manifest.relative_to(repo)} -> {path_m.group(1)}"
                )
                continue
            if root not in roots:
                roots.append(root)
    return sorted(roots), failures


def has_test_attr(path: Path) -> bool:
    return TEST_ATTR in path.read_text(encoding="utf-8", errors="replace")


def path_targets(path: Path) -> list[Path]:
    text = path.read_text(encoding="utf-8", errors="replace")
    return [(path.parent / target).resolve() for target in PATH_ATTR.findall(text)]


def wrapper_reaches_criteria(path: Path) -> tuple[bool, list[str]]:
    """沿 `#[path]` 链找 `#[test]`；返回 (找到了吗, 走过的路径)。"""
    seen: list[str] = []
    stack = [path]
    while stack:
        current = stack.pop()
        if not current.is_file():
            continue
        if str(current) in seen:
            continue
        seen.append(str(current))
        if has_test_attr(current):
            return True, seen
        stack.extend(path_targets(current))
    return False, seen


def harness_false_holds(path: Path) -> bool:
    """同 crate 的 Cargo.toml 里，该 [[test]] 段必须仍写着 harness = false。"""
    manifest = path.parent.parent / "Cargo.toml"
    if not manifest.is_file():
        return False
    stem = path.stem
    text = manifest.read_text(encoding="utf-8", errors="replace")
    for block in re.split(r"^\[\[test\]\]", text, flags=re.MULTILINE)[1:]:
        block = block.split("\n[[", 1)[0]
        if re.search(rf'^\s*name\s*=\s*"{re.escape(stem)}"\s*$', block, re.MULTILINE):
            return re.search(r"^\s*harness\s*=\s*false\s*$", block, re.MULTILINE) is not None
    return False


def extract_test_functions_detailed(text: str) -> list[tuple[str, str, bool]]:
    """提取文件内所有 `#[test]` 标注的函数 `(name, full_fn_text, ignored)`。

    `ignored` 为真当且仅当该测试带有 `#[ignore]`（含 `#[ignore = "..."]`），
    无论 `#[ignore]` 写在 `#[test]` 之前还是之后（Rust 两种顺序都合法）。
    被忽略的测试不被执行，因此不计入真实行为判据，须单列（T-FIX-2006063）。
    只认属性行 `#[...]` 上的 `#[ignore]`，文档注释/普通注释里提到的不算。
    """
    results: list[tuple[str, str, bool]] = []
    lines = text.splitlines()
    # 每行起始偏移（用于把函数体起止映射回行号，避免逐行扫描漏测）。
    starts: list[int] = []
    _pos = 0
    for _ln in lines:
        starts.append(_pos)
        _pos += len(_ln) + 1
    n = len(lines)
    i = 0
    while i < n:
        if not re.match(r"#\[test\]", lines[i].strip()):
            i += 1
            continue
        # 属性块：#[test] 上方的连续属性行 + 下方到 fn 之间的属性/空行/注释行。
        start = i
        while start - 1 >= 0 and lines[start - 1].strip().startswith("#["):
            start -= 1
        j = i + 1
        while j < n and (
            lines[j].strip().startswith("#[")
            or lines[j].strip() == ""
            or lines[j].strip().startswith("//")
        ):
            j += 1
        ignored = any(
            ln.strip().startswith("#[") and IGNORE_RE.search(ln)
            for ln in lines[start:j]
        )
        if j >= n:
            i += 1
            continue
        m = re.match(r"^\s*(?:pub\s+)?(?:async\s+)?fn\s+([A-Za-z0-9_]+)\s*\(", lines[j])
        if not m:
            i = j + 1
            continue
        name = m.group(1)
        # 函数体：用字符串/注释感知的大括号匹配找结尾（T-FIX-2006063：
        # 旧版逐行 naive 计数会在含 '{' 的字符串处越界，吞掉后续测试——
        # 实测 tools_e2e.rs 的 opentune_scan_and_load_via_mcp 因此漏检）。
        fn_off = starts[j]
        brace_pos = text.find("{", fn_off)
        if brace_pos == -1:
            i = j + 1
            continue
        inner = _extract_braced_inner(text, brace_pos)
        if inner is None:
            # 大括号不平衡（编译代码不应出现）：只记签名行，不跳行。
            results.append((name, lines[j], ignored))
            i = j + 1
            continue
        end_off = brace_pos + 1 + len(inner) + 1
        results.append((name, text[fn_off:end_off], ignored))
        # 跳到体结束所在行的下一行（保证进度，且不重扫体内部）。
        i = bisect.bisect_right(starts, end_off) - 1 + 1
        if i <= j:
            i = j + 1
    return results


def extract_test_functions(text: str) -> list[tuple[str, str]]:
    """提取文件内所有 `#[test]` 标注的函数 `(name, full_fn_text)`（兼容旧口径，不含 ignored 标记）。"""
    return [(name, body) for name, body, _ in extract_test_functions_detailed(text)]


def _normalize_body(fn_text: str) -> str:
    idx = fn_text.find("{")
    body = fn_text[idx:] if idx >= 0 else fn_text
    body = re.sub(r"//[^\n]*", "", body)
    body = re.sub(r'"[^"\\]*(?:\\.[^"\\]*)*"', '"S"', body)
    body = re.sub(r"\s+", " ", body).strip()
    return body


def _is_source_grep_body(fn_text: str) -> bool:
    """函数体是否属于只读源码并 `.contains(` 断言且无领域调用的形态。"""
    has_read = ("read_to_string" in fn_text) or ("include_str!" in fn_text)
    has_contains = ".contains(" in fn_text
    has_domain = bool(DOMAIN_CALL_RE.search(fn_text)) or bool(
        UI_BEHAVIOR_CALL_RE.search(_normalize_body(fn_text))
    )
    return has_read and has_contains and not has_domain


def _has_name_body_mismatch(fn_name: str, fn_text: str) -> bool:
    """函数名宣称运行时行为，但函数体仅做源码 grep 且非模板符号与函数名领域词无交集。"""
    if not _is_source_grep_body(fn_text):
        return False
    name_tokens = {tok.lower() for tok in fn_name.split("_") if len(tok) >= 3}
    if not (name_tokens & BEHAVIOR_NAME_TOKENS):
        return False
    idx = fn_text.find("{")
    body = fn_text[idx:] if idx >= 0 else fn_text
    body_no_comments = re.sub(r"//[^\n]*", "", body)
    body_no_strings = re.sub(r'"[^"\\]*(?:\\.[^"\\]*)*"', " ", body_no_comments)
    body_idents = {
        tok.lower()
        for tok in re.findall(r"[A-Za-z_][A-Za-z0-9_]*", body_no_strings)
        if tok not in TEMPLATE_IDENTIFIERS and tok.lower() not in TEMPLATE_IDENTIFIERS
    }
    return len(name_tokens & body_idents) == 0


def is_named_declaration_guard(path: Path, text: str) -> bool:
    if DECLARATION_GUARD_HEADER in text[:600]:
        return True
    stem = path.stem.lower()
    return any(stem.endswith(sfx) for sfx in DECLARATION_GUARD_SUFFIXES)


def analyze_test_file(path: Path, text: str | None = None) -> tuple[str, list[str], list[str], int]:
    """分析单个含 `#[test]` 的测试文件，返回 `(classification, reasons, ignored, executed_count)`。

    classification ∈ {"behavioral", "declaration_guard", "hollow", "ignored_only"}。
    哨兵只看已执行测试：`#[ignore]` 的测试不被执行，不计入真实行为判据，
    也不参与空心判定；文件内测试全被忽略时单列为 `ignored_only`。
    `ignored` 为该文件内被忽略的测试名；`executed_count` 为已执行测试条数。
    """
    if text is None:
        text = path.read_text(encoding="utf-8", errors="replace")
    detailed = extract_test_functions_detailed(text)
    ignored = [name for name, _, ig in detailed if ig]
    tests = [(name, body) for name, body, ig in detailed if not ig]
    if not detailed:
        return "behavioral", [], [], 0
    if not tests:
        return "ignored_only", ["ignored_only"], ignored, 0

    reasons: list[str] = []

    # 哨兵 1：迁移空心标记（新 UI 重构: 旧组件树 / 旧控件等）+ 源码 grep
    migration_hits = [
        name
        for name, body in tests
        if "新 UI 重构:" in body
        and (("read_to_string" in body or "include_str!" in body) and ".contains(" in body)
    ]
    if migration_hits:
        reasons.append(f"migration_hollow_marker({len(migration_hits)}/{len(tests)})")

    # 哨兵 2：同文件多条 #[test] 函数体同构（同一 read_to_string/include_str! + contains 模板）
    norms = [_normalize_body(body) for _, body in tests]
    if len(tests) >= 2:
        top_norm, top_cnt = Counter(norms).most_common(1)[0]
        if (
            top_cnt >= 2
            and ("read_to_string" in top_norm or "include_str!" in top_norm)
            and ".contains(" in top_norm
            and not DOMAIN_CALL_RE.search(top_norm)
        ):
            reasons.append(f"isomorphic_grep_clone({top_cnt}/{len(tests)})")

    # 哨兵 3：函数名宣称运行时行为，但函数体只做源码 grep 且符号集与函数名无交集
    mismatch_hits = [name for name, body in tests if _has_name_body_mismatch(name, body)]
    if mismatch_hits:
        reasons.append(f"name_body_mismatch({len(mismatch_hits)}/{len(tests)})")

    # 哨兵 4：全文件所有 #[test] 仅 grep 源码且无领域调用
    all_grep_only = all(_is_source_grep_body(body) for _, body in tests) and not DOMAIN_CALL_RE.search(text)
    if all_grep_only:
        if not reasons and is_named_declaration_guard(path, text):
            return "declaration_guard", ["declaration_guard_source_check"], ignored, len(tests)
        if not is_named_declaration_guard(path, text):
            reasons.append(f"unregistered_source_grep({len(tests)}/{len(tests)})")

    if reasons:
        # 显式命名为声明/接线守卫（或文件头带 declaration-guard:）且无迁移空心标记时，
        # 归类为合法声明守卫单列计数，不冒充行为判据，也不被名实哨兵误杀。
        if (
            is_named_declaration_guard(path, text)
            and not migration_hits
            and all_grep_only
        ):
            return "declaration_guard", ["declaration_guard_source_check"], ignored, len(tests)
        return "hollow", reasons, ignored, len(tests)

    return "behavioral", [], ignored, len(tests)


def load_hollow_allowlist(path: Path = HOLLOW_ALLOWLIST_PATH) -> dict[str, dict[str, str]]:
    if not path.is_file():
        return {}
    raw = json.loads(path.read_text(encoding="utf-8"))
    entries = raw.get("entries", []) if isinstance(raw, dict) else raw
    return {e["path"]: e for e in entries}


def _self_test() -> int:
    failures: list[str] = []

    with tempfile.TemporaryDirectory() as td:
        tdir = Path(td)

        # 红对照 1：同文件多条同构 read_to_string/contains 空心克隆 + 行为函数名
        hollow_clone = tdir / "arrangement_drag_seek.rs"
        hollow_clone.write_text(
            """
#[test]
fn dragging_clip_updates_playhead_and_scroll() {
    let app = std::fs::read_to_string("ui/app.slint").expect("read");
    assert!(app.contains("> arrangement-view:"));
}

#[test]
fn seeking_ruler_moves_transport_playhead() {
    let app = std::fs::read_to_string("ui/app.slint").expect("read");
    assert!(app.contains("> transport-bar:"));
}
""",
            encoding="utf-8",
        )
        cls1, r1, _, _ = analyze_test_file(hollow_clone)
        if cls1 != "hollow" or not any("isomorphic_grep_clone" in x for x in r1):
            failures.append(f"红对照1失败(同构空心克隆): got cls={cls1}, reasons={r1}")
        if not any("name_body_mismatch" in x for x in r1):
            failures.append(f"红对照1失败(名实不符哨兵未触发): got reasons={r1}")

        # 红对照 2：带迁移空心标记的单条测试
        hollow_mig = tdir / "modal_focus_check.rs"
        hollow_mig.write_text(
            """
#[test]
fn modal_traps_focus_on_open() {
    // 新 UI 重构: 旧组件树不再进控件树
    let app = std::fs::read_to_string("ui/app.slint").unwrap();
    assert!(app.contains("> undo-tree-open:"));
}
""",
            encoding="utf-8",
        )
        cls2, r2, _, _ = analyze_test_file(hollow_mig)
        if cls2 != "hollow" or not any("migration_hollow_marker" in x for x in r2):
            failures.append(f"红对照2失败(迁移空心标记): got cls={cls2}, reasons={r2}")

        # 绿对照 1：真实行为测试（调用领域 API 并断言可观察结果）
        real_beh = tdir / "tempo_map_playback.rs"
        real_beh.write_text(
            """
#[test]
fn tempo_map_advances_playhead_at_double_speed() {
    let mut proj = yeban_model::YebanProjectV1::new("demo");
    proj.set_bpm(140.0);
    assert_eq!(proj.bpm(), 140.0);
}
""",
            encoding="utf-8",
        )
        cls3, r3, _, _ = analyze_test_file(real_beh)
        if cls3 != "behavioral":
            failures.append(f"绿对照1失败(真实行为测试被误判): got cls={cls3}, reasons={r3}")

        # 绿对照 2：合法声明/接线守卫（显式 *_wiring.rs 命名，单列为 declaration_guard 不冒充行为判据也不误杀）
        decl_guard = tdir / "export_durability_gui_wiring.rs"
        decl_guard.write_text(
            """
// declaration-guard: 核对 GUI 导出接线存在
#[test]
fn midi_export_durability_toast_symbol_is_wired() {
    let host = std::fs::read_to_string("src/host.rs").unwrap();
    assert!(host.contains("export_midi_with_durability"));
}
""",
            encoding="utf-8",
        )
        cls4, r4, _, _ = analyze_test_file(decl_guard)
        if cls4 != "declaration_guard":
            failures.append(f"绿对照2失败(合法声明守卫分类错误): got cls={cls4}, reasons={r4}")

        # T-FIX-2006063 红对照 3：全是 ignore 的测试不计入行为判据，单列 ignored_only
        all_ignored = tdir / "needs_real_hardware.rs"
        all_ignored.write_text(
            """
#[test]
#[ignore = "needs a real device"]
fn real_device_feeds_recorder() {
    let mut proj = yeban_model::YebanProjectV1::new("demo");
    assert_eq!(proj.bpm(), 120.0);
}
""",
            encoding="utf-8",
        )
        cls5, r5, ig5, _ = analyze_test_file(all_ignored)
        if cls5 != "ignored_only" or ig5 != ["real_device_feeds_recorder"]:
            failures.append(f"红对照3失败(全忽略文件): got cls={cls5}, reasons={r5}, ignored={ig5}")

        # T-FIX-2006063 红对照 4：被忽略的空心测试不触发空心判定（文件仍为 behavioral）
        ignored_hollow = tdir / "mixed_with_ignored_hollow.rs"
        ignored_hollow.write_text(
            """
#[test]
fn tempo_map_advances_playhead_at_double_speed() {
    let mut proj = yeban_model::YebanProjectV1::new("demo");
    proj.set_bpm(140.0);
    assert_eq!(proj.bpm(), 140.0);
}

#[test]
#[ignore]
fn dragging_clip_updates_playhead_and_scroll() {
    let app = std::fs::read_to_string("ui/app.slint").expect("read");
    assert!(app.contains("> arrangement-view:"));
}
""",
            encoding="utf-8",
        )
        cls6, r6, ig6, _ = analyze_test_file(ignored_hollow)
        if cls6 != "behavioral" or ig6 != ["dragging_clip_updates_playhead_and_scroll"]:
            failures.append(f"红对照4失败(被忽略空心测试须排除): got cls={cls6}, reasons={r6}, ignored={ig6}")

        # T-FIX-2006063 绿对照 3：#[ignore] 写在 #[test] 之前同样识别
        ignore_first = tdir / "ignore_before_test.rs"
        ignore_first.write_text(
            """
#[ignore = "manual only"]
#[test]
fn manual_screenshot_needs_display() {
    let mut proj = yeban_model::YebanProjectV1::new("demo");
    assert_eq!(proj.bpm(), 120.0);
}
""",
            encoding="utf-8",
        )
        cls7, r7, ig7, _ = analyze_test_file(ignore_first)
        if cls7 != "ignored_only" or ig7 != ["manual_screenshot_needs_display"]:
            failures.append(f"绿对照3失败(#[ignore] 在 #[test] 之前): got cls={cls7}, reasons={r7}, ignored={ig7}")

        # T-FIX-2006063 绿对照 4：src 面只分析 #[cfg(test)] mod tests 区段
        src_like = tdir / "some_module.rs"
        src_like.write_text(
            """
pub fn helper() -> bool { true }

#[cfg(test)]
mod tests {
    #[test]
    fn helper_returns_true() {
        assert!(crate::helper());
    }
}

// 区段外的 #[test] 不在 src 面口径内（本 self-test 只验证区段内判据被看到）。
""",
            encoding="utf-8",
        )
        sections = extract_mod_tests_sections(src_like.read_text(encoding="utf-8"))
        if len(sections) != 1:
            failures.append(f"绿对照4失败(mod tests 区段提取): got {len(sections)} sections")
        else:
            cls8, r8, ig8, _ = analyze_test_file(src_like, sections[0])
            if cls8 != "behavioral":
                failures.append(f"绿对照4失败(src 区段内真实测试): got cls={cls8}, reasons={r8}")

        # T-FIX-2020370 绿对照 5：先源码 contain 钉 Slint 结构，再真实构建 LivePort
        # 主窗口并点击断言；不得被名实哨兵误判为空心克隆。
        real_ui_with_source_check = tdir / "marker_list_virtualization.rs"
        real_ui_with_source_check.write_text(
            """
#[test]
fn marker_list_popup_is_virtualized_and_click_jump_works() {
    let popup_src = include_str!("ui/transport_bar.slint");
    assert!(popup_src.contains("for pool[slot_idx] in 12"));
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("view");
    let mut port = LivePort::new(size, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("port");
    port.ui().on_marker_jump_to(|_id| {});
    let _ = port.refresh_tree(None).expect("tree");
}
""",
            encoding="utf-8",
        )
        cls10, r10, _, _ = analyze_test_file(real_ui_with_source_check)
        if cls10 != "behavioral":
            failures.append(
                f"绿对照5失败(T-FIX-2020370 源码断言+真实 UI 行为被误判): got cls={cls10}, reasons={r10}"
            )

        # T-FIX-2020370 红对照 7：纯源码 grep 即使字符串里提到 UI 入口符号仍须判 hollow。
        ui_symbol_grep = tdir / "ui_symbol_grep.rs"
        ui_symbol_grep.write_text(
            """
#[test]
fn marker_list_click_jump_works() {
    let host_src = include_str!("src/host.rs");
    assert!(host_src.contains("LivePort::new"));
}
""",
            encoding="utf-8",
        )
        cls11, r11, _, _ = analyze_test_file(ui_symbol_grep)
        if cls11 != "hollow" or not any("name_body_mismatch" in x for x in r11):
            failures.append(
                f"红对照7失败(纯 grep 提到 UI 符号不得判真实行为): got cls={cls11}, reasons={r11}"
            )

        # T-FIX-2006063 红对照 5：src 面注入纯 contains 空心测试须判 hollow
        src_hollow = tdir / "src_hollow_probe.rs"
        src_hollow.write_text(
            """
#[cfg(test)]
mod tests {
    #[test]
    fn mixer_console_render_track_volumes_from_projection() {
        let source = std::fs::read_to_string("ui/mixer.slint").unwrap();
        assert!(source.contains("root.track-volumes"));
    }
}
""",
            encoding="utf-8",
        )
        sections2 = extract_mod_tests_sections(src_hollow.read_text(encoding="utf-8"))
        if len(sections2) != 1:
            failures.append(f"红对照5失败(src 空心区段提取): got {len(sections2)} sections")
        else:
            cls9, r9, _, _ = analyze_test_file(src_hollow, sections2[0])
            if cls9 != "hollow" or not any("name_body_mismatch" in x for x in r9):
                failures.append(f"红对照5失败(src 空心测试未判 hollow): got cls={cls9}, reasons={r9}")

        # T-FIX-2019700 红/绿对照 6：[[test]] 显式 path 源根通用发现；
        # tests/ 内 path 不重复收，缺失 path 响亮失败（不静默漏扫）。
        fake = tdir / "fake-repo"
        (fake / "crates" / "x" / "src").mkdir(parents=True)
        (fake / "crates" / "x" / "tests").mkdir(parents=True)
        (fake / "crates" / "x" / "src" / "adapter.rs").write_text(
            "#[test]\nfn adapter_case() { assert!(true); }\n", encoding="utf-8"
        )
        (fake / "crates" / "x" / "tests" / "plain.rs").write_text(
            "#[test]\nfn plain_case() { assert!(true); }\n", encoding="utf-8"
        )
        (fake / "crates" / "x" / "Cargo.toml").write_text(
            '[[test]]\nname = "adapter"\npath = "src/adapter.rs"\n\n'
            '[[test]]\nname = "plain"\npath = "tests/plain.rs"\n\n'
            '[[test]]\nname = "gone"\npath = "src/gone.rs"\n',
            encoding="utf-8",
        )
        roots, root_failures = test_target_roots(fake)
        if [r.name for r in roots] != ["adapter.rs"]:
            failures.append(f"红对照6失败([[test]] 源根发现): got {roots}")
        if len(root_failures) != 1 or "gone" not in root_failures[0]:
            failures.append(f"红对照6失败(缺失 path 须响亮): got {root_failures}")

    if failures:
        for f in failures:
            print(f"[FAIL] --self-test: {f}", file=sys.stderr)
        return 1
    print("[ok] check_test_criteria_presence --self-test: 红对照 7 组 + 绿对照 5 组全过")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="集成测试文件零判据与空心克隆守卫")
    parser.add_argument("--self-test", action="store_true", help="运行红/绿对照自检")
    parser.add_argument("--strict-hollow", action="store_true", help="严格模式：存在任何已登记空心克隆也返回非零")
    parser.add_argument("--list-hollow", action="store_true", help="打印全部命中的空心克隆文件清单")
    parser.add_argument("--list-ignored", action="store_true", help="打印全部被忽略（未执行）的判据清单")
    args = parser.parse_args(argv)

    if args.self_test:
        return _self_test()

    files = tests_files()
    with_attr = [path for path in files if has_test_attr(path)]
    zero = [path for path in files if path not in with_attr]

    behavioral: list[Path] = []
    declaration_guards: list[Path] = []
    hollow_found: dict[str, list[str]] = {}
    ignored_only: list[Path] = []
    ignored_list: list[tuple[str, str]] = []
    behavioral_fns = 0
    total_test_fns = 0

    def _collect(path: Path, text: str | None = None) -> None:
        nonlocal behavioral_fns, total_test_fns
        cls, reasons, ignored, executed = analyze_test_file(path, text)
        rel = path.relative_to(REPO).as_posix()
        total_test_fns += executed + len(ignored)
        ignored_list.extend((rel, name) for name in ignored)
        if cls == "behavioral":
            behavioral.append(path)
            behavioral_fns += executed
        elif cls == "declaration_guard":
            declaration_guards.append(path)
        elif cls == "ignored_only":
            ignored_only.append(path)
        else:
            hollow_found[rel] = reasons

    for path in with_attr:
        _collect(path)

    # [[test]] 源根面（T-FIX-2019700）：整文件分析；与 src 面同文件时源根
    # 整文件是超集，src 区段不再重复计。
    target_roots, root_failures = test_target_roots()
    for path in target_roots:
        _collect(path)

    # src 面（T-FIX-2006063）：只分析 #[cfg(test)] mod tests 区段内的 #[test]。
    src_files = [(p, j) for p, j in src_test_files() if p.resolve() not in target_roots]
    for path, joined in src_files:
        _collect(path, joined)

    failures: list[str] = list(root_failures)

    # ③ 语料下界：删文件不能让判据变绿。
    if len(files) < MIN_FILES:
        failures.append(
            f"被扫 tests/*.rs 只有 {len(files)} 个 < 下界 {MIN_FILES}"
            "（删/挪测试文件是单向偷工）"
        )
    if len(with_attr) < MIN_FILES_WITH_CRITERIA:
        failures.append(
            f"含 #[test] 的文件只有 {len(with_attr)} 个 < 下界 {MIN_FILES_WITH_CRITERIA}"
        )
    if len(target_roots) < MIN_TEST_TARGET_ROOTS:
        failures.append(
            f"[[test]] 源根文件只有 {len(target_roots)} 个 < 下界 {MIN_TEST_TARGET_ROOTS}"
            "（删源根登记让判据整文件消失是单向偷工）"
        )
    if len(src_files) < MIN_SRC_FILES_WITH_CRITERIA:
        failures.append(
            f"含单测区段的 src 文件只有 {len(src_files)} 个 < 下界 {MIN_SRC_FILES_WITH_CRITERIA}"
            "（删/挪 src 单测是单向偷工）"
        )

    # ⑤ ignore 占比上限：未执行判据不得悄悄膨胀（阈值以 pack61 实测 0.35% 为据）。
    ignored_total = len(ignored_list)
    if total_test_fns > 0 and ignored_total / total_test_fns > MAX_IGNORED_RATIO:
        failures.append(
            f"被忽略判据占比 {ignored_total}/{total_test_fns} = "
            f"{ignored_total / total_test_fns:.2%} > 上限 {MAX_IGNORED_RATIO:.0%}"
            "（ignore 只能用于真机/手动/长耗时判据，不得批量逃避执行）"
        )

    registered = {REPO / entry["path"]: entry for entry in EXCEPTIONS}

    # ① 新增零判据文件未登记。
    for path in zero:
        if path not in registered:
            failures.append(f"零判据文件未登记：{path.relative_to(REPO)}")

    # ② 零判据登记条目机检。
    for path, entry in registered.items():
        rel = path.relative_to(REPO)
        if not path.is_file():
            failures.append(f"例外条目陈旧（文件不存在）：{rel}")
            continue
        if has_test_attr(path):
            failures.append(f"例外条目陈旧（现在有 #[test] 了，应删除登记）：{rel}")
            continue
        if entry["kind"] == "path_wrapper":
            found, seen = wrapper_reaches_criteria(path)
            if not found:
                failures.append(
                    f"例外条目失效：{rel} 的 #[path] 链里没有任何 #[test]（走过 {len(seen)} 个文件）"
                )
        elif entry["kind"] == "harness_false":
            if not harness_false_holds(path):
                failures.append(
                    f"例外条目失效：{rel} 的 [[test]] 段不再写着 harness = false"
                )
        else:
            failures.append(f"未知的例外 kind={entry['kind']!r}：{rel}")

    # ④ 空心克隆棘轮检查：未登记空心一律红；已恢复但仍留在清单的陈旧条目同样红。
    hollow_allowlist = load_hollow_allowlist()
    unregistered_hollow = sorted(p for p in hollow_found if p not in hollow_allowlist)
    registered_hollow = sorted(p for p in hollow_found if p in hollow_allowlist)
    stale_hollow = sorted(p for p in hollow_allowlist if p not in hollow_found)

    for rel in unregistered_hollow:
        failures.append(
            f"空心克隆测试未登记（不得静默计为行为判据）：{rel} [{', '.join(hollow_found[rel])}]"
        )
    for rel in stale_hollow:
        failures.append(
            f"空心例外条目陈旧（已恢复或已移除，请从 hollow_criteria_allowlist.json 删除）：{rel}"
        )

    # ④b reasons 字串比对（T-FIX-2007301）：已登记条目的 reasons 必须与
    # 活尖端重算值一致；只比路径集合会让漂移的计数静默通过。
    reasons_mismatch: list[tuple[str, list[str], list[str]]] = []
    for rel in registered_hollow:
        expected = hollow_allowlist[rel].get("reasons", [])
        actual = hollow_found[rel]
        if sorted(expected) != sorted(actual):
            reasons_mismatch.append((rel, expected, actual))
    for rel, expected, actual in reasons_mismatch:
        failures.append(
            f"空心克隆 reasons 不一致：{rel} 期望 {expected} 实际 {actual}"
            "（请按活尖端重算值更新 hollow_criteria_allowlist.json）"
        )
    if args.strict_hollow and registered_hollow:
        failures.append(
            f"--strict-hollow: 当前仍有 {len(registered_hollow)} 个已登记空心克隆文件尚未恢复"
        )

    # 摘要：真实行为判据的「条」数只计已执行测试（已扣 ignore）；ignored=N 单列，
    # 须与独立 grep 复算一致（见 T-FIX-2006063 验收检查）。
    print(
        f"[check-test-criteria] 扫过 {len(files)} 个 tests/*.rs + {len(src_files)} 个 src 单测区段文件"
        f" + {len(target_roots)} 个 [[test]] 源根文件；"
        f"真实行为判据 {len(behavioral)} 个文件 / {behavioral_fns} 条；"
        f"合法声明守卫 {len(declaration_guards)} 个；"
        f"空心克隆 {len(hollow_found)} 个（已登记 {len(registered_hollow)} / 未登记 {len(unregistered_hollow)}，reasons 不一致 {len(reasons_mismatch)} 个，不计入行为判据）；"
        f"零判据 {len(zero)} 个（登记例外 {len(EXCEPTIONS)} 条）；"
        f"全忽略 {len(ignored_only)} 个文件；"
        f"ignored={ignored_total}"
    )
    if args.list_hollow and hollow_found:
        for rel in sorted(hollow_found):
            tag = "registered" if rel in hollow_allowlist else "UNREGISTERED"
            print(f"  - [{tag}] {rel}: {', '.join(hollow_found[rel])}")
    if args.list_ignored and ignored_list:
        for rel, name in sorted(ignored_list):
            print(f"  - [ignored] {rel} :: {name}")

    if failures:
        for failure in failures:
            print(f"[FAIL] {failure}", file=sys.stderr)
        return 1
    if registered_hollow:
        print(
            f"[ok] 无未登记零判据或新增空心克隆（⚠ 仍有 {len(registered_hollow)} 个已登记历史空心克隆待恢复（恢复任务尚未编号），"
            "已从行为判据读数中剥离；传 --list-hollow 查看清单，--strict-hollow 强制拦截）"
        )
    else:
        print("[ok] 每个 tests/*.rs、src 单测区段与 [[test]] 源根要么自带真实行为判据，要么是已登记且可机检的例外")
    return 0


if __name__ == "__main__":
    sys.exit(main())
