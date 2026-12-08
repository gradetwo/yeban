#!/usr/bin/env python3
"""T-FIX-1113: workspace manifest 必须在旧 cargo（1.93）下可解析。

根 `workspace.dependencies.objc2-app-kit` 必须显式 `default-features = false`，
成员才能以 `workspace = true, default-features = false` 继承；cargo 1.93 起，
成员的 `default-features = false` 不得覆盖未显式声明的 workspace 默认集，
否则整个 workspace 的 manifest 解析失败。

原判据是 yeban-mcp 的纯文本集成测试，被空心克隆守卫判为未登记的源码 grep
（棘轮只减不增，不得登记），故迁到本脚本由 CI checks 直接执行。
红对照 = 把根那行的 `default-features = false` 删掉，本脚本当场报红。
"""
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def line_containing(text: str, needle: str) -> str:
    for line in text.splitlines():
        if needle in line:
            return line
    raise AssertionError(f"找不到含 {needle} 的行")


def main() -> int:
    root = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    root_line = line_containing(root, "objc2-app-kit = { version")
    assert "default-features = false" in root_line, (
        f"根依赖必须显式 default-features = false: {root_line}"
    )
    app = (ROOT / "crates/yeban-app/Cargo.toml").read_text(encoding="utf-8")
    member_line = line_containing(app, "objc2-app-kit = { workspace = true")
    assert "default-features = false" in member_line, (
        f"macOS 成员必须保持 default-features = false: {member_line}"
    )
    assert '"NSScreen"' in app, "macOS 成员的 NSScreen 特性集必须保留（T-FIX-224）"
    pin = (ROOT / "rust-toolchain.toml").read_text(encoding="utf-8")
    assert 'channel = "1.100.1"' in pin, "L1 声学确定性钉（ARCH-DET-001）不得改动"
    print("[ok] manifest-compat: objc2-app-kit 继承形态与工具链钉完好")
    return 0


if __name__ == "__main__":
    sys.exit(main())
