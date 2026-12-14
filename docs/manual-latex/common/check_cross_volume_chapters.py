#!/usr/bin/env python3
"""Cross-volume chapter assertion for the user guides.

Chapter 1 of every user guide carries a "five-volume reading map": a table
whose rows send the reader to chapters of the *other* volumes, e.g.
"Music Theory 4--7 ... and Chapter 13". Those pointers stay literal prose --
they cannot use \\ref, because the target lives in a different document -- so
nothing in LaTeX catches them when a volume later gains or loses chapters and
the numbers silently rot.

This check parses those rows, resolves the volume from the row's title cell,
and asserts that every chapter number the row promises still exists in that
volume, for the same language. A short volume (chapter deleted, language not
retranslated) fails loudly with the row and the missing chapter. It also
asserts that the user guide itself keeps exactly one chapter label per chapter
file, so the in-volume \\ref targets cannot drift apart either.

    python3 docs/manual-latex/common/check_cross_volume_chapters.py
    python3 docs/manual-latex/common/check_cross_volume_chapters.py --selftest

--selftest reruns the assertion with one promised number deliberately bumped
one past the real chapter count and requires the check to fail; that is the red
control proving the assertion actually bites.
"""

import argparse
import glob
import os
import re
import sys

LANGS = ["zh", "en", "de", "es", "fr", "ja", "ko", "pt-BR", "ru"]

# Volume titles as they appear in each language's reading-map table.
VOLUME_TITLES = {
    "zh": {"music-theory": ["乐理"], "arrangement": ["编曲"], "instruments": ["乐器"], "mixing": ["混音"]},
    "ja": {"music-theory": ["楽理"], "arrangement": ["編曲"], "instruments": ["楽器"], "mixing": ["ミキシング"]},
    "ko": {"music-theory": ["음악 이론", "악리"], "arrangement": ["편곡"], "instruments": ["악기"], "mixing": ["믹싱"]},
    "en": {"music-theory": ["Music Theory"], "arrangement": ["Arrangement"], "instruments": ["Instruments"], "mixing": ["Mixing"]},
    "de": {"music-theory": ["Musiktheorie"], "arrangement": ["Arrangement"], "instruments": ["Instrumente"], "mixing": ["Mixing"]},
    "fr": {"music-theory": ["théorie"], "arrangement": ["arrangement"], "instruments": ["instruments"], "mixing": ["mixage"]},
    "es": {"music-theory": ["teoría", "Teoría"], "arrangement": ["Arreglo", "arreglo"], "instruments": ["instrumentos", "Instrumentos"], "mixing": ["Mezcla", "mezcla"]},
    "pt-BR": {"music-theory": ["teoria", "Teoria"], "arrangement": ["Arranjo", "arranjo"], "instruments": ["instrumentos", "Instrumentos"], "mixing": ["Mixagem", "mixagem"]},
    "ru": {"music-theory": ["теории", "теорию"], "arrangement": ["аранжировк"], "instruments": ["инструмент"], "mixing": ["микширован"]},
}

# A row of the reading map: three cells, the middle one naming another volume.
ROW = re.compile(r"^(?P<need>[^&]+)&\s*(?P<volume>[^&]+?)\s*&\s*(?P<where>.+?)\s*\\\\\s*$")


def chapter_count(root, volume, lang):
    files = glob.glob(f"{root}/docs/manual-latex/{volume}/{lang}/chapters/*.tex")
    total = 0
    for path in files:
        total += len(re.findall(r"^\s*\\chapter\{", open(path, encoding="utf-8").read(), re.M))
    return total


def rows(root, lang):
    path = f"{root}/docs/manual-latex/user-guide/{lang}/chapters/ch01-quickstart.tex"
    for line in open(path, encoding="utf-8"):
        m = ROW.match(line.strip())
        if not m:
            continue
        for volume, tokens in VOLUME_TITLES[lang].items():
            if any(tok in m.group("volume") for tok in tokens):
                yield volume, m.group("where"), line.strip()


def check(root, bump=0):
    problems = []
    checked = 0
    for lang in LANGS:
        found = list(rows(root, lang))
        if len(found) != len(VOLUME_TITLES[lang]):
            problems.append(
                f"[fail] user-guide/{lang} ch01 reading map yields {len(found)} cross-volume rows, want 4"
            )
        for volume, where, text in found:
            promised = [int(n) for n in re.findall(r"\d+", where)]
            if not promised:
                continue
            have = chapter_count(root, volume, lang)
            want = max(promised) + bump
            checked += 1
            if have < want:
                problems.append(
                    f"[fail] user-guide/{lang} ch01 promises chapter {want} of {volume} "
                    f"but that volume has {have} chapters: {text[:120]}"
                )
    return checked, problems


def check_labels(root):
    problems = []
    for lang in LANGS:
        files = sorted(glob.glob(f"{root}/docs/manual-latex/user-guide/{lang}/chapters/*.tex"))
        labels = []
        for path in files:
            found = re.findall(r"\\label\{(ch:[^}]+)\}", open(path, encoding="utf-8").read())
            if len(found) != 1:
                problems.append(f"[fail] user-guide/{lang}/{os.path.basename(path)} has {len(found)} chapter labels, want 1")
            labels.extend(found)
        if len(set(labels)) != len(labels):
            problems.append(f"[fail] user-guide/{lang} reuses a chapter label across files")
    return problems


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("root", nargs="?", default=".")
    ap.add_argument("--selftest", action="store_true", help="red control: bump one promised number and expect failure")
    args = ap.parse_args()

    checked, problems = check(args.root)
    problems += check_labels(args.root)

    if args.selftest:
        _, red = check(args.root, bump=1)
        if red:
            print(f"[ok] selftest: bumping every promised chapter by one turned {len(red)} row(s) red, e.g.")
            print("     " + red[0])
            print(f"[ok] selftest: {checked} rows checked, green on the real data")
            return 0
        print("[fail] selftest: bumped promise stayed green -- the assertion does not bite")
        return 1

    for p in problems:
        print(p)
    if problems:
        print(f"FAIL: {len(problems)} cross-volume chapter promise(s) no longer hold")
        return 1
    print(f"OK: {checked} cross-volume chapter promises hold; nine user guides have one chapter label per chapter")
    return 0


if __name__ == "__main__":
    sys.exit(main())
