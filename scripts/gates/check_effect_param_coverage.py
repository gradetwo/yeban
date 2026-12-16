#!/usr/bin/env python3
"""Check the effect-parameter contract counts and the schema's coverage claim.

Usage:
    python3 scripts/gates/check_effect_param_coverage.py [--root .]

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
 - pins the contract size (24 groups / 203 params) plus the per-group parameter
   count, so adding or dropping a parameter fails until the pin is updated in a
   reviewed diff (that is the "difference is reported loudly" requirement);
 - reports the schema's enumerated parameter titles: 0 is the expected state; if
   somebody starts enumerating, the enumeration must be complete (equal to the
   contract) instead of silently partial;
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

# 2026-12-15 实测（活尖端 dad46f2aa）。改动契约必须同步改这里，门禁据此点名差异。
EXPECTED_GROUPS = 24
EXPECTED_PARAMS = 203
EXPECTED_PER_GROUP = {
    "AMP_CAB": 9,
    "CHANNEL_STRIP": 27,
    "CLIPPER": 6,
    "COMB": 3,
    "CONVOLUTION": 13,
    "CRUSHER": 3,
    "DEESSER": 7,
    "DELAY": 9,
    "DYN_EQ": 7,
    "DYNAMICS": 7,
    "EQ": 10,
    "FILTER": 4,
    "GATE": 10,
    "LIMITER": 5,
    "MICRO_PITCH": 6,
    "MULTIBAND_COMP": 20,
    "NOISE": 5,
    "REVERB": 9,
    "SAMPLE_DELAY": 4,
    "TAPE": 12,
    "TRANSIENT": 2,
    "VOCAL_RIDER": 8,
    "VOCAL_SHIFTER": 7,
    "EXCITER": 10,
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


def schema_titles(root: Path) -> tuple[int, str]:
    raw = (root / SCHEMA).read_text(encoding="utf-8")
    doc = json.loads(raw)
    return raw.count('"title"'), json.dumps(doc, ensure_ascii=False)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", default=".", help="仓库根（默认当前目录）")
    args = parser.parse_args()
    root = Path(args.root).resolve()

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
    if titles == 0:
        problems.append(f"{SCHEMA}: 不再有任何 title（schema 结构被删空？）")
    enumerated = sum(1 for name in names if f'"title": "{name}"' in schema_text)
    if enumerated not in (0, total):
        problems.append(
            f"{SCHEMA}: 枚举了 {enumerated} 条参数 title，但契约是 {total} 条 ——"
            " 要么保持不枚举（0 条），要么补齐到全量，不接受部分枚举"
        )
    if "effectParams[" not in schema_text:
        problems.append(f"{SCHEMA}: 描述里不再提 `effectParams[]`（动态形状是本 schema 的对外口径）")

    print(
        f"effect 参数契约：{EXPECTED_GROUPS} 组 / {EXPECTED_PARAMS} 参数（实测 {len(per_group)} 组 / {total} 参数）；"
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
