#!/usr/bin/env python3
"""SFZ 语料 opcode 普查（只读，stdlib only）。

用途：给 `docs/sfz-support-matrix.md` 的「族」表提供**语料侧**计数，
让「哪一族在真库里真被用到」有可复算的数字，而不是凭印象排序。

⛔ 本脚本**不判定**某个 opcode 是否被支持 —— 判定权在代码里的消费登记
（`crates/yeban-sfz/src/parser.rs` 的 `scan_unknown_opcodes`，运行时按名字
登记 `consumed_opcodes`，逐名发 `Warning::UnknownOpcode`）。静态清单不可行
的原因见 `docs/sfz-support-matrix.md` §2：opcode 名是**索引族**
（`eg06_time1_oncc109`、`lfo01_rate`、`eq1_freq`、`locc107`、`amp_velcurve_100`
都是运行时 `format!` 出来的键），任何「源码里搜字面量」的比对都会把它们全判成未知。

用法：
    python3 tools/sfz_support_census.py            # Markdown 表格（族 × 名字数 × 出现次数）
    python3 tools/sfz_support_census.py --residual # 追加「归不进任何族」的残余名字
    python3 tools/sfz_support_census.py --json     # 机器可读

输入：`git ls-files '*.sfz'`（⛔ 不读工作区未跟踪文件，保证与提交内容一致）。
"""

from __future__ import annotations

import json
import re
import subprocess
import sys
from collections import OrderedDict

# ⚠ 顺序敏感：先匹配长前缀，再匹配通用族。每条是 (族名, 正则)。
# 族名与 `docs/sfz-support-matrix.md` 的行名逐字对应。
FAMILIES: list[tuple[str, str]] = [
    # —— 触发与循环 ——
    ("loop", r"^(loop_\w+|loop_crossfade|loop_count)$"),
    ("count", r"^(count|seq_position|seq_length)$"),
    ("off", r"^(off_\w+|group|group_label)$"),
    ("trigger", r"^(trigger|rt_decay|delay|delay_random|delay_cc\d+)$"),
    ("choke", r"^(sw_\w+|choke_\w+)$"),
    # —— 采样与路径 ——
    ("sample", r"^(sample|default_path|file_path)$"),
    # —— 键位与力度 ——
    ("key", r"^(lokey|hikey|key|lovel|hivel|vel|pitch_keycenter|pitch_keytrack|pitch_veltrack|pitch_random|bend_up|bend_down|bend_step|transpose|tune|pitch|note_offset|octave_offset)$"),
    # —— CC 门控与交叉淡化（索引族：loccN / hiccN / xfin_*N）——
    ("cc-gate", r"^(locc\d+|hicc\d+|xfin_\w+|xfout_\w+)$"),
    # —— ARIA 明确不支持 / 已登记的扩展（解析期走 UnsupportedOpcode）——
    ("varN", r"^var\d{2}_\w+$"),
    ("bend-smooth", r"^bend_smooth$"),
    # —— 包络（含索引族 egNN_*）与调制项（*_ccN / *_onccN / *_curveccN）——
    ("egN", r"^eg\d{1,2}_\w+$"),
    ("ampeg", r"^ampeg_\w+$"),
    ("fileg", r"^fileg_\w+$"),
    ("pitcheg", r"^pitcheg_\w+$"),
    ("velcurve", r"^amp_velcurve_\d+$"),
    ("lfoN", r"^lfo\d{0,2}_\w+$"),
    ("eqN", r"^eq\d_\w+$"),
    # —— 滤波 ——
    ("filter", r"^(fil\w*|filter_\w+|cutoff|cutoff\d|resonance|resonance\w*|cutoff_\w+|resonance_\w+)$"),
    # —— 采样区间与随机 ——
    ("slice", r"^(offset|offset_random|end|direction|phase)$"),
    ("rand", r"^(hirand|lorand|rt_dead|rand_\w+)$"),
    # —— 混音与发送 ——
    ("effect", r"^(effect[1-4]|effect\w*|aux\w*|send\w*)$"),
    ("mix", r"^(volume|amplitude|amp_\w+|gain|pan|width|position|polyphony|note_polyphony)$"),
    # —— 元数据 / 段标签（不是音频 opcode）——
    ("meta", r"^(label|set_\w+|v\d+|curve_index|control|global|master|region|group|curve|effect|midi|include|sample_path)\w*$"),
    # —— 调制项（`*_ccN` / `*_onccN` / `*_curveccN` / `*_smoothccN`）——
    # 规则放最后：先把上面的**具体族**扣掉（`delay_cc1` 属 `trigger`、
    # `loccN`/`hiccN` 属 `cc-gate`），剩下的才是「某族 ＋ CC 后缀」。
    # 代码侧走 `format!`/`strip_suffix` 拼键（`instrument.rs` 的
    # `EFFECT_SEND_KEYS`、`pitch_eg.rs` 的 `eg{index}_pitch_oncc140`），
    # ⇒ 字面量比对必失灵，必须靠**语法**归族。
    ("mod", r"^\w+?_(oncc|curvecc|smoothcc|cc)\d+$"),
    ("mod", r"^\w+?cc\d+$"),
]


def library_of(path: str) -> str:
    """语料库标签：`assets/samples/<库>/…` 取库名，其余取仓库内前两级目录。"""
    parts = path.split("/")
    if len(parts) >= 3 and parts[0] == "assets" and parts[1] == "samples":
        return parts[2]
    return "/".join(parts[:2])


def corpus_names() -> tuple[OrderedDict[str, int], dict[str, dict[str, int]]]:
    """从版本库里的 `*.sfz` 抽 `name = value` 的左值。

    返回 (name -> 出现次数, name -> {库标签: 出现次数})；后者给 `--residual` 的
    「各库分布」用（issue `ISS-MX3EA1PM-61A006` 第 5 点要求）。"""
    files = subprocess.run(
        ["git", "ls-files", "*.sfz"],
        check=True,
        capture_output=True,
        text=True,
    ).stdout.splitlines()
    counts: dict[str, int] = {}
    per_library: dict[str, dict[str, int]] = {}
    for path in files:
        try:
            with open(path, "r", encoding="utf-8", errors="replace") as fh:
                text = fh.read()
        except OSError:
            continue
        for line in text.splitlines():
            stripped = line.strip()
            if not stripped or stripped.startswith("//"):
                continue
            head, sep, _ = stripped.partition("=")
            if not sep:
                continue
            name = head.strip().lower()
            if not re.fullmatch(r"[a-z][a-z0-9_]*", name):
                continue
            counts[name] = counts.get(name, 0) + 1
            bucket = per_library.setdefault(name, {})
            lib = library_of(path)
            bucket[lib] = bucket.get(lib, 0) + 1
    ordered = OrderedDict(sorted(counts.items(), key=lambda kv: (-kv[1], kv[0])))
    return ordered, per_library


def classify(name: str) -> str:
    for family, pattern in FAMILIES:
        if re.fullmatch(pattern, name):
            return family
    return "residual"


def main(argv: list[str]) -> int:
    want_residual = "--residual" in argv
    want_json = "--json" in argv
    counts, per_library = corpus_names()
    buckets: dict[str, list[tuple[str, int]]] = {}
    for name, hits in counts.items():
        buckets.setdefault(classify(name), []).append((name, hits))

    if want_json:
        payload = {
            "total_names": len(counts),
            "total_occurrences": sum(counts.values()),
            "families": {
                family: {
                    "names": len(items),
                    "occurrences": sum(h for _, h in items),
                }
                for family, items in buckets.items()
            },
        }
        print(json.dumps(payload, ensure_ascii=False, indent=2, sort_keys=True))
        return 0

    print("| 族 | 不同名字 | 出现次数 | 语料里最常用的三个名字 |")
    print("| :--- | ---: | ---: | :--- |")
    order: list[str] = []
    for family, _ in FAMILIES + [("residual", "")]:
        if family not in order:
            order.append(family)
    for family in order:
        items = buckets.get(family)
        if not items:
            continue
        items.sort(key=lambda kv: (-kv[1], kv[0]))
        top = "、".join(f"`{n}`({h})" for n, h in items[:3])
        print(
            f"| `{family}` | {len(items)} | {sum(h for _, h in items)} | {top} |"
        )
    print()
    print(f"合计：{len(counts)} 个不同名字，{sum(counts.values())} 处出现。")

    if want_residual:
        print()
        print("## residual（归不进任何已知族 ⇒ 最可能是真未知）")
        print()
        for name, hits in buckets.get("residual", []):
            libs = per_library.get(name, {})
            top = sorted(libs.items(), key=lambda kv: (-kv[1], kv[0]))[:3]
            where = "、".join(f"{lib}({n})" for lib, n in top) if top else "—"
            more = "" if len(libs) <= 3 else f" 等 {len(libs)} 个库"
            print(f"- `{name}` × {hits}（库：{where}{more}）")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
