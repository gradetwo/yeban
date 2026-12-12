#!/usr/bin/env python3
"""ch04 变调段落：九语必须同时写清「半音」与「八度」两路键位 + 组夹紧语义。

背景（T-FIX-2016466 / 裁决 3535，源审计 T-AUDIT-20261211-023 F-01）：`cli.rs`
把变调注册成两路——裸 `↑`/`↓` 走 `NudgeStep::Semitone`，`Shift+↑`/`Shift+↓`
走 `NudgeStep::Octave`，越界时 `clamp_pitch_delta` 整组夹紧、相对形状不变。
de/es/ja 三语的「常用操作」条目只写了 Shift 八度一路，用户按裸 ↑ 得到与文档
不符的结果，且文档根本没提那个键存在。本判据零编译、只读 `.tex`：逐语取
「变调」那一条，断言半音词、八度词、夹紧/形状词都在。

红 → 绿：在 00b25fd2b 基线上 de/es/ja 三条因缺半音词与夹紧词判红；改后九语
全绿。任何语言将来把两路改成一路、或删掉夹紧语义，都会在这里立刻变红。
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

LANGS = ["zh", "en", "de", "es", "fr", "ja", "ko", "pt-BR", "ru"]

# 「变调」条目在各语里的开头词。
ENTRY_MARKERS = [
    r"移调",
    r"Transpose",
    r"Transponieren",
    r"Transponer",
    r"Transposition",
    r"移調",
    r"조옮김",
    r"Transposição",
    r"Транспонирование",
]

# 半音一路。
SEMITONE_WORDS = [
    "半音",
    "semitono",
    "semitom",
    "semitone",
    "Halbton",
    "demi-ton",
    "полутон",
    "반음",
]

# 八度一路。
OCTAVE_WORDS = [
    "八度",
    "octave",
    "Oktave",
    "octava",
    "オクターブ",
    "옥타브",
    "oitava",
    "октав",
]

# 组夹紧 / 相对形状不变。
CLAMP_WORDS = [
    "形状",
    "shape",
    "Form",
    "forma",
    "forme",
    "形",
    "모양",
    "форм",
]

ENTRY_RE = re.compile("|".join(ENTRY_MARKERS))
# 一条条目在 `itemize` 里以 `\item` 开始、以下一个 `\item` 或 `\end{itemize}` 结束。
ENTRY_END_RE = re.compile(r"\\item|\\end\{itemize\}")


def entry_text(tex: str) -> str | None:
    """取「变调」那一整条（从标记词所在行起，到下一个 `\\item`/`\\end{itemize}`）。"""
    m = ENTRY_RE.search(tex)
    if not m:
        return None
    rest = tex[m.start():]
    end = ENTRY_END_RE.search(rest)
    return rest[: end.start()] if end else rest[:600]


def check(root: Path) -> list[str]:
    failures: list[str] = []
    for lang in LANGS:
        path = root / "docs/manual-latex/user-guide" / lang / "chapters" / "ch04-piano-roll.tex"
        if not path.is_file():
            failures.append(f"{lang}: 缺文件 {path}")
            continue
        tex = path.read_text(encoding="utf-8")
        entry = entry_text(tex)
        if entry is None:
            failures.append(f"{lang}: ch04 里找不到「变调」条目（标记词一个都没命中）")
            continue
        missing = []
        if not any(w in entry for w in SEMITONE_WORDS):
            missing.append("半音一路")
        if not any(w in entry for w in OCTAVE_WORDS):
            missing.append("八度一路")
        if not any(w in entry for w in CLAMP_WORDS):
            missing.append("组夹紧/相对形状")
        if missing:
            first = entry.strip().splitlines()[0][:90]
            failures.append(f"{lang}: 变调条目缺 {'、'.join(missing)} —— 「{first}…」")
    return failures


def main(argv: list[str]) -> int:
    root = Path(argv[1]) if len(argv) > 1 else Path(__file__).resolve().parents[2]
    failures = check(root)
    if failures:
        for f in failures:
            print(f"[fail] {f}")
        print(f"FAIL: ch04 变调条目 {len(failures)} 语不合规（须同时写清半音 + 八度 + 组夹紧）")
        return 1
    print(f"ch04-transpose-keys: ok（{len(LANGS)} 语均写清半音 + 八度 + 组夹紧）")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
