#!/usr/bin/env python3
"""Check the effect-parameter contract counts and the schema's coverage claim.

Usage:
    python3 scripts/gates/check_effect_param_coverage.py [--root .] [--self-test]

Ruling 5255 (T-FIX-2019735 F3/F4): three artefacts talk about the same effect
parameters, and two of them used to overclaim a single source of truth:

1. `crates/yeban-model/src/effect_defaults.rs` forwards DSP constants, but only
   the gate group uses it; every other group keeps its `min`/`max`/`default`
   literals in `crates/yeban-mcp/src/effect_params.rs`.
2. `schemas/mcp-tools.schema.json` does **not** enumerate parameters — it only
   describes the dynamic `effectParams[]` response shape. The manual claimed the
   ranges were consistent across "effect_params.rs, schema and the device clamp",
   which the schema cannot back because it carries no numbers.

This gate keeps the claim honest and loud:
 - pins the contract size (27 groups / 227 params) plus the per-group parameter
   count, so adding or dropping a parameter fails until the pin is updated in a
   reviewed diff (that is the "difference is reported loudly" requirement);
 - asserts the schema enumerates **zero** parameter-level titles, counting both
   bare titles (``"eq_low_gain"``) and group-prefixed ones (``"EQ · eq_low_gain"``)
   -- matching only the bare form was a false green while the schema carried 89
   stale prefixed branches (T-FIX-2019988);
 - requires the schema to keep documenting the dynamic `effectParams[]` shape.

Exit 0 = counts match the pin and the schema stays non-enumerating; 1 = drift.
"""
from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

CONTRACT = "crates/yeban-mcp/src/effect_params.rs"
SCHEMA = "schemas/mcp-tools.schema.json"

# 2026-12-16 实测（活尖端 7b2679ff1；EQ 六段 22 条、通道条 15 条、总 203 条）。改动契约必须同步改这里，门禁据此点名差异。
EXPECTED_GROUPS = 27
EXPECTED_PARAMS = 252
EXPECTED_PER_GROUP = {
    "AMP_CAB": 10,
    "CHANNEL_STRIP": 22,
    "CHORUS": 8,
    "CLIPPER": 7,
    "COMB": 5,
    "CONVOLUTION": 13,
    "CRUSHER": 7,
    "DEESSER": 9,
    "DELAY": 11,
    "DYN_EQ": 7,
    "DYNAMICS": 7,
    "EQ": 22,
    "FILTER": 4,
    "FLANGER": 8,
    "GATE": 10,
    "LIMITER": 5,
    "MICRO_PITCH": 8,
    "MULTIBAND_COMP": 20,
    "NOISE": 5,
    "REVERB": 9,
    "SAMPLE_DELAY": 4,
    "TAPE": 12,
    "TRANSIENT": 2,
    "VOCAL_RIDER": 10,
    "VOCAL_SHIFTER": 8,
    "VIBRATO": 8,
    "EXCITER": 11,
}


def contract_counts(root: Path) -> tuple[int, dict[str, int], list[str]]:
    text = (root / CONTRACT).read_text(encoding="utf-8")
    declared = re.search(r"EFFECT_GROUPS: \[EffectGroup; (\d+)\]", text)
    blocks = re.findall(r"const ([A-Z0-9_]+): EffectGroup = EffectGroup \{(.*?)\n\};", text, re.S)
    per_group: dict[str, int] = {}
    names: list[str] = []
    for name, body in blocks:
        per_group[name] = len(re.findall(r"EffectParam \{", body))
        names.extend(re.findall(r'name:\s*"([a-z0-9_]+)"', body))
    return (int(declared.group(1)) if declared else -1), per_group, names


def schema_titles(root: Path) -> tuple[list[str], str]:
    raw = (root / SCHEMA).read_text(encoding="utf-8")
    doc = json.loads(raw)
    titles: list[str] = []

    def walk(node: object) -> None:
        if isinstance(node, dict):
            title = node.get("title")
            if isinstance(title, str):
                titles.append(title)
            for value in node.values():
                walk(value)
        elif isinstance(node, list):
            for value in node:
                walk(value)

    walk(doc)
    return titles, json.dumps(doc, ensure_ascii=False)


def enumerated_param_titles(titles: list[str], names: list[str]) -> int:
    """参数级 title 条数：无前缀与带「组 · 」前缀两种拼法都算。"""
    name_set = set(names)
    return sum(
        1
        for title in titles
        if title in name_set or (" · " in title and title.rsplit(" · ", 1)[-1] in name_set)
    )


def check(root: Path) -> tuple[list[str], int, int, int]:
    """返回 (problems, 实测组数, 实测参数数, schema 参数级 title 条数)。"""
    problems: list[str] = []
    groups, per_group, names = contract_counts(root)
    if groups != EXPECTED_GROUPS:
        problems.append(f"{CONTRACT}: 分组数 {groups} ≠ 钉住的 {EXPECTED_GROUPS}")
    if len(per_group) != EXPECTED_GROUPS:
        problems.append(f"{CONTRACT}: 可解析的分组常量 {len(per_group)} 个 ≠ {EXPECTED_GROUPS}")
    total = sum(per_group.values())
    if total != EXPECTED_PARAMS:
        problems.append(f"{CONTRACT}: 参数总数 {total} ≠ 钉住的 {EXPECTED_PARAMS}")
    for name, expected in sorted(EXPECTED_PER_GROUP.items()):
        actual = per_group.get(name)
        if actual != expected:
            problems.append(f"{CONTRACT}: 分组 {name} 参数 {actual} ≠ 钉住的 {expected}")
    unknown = sorted(set(per_group) - set(EXPECTED_PER_GROUP))
    if unknown:
        problems.append(f"{CONTRACT}: 出现未登记分组 {unknown}（新分组须同步本门禁的钉住表）")

    titles, schema_text = schema_titles(root)
    if not titles:
        problems.append(f"{SCHEMA}: 不再有任何 title（schema 结构被删空？）")
    enumerated = enumerated_param_titles(titles, names)
    if enumerated != 0:
        problems.append(
            f"{SCHEMA}: 枚举了 {enumerated} 条参数级 title（无前缀与带「组 · 」前缀都算），"
            "但口径是只描述 effectParams[] 动态形状、参数级 title 必须为 0"
        )
    if "effectParams[" not in schema_text:
        problems.append(f"{SCHEMA}: 描述里不再提 `effectParams[]`（动态形状是本 schema 的对外口径）")
    return problems, len(per_group), total, enumerated


def self_test(root: Path) -> int:
    """红对照：旧式带组前缀逐参数枚举的 schema 必须被判红，动态形状必须绿。"""
    import shutil
    import tempfile

    _, _, names = contract_counts(root)
    with tempfile.TemporaryDirectory() as tmp:
        stage = Path(tmp)
        (stage / CONTRACT).parent.mkdir(parents=True)
        (stage / SCHEMA).parent.mkdir(parents=True)
        shutil.copy(root / CONTRACT, stage / CONTRACT)
        stale = {
            "title": "stale",
            "description": "effectParams[]",
            "items": {
                "oneOf": [
                    {"title": f"EQ · {name}"} for name in names[:3]
                ]
                + [{"title": names[3]}]
            },
        }
        (stage / SCHEMA).write_text(json.dumps(stale, ensure_ascii=False), encoding="utf-8")
        problems, _, _, enumerated = check(stage)
        if enumerated != 4 or not problems:
            print(f"self-test FAILED: 旧式枚举 schema 未被判红（enumerated={enumerated}）")
            return 1
        dynamic = {"title": "dynamic", "description": "effectParams[] 动态形状"}
        (stage / SCHEMA).write_text(json.dumps(dynamic, ensure_ascii=False), encoding="utf-8")
        problems, _, _, enumerated = check(stage)
        if enumerated != 0 or problems:
            print(f"self-test FAILED: 动态形状 schema 应绿（enumerated={enumerated}, {problems}）")
            return 1
    print("self-test OK: 旧式带前缀枚举判红、动态形状判绿")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", default=".", help="仓库根（默认当前目录）")
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="红对照自检：旧式逐参数枚举 schema 必须判红、动态形状必须判绿",
    )
    args = parser.parse_args()
    root = Path(args.root).resolve()
    if args.self_test:
        return self_test(root)

    problems, group_count, total, enumerated = check(root)
    print(
        f"effect 参数契约：{EXPECTED_GROUPS} 组 / {EXPECTED_PARAMS} 参数（实测 {group_count} 组 / {total} 参数）；"
        f"schema 参数 title 枚举 {enumerated} 条（期望 0 = 只描述 effectParams[] 动态形状）"
    )
    if problems:
        print("effect 参数覆盖率：FAILED")
        for problem in problems:
            print(f"  - {problem}")
        return 1
    print("effect 参数覆盖率：OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
