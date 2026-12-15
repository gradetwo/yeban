#!/usr/bin/env python3
"""把根 `Cargo.toml` 的 `[workspace.lints.*]` 翻译成 `-D ...` 旗标表（纯模块脚手架用）。

为什么要这个文件: `clippy-changed.sh` 的纯模块回落**手抄**过一份旗标，
2026-12-15 实测漏了 `rust_2018_idioms`（allow-by-default，`-D warnings` 不会提升它）
⇒ 本地假绿、CI 才红。现在旗标只从 `[workspace.lints]` 现场推导, 同一份事实只有一个出处:
新增 deny lint 自动进入命令行, 不存在"改了 Cargo.toml 忘了改脚本"这一档。

唯一允许的排除项在 `EXCLUDE` 里, 每条都要写清理由; 排除项若已不在 `Cargo.toml` 里
（lint 被删/改名）⇒ 脚本**响亮失败**, 免得排除表自己腐烂。
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

# lint 名 → 排除理由。脚手架（单个 .rs 被 `clippy-driver --test` 直接编译）不适用这些。
EXCLUDE = {
    # 脚手架没有 crate 级 `//!` 文档, `-D missing_docs` 只会对脚手架自身误报,
    # 与被 lint 的真实源文件无关。真实文件由 CI 的整 crate clippy 覆盖。
    "missing_docs": "纯模块脚手架没有 crate 级文档, 会误报脚手架自身",
}

SECTIONS = (("rust", ""), ("clippy", "clippy::"))


def section(text: str, name: str) -> str:
    match = re.search(rf"^\[workspace\.lints\.{name}\]\s*$(.*?)(?=^\[|\Z)", text, re.M | re.S)
    return match.group(1) if match else ""


def deny_lints(text: str) -> list[str]:
    """`[workspace.lints.rust]` / `.clippy` 里 level=deny 的 lint，按 clippy 前缀还原。"""
    found: list[str] = []
    for name, prefix in SECTIONS:
        for raw in section(text, name).splitlines():
            line = raw.split("#", 1)[0].strip()
            if not line or "=" not in line:
                continue
            key, _, value = line.partition("=")
            value = value.strip()
            denied = value == '"deny"' or bool(re.search(r'level\s*=\s*"deny"', value))
            if denied:
                found.append(prefix + key.strip())
    return found


def main() -> int:
    lints = deny_lints((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    if not lints:
        print("[FAIL] 根 Cargo.toml 的 [workspace.lints] 里没找到任何 deny lint", file=sys.stderr)
        return 1
    stale = sorted(name for name in EXCLUDE if name not in lints)
    if stale:
        print(
            "[FAIL] 排除项已经不在 [workspace.lints] 里（lint 被删/改名？）: "
            + ", ".join(stale),
            file=sys.stderr,
        )
        return 1
    flags = [f"-D {name}" for name in lints if name not in EXCLUDE]
    if not flags:
        print("[FAIL] 推导后旗标为空", file=sys.stderr)
        return 1
    print(" ".join(flags))
    return 0


if __name__ == "__main__":
    sys.exit(main())
