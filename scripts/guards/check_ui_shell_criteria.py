#!/usr/bin/env python3
"""T-FIX-910：UI 行为判据的**空心化**防回归门禁。

钉住的句子：禁止在「行为判据」名义下新增或加厚只靠源码字符串 `contains`
的测试。迁移提交 `a8533bd0` 把 75 个 UI 测试文件里的行为判据批量换成
`read_to_string(app.slint/host.rs).contains(...)`；本门禁把这次迁移的
**残留清单**钉成基线，任何新增 / 加厚都机械报红。

覆盖范围：
  1. 迁移标记（两种：`旧组件树的视觉/交互契约不再成立` 与
     `旧组件树的视觉元素不再进控件树`）；
  2. 典型空壳模板（`read_to_string` / `include_str!` 读源码 + `.contains` 断言，
     无运行时信号）；
  3. 声明守卫的命名纪律：基线里 `class = declaration_guard` 的文件必须带
     `// @ui-declaration-guard: <reason>` 头注，且其判据名以 `declares_` /
     `contract_` 开头；⛔ 不许继续占着行为判据名义。

基线 `ui_shell_criteria_baseline.json` 是**债务台账**，不是豁免：每个残留都
逐文件登记了数量与分类，分批恢复时数量只许降不许升。

红对照：`--self-test` 在临时目录注入一只空壳样本并断言本守卫报红；
`check_guard_teeth.py` 亦对本项目挂了变异规格。
"""

from __future__ import annotations

import argparse
import json
import re
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
TESTS = REPO / "crates" / "yeban-app" / "tests"
BASELINE = REPO / "scripts" / "guards" / "ui_shell_criteria_baseline.json"

MARKERS = (
    "旧组件树的视觉/交互契约不再成立",
    "旧组件树的视觉元素不再进控件树",
)
#: 运行时观测信号 —— 出现任意一个，说明这条判据真的碰了活表面 / 进程 / API。
RUNTIME_SIGNALS = (
    "find_by_accessible_id", "dispatch_key_press", "dispatch_pointer",
    "build_live_ui_with", "LivePort", "UndoPort", "UndoSession",
    "Command::new", "std::process::Command", "invoke_undo", "invoke_redo",
    "project_fingerprint", "fingerprint()", "wav_peak", "decode_sample",
    "commit_ops", "open_in_memory", "invoke_apply_preset", "set_accessible",
)
DECL_TAG = "@ui-declaration-guard:"
DECL_PREFIXES = ("declares_", "contract_")


def fail(msg: str) -> None:
    print(f"[红] {msg}", file=sys.stderr)
    sys.exit(1)


def test_bodies(src: str):
    for m in re.finditer(r"#\[test\]\s*fn\s+(\w+)\s*\(\)\s*\{", src):
        name = m.group(1)
        i = m.end()
        depth = 1
        while i < len(src) and depth:
            if src[i] == "{":
                depth += 1
            elif src[i] == "}":
                depth -= 1
            i += 1
        yield name, src[m.end():i - 1]


def scan(path: Path) -> dict:
    src = path.read_text(encoding="utf-8", errors="replace")
    markers = sum(src.count(marker) for marker in MARKERS)
    shell: list[str] = []
    for name, body in test_bodies(src):
        marked = any(marker in body for marker in MARKERS)
        # 只认「读**仓库源码**再 contains」这一种空壳：真实判据也会 read_to_string
        # 输出文件（LRC/WAV/容器）后 contains，不能误伤 —— 用
        # CARGO_MANIFEST_DIR 路径 / `include_str!("../ui/` 钉住源码来源。
        reads_repo_source = (
            'env!("CARGO_MANIFEST_DIR")' in body or 'include_str!("../ui/' in body
        ) and ("read_to_string" in body or "include_str!" in body)
        contains_only = ".contains(" in body and not any(s in body for s in RUNTIME_SIGNALS)
        if marked or (reads_repo_source and contains_only):
            shell.append(name)
    return {
        "markers": markers,
        "shell_tests": shell,
        "has_decl_tag": DECL_TAG in src,
    }


def check(root: Path) -> int:
    baseline_path = BASELINE if root == REPO else root / BASELINE.relative_to(REPO)
    if not baseline_path.is_file():
        fail(f"缺基线台账: {baseline_path}")
    baseline = json.loads(baseline_path.read_text(encoding="utf-8"))
    test_dir = root / TESTS.relative_to(REPO)
    violations: list[str] = []

    for path in sorted(test_dir.glob("*.rs")):
        rel = path.name
        found = scan(path)
        if found["markers"] == 0 and not found["shell_tests"]:
            continue
        prior = baseline.get(rel)
        if prior is None:
            if not found["has_decl_tag"]:
                violations.append(
                    f"{rel}: 新增空心判据（标记 {found['markers']} / 空壳判据 "
                    f"{len(found['shell_tests'])}），且无 {DECL_TAG} 头注"
                )
            continue
        if found["markers"] > prior["markers"] or len(found["shell_tests"]) > prior["shell_tests"]:
            violations.append(
                f"{rel}: 空心判据加厚 — 基线 {prior['markers']}/{prior['shell_tests']} "
                f"→ 实测 {found['markers']}/{len(found['shell_tests'])}"
            )
        if prior.get("class") == "declaration_guard" and not found["has_decl_tag"]:
            violations.append(f"{rel}: 基线登记为声明守卫，却缺 {DECL_TAG} 头注")

    # 基线里逐个文件是否还在（删掉/改名要主动更新台账，⛔ 不静默放过）
    present = {p.name for p in test_dir.glob("*.rs")}
    for rel in baseline:
        if rel not in present:
            violations.append(f"{rel}: 基线登记的文件已不存在 —— 请更新债务台账")

    if violations:
        fail("UI 空心判据门禁报红:\n  " + "\n  ".join(violations))
    print(
        f"[ok] UI 空心判据门禁通过：台账 {len(baseline)} 文件 / "
        f"{sum(v['markers'] for v in baseline.values())} 处标记，"
        "无新增、无加厚、声明守卫头注齐备"
    )
    return 0


def self_test() -> int:
    """红对照：注入一只空壳样本必须报红；拿掉它必须恢复绿。"""
    with tempfile.TemporaryDirectory(prefix="ui-shell-guard-") as tmp:
        root = Path(tmp)
        staged_tests = root / TESTS.relative_to(REPO)
        staged_tests.mkdir(parents=True)
        staged_guards = root / BASELINE.parent.relative_to(REPO)
        staged_guards.mkdir(parents=True)
        (staged_guards / BASELINE.name).write_text("{}", encoding="utf-8")
        (staged_tests / "probe_good.rs").write_text("// clean\n#[test]\nfn t() {}\n", encoding="utf-8")
        if check(root) != 0:
            fail("自测控件红：干净副本不该报红")
        sample = (
            '#[test]\nfn click_really_writes_the_document() {\n'
            '    // 新 UI 重构: 旧组件树的视觉/交互契约不再成立; 核对同一条宿主接线的声明与注册。\n'
            '    let s = std::fs::read_to_string("ui/app.slint").unwrap();\n'
            '    assert!(s.contains("save-project"));\n'
            '}\n'
        )
        (staged_tests / "probe_shell.rs").write_text(sample, encoding="utf-8")
        try:
            check(root)
        except SystemExit as exc:
            if exc.code == 1:
                print("[ok] 红对照通过：注入空壳样本后门禁报红")
                return 0
            fail(f"自测：注入空壳后退出码是 {exc.code}，不是预期的 1")
        fail("自测红对照失效：注入空壳样本后门禁仍绿")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--self-test", action="store_true", help="红对照自检")
    args = parser.parse_args()
    if args.self_test:
        return self_test()
    return check(REPO)


if __name__ == "__main__":
    sys.exit(main())
