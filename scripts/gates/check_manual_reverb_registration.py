#!/usr/bin/env python3
"""T-FIX-2019969: pin reverb registration across code and nine-language manuals.

Checks the engine/MCP/preset facts against the manuals and fails loudly on the
stale "four Freeverb kinds / 9600-frame predelay cap" wording from audit
R1821-1. Run with ``--root <old-worktree>`` for the red control.
"""
from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
LANGS = ["zh", "en", "de", "es", "fr", "ja", "ko", "pt-BR", "ru"]

STALE_CH03 = {
    "zh": ["四档是同一 Freeverb 拓扑上的四组调音", "预延迟线固定 9600 帧", "约 50 ms 封顶"],
    "en": ["The four settings are four tunings of the same Freeverb topology",
           "The predelay line is fixed at 9600 frames", "about 50 ms"],
    "de": ["Die vier Einstellungen sind vier Abstimmungen derselben Freeverb-Topologie",
           "Die Pre-Delay-Linie ist auf 9600 Frames festgelegt", "etwa 50 ms"],
    "es": ["Los cuatro ajustes son cuatro afinaciones de la misma topología Freeverb",
           "La línea de predelay está fija en 9600 frames", "unos 50 ms"],
    "fr": ["Les quatre réglages sont quatre accordages de la même topologie Freeverb",
           "La ligne de pré-délai est fixée à 9600 trames", "environ 50 ms"],
    "ja": ["四つの設定は同じ Freeverb トポロジーの四つのチューニング",
           "プリディレイ線は 9600 フレーム固定", "約 50 ms"],
    "ko": ["네 설정은 같은 Freeverb 토폴로지의 네 가지 튜닝",
           "프리딜레이 라인은 9600프레임 고정", "약 50 ms"],
    "pt-BR": ["Os quatro ajustes são quatro afinações da mesma topologia Freeverb",
              "A linha de pré-delay é fixa em 9600 quadros", "cerca de 50 ms"],
    "ru": ["Четыре настройки -- это четыре настройки одной топологии Freeverb",
           "Линия предзадержки фиксирована на 9600 кадров", "около 50 мс"],
}

REQUIRED = ["reverb_duck", "reverb_gate_s", "reverb_gate", "reverb_shimmer", "Fdn", "Shimmer"]


def read(root: Path, rel: str) -> str:
    return (root / rel).read_text(encoding="utf-8")


def check_code(root: Path, fail: list[str]) -> None:
    reverb = read(root, "crates/yeban-dsp/src/reverb.rs")
    m = re.search(r"pub const ALL: &'static \[Self\] = &\[(.*?)\];", reverb, re.S)
    kinds = re.findall(r"Self::([A-Za-z]+)", m.group(1) if m else "")
    if kinds != ["Room", "Plate", "Hall", "Spring", "Fdn", "Shimmer"]:
        fail.append(f"reverb.rs ReverbKind::ALL = {kinds}，应为六档 Room/Plate/Hall/Spring/Fdn/Shimmer")
    if "clamp(0.0, 5.0)" not in reverb or "clamp(0.0, 3.0)" in reverb:
        fail.append("reverb.rs ReverbKind::from_f32 未钳到 0..=5")

    device = read(root, "crates/yeban-dsp/src/device_param.rs")
    m = re.search(r"impl ReverbField \{(.*?)\n\}", device, re.S)
    body = m.group(1) if m else ""
    spell = re.search(r"pub const SPELLINGS: &'static \[\(&'static str, Self\)\] = &\[(.*?)\];", body, re.S)
    entries = re.findall(r'\("([a-z0-9_]+)", Self::([A-Za-z]+)\)', spell.group(1) if spell else "")
    fields = sorted({field for _, field in entries})
    if len(entries) != 14 or len(fields) != 9:
        fail.append(f"device_param.rs ReverbField::SPELLINGS = {len(entries)} 条 / {len(fields)} 字段，应为 14 条 / 9 字段")

    effect = read(root, "crates/yeban-mcp/src/effect_params.rs")
    m = re.search(r"const REVERB: EffectGroup = EffectGroup \{(.*?)\n\};", effect, re.S)
    block = m.group(1) if m else ""
    names = re.findall(r'name:\s*"([a-z0-9_]+)"', block)
    if len(names) != 9 or set(names) != {"reverb_size", "reverb_kind", "reverb_shimmer", "reverb_decay_s",
                                        "reverb_damp", "reverb_wet", "reverb_predelay", "reverb_duck",
                                        "reverb_gate_s"}:
        fail.append(f"effect_params.rs REVERB 参数 {len(names)} 项/名字不符：{names}")
    if "0.70…0.94" not in block or "0.72…0.985" in block:
        fail.append("effect_params.rs REVERB reverb_size doc 仍非 0.70…0.94")
    if 'aliases: &["reverb_gate"]' not in block:
        fail.append("effect_params.rs reverb_gate_s 缺 reverb_gate 别名")

    preset = read(root, "crates/yeban-model/src/preset.rs")
    m = re.search(r"pub const ENGINE_PARAMS: \[&'static str; (\d+)\] = \[(.*?)\];", preset, re.S)
    plist = re.findall(r'"([a-z0-9_]+)"', m.group(2)) if m else []
    if not m or int(m.group(1)) != 9 or "reverb_gate_s" not in plist:
        fail.append(f"preset.rs PresetReverb::ENGINE_PARAMS 未列 9 键（缺 reverb_gate_s）：{plist}")
    if "pub reverb_gate_s: Option<f32>" not in preset:
        fail.append("preset.rs PresetReverb 缺 reverb_gate_s 字段")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default=str(REPO))
    root = Path(ap.parse_args().root).resolve()
    fail: list[str] = []
    check_code(root, fail)

    md = read(root, "docs/manual/05-mixer-effects.md")
    for name in ("reverb_duck", "reverb_gate_s", "reverb_shimmer"):
        if name not in md:
            fail.append(f"docs/manual/05-mixer-effects.md 缺 {name}")

    for lang in LANGS:
        ch03 = read(root, f"docs/manual-latex/user-guide/{lang}/chapters/ch03-tracks-clips.tex")
        if r"\texttt{reverb\_kind} & --- & $0.0$--$5.0$ & $0.0$ \\" not in ch03:
            fail.append(f"{lang}: ch03 reverb_kind 表值域未改为 0.0--5.0")
        if "Freeverb/FDN" not in ch03:
            fail.append(f"{lang}: ch03 混响拓扑标题仍只写 Freeverb")
        for token in REQUIRED + ["19201", "19200", "ceil(0.1 s"]:
            if token.replace("_", r"\_") not in ch03:
                fail.append(f"{lang}: ch03 缺登记 {token!r}")
        if not re.search(r"1\.18/1\.28.*0\.015.*0\.025.*0\.56/0\.60", ch03, re.S):
            fail.append(f"{lang}: ch03 缺 Fdn/Shimmer 参数登记（1.18/1.28、+0.015/+0.025、0.56/0.60）")
        for stale in STALE_CH03[lang]:
            if stale in ch03:
                fail.append(f"{lang}: ch03 旧句命中即红：{stale!r}")

        ch07 = read(root, f"docs/manual-latex/user-guide/{lang}/chapters/ch07-mixer-overview.tex")
        kind_lines = [line for line in ch07.splitlines() if r"\texttt{reverb\_kind}" in line and "&" in line]
        if len(kind_lines) != 1 or r"$0\ldots{}5$" not in kind_lines[0]:
            fail.append(f"{lang}: ch07 reverb_kind 表值域未改为 0..5")
        if not re.search(r"0 Room/1 Plate/2 Hall/3 Spring/4 Fdn/5 Shimmer", ch07):
            fail.append(f"{lang}: ch07 缺六档映射 0..5")
        if re.search(r"0 Room/1 Plate/2 Hall/3 Spring(?!\s*/\s*4 Fdn/5 Shimmer)", ch07):
            fail.append(f"{lang}: ch07 仍含旧四档映射")
        for token in REQUIRED:
            if token.replace("_", r"\_") not in ch07:
                fail.append(f"{lang}: ch07 缺登记 {token!r}")
        if r"\texttt{reverb\_kind} & --- & $0\ldots{}3$" in ch07:
            fail.append(f"{lang}: ch07 旧 0..3 表值仍在")

        mixing = read(root, f"docs/manual-latex/mixing/{lang}/chapters/05-space-effects.tex")
        mixing_kind = [line for line in mixing.splitlines() if r"\texttt{reverb\_kind}" in line and "&" in line]
        if len(mixing_kind) != 1 or "0–5" not in mixing_kind[0] or "4 Fdn" not in mixing_kind[0] or "5 Shimmer" not in mixing_kind[0]:
            fail.append(f"{lang}: mixing 05 reverb_kind 表未改六档 0–5")
        for token in REQUIRED + ["19201", "19200", "ceil(0.1 s"]:
            if token.replace("_", r"\_") not in mixing:
                fail.append(f"{lang}: mixing 05 缺登记 {token!r}")
        for stale in STALE_CH03[lang] + ["9600"]:
            if stale in mixing:
                fail.append(f"{lang}: mixing 05 旧句命中即红：{stale!r}")

    if fail:
        print("FAIL")
        for item in fail:
            print(" -", item)
        return 1
    print("PASS: reverb registration pinned across code, 05-mixer-effects and nine ch03/ch07/mixing-05 manuals "
          "(6 kinds, 0..5, predelay ceil(0.1*sr), duck/gate_s/shimmer, preset gate_s)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
