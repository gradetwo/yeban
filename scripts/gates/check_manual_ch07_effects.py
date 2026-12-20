#!/usr/bin/env python3
# 入口（T-FIX-2019788 登记）：CI：已接线——.github/workflows/ci.yml checks 的「文档契约」步。本机 rc=0。
"""T-FIX-2019788: nine-language ch07 BuiltinEffect / stage-order registration.

Pins the counts the manual must state against the code that defines them:
BuiltinEffect variants + display names (crates/yeban-app/src/bridge.rs),
CANONICAL_INSERT_STAGES (crates/yeban-mix/src/lib.rs) and EFFECT_GROUPS
(crates/yeban-mcp/src/effect_params.rs). Fails on the pre-fix tree, where
ch07 said ten variants / 17 groups / a 14-stage order in all nine languages.
"""
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
LANGS = ["zh", "en", "de", "es", "fr", "ja", "ko", "pt-BR", "ru"]
# Stage group ids added after the original 14-stage list (R1747-9 F3); each
# language's stage-order sentence names them by group id in parentheses.
ADDED_STAGE_IDS = ["ampCab", "vocal_rider", "deesser", "vocal_shifter",
                   "multibandComp", "exciter"]
STALE = {
    "zh": ["共有十种", "共 17 组", "其中 10 种"],
    "en": ["has ten variants", "has 17 groups", "10 of which"],
    "de": ["hat zehn Varianten", "umfasst 17 Gruppen", "von denen 10"],
    "es": ["tiene diez variantes", "tiene 17 grupos", "10 de los cuales"],
    "fr": ["compte dix variantes", "compte 17 groupes", "dont 10"],
    "ja": ["十種類あり", "全 17 グループ", "うち 10 種"],
    "ko": ["열 변형", "총 17개 그룹", "그중 10종"],
    "pt-BR": ["tem dez variantes", "tem 17 grupos", "10 dos quais"],
    "ru": ["десять вариантов", "насчитывает 17 групп", "10 из которых"],
}

FAIL = []


def read(rel):
    return (ROOT / rel).read_text(encoding="utf-8")


def builtin_effects():
    src = read("crates/yeban-app/src/bridge.rs")
    enum = re.search(r"pub enum BuiltinEffect \{(.*?)\n\}", src, re.DOTALL)
    variants = re.findall(r"^\s{4}([A-Z][A-Za-z]+),$", enum.group(1), re.M)
    disp_fn = re.search(
        r"pub const fn display_name\(self\) -> &'static str \{(.*?)\n    \}",
        src,
        re.DOTALL,
    )
    names = dict(re.findall(r'Self::([A-Z][A-Za-z]+) => "([^"]+)",', disp_fn.group(1)))
    return variants, [names[v] for v in variants]


def main():
    variants, display = builtin_effects()
    if len(variants) != 20:
        FAIL.append(f"bridge.rs BuiltinEffect has {len(variants)} variants, "
                    "manual pin is 20; update ch07 and this guard together")
    mix = read("crates/yeban-mix/src/lib.rs")
    stages = re.search(
        r"CANONICAL_INSERT_STAGES: \[InsertStage; (\d+)\] = \[(.*?)\];",
        mix, re.DOTALL)
    stage_names = re.findall(r"InsertStage::([A-Za-z]+)", stages.group(2))
    if int(stages.group(1)) != 20 or len(stage_names) != 20:
        FAIL.append(f"CANONICAL_INSERT_STAGES declares {stages.group(1)} / "
                    f"lists {len(stage_names)}, manual pin is 20")
    groups = re.search(r"EFFECT_GROUPS: \[EffectGroup; (\d+)\]",
                       read("crates/yeban-mcp/src/effect_params.rs"))
    if int(groups.group(1)) != 24:
        FAIL.append(f"EFFECT_GROUPS declares {groups.group(1)}, "
                    "manual pin is 24")
    for lang in LANGS:
        tex = read(f"docs/manual-latex/user-guide/{lang}/chapters/"
                   "ch07-mixer-overview.tex")
        norm = tex.replace("\\&", "&").replace("\\_", "_")
        for name in display:
            if name not in norm:
                FAIL.append(f"{lang}: ch07 missing BuiltinEffect {name}")
        for stage_id in ADDED_STAGE_IDS:
            if stage_id not in norm:
                FAIL.append(f"{lang}: ch07 stage order missing {stage_id}")
        for stale in STALE[lang]:
            if stale in tex:
                FAIL.append(f"{lang}: ch07 stale wording {stale!r}")
    if FAIL:
        print("FAIL")
        for f in FAIL:
            print(" -", f)
        return 1
    print("PASS: nine ch07 guides register 20 BuiltinEffect variants, "
          "24 effect groups and the 20-stage order")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
