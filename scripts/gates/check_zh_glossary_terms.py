#!/usr/bin/env python3
"""zh 手册术语译法统一守卫（T-FIX-2019722，审计 R1711-2 G1/G2）。

审计 R1711-2 实测 zh 术语表与正文三处译名分叉、TUI/CLI 词条无中文名、
资产池英文键 asset pool / media pool 两形并存。本守卫把统一后的口径钉死，
任一变体回潮即响亮失败并点名文件:行号：

1. 规范名（术语表词头必须在场）：歌词时间轴 / 打点录音 / 拍号映射 /
   资产池（asset pool）/ 终端界面（TUI）/ 命令行接口（CLI）。
2. 禁用变体（zh 手册全树 .tex/.tsv 零出现）：歌词时间线、
   ``Lyrics timeline``（英文大小写统一为小写 lyrics timeline）、
   拍号变化、``media pool``、``punch in/out``（统一 punch-in / punch-out）。
   打点入 / 打点出是打点录音定义内的两个点名，不是竞争词头 ——
   正文散文可用，但不许再作术语表词头（词头解析单独核）。
3. 资产池英文键跨语闭合：九语 glossary.tex 一律不许出现 ``media pool``
   （en 曾有 asset pool / media pool 两条同概念词条，ja/ko 键为后者；
   de/fr/pt-BR 只有本地语词头、无英文键，不在本条射程）。

用法:
    python3 scripts/gates/check_zh_glossary_terms.py [--self-test]
"""

from __future__ import annotations

import argparse
import re
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
ZH_DIR = "docs/manual-latex/user-guide/zh"
LANGS = ("zh", "en", "de", "es", "fr", "ja", "ko", "pt-BR", "ru")

#: zh 术语表必须在场的规范词头（词头原文，含英文键）。
REQUIRED_HEADWORDS = (
    "歌词时间轴（lyrics timeline）",
    "打点录音（punch-in / punch-out）",
    "拍号映射（time signature map）",
    "资产池（asset pool）",
    "终端界面（TUI）",
    "命令行接口（CLI）",
)

#: zh 手册全树禁用变体 -> 规范形（报错时给出应改成的名字）。
FORBIDDEN_ZH = {
    "歌词时间线": "歌词时间轴",
    "Lyrics timeline": "lyrics timeline",
    "拍号变化": "拍号映射",
    "media pool": "asset pool",
    "punch in/out": "punch-in / punch-out",
}

HEADWORD_RE = re.compile(r"\\item\[([^\]]*)\]")


def headwords(text: str) -> list[str]:
    return HEADWORD_RE.findall(text)


def check(root: Path) -> list[str]:
    """Return failure lines; empty means the tree conforms."""
    failures: list[str] = []
    zh = root / ZH_DIR
    glossary = zh / "glossary.tex"
    if not glossary.is_file():
        return [f"{ZH_DIR}/glossary.tex: missing (guard scan surface gone)"]
    heads = headwords(glossary.read_text(encoding="utf-8"))
    for required in REQUIRED_HEADWORDS:
        if required not in heads:
            failures.append(
                f"{ZH_DIR}/glossary.tex: required headword missing: {required}"
            )
    punch = [h for h in heads if h.startswith("打点")]
    if punch != ["打点录音（punch-in / punch-out）"]:
        failures.append(
            f"{ZH_DIR}/glossary.tex: punch headwords must be exactly "
            f"[打点录音（punch-in / punch-out）], found {punch}"
        )
    for path in sorted(zh.rglob("*")):
        if path.suffix not in (".tex", ".tsv") or not path.is_file():
            continue
        rel = path.relative_to(root).as_posix()
        for lineno, line in enumerate(
            path.read_text(encoding="utf-8").splitlines(), 1
        ):
            for variant, canonical in FORBIDDEN_ZH.items():
                if variant in line:
                    failures.append(
                        f"{rel}:{lineno}: forbidden variant {variant!r}, "
                        f"use {canonical!r}"
                    )
    for lang in LANGS:
        path = root / f"docs/manual-latex/user-guide/{lang}/glossary.tex"
        if not path.is_file():
            failures.append(f"{path.relative_to(root).as_posix()}: missing")
            continue
        for lineno, line in enumerate(
            path.read_text(encoding="utf-8").splitlines(), 1
        ):
            if "media pool" in line:
                failures.append(
                    f"{path.relative_to(root).as_posix()}:{lineno}: "
                    "forbidden English key 'media pool', use 'asset pool'"
                )
    return failures


def _write_tree(root: Path, zh_glossary: str, zh_body: str, en_glossary: str) -> None:
    zh = root / ZH_DIR
    (zh / "chapters").mkdir(parents=True)
    (zh / "glossary.tex").write_text(zh_glossary, encoding="utf-8")
    (zh / "chapters" / "ch01.tex").write_text(zh_body, encoding="utf-8")
    for lang in LANGS:
        path = root / f"docs/manual-latex/user-guide/{lang}/glossary.tex"
        path.parent.mkdir(parents=True, exist_ok=True)
        if lang == "zh":
            continue
        path.write_text(en_glossary if lang == "en" else "\\item[x] y\n",
                        encoding="utf-8")


def self_test() -> int:
    good_glossary = "".join(f"  \\item[{h}] 定义。\n" for h in REQUIRED_HEADWORDS)
    cases = [
        ("clean tree passes", good_glossary, "歌词时间轴与拍号映射。\n",
         "\\item[asset pool] x\n", True),
        ("variant in body caught", good_glossary, "歌词时间线。\n",
         "\\item[asset pool] x\n", False),
        ("capitalised English caught", good_glossary, "Lyrics timeline。\n",
         "\\item[asset pool] x\n", False),
        ("missing headword caught",
         good_glossary.replace("终端界面（TUI）", "TUI"), "正文。\n",
         "\\item[asset pool] x\n", False),
        ("second punch headword caught",
         good_glossary + "  \\item[打点入 / 打点出（punch-in / punch-out）] x。\n",
         "正文。\n", "\\item[asset pool] x\n", False),
        ("media pool in en glossary caught", good_glossary, "正文。\n",
         "\\item[media pool] x\n", False),
    ]
    bad = 0
    for name, glossary, body, en, should_pass in cases:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _write_tree(root, glossary, body, en)
            failures = check(root)
            ok = (not failures) == should_pass
            print(f"self-test {name}: {'ok' if ok else 'FAIL ' + str(failures)}")
            bad += 0 if ok else 1
    return 1 if bad else 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        return self_test()
    failures = check(REPO)
    if failures:
        print("zh glossary term guard FAILED:")
        for failure in failures:
            print(f"  {failure}")
        return 1
    print("zh glossary term guard ok: canonical names only, no variants")
    return 0


if __name__ == "__main__":
    sys.exit(main())
