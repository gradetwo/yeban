#!/usr/bin/env python3
"""Gate: UI labels quoted in the manuals must be spelled like the `.po` strings.

Why this gate exists (T-FIX-2016386, from audit T-FIX-2016362 G3-G6):

The manuals quote menu items, buttons and readouts in typographic quotes. Nothing
tied those quotes back to `crates/yeban-app/translations/<locale>/LC_MESSAGES/
yeban-app.po`, so every existing gate stayed green while the German volume quoted
a Chinese msgid verbatim, the English volume wrote ``Freeze/Unfreeze Current
Track'' where the UI says "Freeze / unfreeze current track", and three volumes
kept `Congelar/Descongelar ...` without the spaces the UI prints. A wrong label
still compiles and still prints, so only a text-level check can see it.

What is scanned
---------------
Every `.tex` under `docs/manual-latex/<volume>/<language>/`, looking only at
typographic quotes: 「…」 (zh/ja/ko), „…“ (de), «…» (fr/es/pt-BR/ru) and ``…''
(en). Quotes longer than MAX_QUOTE_CHARS, empty quotes and quotes containing a
TeX macro are skipped: those are prose or field descriptions, never a label.

The scan is anchored to a UI context: the quote counts only when a UI word (menu,
button, dialog, label, entry, option ... per language) appears within
CONTEXT_CHARS of it. Without that anchor the corpus has thousands of quoted
phrases that have nothing to do with the interface, and a gate that red-flags
prose is a gate people switch off.

Two rules, both narrow on purpose (a fuzzier "looks similar" rule produced 179
findings, most of them prose quoting part of a label, and was dropped):

* R1 CJK residue: in any language except zh and ja, a quoted label containing CJK
  characters is an untranslated msgid. This is a defect, not a style choice.
* R2 case/space drift: a quote that equals an `.po` string for that language once
  case and whitespace are removed, but not exactly - i.e. the same words with
  wrong capitalisation or a missing space around `/`. This is the G6 family.

Everything else passes. A synonym substitution ("courante" for "actuelle",
"凍結" for "フリーズ") is NOT caught by either rule; `--fuzzy` lists those as
non-blocking hints for a reviewer instead of guessing.

Ratcheting
----------
`manual_ui_quote_allowlist.tsv` freezes the findings that already existed when
the gate landed: one row per `language<TAB>quote<TAB>reason`. A quote that is
neither correct nor allowlisted fails the gate and names file and line, so no new
drift can land. Rows that stop being needed (the label got fixed) fail the gate as stale
on a full-corpus scan - the list may only shrink, and a stale row must
be deleted in the same change that fixed the label.

Exit 0 = no new drift; 1 = a new finding, a stale allowlist row, a
missing .po file or manual directory, or a malformed allowlist row.
"""

from __future__ import annotations

import argparse
import difflib
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MANUAL = ROOT / "docs/manual-latex"
PO_ROOT = ROOT / "crates/yeban-app/translations"
ALLOWLIST = ROOT / "scripts/gates/manual_ui_quote_allowlist.tsv"

VOLUMES = ("user-guide", "instruments", "music-theory", "arrangement", "mixing")

# manual language -> locale directory; None means the msgid is the source string
LANGS: dict[str, str | None] = {
    "zh": None,
    "en": "en-US",
    "de": "de-DE",
    "es": "es-ES",
    "fr": "fr-FR",
    "ja": "ja-JP",
    "ko": "ko-KR",
    "pt-BR": "pt-BR",
    "ru": "ru-RU",
}

QUOTES = {
    "zh": ("「", "」"),
    "ja": ("「", "」"),
    "ko": ("「", "」"),
    "de": ("„", "“"),
    "fr": ("«", "»"),
    "es": ("«", "»"),
    "pt-BR": ("«", "»"),
    "ru": ("«", "»"),
    "en": ("``", "''"),
}

# UI words that mark a quote as a label citation rather than a prose quotation.
UI_WORDS = {
    "zh": r"菜单|按钮|面板|对话框|开关|标签|入口|选项|命令",
    "en": r"menu|button|dialog|label|switch|entry|option|command",
    "de": r"Menü|Schaltfl|Dialog|Beschriftung|Eintrag|Option|Knopf|Befehl",
    "es": r"menú|botón|diálogo|etiqueta|entrada|opción|comando",
    "fr": r"menu|bouton|dialogue|libellé|entrée|option|commande",
    "ja": r"メニュー|ボタン|ダイアログ|ラベル|項目|スイッチ|コマンド",
    "ko": r"메뉴|버튼|대화|레이블|항목|명령",
    "pt-BR": r"menu|botão|diálogo|rótulo|entrada|opção|comando",
    "ru": r"меню|кнопк|диалог|метк|пункт|переключател|команд",
}

CJK = re.compile(r"[\u3400-\u9fff]")
MAX_QUOTE_CHARS = 80
CONTEXT_CHARS = 80
FUZZY_MIN = 0.75
FUZZY_LIMIT = 40


def normalise(text: str) -> str:
    """Collapse whitespace and drop the padding fr/ru put inside «  »."""
    return re.sub(r"\s+", " ", text).strip()


def fold(text: str) -> str:
    """Case- and whitespace-insensitive form, used for the R2 drift rule."""
    return re.sub(r"\s+", "", text).casefold()


def po_strings(lang: str) -> set[str]:
    """msgid for zh, msgstr for the other eight manuals."""
    locale = LANGS[lang]
    if locale is None:
        locales = sorted(p.parent.parent.name for p in PO_ROOT.glob("*/LC_MESSAGES/yeban-app.po"))
        key = "msgid"
        if not locales:
            sys.exit("FAIL: no .po files under %s" % PO_ROOT)
    else:
        locales = [locale]
        key = "msgstr"
    out: set[str] = set()
    for name in locales:
        path = PO_ROOT / name / "LC_MESSAGES" / "yeban-app.po"
        if not path.exists():
            sys.exit("FAIL: missing .po file %s" % path)
        text = path.read_text(encoding="utf-8")
        for raw in re.findall(r'^%s "((?:[^"\\]|\\.)*)"' % key, text, re.MULTILINE):
            out.add(normalise(raw.replace('\\"', '"').replace("\\\\", "\\")))
    return out


def iter_quotes(text: str, lang: str):
    """Yield (offset, quoted text) for every typographic quote, across line breaks."""
    opener, closer = QUOTES[lang]
    cursor = 0
    while True:
        left = text.find(opener, cursor)
        if left < 0:
            return
        right = text.find(closer, left + len(opener))
        if right < 0:
            return
        yield left, text[left + len(opener):right]
        cursor = right + len(closer)


def load_allowlist() -> dict[tuple[str, str], str]:
    rows: dict[tuple[str, str], str] = {}
    if not ALLOWLIST.exists():
        return rows
    for lineno, line in enumerate(ALLOWLIST.read_text(encoding="utf-8").splitlines(), 1):
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        parts = line.split("\t")
        if len(parts) < 2 or not parts[0].strip() or not normalise(parts[1]):
            sys.exit("FAIL: malformed allowlist row %s:%d: %r" % (ALLOWLIST, lineno, line))
        rows[(parts[0], normalise(parts[1]))] = parts[2] if len(parts) > 2 else ""
    return rows


def write_allowlist(findings: dict[tuple[str, str], tuple[str, int, str]]) -> None:
    lines = [
        "# Frozen baseline for scripts/gates/check_manual_ui_quotes.py (T-FIX-2016386).",
        "#",
        "# Rows are 'language<TAB>quote<TAB>reason'. Everything here is a quoted label that",
        "# does not match its .po string today: pre-existing drift awaiting its own task, or",
        "# (rarely) prose the UI-word anchor mistook for a label. The gate fails on findings",
        "# that are neither fixed nor listed, so this file may only shrink - after a label is",
        "# fixed the gate fails on its stale row and the row must be deleted.",
        "",
    ]
    for (lang, quote), (_where, _line, kind) in sorted(findings.items()):
        lines.append("%s\t%s\tpre-existing:%s" % (lang, quote, kind))
    ALLOWLIST.write_text("\n".join(lines) + "\n", encoding="utf-8")


def main() -> int:
    parser = argparse.ArgumentParser(description="Manual UI label vs .po gate")
    parser.add_argument("--root", default=str(MANUAL), help="docs/manual-latex root")
    parser.add_argument("--update-allowlist", action="store_true",
                        help="rewrite the frozen allowlist from the current findings")
    parser.add_argument("--fuzzy", action="store_true",
                        help="also list near-miss labels (synonym drift) as hints, never failing")
    args = parser.parse_args()
    manual = Path(args.root)
    full = manual.resolve() == MANUAL.resolve()

    known = {lang: po_strings(lang) for lang in LANGS}
    folded = {lang: {fold(s): s for s in known[lang]} for lang in LANGS}
    allow = load_allowlist()

    findings: dict[tuple[str, str], tuple[str, int, str]] = {}
    used: set[tuple[str, str]] = set()
    hints: list[tuple[str, str, str, int, str, float]] = []
    scanned = skipped = checked = 0
    missing_dirs: list[Path] = []

    for volume in VOLUMES:
        for lang in LANGS:
            lang_dir = manual / volume / lang
            if not lang_dir.is_dir():
                missing_dirs.append(lang_dir)
                continue
            ui_word = re.compile(UI_WORDS[lang])
            for tex in sorted(lang_dir.rglob("*.tex")):
                scanned += 1
                text = tex.read_text(encoding="utf-8")
                try:
                    rel = str(tex.relative_to(ROOT))
                except ValueError:  # --root pointed outside the repo (tests)
                    rel = str(tex)
                for offset, raw in iter_quotes(text, lang):
                    quote = normalise(raw)
                    checked += 1
                    if not quote or len(quote) > MAX_QUOTE_CHARS or "\\" in quote:
                        skipped += 1
                        continue
                    window = re.sub(r"\s+", " ", text[max(0, offset - CONTEXT_CHARS):offset + len(raw) + CONTEXT_CHARS])
                    if not ui_word.search(window):
                        continue
                    if quote in known[lang]:
                        continue
                    line = text.count("\n", 0, offset) + 1
                    key = (lang, quote)
                    if lang not in ("zh", "ja") and CJK.search(quote):
                        findings.setdefault(key, (rel, line, "cjk-residue"))
                        used.add(key)
                    elif fold(quote) in folded[lang]:
                        findings.setdefault(key, (rel, line, "case-space-drift"))
                        used.add(key)
                    elif args.fuzzy:
                        best, target = max(
                            ((difflib.SequenceMatcher(None, quote, s).ratio(), s) for s in known[lang]),
                            default=(0.0, ""),
                        )
                        if best >= FUZZY_MIN:
                            hints.append((lang, quote, rel, line, target, best))

    if scanned == 0 or checked == 0:
        print("FAIL: scanned %d .tex and %d quotes under %s - a zero scan is never a pass"
              % (scanned, checked, manual))
        return 1

    if full and missing_dirs:
        for missing in missing_dirs:
            print("FAIL: missing manual directory %s" % missing)
        return 1

    if args.update_allowlist:
        write_allowlist(findings)

    new = {k: v for k, v in findings.items() if k not in allow}
    stale = sorted(k for k in allow if k not in used)

    print("scanned %d .tex files, %d quotes (%d skipped as prose/macro); %d label findings "
          "in UI context; %d allowlisted; %d new"
          % (scanned, checked, skipped, len(findings), len(findings) - len(new), len(new)))

    for (lang, quote), (where, line, kind) in sorted(new.items(), key=lambda kv: (kv[1][0], kv[1][1])):
        if kind == "cjk-residue":
            why = "contains Chinese characters - looks like an untranslated msgid"
        else:
            why = "same words as a .po string but different case/whitespace: %r" % folded[lang].get(fold(quote), "")
        print("[fail] %s:%d %s label %r %s" % (where, line, lang, quote, why))

    for lang, quote in stale:
        print("[%s] allowlist row is stale (no longer found or now matches .po): %s %r; delete it"
              % ("fail" if full else "warn", lang, quote))

    for lang, quote, where, line, target, score in hints[:FUZZY_LIMIT]:
        print("[hint] %s:%d %s label %r ~ %.2f of %r (synonym drift? reviewer decides)"
              % (where, line, lang, quote, score, target))

    if new:
        print("FAIL: %d new label finding(s). Fix the label to match the .po msgstr, or add an "
              "allowlist row with a reason if it is prose." % len(new))
        return 1
    if stale and full:
        print("FAIL: %d stale allowlist row(s). Delete them - the baseline may only shrink."
              % len(stale))
        return 1
    print("PASS: every quoted UI label matches the .po files or the frozen baseline")
    return 0


if __name__ == "__main__":
    sys.exit(main())
