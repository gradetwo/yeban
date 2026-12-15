#!/usr/bin/env python3
# 入口（T-FIX-2019670 登记）：CI：已接线——.github/workflows/ci.yml checks 的「文档契约」步（T-FIX-2019670）。本机 rc=0。
"""T-FIX-2017780: nine-language ch03 fade/crossfade registration.

Fails on the pre-fix tree: equal-power curve, explicit gate, inspector ±120
tick step and containment hard-cut notice are absent.
"""
import argparse
from pathlib import Path

LANGS = ["zh", "en", "de", "es", "fr", "ja", "ko", "pt-BR", "ru"]
EQUAL = {
    "zh": "等功率", "en": "equal-power", "de": "gleichleistungs",
    "es": "potencia igual", "fr": "puissance égale", "ja": "等パワー",
    "ko": "등전력", "pt-BR": "potência igual", "ru": "равной мощности",
}
GATE = {
    "zh": "显式门控", "en": "explicitly gated", "de": "gegatet",
    "es": "compuerta explícita", "fr": "porte explicite", "ja": "明示ゲート",
    "ko": "명시 게이트", "pt-BR": "portão explícito", "ru": "явный порог",
}
NOTICE = {
    "zh": "硬切」提示", "en": "hard-cut notice", "de": "Hinweis auf den harten Schnitt",
    "es": "avisa del corte seco", "fr": "avis de coupure nette", "ja": "ハードカットの通知",
    "ko": "하드 컷 알림", "pt-BR": "avisa sobre o corte seco", "ru": "уведомление о жёстком срезе",
}
# T-FIX-2019924 (audit R1805-2 F2/F3/F4): TUI clipedit fade registration,
# drag-handle registration, split-vs-trim fade shortening distinction.
TUI_FADE = "clipedit fade in|out"
DRAG = {
    "zh": "淡值拖柄", "en": "fade handles", "de": "Fade-Griffe",
    "es": "tiradores de fundido", "fr": "poignées de fondu",
    "ja": "フェードハンドル", "ko": "페이드 핸들",
    "pt-BR": "alças de fade", "ru": "Ручки фейда",
}
SPLIT_EXAMPLE = "800"
FAIL=[]
def main():
    ap=argparse.ArgumentParser(); ap.add_argument("--root", default="docs/manual-latex"); a=ap.parse_args()
    root=Path(a.root)/"user-guide"
    for lang in LANGS:
        p=root/lang/"chapters/ch03-tracks-clips.tex"
        t=p.read_text(encoding="utf-8")
        for label,needle in [("equal-power",EQUAL[lang]),("explicit gate",GATE[lang]),
                             ("hard-cut notice",NOTICE[lang])]:
            if needle not in t: FAIL.append(f"{lang}: missing {label} ({needle})")
        if "120" not in t or "tick" not in t.lower():
            FAIL.append(f"{lang}: missing ±120 tick step")
        if TUI_FADE not in t:
            FAIL.append(f"{lang}: missing TUI clipedit fade registration")
        if DRAG[lang] not in t:
            FAIL.append(f"{lang}: missing fade drag handle ({DRAG[lang]})")
        if SPLIT_EXAMPLE not in t:
            FAIL.append(f"{lang}: missing split fade example (800 tick)")
    if FAIL:
        print("FAIL")
        for f in FAIL: print(" -",f)
        return 1
    print("PASS: nine ch03 guides register equal-power, explicit gate, ±120 tick, hard-cut notice, TUI clipedit fade, drag handle and split example")
    return 0
if __name__=="__main__": raise SystemExit(main())
