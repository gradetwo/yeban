#!/usr/bin/env python3
"""Demo 登记对账守卫（T-FIX-2019730，返工 T-FIX-2019711）。

demo 登记有三面，必须逐项闭合，任一漂移即红并点名：

1. `demos/dependencies.json`（音源依赖事实）：每首 demo 的 `file` 必须是
   `<歌名>/<歌名>.yeban`（不带 `_女声/_切片版` 等后缀）；
2. `crates/yeban-app/src/demo_download.rs` 的 `DEMOS` 登记表（应用下载面）：
   `(dir, file)` 集合必须与 dependencies.json 的 `(歌名, file)` 集合相等；
3. `demos/tools/repack_sfz_fix.py` 的 `REBINDS` 容器路径必须是已登记的
   demo file（改绑脚本不得指向登记外容器）。

另：dependencies.json 引用的 instruments 必须都在
`assets/samples/manifest.json` 的 `instruments[].id` 内；
`demos/README.md` 必须存在且逐首点名登记（demos/ 无 README 即登记不全）。

crate `examples/`（crates/*/examples/*.rs）是开发判据/截图工具，免登记，
不在本守卫范围（口径见 docs/DEV_WORKFLOW.md 与 demos/README.md）。

零编译，只读文本。退出码 0 = 三面闭合；1 = 有漂移（逐条点名）。
"""

from __future__ import annotations

import json
import pathlib
import re
import sys

REPO = pathlib.Path(__file__).resolve().parents[2]


def fail(problems: list[str]) -> int:
    for p in problems:
        print(f"FAIL {p}", file=sys.stderr)
    print(f"check_demo_registry: {len(problems)} problem(s)", file=sys.stderr)
    return 1


def main() -> int:
    problems: list[str] = []

    deps_path = REPO / "demos/dependencies.json"
    deps = json.loads(deps_path.read_text(encoding="utf-8"))
    demos: dict[str, dict] = deps.get("demos", {})
    if not demos:
        problems.append("demos/dependencies.json: demos 为空")

    registered_files: set[str] = set()
    for name, entry in demos.items():
        expected = f"{name}/{name}.yeban"
        actual = entry.get("file")
        if actual != expected:
            problems.append(
                f"demos/dependencies.json: demo「{name}」file={actual!r}，"
                f"应为 {expected!r}（<歌名>/<歌名>.yeban，不带后缀）"
            )
        else:
            registered_files.add(actual)

    manifest = json.loads(
        (REPO / "assets/samples/manifest.json").read_text(encoding="utf-8")
    )
    instrument_ids = {i["id"] for i in manifest.get("instruments", [])}
    for name, entry in demos.items():
        for inst in entry.get("instruments", []):
            if inst not in instrument_ids:
                problems.append(
                    f"demos/dependencies.json: demo「{name}」引用未登记音源 {inst!r}"
                    "（不在 assets/samples/manifest.json instruments[].id 内）"
                )

    app_src = (REPO / "crates/yeban-app/src/demo_download.rs").read_text(
        encoding="utf-8"
    )
    # 应用面 file 是基名（<歌名>.yeban），与 dir 拼成登记相对路径再对账。
    app_pairs = {
        (d, f"{d}/{f}")
        for d, f in re.findall(
            r'dir:\s*"([^"]+)",\s*\n\s*file:\s*"([^"]+)"', app_src
        )
    }
    deps_pairs = {(name, entry.get("file")) for name, entry in demos.items()}
    for pair in sorted(deps_pairs - app_pairs):
        problems.append(
            f"demo_download.rs DEMOS 缺登记 {pair}（dependencies.json 有、应用面无）"
        )
    for pair in sorted(app_pairs - deps_pairs):
        problems.append(
            f"demos/dependencies.json 缺登记 {pair}（应用面有、dependencies.json 无）"
        )

    repack_src = (REPO / "demos/tools/repack_sfz_fix.py").read_text(encoding="utf-8")
    # REBINDS 键的第一个元素是容器相对路径（形如 "<歌名>/<歌名>.yeban"）。
    for container in sorted(
        c
        for c in set(re.findall(r'\(\s*\n?\s*"([^"]+\.yeban)"', repack_src))
        if "/" in c  # 排除 docstring 里的 `*.yeban` 通配写法
    ):
        if container not in registered_files:
            problems.append(
                f"demos/tools/repack_sfz_fix.py: REBINDS 容器 {container!r} "
                "不在 dependencies.json 登记内"
            )

    readme_path = REPO / "demos/README.md"
    if not readme_path.is_file():
        problems.append("demos/README.md 不存在（demos/ 登记不全）")
    else:
        readme = readme_path.read_text(encoding="utf-8")
        for name in demos:
            if name not in readme:
                problems.append(f"demos/README.md 未点名 demo「{name}」")

    if problems:
        return fail(problems)
    print(
        f"check_demo_registry: ok ({len(demos)} demos, "
        "dependencies.json / demo_download.rs / repack_sfz_fix.py 三面闭合)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
