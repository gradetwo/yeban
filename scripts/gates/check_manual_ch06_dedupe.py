#!/usr/bin/env python3
# 入口（T-FIX-2019670 登记）：CI：已接线——.github/workflows/ci.yml checks 的「文档契约」步（T-FIX-2019670）。本机 rc=0。
"""T-FIX-2017720 regression: ch06 write-mode table/paragraph dedupe.

Fails on the pre-fix tree (write-mode table present in all nine guides,
duplicated ko curve paragraphs, fr mixing English table cells / overover).
"""
import argparse
import re
from pathlib import Path

LANGS = ["zh", "en", "de", "es", "fr", "ja", "ko", "pt-BR", "ru"]
FAILS = []


def fail(msg):
    FAILS.append(msg)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default="docs/manual-latex")
    args = ap.parse_args()
    root = Path(args.root)
    ug = root / "user-guide"

    for lang in LANGS:
        p = ug / lang / "chapters/ch06-automation-modulation.tex"
        text = p.read_text(encoding="utf-8")
        if "tab:ch06-write-modes" in text:
            fail(f"{lang}: redundant write-mode table still present")
        title = {
            "zh": "模型四种", "en": "four model modes", "de": "vier Modellmodi",
            "es": "cuatro modos del modelo", "fr": "quatre modes du modèle",
            "ja": "モデルは4モード", "ko": "모델 네 모드", "pt-BR": "quatro modos do modelo",
            "ru": "четыре режима модели",
        }[lang]
        if title not in text:
            fail(f"{lang}: heading still lacks the model-four/UI-two qualifier")

    ko = (ug / "ko/chapters/ch06-automation-modulation.tex").read_text(encoding="utf-8")
    for prefix in ["레인의 곡선은 정점을 시간 순으로 담습니다.", "쓸 수 있는 이름:"]:
        if ko.count(prefix) != 1:
            fail(f"ko: duplicate paragraph prefix count {ko.count(prefix)} for {prefix!r}")

    fr = (root / "mixing/fr/chapters/08-automation.tex").read_text(encoding="utf-8")
    for needle in ["overoverover", "do not record", "write whenever the parameter changes"]:
        if needle in fr:
            fail(f"fr mixing: residual {needle!r}")
    if "La tête de voie a un bouton commutateur de lecture" in fr:
        fail("fr mixing: short duplicate read-switch paragraph still present")
    if fr.count("Chaque tête de voie a un bouton commutateur de lecture") != 1:
        fail("fr mixing: full read-switch paragraph not exactly once")

    if FAILS:
        print("FAIL")
        for x in FAILS:
            print(" -", x)
        return 1
    print("PASS: nine ch06 tables removed, headings aligned, ko/fr duplicates clean")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
