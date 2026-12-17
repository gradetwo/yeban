#!/usr/bin/env python3
"""Quality and consistency gate for the five-volume Yeban LaTeX manuals.

Checks:
1. Glossary zh/en line count parity (hard gate).
2. Screenshot placeholder vs real image asset counts (reported loudly;
   blocking only when --strict-screenshots is passed after real figures land
   under ISS-MWZOOCKV-60321E).
3. HELP-MAP.tsv presence and anchor counts per volume (reported loudly;
   blocking only when --strict-help-map is passed after main integration).
4. Optional external URL reachability check via scripts/gates/check_manual_links.py.
5. User-guide chapter epigraph coverage: every zh/en chapter has exactly one
   \\classquote, and the citation ledger has a row for that chapter whose
   Chinese quote matches the rendered zh/en call.
6. Screenshot reference completeness (T-FIX-2006656, audit 128 O-01): per
   user-guide chapter, the expected figure set is the union of the names
   registered for that chapter in screenshot-list.md and the names actually
   referenced by any of the nine languages; every language that has the
   chapter must reference every expected figure whose file exists in
   figures/ (a missing reference fails loudly, naming language, chapter and
   figure). A figure file that exists but is referenced by no language
   fails loudly as an orphan. A referenced figure whose file is missing is
   reported separately under the existing unreachable-placeholder caliber
   (build-time MISSING SCREENSHOT warning) and never counted as a missing
   reference.
7. User-guide help-topic counts (裁决 3640, audit 035): per chapter, the
   pinned topic count (reviewed against the chapter's subsections), the
   root HELP-MAP rows, every language's chapter-end help-table rows and
   every localized HELP-MAP's rows must all agree, so a topic dropped from
   every table at once still fails instead of passing table-vs-table checks.

7. Cross-language parameter-set consistency (T-FIX-2016927, audit 176 F-09):
   for each chapter in PARAMETER_SET_CHAPTERS, the set of \\texttt{...}
   names must be identical across all nine languages; a missing chapter
   file or a chapter yielding no names fails loudly, and any divergence
   fails listing each language's missing names.
8. Factory-template registration (T-FIX-2019716, audit R1734-3 F2): every
   template in assets/templates/manifest.json (name_i18n) must be named in
   each language's user-guide ch02, so the manual cannot under-report the
   bundled templates again; a missing chapter or manifest fails loudly.
9. MCP tools/list pagination registration (T-FIX-2019733, audit R1741-2 F1):
   each language's user-guide ch10 must carry one paragraph naming
   nextCursor, pageSize, total and the tools-list: cursor form, with the
   standalone page-size number equal to TOOLS_LIST_PAGE_SIZE in tools.rs,
   so a script reading only the first page cannot silently under-count.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

VOLUMES = ("user-guide", "instruments", "music-theory", "arrangement", "mixing")
LANGUAGES = ("zh", "en", "fr", "de", "es", "ja", "ko", "pt-BR", "ru")

#: 仓库根（本脚本住在 `scripts/gates/` 下），工具索引校验据此回到 `crates/` 读注册表。
REPO = Path(__file__).resolve().parents[2]

#: `crates/yeban-mcp/src/tools.rs` 的 `TOOLS` 数组里 `name: "yeban_*"` 的登记形态。
TOOL_NAME_RE = re.compile(r'name: "([a-z0-9_]+)"')
IMG_EXTS = {".png", ".jpg", ".jpeg", ".svg", ".pdf"}
CLASSQUOTE_RE = re.compile(r"\\classquote\{([^{}]*)\}\{([^{}]*)\}\{([^{}]*)\}(?:\[([^\]]*)\])?")
SCREENSHOT_RE = re.compile(r"\\screenshot\{([^{}]+)\}")
SCREENSHOT_LIST_ROW_RE = re.compile(r"^\|\s*(ch\d+-[a-z0-9-]+)\s*\|\s*`([^`]+)`\s*\|")


def count_screenshots(root: Path) -> tuple[int, int]:
    placeholders = 0
    for vol in VOLUMES:
        for lang in ("zh", "en"):
            ch_dir = root / vol / lang / "chapters"
            if not ch_dir.is_dir():
                continue
            for tex in ch_dir.glob("*.tex"):
                if tex.name == "ch01-sample.tex":
                    continue
                placeholders += len(re.findall(r"\\screenshot\{", tex.read_text(encoding="utf-8")))
    real_imgs = sum(
        1
        for p in root.rglob("*")
        if p.is_file() and p.suffix.lower() in IMG_EXTS and p.name != "main.pdf"
    )
    return placeholders, real_imgs


def parse_screenshot_list(path: Path) -> dict[str, set[str]]:
    """Parse screenshot-list.md into {chapter stem: {figure names}}."""
    registered: dict[str, set[str]] = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        m = SCREENSHOT_LIST_ROW_RE.match(line)
        if m:
            registered.setdefault(m.group(1), set()).add(m.group(2))
    return registered


def check_screenshot_reference_completeness(root: Path) -> list[str]:
    """Reference-completeness guard for user-guide screenshots (audit 128 O-01).

    Expected figure set per chapter = names registered for that chapter in
    screenshot-list.md UNION names actually referenced by any of the nine
    languages, restricted to figures whose file exists in figures/ (a
    figure with no file cannot be rendered by referencing it; its absence
    is reported separately under the unreachable-placeholder caliber, never
    as a missing reference). Returns failure strings; unreachable/stale
    findings are printed loudly but do not fail this check.
    """
    failures: list[str] = []
    ug = root / "user-guide"
    registry_path = ug / "screenshot-list.md"
    if not registry_path.is_file():
        return [f"Missing screenshot registry: {registry_path}"]
    registered = parse_screenshot_list(registry_path)

    figures_dir = ug / "figures"
    on_disk: set[str] = set()
    if figures_dir.is_dir():
        on_disk = {
            p.stem
            for p in figures_dir.iterdir()
            if p.is_file() and p.suffix.lower() in IMG_EXTS
        }

    referenced: dict[str, dict[str, set[str]]] = {}
    chapters: set[str] = set()
    for lang in LANGUAGES:
        ch_dir = ug / lang / "chapters"
        if not ch_dir.is_dir():
            continue
        for tex in sorted(ch_dir.glob("ch*.tex")):
            if tex.name == "ch01-sample.tex":
                continue
            chapters.add(tex.stem)
            referenced.setdefault(tex.stem, {})[lang] = set(
                SCREENSHOT_RE.findall(tex.read_text(encoding="utf-8"))
            )

    expected: dict[str, set[str]] = {}
    for ch in chapters | set(registered):
        names = registered.get(ch, set()) | set().union(
            *[referenced.get(ch, {}).get(lang, set()) for lang in LANGUAGES]
        )
        expected[ch] = {n for n in names if n in on_disk}

    missing_refs = 0
    for ch in sorted(chapters):
        for lang in LANGUAGES:
            have = referenced.get(ch, {}).get(lang)
            if have is None:
                continue  # language has no such chapter file; a missing
                # chapter is a build BLOCKED, not this guard's business.
            for name in sorted(expected[ch] - have):
                sources = []
                if name in registered.get(ch, set()):
                    sources.append("registered in screenshot-list.md")
                by = sorted(
                    l for l in LANGUAGES if name in referenced.get(ch, {}).get(l, set())
                )
                if by:
                    sources.append("referenced by " + ", ".join(by))
                failures.append(
                    f"user-guide/{lang}/chapters/{ch}.tex: missing screenshot "
                    f"reference '{name}' (chapter {ch}; "
                    f"expected from {'; '.join(sources)})"
                )
                missing_refs += 1

    all_referenced: set[str] = set()
    for per_lang in referenced.values():
        for names in per_lang.values():
            all_referenced |= names

    orphan = sorted(on_disk - all_referenced)
    for name in orphan:
        failures.append(
            f"user-guide/figures/{name}: figure file exists but is not "
            f"referenced by any language chapter"
        )

    # Referenced but file missing: existing unreachable-placeholder caliber.
    # Loud, separate, and never a missing-reference failure.
    unreachable: dict[str, tuple[list[str], list[str]]] = {}
    for name in sorted(all_referenced - on_disk):
        chs = sorted(
            ch
            for ch in referenced
            if any(name in referenced[ch].get(lang, set()) for lang in LANGUAGES)
        )
        langs = sorted(
            {lang for ch in chs for lang in referenced[ch] if name in referenced[ch][lang]}
        )
        unreachable[name] = (chs, langs)
    for name, (chs, langs) in sorted(unreachable.items()):
        print(
            f"[screenshots] unreachable: '{name}' referenced in "
            f"{', '.join(chs)} by {', '.join(langs)} but figures/{name} "
            f"is missing (placeholder at build)"
        )

    # Registry drift: registered names that can never be satisfied.
    for ch in sorted(set(registered) - chapters):
        for name in sorted(registered[ch]):
            print(
                f"[screenshots] stale registry: '{name}' registered under "
                f"{ch} but no {ch} chapter exists in any language"
            )
    for ch in sorted(chapters):
        for name in sorted(registered.get(ch, set()) - all_referenced - on_disk):
            print(
                f"[screenshots] stale registry: '{name}' registered under "
                f"{ch} but neither referenced by any language nor present "
                f"in figures/"
            )

    print(
        f"[screenshots] reference-completeness: chapters={len(chapters)}, "
        f"expected_figures={sum(len(v) for v in expected.values())}, "
        f"missing_refs={missing_refs}, orphan_files={len(orphan)}, "
        f"unreachable={len(unreachable)}"
    )
    return failures


def check_user_guide_epigraphs(root: Path) -> list[str]:
    """Pin the user-guide epigraph block against the citation ledger."""
    failures: list[str] = []
    ledger_path = root / "common/citation-ledger.tsv"
    ledger: dict[str, str] = {}
    if ledger_path.is_file():
        for line in ledger_path.read_text(encoding="utf-8").splitlines()[1:]:
            fields = line.split("\t")
            if len(fields) >= 2 and fields[0] == "user-guide":
                ledger[fields[1]] = fields[2] if len(fields) > 2 else ""
    else:
        failures.append(f"Missing citation ledger: {ledger_path}")

    for lang in ("zh", "en"):
        chapters = sorted((root / "user-guide" / lang / "chapters").glob("ch??-*.tex"))
        print(f"[citations] {lang}: chapters={len(chapters)}")
        if len(chapters) != 11:
            failures.append(f"user-guide/{lang}: expected 11 chapters, found {len(chapters)}")
        for tex in chapters:
            text = tex.read_text(encoding="utf-8")
            matches = CLASSQUOTE_RE.findall(text)
            rel = tex.relative_to(root).as_posix()
            if len(matches) != 1:
                failures.append(f"{rel}: expected exactly 1 classquote, found {len(matches)}")
                continue
            quote, source, gloss, translation = matches[0]
            if not quote or not source or not gloss:
                failures.append(f"{rel}: empty quote/source/gloss")
            if lang == "en" and not translation:
                failures.append(f"{rel}: English classquote lacks translation")
            expected = ledger.get(tex.stem)
            if expected is None:
                failures.append(f"{rel}: missing citation-ledger row for {tex.stem}")
            elif expected != quote:
                failures.append(f"{rel}: quote {quote!r} != ledger {expected!r}")
    return failures


#: Per-language UI names the user guide must use, keyed by catalogue and chapter globs.
#: Each entry is (po msgid, name the manual must contain, stale forms that must not
#: survive). The catalogue's msgstr has to start with that name, so a retranslated
#: .po trips this gate instead of drifting away from the manual again.
#: T-FIX-2016316 / T-FIX-2016319 (裁决 3375): the guides had invented menu labels a
#: reader could not find on screen. Add one row per language as its guide is cleaned up.
LANGUAGE_UI_NAMES: dict[str, tuple[str, tuple[str, ...], tuple[tuple[str, str, tuple[str, ...]], ...]]] = {
    "fr": (
        "crates/yeban-app/translations/fr-FR/LC_MESSAGES/yeban-app.po",
        ("ch0[123]-*.tex",),
        (
            ("拍号", "Chiffrage de mesure", ("signature temporelle", "signature rythmique")),
            (
                "从模板新建...",
                "Nouveau à partir d'un modèle...",
                ("Nouveau depuis Template", "Nouveau du modèle", "Nouveau depuis le modèle"),
            ),
            (
                "打开 / 恢复工程...",
                "Ouvrir / Restaurer un projet…",
                ("Ouvrir / restaurer le projet", "Ouvrir/Restaurer"),
            ),
            ("打开工程", "Ouvrir un projet", ()),
            (
                "编曲版本时光机 (Undo Tree)...",
                "Machine à remonter le temps des versions (Undo Tree)…",
                ("arbre d'annulation",),
            ),
            ("扫描", "Analyser", ("Balayer", "Rebalayer", "balayage", "Balayage")),
            ("Clip 激发矩阵", "Matrice de lancement de clips", ("lancement Clip",)),
            (
                "装载 SFZ 音色库...",
                "Charger une banque de sons SFZ…",
                ("bibliothèque de sons SFZ",),
            ),
        ),
    ),
    "pt-BR": (
        "crates/yeban-app/translations/pt-BR/LC_MESSAGES/yeban-app.po",
        ("ch01-*.tex", "ch02-*.tex", "ch03-*.tex", "ch04-*.tex", "ch08-*.tex", "ch09-*.tex"),
        (
            (
                "鼓机生成 (Drums)...",
                "Caixa de ritmos (Drums)",
                ("Geração de bateria", "Gerar bateria", "máquina de bateria", "Grade de passos"),
            ),
            ("新建空白工程", "Novo projeto em branco", ("Novo projeto vazio",)),
            ("新手引导", "Visita guiada", ("Tour de integração", "tour de integração")),
            ("快捷键速查", "Atalhos de teclado", ()),
            (
                "装载 SFZ 音色库...",
                "Carregar biblioteca SFZ",
                ("Carregar instrumento SFZ",),
            ),
            (
                "音源管理...",
                "Gerenciador da Biblioteca de Sons",
                ("Sound Library Manager",),
            ),
            ("扫描", "Escaneie", ("Escanear", "Varrer", "escanear", "varredura", "varridas")),
            ("导出时长（秒）", "Duração da exportação", ()),
        ),
    ),
}


def _plain(name: str) -> str:
    """Fold the ellipsis spelling the catalogues mix ('...' vs '…')."""
    return name.replace("…", "...")


def check_user_guide_names(root: Path) -> list[str]:
    """Every localized menu/control name in the listed chapters must match its catalogue."""
    repo = root.parent.parent
    failures: list[str] = []
    for lang, (po_rel, globs, entries) in LANGUAGE_UI_NAMES.items():
        po = repo / po_rel
        if not po.is_file():
            failures.append(f"{lang}: missing catalogue {po_rel}")
            continue
        chapter_dir = root / "user-guide" / lang / "chapters"
        chapters = sorted({p for pattern in globs for p in chapter_dir.glob(pattern)})
        if not chapters:
            failures.append(f"{lang}: no chapters match {globs} under {chapter_dir}")
            continue
        catalogue = po.read_text(encoding="utf-8")
        body = "\n".join(c.read_text(encoding="utf-8") for c in chapters)
        for msgid, expected, stale in entries:
            found = re.search(
                rf'^msgid "{re.escape(msgid)}"\nmsgstr "(.*)"$', catalogue, re.MULTILINE
            )
            if found is None:
                failures.append(f"{lang}: catalogue lacks msgid {msgid!r}")
            elif not _plain(found.group(1)).startswith(_plain(expected)):
                failures.append(
                    f"{lang}: catalogue {msgid!r} is {found.group(1)!r}, gate expects {expected!r}"
                )
            spellings = {expected, expected.replace("...", "…"), expected.replace("…", "...")}
            if not any(spelling in body for spelling in spellings):
                failures.append(f"{lang}: guide never uses the UI name {expected!r}")
            for form in stale:
                if form in body:
                    failures.append(f"{lang}: guide still uses stale name {form!r} (use {expected!r})")
    return failures


OUTLINE_LANGS = ("zh", "en")
INDEX_MARKER = "INDEX-EMPTY-INTENTIONAL"
SECTION_TITLE_RE = re.compile(r"(?<!\\)\\section\{([^{}]*)\}")
CHAPTER_TITLE_RE = re.compile(r"(?<!\\)\\chapter\{([^{}]*)\}")
HELP_ROW_RE = re.compile(r"^([^\n&]*?)&\s*\\texttt\{([a-z0-9-]+)\}\s*\\\\", re.MULTILINE)
INDEXED_RE = re.compile(r"(?<!\\)\\index\{")


def _titles(text: str, pattern: re.Pattern[str]) -> list[str]:
    """Section/chapter titles with collapsed whitespace, in document order."""
    return [" ".join(t.split()) for t in pattern.findall(text)]


def _help_map_rows(
    path: Path, failures: list[str] | None = None, label: str = ""
) -> list[tuple[str, str, str]]:
    rows: list[tuple[str, str, str]] = []
    for lineno, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        if not line.strip():
            # HELP-MAP 口径（T-FIX-2019683，审计 R1708-2 F4）：全仓 HELP-MAP
            # 无空行，章节分组由 chapter 列承担；空行分隔曾只出现在 user-guide
            # 八语表并与根表/zh 漂移。收集 failures 的调用方在此响亮失败，
            # 纯计数调用方仍跳过。
            if failures is not None:
                failures.append(
                    f"{label or path.name}:{lineno}: blank line in HELP-MAP "
                    "(no-blank-line convention, T-FIX-2019683)"
                )
            continue
        if line.split("\t")[0].strip() == "chapter":
            continue
        cells = line.split("\t")
        if len(cells) == 3 and cells[0].strip().isdigit():
            rows.append((cells[0].strip(), cells[1].strip(), cells[2].strip()))
        elif failures is not None:
            failures.append(f"{label or path.name}:{lineno}: malformed HELP-MAP row {line!r}")
    return rows


def check_user_guide_outlines(root: Path) -> list[str]:
    """zh/en outline.tex must list their own chapters section by section (裁决 3377 F-06)."""
    guide = root / "user-guide"
    failures: list[str] = []
    for lang in OUTLINE_LANGS:
        outline = guide / lang / "outline.tex"
        chapters = sorted((guide / lang / "chapters").glob("ch*.tex"))
        if not outline.is_file() or not chapters:
            failures.append(f"{lang}: outline.tex or chapters missing under {guide / lang}")
            continue
        blocks = re.split(r"(?<!\\)\\chapter\{", outline.read_text(encoding="utf-8"))[1:]
        if len(blocks) != len(chapters):
            failures.append(
                f"{lang}: outline.tex has {len(blocks)} chapters, chapters/ has {len(chapters)}"
            )
        for block, chapter in zip(blocks, chapters):
            body = chapter.read_text(encoding="utf-8")
            outline_title = " ".join(block.split("}", 1)[0].split())
            body_chapter = _titles(body, CHAPTER_TITLE_RE)
            if body_chapter and outline_title != body_chapter[0]:
                failures.append(
                    f"{lang}/{chapter.name}: outline chapter {outline_title!r} "
                    f"!= chapter heading {body_chapter[0]!r}"
                )
            outline_sections = _titles(block, SECTION_TITLE_RE)
            body_sections = _titles(body, SECTION_TITLE_RE)
            for title in body_sections:
                if title not in outline_sections:
                    failures.append(
                        f"{lang}/{chapter.name}: outline misses section {title!r}"
                    )
            for title in outline_sections:
                if title not in body_sections:
                    failures.append(
                        f"{lang}/{chapter.name}: outline lists section {title!r} "
                        "that the chapter does not have"
                    )
            if (
                outline_sections != body_sections
                and not set(body_sections) - set(outline_sections)
                and not set(outline_sections) - set(body_sections)
            ):
                failures.append(
                    f"{lang}/{chapter.name}: outline section order differs from the chapter"
                )
    return failures


def check_user_guide_help_map_crossrefs(root: Path) -> list[str]:
    """Chapter-end help tables, per-language HELP-MAP.tsv and the root table must agree.

    The root table is the chapter/anchor registry; a chapter table may not invent,
    drop, duplicate or mis-target an anchor, and a localized table may not relabel
    a row away from the label its chapter prints (裁决 3377 F-06/F-07).
    """
    guide = root / "user-guide"
    failures: list[str] = []
    root_rows = _help_map_rows(guide / "HELP-MAP.tsv", failures, "HELP-MAP.tsv")
    registry: dict[str, list[str]] = {}
    root_labels: dict[tuple[str, str], str] = {}
    for chapter, label, anchor in root_rows:
        registry.setdefault(chapter, []).append(anchor)
        if (chapter, anchor) in root_labels:
            failures.append(f"HELP-MAP.tsv: duplicate anchor {anchor!r} in chapter {chapter}")
        root_labels[(chapter, anchor)] = label
    for chapter, anchors in registry.items():
        if len(set(anchors)) != len(anchors):
            failures.append(f"HELP-MAP.tsv: chapter {chapter} repeats an anchor")

    for lang in LANGUAGES:
        chapter_dir = guide / lang / "chapters"
        chapters = sorted(chapter_dir.glob("ch*.tex"))
        if not chapters:
            failures.append(f"{lang}/chapters: no chapter files under {chapter_dir}")
            continue
        table_labels: dict[tuple[str, str], str] = {}
        for chapter in chapters:
            number = chapter.name[2:4]
            expected = registry.get(number, [])
            rows = HELP_ROW_RE.findall(chapter.read_text(encoding="utf-8"))
            anchors = [anchor for _, anchor in rows]
            seen: set[str] = set()
            for label, anchor in rows:
                clean = " ".join(label.strip().rstrip("\\").split())
                if anchor in seen:
                    failures.append(
                        f"{lang}/{chapter.name}: help table repeats anchor {anchor!r}"
                    )
                seen.add(anchor)
                if anchor not in expected:
                    failures.append(
                        f"{lang}/{chapter.name}: anchor {anchor!r} is not registered "
                        f"for chapter {number} in HELP-MAP.tsv"
                    )
                table_labels[(number, anchor)] = clean
            missing = [a for a in expected if a not in seen]
            if missing:
                failures.append(
                    f"{lang}/{chapter.name}: help table misses {missing} from chapter {number}"
                )
        localized = guide / lang / "HELP-MAP.tsv"
        if not localized.is_file():
            if lang != "zh":
                failures.append(f"{lang}/HELP-MAP.tsv: localized help map missing")
            continue
        for chapter, label, anchor in _help_map_rows(
            localized, failures, f"{lang}/HELP-MAP.tsv"
        ):
            if (chapter, anchor) not in root_labels:
                failures.append(
                    f"{lang}/HELP-MAP.tsv: {anchor!r} is not a root row of chapter {chapter}"
                )
                continue
            printed = table_labels.get((chapter, anchor))
            if printed is not None and printed != label:
                failures.append(
                    f"{lang}/HELP-MAP.tsv: {anchor!r} is {label!r}, "
                    f"chapter {chapter} prints {printed!r}"
                )
    return failures


#: Expected help-topic count per user-guide chapter (裁决 3640, audit 035).
#: Help topics are a curated subset of a chapter's subsections -- measured at
#: 2895d5873, ch03 has 17 subsections but 8 topics and ch10 has 4 subsections
#: but 5 topics -- so topic count cannot be derived from subsection count.
#: This pin is the independent third count: deleting a row from the chapter
#: table, the root HELP-MAP and every localized HELP-MAP at once (the macro
#: subsection omission in ch06, which the table-vs-table check cannot see)
#: still turns the gate red. Adding or removing a help topic must update the
#: pin in the same change, after reviewing the chapter's subsections.
#: ch05 8->7 in T-FIX-2018400: midi-clock-host had no code help anchor
#: (manual.rs registry and elements.rs carry no such topic), row deleted
#: from every chapter table and HELP-MAP in the same change.
#: ch01 9->10 and ch02 10->11 in T-FIX-2019538: mega135 (T-FIX-2019297)
#: added one genuine subsection plus help topic to each chapter
#: (getting-started-uninstall, project-windows-readonly-install) in every
#: chapter table and HELP-MAP, but left this pin stale.
#: ch01 10->11 in T-FIX-2019374: upgrade-install subsection plus help
#: topic (getting-started-upgrade) added to every chapter table and
#: HELP-MAP in the same change.
#: ch01 11->13 in T-FIX-2019530: the two subsections that printed with no row
#: ("Choose an installation method", "Unified browser") got their own anchors
#: (getting-started-install-methods, interface-unified-browser) in every
#: chapter table, every localized HELP-MAP, the root table and manual.rs.
EXPECTED_HELP_TOPICS = {
    "01": 13,
    # ch02 11->12 in T-FIX-2020117: autosave draft recovery topic
    # (project-autosave-recovery) added to every chapter table, every
    # localized HELP-MAP, the root table and manual.rs.
    # ch02 12->13 in T-FIX-2020141: sample-rate conversion topic
    # (audio-sample-rate-conversion) added to every chapter table, every
    # localized HELP-MAP, the root table and manual.rs.
    "02": 13,
    # ch03 9->11 in T-FIX-2019855: plugin disable-table and failure-ledger
    # topics (plugins-disable-table, plugins-failure-ledger) added to every
    # chapter table, every localized HELP-MAP, the root table and manual.rs.
    # ch03 11->12 in T-FIX-2020131: folder grouping topic (tracks-folder)
    # added to every chapter table, every localized HELP-MAP, the root
    # table and manual.rs.
    "03": 12,
    "04": 9,
    # ch05 7->8 in T-FIX-2020129: punch interval topic (record-punch)
    # added to every chapter table, every localized HELP-MAP, the root
    # table and manual.rs.
    "05": 8,
    "06": 6,
    "07": 5,
    # ch08 9->11 in T-FIX-2019877: metadata tags/BEXT topics
    # (export-metadata-tags, export-metadata-bext) added to every
    # localized HELP-MAP, the root table and manual.rs.
    "08": 11,
    "09": 6,
    "10": 5,
    "11": 6,
}
SUBSECTION_RE = re.compile(r"(?<!\\)\\subsection\{")


HELP_ANCHOR_CTOR_RE = re.compile(r'HelpAnchor::(?:chapter|entry|external|present|missing)\(\s*"([a-z0-9-]+)"(?:\s*,\s*"[^"]*")?\s*\)')
# 显式豁免：登记在 HELP-MAP 但**不**在 manual.rs 注册的锚点，必须写明理由。
HELP_ANCHOR_ALLOWLIST: dict[str, str] = {}
# `manual.rs` 的旧拼写别名表：`HELP_ANCHOR_ALIASES = &[("old", "new"), ...]`。
# 运行时 `resolve_help_anchor` 先经它归一，gate 必须看同一张表，否则旧拼写
# 在 HELP-MAP.tsv / ch01 tex 里会被误判成断链（ISS-MXOFT4R8-1721C6）。
HELP_ANCHOR_ALIASES_DECL_RE = re.compile(r"HELP_ANCHOR_ALIASES[^=]*=\s*&\[(?P<body>.*?)\];", re.S)
HELP_ANCHOR_ALIAS_PAIR_RE = re.compile(r'\(\s*"([a-z0-9-]+)"\s*,\s*"([a-z0-9-]+)"\s*\)')


def help_anchor_aliases(manual_text: str, known: set[str]) -> tuple[dict[str, str], list[str]]:
    """Parse `HELP_ANCHOR_ALIASES` into (可用别名, 悬空别名说明)。

    别名只在**目标本身已登记**时才让旧拼写通过；目标是空锚点的话，运行时
    `resolve_help_anchor` 一样返回 `None`，这里必须响亮 FAIL，不许静默放行
    悬空别名（`claimed alias without target` 是文档断链的最隐蔽形态）。
    """
    decl = HELP_ANCHOR_ALIASES_DECL_RE.search(manual_text)
    if decl is None:
        return {}, []
    aliases: dict[str, str] = {}
    dangling: list[str] = []
    for alias, target in HELP_ANCHOR_ALIAS_PAIR_RE.findall(decl.group("body")):
        if alias in known:
            continue  # 同时有真锚点：不需要别名
        if target in known:
            aliases[alias] = target
            continue
        dangling.append(
            f"manual.rs: HELP_ANCHOR_ALIASES 别名 {alias!r} -> {target!r} 悬空："
            f"目标没有 HelpAnchor，旧拼写会解析成空帮助面板"
        )
    return aliases, dangling


def check_help_anchors_resolvable(root: Path) -> list[str]:
    """Every help anchor printed in the tables must resolve in manual.rs (裁决 4951).

    The table-vs-table checks only compare registries with each other, so a topic
    registered everywhere but absent from `HELP_ANCHORS` passes them while the
    reader gets an empty help panel (`resolve_help_anchor` returns `None`).
    """
    repo = root.parent.parent
    manual = repo / "crates/yeban-app/src/manual.rs"
    if not manual.is_file():
        return [f"manual.rs not found at {manual}; cannot verify help anchors"]
    manual_text = manual.read_text(encoding="utf-8")
    known = set(HELP_ANCHOR_CTOR_RE.findall(manual_text))
    # 运行时别名要并入 known（gate 与 `resolve_help_anchor` 同一张表）。
    aliases, failures = help_anchor_aliases(manual_text, known)
    known |= set(aliases)
    guide = root / "user-guide"
    tables = [guide / "HELP-MAP.tsv"]
    tables += [guide / lang / "HELP-MAP.tsv" for lang in LANGUAGES]
    for table in tables:
        if not table.is_file():
            continue
        for _chapter, _label, anchor in _help_map_rows(table):
            if anchor in known or anchor in HELP_ANCHOR_ALLOWLIST:
                continue
            failures.append(
                f"{table.relative_to(root)}: anchor {anchor!r} has no HelpAnchor in manual.rs"
            )
    for lang in LANGUAGES:
        chapter_dir = guide / lang / "chapters"
        if not chapter_dir.is_dir():
            continue
        for chapter in sorted(chapter_dir.glob("ch*.tex")):
            for _label, anchor in HELP_ROW_RE.findall(chapter.read_text(encoding="utf-8")):
                if anchor in known or anchor in HELP_ANCHOR_ALLOWLIST:
                    continue
                failures.append(
                    f"{lang}/{chapter.name}: anchor {anchor!r} has no HelpAnchor in manual.rs"
                )
    return failures


def check_user_guide_help_topic_counts(root: Path) -> list[str]:
    """Chapter subsections, chapter-end table and HELP-MAP counts must agree.

    Per chapter, the pinned topic count, the root HELP-MAP rows, every
    language's chapter-end help-table rows and every localized HELP-MAP's
    rows must all be equal; the zh subsection count is reported with any
    mismatch so the reviewer can re-derive the pin from the chapter itself.
    """
    guide = root / "user-guide"
    failures: list[str] = []
    root_counts: dict[str, int] = {}
    for chapter, _label, _anchor in _help_map_rows(guide / "HELP-MAP.tsv"):
        root_counts[chapter] = root_counts.get(chapter, 0) + 1

    chapters = sorted((guide / "zh" / "chapters").glob("ch*.tex"))
    numbers = [chapter.name[2:4] for chapter in chapters]
    if numbers != sorted(EXPECTED_HELP_TOPICS):
        failures.append(
            f"user-guide chapters {numbers} != pinned help-topic chapters "
            f"{sorted(EXPECTED_HELP_TOPICS)}; review subsections and update the pin"
        )
    for chapter in chapters:
        number = chapter.name[2:4]
        expected = EXPECTED_HELP_TOPICS.get(number)
        if expected is None:
            continue
        subsections = len(SUBSECTION_RE.findall(chapter.read_text(encoding="utf-8")))
        counts = {"root HELP-MAP": root_counts.get(number, 0)}
        for lang in LANGUAGES:
            table = guide / lang / "chapters" / chapter.name
            if table.is_file():
                counts[f"{lang} chapter table"] = len(
                    HELP_ROW_RE.findall(table.read_text(encoding="utf-8"))
                )
            localized = guide / lang / "HELP-MAP.tsv"
            if localized.is_file():
                counts[f"{lang} HELP-MAP"] = sum(
                    1
                    for row_chapter, _label, _anchor in _help_map_rows(localized)
                    if row_chapter == number
                )
        wrong = {name: count for name, count in counts.items() if count != expected}
        if wrong:
            failures.append(
                f"user-guide chapter {number}: help-topic count mismatch "
                f"(zh subsections={subsections}, pinned={expected}, "
                + ", ".join(f"{name}={count}" for name, count in sorted(wrong.items()))
                + "); a row was added or dropped on one side only, or the "
                "pin needs a reviewed update"
            )
    return failures


EXPORT_CHAPTER = "ch08-export-sharing.tex"
EXPORT_SUFFIX_RE = re.compile(r"\\texttt\{\.(flac|mp3|ogg)\}")

#: Chapters whose \\texttt{...} parameter-name set must agree across all nine
#: languages (T-FIX-2016927, audit 176 F-09). Each entry is (volume, chapter
#: path relative to the language directory); append rows to extend coverage.
PARAMETER_SET_CHAPTERS = (("instruments", "chapters/02-synth-basics.tex"),)
TEXTTT_RE = re.compile(r"\\texttt\{([^{}]*)\}")


def _parameter_names(text: str) -> set[str]:
    """\\texttt{...} contents as a name set, LaTeX-escaped underscores folded."""
    return {name.replace("\\_", "_").strip() for name in TEXTTT_RE.findall(text)} - {""}


def check_cross_language_parameter_sets(root: Path) -> list[str]:
    """Nine languages must name the same parameter set in each listed chapter.

    Audit 176 F-09: en ch02 was corrected to the engine's real parameter
    names while the other eight languages kept the old set, and no gate
    noticed. A missing chapter file or a chapter yielding no names is a
    loud failure, never a skip; divergence lists each language's missing
    names against the nine-language union.
    """
    failures: list[str] = []
    for volume, rel in PARAMETER_SET_CHAPTERS:
        per_lang: dict[str, set[str]] = {}
        for lang in LANGUAGES:
            chapter = root / volume / lang / rel
            if not chapter.is_file():
                failures.append(f"{volume}/{lang}/{rel}: chapter file missing")
                continue
            names = _parameter_names(chapter.read_text(encoding="utf-8"))
            if not names:
                failures.append(
                    f"{volume}/{lang}/{rel}: no \\texttt{{...}} parameter names extracted"
                )
                continue
            per_lang[lang] = names
        if len(per_lang) != len(LANGUAGES):
            continue  # missing/empty chapters already failed loudly above
        union = set().union(*per_lang.values())
        divergent = 0
        for lang in LANGUAGES:
            missing = sorted(union - per_lang[lang])
            if missing:
                divergent += 1
                failures.append(
                    f"{volume}/{lang}/{rel}: parameter set diverges from the "
                    f"nine-language union ({len(per_lang[lang])} of {len(union)} "
                    f"names); missing: {', '.join(missing)}"
                )
        print(
            f"[param-sets] {volume}/{rel}: languages={len(per_lang)}, "
            f"union_names={len(union)}, divergent_languages={divergent}"
        )
    return failures


def _registry_tool_names(repo: Path) -> list[str]:
    """`crates/yeban-mcp/src/tools.rs` 里 `TOOLS` 数组的 `name` 字段，按注册表顺序。

    只读 `pub const TOOLS: [ToolSpec; TOOL_COUNT] = [ ... ];` 这一段，
    免得把测试里的同名串也当成注册项。抽不到就 `SystemExit`——解析口径过期是
    门禁自身的问题，必须响亮失败，不能返回空表让后面的比对假绿。
    """
    tools_rs = repo / "crates/yeban-mcp/src/tools.rs"
    text = tools_rs.read_text(encoding="utf-8")
    head = "pub const TOOLS: [ToolSpec; TOOL_COUNT] = ["
    start = text.find(head)
    if start < 0:
        raise SystemExit(
            f"{tools_rs}: 找不到 `{head}` —— 工具索引校验的解析口径已过期"
        )
    end = text.find("\n];", start)
    if end < 0:
        raise SystemExit(f"{tools_rs}: `TOOLS` 数组没有闭合的 `];` —— 解析口径已过期")
    names = TOOL_NAME_RE.findall(text[start:end])
    if not names:
        raise SystemExit(f"{tools_rs}: `TOOLS` 数组里一个 `name: \"...\"` 都没抽到")
    return names


def _tool_index_names(chapter: Path) -> list[str]:
    """ch10 索引表里按行序排列的工具名（`\\texttt{yeban\\_x}` 折成 `yeban_x`）。

    表体在 `\\label{tab:ch10-tool-index}` 之后、下一个 `\\end{longtable}` 之前；
    表头用 `\\multicolumn`，不含 `\\texttt`，因此不会被当成工具名。
    """
    text = chapter.read_text(encoding="utf-8")
    start = text.find("tab:ch10-tool-index")
    if start < 0:
        return []
    end = text.find("\\end{longtable}", start)
    if end < 0:
        return []
    return [name.replace("\\_", "_") for name in TEXTTT_RE.findall(text[start:end])]


def check_user_guide_tool_index(root: Path, registry: list[str] | None = None) -> list[str]:
    """九语 ch10 的工具索引表必须与 `tools.rs` 的注册表**集合与顺序双核**。

    Audit T-AUDIT-20261213-271（裁决 5083）：表注声称由注册表生成，但实际停在
    55 条，漏掉末项 `yeban_cleanup_unused_assets`，同章正文却写 56 —— 生成/校验
    两条路径都没有集合与顺序断言，漏尾可以静默通过。这里把三条判据钉住：
    行数 == `TOOL_COUNT`、集合相等（点名缺失/多余）、顺序相等（点出首个分叉位）。
    变异（删一行、加一行、交换两行）都必须变红，见 `_self_test`。
    """
    failures: list[str] = []
    expected = registry if registry is not None else _registry_tool_names(REPO)
    expected_set = set(expected)
    for lang in LANGUAGES:
        chapter = root / "user-guide" / lang / "chapters/ch10-entry-points.tex"
        if not chapter.is_file():
            failures.append(f"user-guide/{lang}/chapters/ch10-entry-points.tex: chapter file missing")
            continue
        names = _tool_index_names(chapter)
        if not names:
            failures.append(
                f"user-guide/{lang}/chapters/ch10-entry-points.tex: tab:ch10-tool-index "
                "表体抽不到任何工具名（表结构或标签被破坏）"
            )
            continue
        if len(names) != len(expected):
            missing = [name for name in expected if name not in set(names)]
            extra = [name for name in names if name not in expected_set]
            detail = []
            if missing:
                detail.append(f"missing: {', '.join(missing)}")
            if extra:
                detail.append(f"extra: {', '.join(extra)}")
            failures.append(
                f"user-guide/{lang}/chapters/ch10-entry-points.tex: 索引表 {len(names)} 行，"
                f"注册表 {len(expected)} 条" + (f"（{'; '.join(detail)}）" if detail else "")
            )
            continue
        missing = [name for name in expected if name not in set(names)]
        extra = [name for name in names if name not in expected_set]
        if missing or extra:
            detail = []
            if missing:
                detail.append(f"missing: {', '.join(missing)}")
            if extra:
                detail.append(f"extra: {', '.join(extra)}")
            failures.append(
                f"user-guide/{lang}/chapters/ch10-entry-points.tex: 索引表集合与注册表不符"
                f"（{'; '.join(detail)}）"
            )
            continue
        for index, (want, got) in enumerate(zip(expected, names)):
            if want != got:
                failures.append(
                    f"user-guide/{lang}/chapters/ch10-entry-points.tex: 索引表顺序与注册表分叉，"
                    f"第 {index + 1} 位应为 `{want}`，实际 `{got}`"
                )
                break
    return failures


def _tools_list_page_size(repo: Path = REPO) -> int:
    """`crates/yeban-mcp/src/tools.rs` 的 `TOOLS_LIST_PAGE_SIZE` 常量值。

    抽不到就 `SystemExit`——解析口径过期必须响亮失败，不能拿缺省值假绿。
    """
    tools_rs = repo / "crates/yeban-mcp/src/tools.rs"
    match = re.search(
        r"pub const TOOLS_LIST_PAGE_SIZE: usize = (\d+);",
        tools_rs.read_text(encoding="utf-8"),
    )
    if not match:
        raise SystemExit(
            f"{tools_rs}: 找不到 `TOOLS_LIST_PAGE_SIZE` 常量 —— 分页校验的解析口径已过期"
        )
    return int(match.group(1))


def check_user_guide_tools_list_pagination(
    root: Path, page_size: int | None = None
) -> list[str]:
    """九语 ch10 必须登记 `tools/list` 分页契约，页大小与代码常量一致。

    Audit R1741-2 F1（裁决 5078，T-FIX-2019733）：分页契约未进手册，脚本
    只取一次 `tools/list` 只看到一页工具，误以为工具只有那么多。判据：
    每语 ch10 有且仅有一段同时点名 `nextCursor`、`pageSize`、`total` 与
    `tools-list:` 游标形态，且该段里独立出现的页大小数字等于
    `TOOLS_LIST_PAGE_SIZE`；改任一语的数字、删段、缺章都必须变红，
    见 `_self_test`。
    """
    failures: list[str] = []
    expected = page_size if page_size is not None else _tools_list_page_size()
    size_re = re.compile(rf"(?<!\d){expected}(?!\d)")
    for lang in LANGUAGES:
        chapter = root / "user-guide" / lang / "chapters/ch10-entry-points.tex"
        if not chapter.is_file():
            failures.append(f"user-guide/{lang}/chapters/ch10-entry-points.tex: chapter file missing")
            continue
        paragraphs = chapter.read_text(encoding="utf-8").split("\n\n")
        hits = [para for para in paragraphs if "nextCursor" in para]
        if len(hits) != 1:
            failures.append(
                f"user-guide/{lang}/chapters/ch10-entry-points.tex: "
                f"nextCursor 段落 {len(hits)} 处，应恰有 1 处分页登记"
            )
            continue
        para = hits[0]
        missing = [name for name in ("pageSize", "total", "tools-list:") if name not in para]
        if missing:
            failures.append(
                f"user-guide/{lang}/chapters/ch10-entry-points.tex: "
                f"分页登记缺 {', '.join(missing)}"
            )
        if not size_re.search(para):
            failures.append(
                f"user-guide/{lang}/chapters/ch10-entry-points.tex: "
                f"分页登记的每页条数与 TOOLS_LIST_PAGE_SIZE={expected} 不符"
            )
    return failures


def _factory_template_names(repo: Path = REPO) -> dict[str, list[str]]:
    """`assets/templates/manifest.json` 里带 `name_i18n` 的工厂模板，按语言列名。

    清单缺失、抽不到模板或任一语言缺名都 `SystemExit`——登记口径过期是门禁
    自身的问题，必须响亮失败，不能返回空表让后面的比对假绿。
    """
    manifest = repo / "assets/templates/manifest.json"
    if not manifest.is_file():
        raise SystemExit(f"{manifest}: 工厂模板清单不存在 —— 模板登记校验的口径已过期")
    items = [
        item
        for item in json.loads(manifest.read_text(encoding="utf-8")).get("items", [])
        if isinstance(item, dict) and isinstance(item.get("name_i18n"), dict)
    ]
    if not items:
        raise SystemExit(f"{manifest}: 一个带 `name_i18n` 的模板都没抽到")
    names: dict[str, list[str]] = {}
    for lang in LANGUAGES:
        lang_names = [item["name_i18n"].get(lang) for item in items]
        if not all(isinstance(name, str) and name for name in lang_names):
            raise SystemExit(f"{manifest}: 有模板缺 {lang} 的 `name_i18n` 登记")
        names[lang] = lang_names
    return names


def check_user_guide_factory_templates(
    root: Path, templates: dict[str, list[str]] | None = None
) -> list[str]:
    """九语 ch02 必须逐一点名清单里的每个工厂模板（T-FIX-2019716）。

    审计 R1734-3 F2：实物 7 个工厂模板，手册九语只登记 2 个并写死「恰 2 个」，
    少报 5 个随包模板且计数断言错误，无守卫拦截。这里以 manifest 的
    `name_i18n` 为单一事实源：每语 ch02 缺任一模板名即红并点名，缺章同样红。
    """
    failures: list[str] = []
    expected = templates if templates is not None else _factory_template_names()
    for lang in LANGUAGES:
        chapter = root / "user-guide" / lang / "chapters/ch02-projects.tex"
        if not chapter.is_file():
            failures.append(f"user-guide/{lang}/chapters/ch02-projects.tex: chapter file missing")
            continue
        text = chapter.read_text(encoding="utf-8")
        missing = [name for name in expected[lang] if name not in text]
        if missing:
            failures.append(
                f"user-guide/{lang}/chapters/ch02-projects.tex: 工厂模板登记缺 "
                f"{len(missing)}/{len(expected[lang])} 个: {', '.join(missing)}"
            )
    return failures


def _self_test() -> int:
    """Fixture evidence for the parameter-set check: green, red, loud misses."""
    import tempfile

    volume, rel = PARAMETER_SET_CHAPTERS[0]
    cases: list[tuple[str, dict[str, str | None], bool]] = [
        (
            "consistent nine languages pass",
            {lang: r"\texttt{osc1\_wave} \texttt{lfo\_depth}" for lang in LANGUAGES},
            True,
        ),
        (
            "one language missing a name fails naming the difference",
            {
                lang: (
                    r"\texttt{osc1\_wave}"
                    if lang == "fr"
                    else r"\texttt{osc1\_wave} \texttt{lfo\_depth}"
                )
                for lang in LANGUAGES
            },
            False,
        ),
        (
            "missing chapter file fails, never skips",
            {lang: (None if lang == "ru" else r"\texttt{osc1\_wave}") for lang in LANGUAGES},
            False,
        ),
        (
            "chapter with no parameter names fails, never skips",
            {lang: ("no names here" if lang == "ja" else r"\texttt{osc1\_wave}") for lang in LANGUAGES},
            False,
        ),
    ]
    failed = 0
    for label, bodies, expect_pass in cases:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for lang, body in bodies.items():
                if body is None:
                    continue
                chapter = root / volume / lang / rel
                chapter.parent.mkdir(parents=True, exist_ok=True)
                chapter.write_text(body, encoding="utf-8")
            failures = check_cross_language_parameter_sets(root)
        ok = (not failures) == expect_pass
        print(f"[self-test] {'PASS' if ok else 'FAIL'}: {label} (failures={len(failures)})")
        for failure in failures:
            print(f"[self-test]   {failure}")
        failed += 0 if ok else 1
    print(f"[self-test] {len(cases) - failed}/{len(cases)} cases passed")

    # 工具索引（T-FIX-2019509）：绿、删一行、加一行、交换两行，四例都必须判对。
    registry = ["yeban_open_project", "yeban_save_project", "yeban_close_project"]
    def _doc(names: list[str]) -> str:
        body = "\\label{tab:ch10-tool-index}\n" + "\n".join(
            "\\texttt{" + name.replace("_", "\\_") + "}" for name in names
        ) + "\n\\end{longtable}\n"
        return body

    index_cases: list[tuple[str, list[str], bool]] = [
        ("tool index matches registry", registry, True),
        ("dropped tail row fails naming the tool", registry[:2], False),
        ("extra row fails naming the tool", registry + ["yeban_bogus_tool"], False),
        ("swapped rows fail naming the divergence", [registry[1], registry[0], registry[2]], False),
    ]
    index_failed = 0
    for label, names, expect_pass in index_cases:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            chapter = root / "user-guide" / "zh" / "chapters/ch10-entry-points.tex"
            chapter.parent.mkdir(parents=True, exist_ok=True)
            chapter.write_text(_doc(names), encoding="utf-8")
            failures = check_user_guide_tool_index(root, registry=registry)
            # 只喂了 zh：其余八语缺文件也应报红，因此「变绿」只对单语夹具裁剪判定。
        relevant = [f for f in failures if "/zh/" in f]
        ok = (not relevant) == expect_pass
        print(f"[self-test] {'PASS' if ok else 'FAIL'}: {label} (zh findings={len(relevant)})")
        for failure in relevant:
            print(f"[self-test]   {failure}")
        index_failed += 0 if ok else 1
    print(f"[self-test] {len(index_cases) - index_failed}/{len(index_cases)} tool-index cases passed")
    failed += index_failed

    # 工厂模板登记（T-FIX-2019716）：全点名绿、漏一个红、缺章红。
    template_names = ["Template Alpha", "Template Beta", "Template Gamma"]
    templates = {lang: template_names for lang in LANGUAGES}
    template_cases: list[tuple[str, dict[str, str | None], bool]] = [
        (
            "all factory templates named in nine languages pass",
            {lang: " ".join(template_names) for lang in LANGUAGES},
            True,
        ),
        (
            "one language missing a template name fails naming it",
            {
                lang: (" ".join(template_names[:2]) if lang == "fr" else " ".join(template_names))
                for lang in LANGUAGES
            },
            False,
        ),
        (
            "missing ch02 chapter fails, never skips",
            {lang: (None if lang == "ru" else " ".join(template_names)) for lang in LANGUAGES},
            False,
        ),
    ]
    template_failed = 0
    for label, bodies, expect_pass in template_cases:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for lang, body in bodies.items():
                if body is None:
                    continue
                chapter = root / "user-guide" / lang / "chapters/ch02-projects.tex"
                chapter.parent.mkdir(parents=True, exist_ok=True)
                chapter.write_text(body, encoding="utf-8")
            failures = check_user_guide_factory_templates(root, templates=templates)
        ok = (not failures) == expect_pass
        print(f"[self-test] {'PASS' if ok else 'FAIL'}: {label} (failures={len(failures)})")
        for failure in failures:
            print(f"[self-test]   {failure}")
        template_failed += 0 if ok else 1
    print(
        f"[self-test] {len(template_cases) - template_failed}/{len(template_cases)} "
        "factory-template cases passed"
    )
    failed += template_failed

    # tools/list 分页登记（T-FIX-2019733）：九语齐绿、改一语数字红、删段红。
    def _pagination_body(size: int) -> str:
        return (
            "intro\n\n"
            f"tools/list pageSize total nextCursor tools-list:<offset> {size} per page\n"
        )

    pagination_cases: list[tuple[str, dict[str, str | None], bool]] = [
        (
            "pagination registered in nine languages passes",
            {lang: _pagination_body(5) for lang in LANGUAGES},
            True,
        ),
        (
            "one language page size drifted from the constant fails",
            {
                lang: _pagination_body(6 if lang == "de" else 5)
                for lang in LANGUAGES
            },
            False,
        ),
        (
            "one language missing the pagination paragraph fails",
            {
                lang: ("intro\n" if lang == "ja" else _pagination_body(5))
                for lang in LANGUAGES
            },
            False,
        ),
    ]
    pagination_failed = 0
    for label, bodies, expect_pass in pagination_cases:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for lang, body in bodies.items():
                if body is None:
                    continue
                chapter = root / "user-guide" / lang / "chapters/ch10-entry-points.tex"
                chapter.parent.mkdir(parents=True, exist_ok=True)
                chapter.write_text(body, encoding="utf-8")
            failures = check_user_guide_tools_list_pagination(root, page_size=5)
        ok = (not failures) == expect_pass
        print(f"[self-test] {'PASS' if ok else 'FAIL'}: {label} (failures={len(failures)})")
        for failure in failures:
            print(f"[self-test]   {failure}")
        pagination_failed += 0 if ok else 1
    print(
        f"[self-test] {len(pagination_cases) - pagination_failed}/{len(pagination_cases)} "
        "tools-list-pagination cases passed"
    )
    failed += pagination_failed
    return 1 if failed else 0


def check_user_guide_export_formats(root: Path) -> list[str]:
    """The export chapter must list every suffix the app accepts, and not over-claim for MCP.

    Ground truth: `crates/yeban-app/src/export_wav.rs` accepts wav/wave/rf64/bw64/flac/mp3/ogg
    by suffix, while `crates/yeban-mcp/src/domain/render.rs` keeps MCP at five formats
    (no flac). The nine languages must agree on that split (裁决 3504).
    """
    guide = root / "user-guide"
    failures: list[str] = []
    for lang in LANGUAGES:
        chapter = guide / lang / "chapters" / EXPORT_CHAPTER
        if not chapter.is_file():
            failures.append(f"{lang}: missing {EXPORT_CHAPTER}")
            continue
        text = chapter.read_text(encoding="utf-8")
        suffixes = set(EXPORT_SUFFIX_RE.findall(text))
        missing = {"flac", "mp3", "ogg"} - suffixes
        if missing:
            failures.append(
                f"{lang}/{EXPORT_CHAPTER}: never lists the supported suffix(es) {sorted(missing)}"
            )
        for line in text.splitlines():
            if "render_master" in line and "flac" in line.lower():
                failures.append(
                    f"{lang}/{EXPORT_CHAPTER}: attributes flac to MCP render_master, "
                    "which only accepts wav/rf64/bw64/mp3/ogg"
                )
    return failures


def check_user_guide_index_intent(root: Path) -> list[str]:
    """A volume must ship a real index or state loudly that the index is empty (裁决 3377 F-07)."""
    guide = root / "user-guide"
    failures: list[str] = []
    for lang in LANGUAGES:
        main_tex = guide / lang / "main.tex"
        if not main_tex.is_file():
            failures.append(f"{lang}/main.tex: missing")
            continue
        text = main_tex.read_text(encoding="utf-8")
        chapters = "\n".join(
            p.read_text(encoding="utf-8") for p in (guide / lang / "chapters").glob("ch*.tex")
        )
        has_marks = bool(INDEXED_RE.search(chapters))
        has_makeindex = any(
            "\\makeindex" in line.split("%", 1)[0] for line in text.splitlines()
        )
        has_printindex = any(
            line.strip() == "\\printindex" for line in text.splitlines()
        )
        documented = INDEX_MARKER in text
        if has_marks and has_makeindex and has_printindex:
            continue
        if documented and not has_printindex:
            continue
        failures.append(
            f"{lang}/main.tex: index marks={has_marks}, makeindex={has_makeindex}, "
            f"printindex={has_printindex}, documented={documented}; "
            "ship a working index or keep the INDEX-EMPTY-INTENTIONAL note and drop the empty page"
        )
    return failures


def check_zh_latex_hygiene(root: Path) -> list[str]:
    """Verify all nine languages manuals have no orphan chapter files and no Markdown syntax leaks."""
    failures: list[str] = []
    md_backtick_re = re.compile(r"(?<!`)`[^`\n']+`")
    for vol in VOLUMES:
      for lang in LANGUAGES:
        lang_dir = root / vol / lang
        main_tex = lang_dir / "main.tex"
        if not main_tex.is_file():
            failures.append(f"{vol}/{lang}: missing main.tex")
            continue
        inputs = {
            (m if m.endswith(".tex") else f"{m}.tex")
            for m in re.findall(r"\\input\{([^}]+)\}", main_tex.read_text(encoding="utf-8"))
        }
        ch_dir = lang_dir / "chapters"
        if ch_dir.is_dir():
            for tex in sorted(ch_dir.glob("*.tex")):
                if tex.name == "ch01-sample.tex":
                    continue
                rel = f"chapters/{tex.name}"
                if rel not in inputs:
                    failures.append(f"{vol}/{lang}: orphan chapter not included in main.tex: {rel}")
        for tex in sorted(lang_dir.rglob("*.tex")):
            if tex.name == "ch01-sample.tex":
                continue
            rel = tex.relative_to(root).as_posix()
            in_verb = False
            for idx, line in enumerate(tex.read_text(encoding="utf-8").splitlines(), 1):
                if re.search(r"\\begin\{(verbatim|lstlisting|minted)\}", line):
                    in_verb = True
                if re.search(r"\\end\{(verbatim|lstlisting|minted)\}", line):
                    in_verb = False
                if in_verb or line.lstrip().startswith("%"):
                    continue
                if "**" in line:
                    failures.append(f"{rel}:{idx}: Markdown bold leak (**)")
                # \term{m g} 的 #1 末尾再套 \index{} 会变成 \index{...\index{...}}，
                # xelatex 直接报 "Use of \@item doesn't match its definition"（mixing/fr 曾因此连续 10 次红）。
                if re.search(r"\\term\{[^{}]*\\index\{", line):
                    failures.append(
                        f"{rel}:{idx}: nested \\index inside \\term "
                        "(use the two-argument form \\term{text}{index})"
                    )
                # 反斜杠被吃掉：TAB + 宏名尾部（如 TAB+"exttt" 本应是 \\texttt）。
                # 这类坏宏在 PDF 里只剩正文单词，静默丢样式；九语手册与 mixing 卷都出现过。
                if re.search(r"\t(?:exttt|extbf|extit|extrm|extsf|extsc|extcolor|extwidth|extheight|xtt)\b", line):
                    failures.append(
                        f"{rel}:{idx}: lost backslash before a text macro "
                        "(binding field holds a literal TAB + macro tail)"
                    )
                # 另一种吃字形态：反斜杠还在、宏名的 t 被吃掉（\exttt 本应是 \texttt）。
                if re.search(r"\\(?:exttt|extit|extrm|extsf|extsc|extcolor|extwidth|extheight|xtt)\b", line):
                    failures.append(
                        f"{rel}:{idx}: lost 't' in a text macro (\\exttt instead of \\texttt)"
                    )
                if re.match(r"^\s*-\s+\S", line):
                    failures.append(f"{rel}:{idx}: Markdown bullet leak (- )")
                cleaned = re.sub(r"\\verb\|[^|]*\|", "", line)
                if md_backtick_re.search(cleaned):
                    failures.append(f"{rel}:{idx}: Markdown backtick code leak (`...`)")
    return failures


def main() -> int:
    parser = argparse.ArgumentParser(description="Check Yeban LaTeX manual quality gates.")
    parser.add_argument("--root", default="docs/manual-latex", help="Manual LaTeX root")
    parser.add_argument("--strict-screenshots", action="store_true", help="Fail if real images < screenshots")
    parser.add_argument("--strict-help-map", action="store_true", help="Fail if any volume lacks HELP-MAP.tsv")
    parser.add_argument("--screenshot-check-only", action="store_true", help="Run only the screenshot checks (counts + reference completeness) and exit on their result")
    parser.add_argument("--check-links", action="store_true", help="Also run check_manual_links.py if present")
    parser.add_argument("--self-test", action="store_true", help="Run fixture self-tests for the parameter-set check and exit")
    args = parser.parse_args()

    if args.self_test:
        return _self_test()

    root = Path(args.root)
    if not root.is_dir():
        print(f"ERROR: {root} does not exist", file=sys.stderr)
        return 2

    failures: list[str] = []

    if args.screenshot_check_only:
        # Screenshot checks only: placeholder counts + reference completeness.
        placeholders, real_imgs = count_screenshots(root)
        print(f"[screenshots] call_sites={placeholders}, real_image_files={real_imgs}")
        if args.strict_screenshots and real_imgs == 0 and placeholders > 0:
            failures.append(f"Screenshots missing: {placeholders} placeholders with 0 real images")
        ref_failures = check_screenshot_reference_completeness(root)
        print(f"[screenshots] reference-completeness failures={len(ref_failures)}")
        failures.extend(ref_failures)
        if failures:
            for f in failures:
                print(f"FAIL: {f}", file=sys.stderr)
            return 1
        print("PASS: screenshot checks completed.")
        return 0

    # 1. Glossary parity
    gzh = (root / "common/glossary-zh.tex").read_text(encoding="utf-8").splitlines()
    gen = (root / "common/glossary-en.tex").read_text(encoding="utf-8").splitlines()
    print(f"[glossary] zh={len(gzh)} lines, en={len(gen)} lines")
    if len(gzh) != len(gen):
        failures.append(f"Glossary line mismatch: zh={len(gzh)} != en={len(gen)}")

    # 2. Screenshot placeholders vs real assets
    placeholders, real_imgs = count_screenshots(root)
    print(f"[screenshots] call_sites={placeholders}, real_image_files={real_imgs}")
    if args.strict_screenshots and real_imgs == 0 and placeholders > 0:
        failures.append(f"Screenshots missing: {placeholders} placeholders with 0 real images")

    # 6. Screenshot reference completeness (audit 128 O-01)
    ref_failures = check_screenshot_reference_completeness(root)
    print(f"[screenshots] reference-completeness failures={len(ref_failures)}")
    failures.extend(ref_failures)

    # 3. HELP-MAP.tsv coverage
    missing_hm: list[str] = []
    total_anchors = 0
    for vol in VOLUMES:
        hm = root / vol / "HELP-MAP.tsv"
        if hm.is_file():
            rows = [l for l in hm.read_text(encoding="utf-8").splitlines() if l.strip() and not l.startswith("#")]
            total_anchors += len(rows)
            print(f"[help-map] {vol}: {len(rows)} rows")
        else:
            missing_hm.append(vol)
            print(f"[help-map] {vol}: MISSING")
    print(f"[help-map] total_rows={total_anchors}, missing_volumes={missing_hm}")
    if args.strict_help_map and missing_hm:
        failures.append(f"Missing HELP-MAP.tsv in: {', '.join(missing_hm)}")

    # 3b. Localized UI names in the user guide (T-FIX-2016316 / T-FIX-2016319, 裁决 3375)
    name_failures = check_user_guide_names(root)
    print(f"[names] failures={len(name_failures)}")
    failures.extend(name_failures)

    # 3c. Outline and help-topic cross references (T-FIX-2016329, 裁决 3377 F-06/F-07)
    outline_failures = check_user_guide_outlines(root)
    print(f"[outline] failures={len(outline_failures)}")
    failures.extend(outline_failures)

    crossref_failures = check_user_guide_help_map_crossrefs(root)
    print(f"[help-map] cross-reference failures={len(crossref_failures)}")
    failures.extend(crossref_failures)

    resolvable_failures = check_help_anchors_resolvable(root)
    print(f"[help-map] manual.rs resolve failures={len(resolvable_failures)}")
    failures.extend(resolvable_failures)

    count_failures = check_user_guide_help_topic_counts(root)
    print(f"[help-map] topic-count failures={len(count_failures)}")
    failures.extend(count_failures)

    index_failures = check_user_guide_index_intent(root)
    print(f"[index] failures={len(index_failures)}")
    failures.extend(index_failures)
    export_failures = check_user_guide_export_formats(root)
    print(f"[export] format-coverage failures={len(export_failures)}")
    failures.extend(export_failures)

    # 7c. 九语 ch10 工具索引表 == tools.rs 注册表（集合 + 顺序，T-FIX-2019509 / 审计 271）
    tool_index_failures = check_user_guide_tool_index(root)
    print(f"[tool-index] failures={len(tool_index_failures)}")
    failures.extend(tool_index_failures)

    # 7e. 九语 ch10 tools/list 分页登记 == TOOLS_LIST_PAGE_SIZE（T-FIX-2019733）
    pagination_failures = check_user_guide_tools_list_pagination(root)
    print(f"[tools-list-pagination] failures={len(pagination_failures)}")
    failures.extend(pagination_failures)

    # 7d. 九语 ch02 工厂模板登记 == assets/templates/manifest.json（T-FIX-2019716）
    template_failures = check_user_guide_factory_templates(root)
    print(f"[factory-templates] failures={len(template_failures)}")
    failures.extend(template_failures)

    # 7b. Cross-language parameter-set consistency (T-FIX-2016927, audit 176 F-09)
    param_set_failures = check_cross_language_parameter_sets(root)
    print(f"[param-sets] failures={len(param_set_failures)}")
    failures.extend(param_set_failures)

    # 4. User-guide epigraph coverage
    citation_failures = check_user_guide_epigraphs(root)
    print(f"[citations] failures={len(citation_failures)}")
    failures.extend(citation_failures)

    # 7. Chinese manual LaTeX hygiene (orphan chapters & Markdown leaks)
    zh_hygiene_failures = check_zh_latex_hygiene(root)
    print(f"[latex-hygiene] failures={len(zh_hygiene_failures)}")
    failures.extend(zh_hygiene_failures)

    # 5. Optional external links check
    if args.check_links:
        link_script = Path("scripts/gates/check_manual_links.py")
        if link_script.is_file():
            rc = subprocess.call([sys.executable, str(link_script), "--root", str(root)])
            if rc != 0:
                failures.append(f"check_manual_links.py exited with {rc}")
        else:
            print("[links] scripts/gates/check_manual_links.py not present on this branch (skipped)")

    if failures:
        for f in failures:
            print(f"FAIL: {f}", file=sys.stderr)
        return 1

    print("PASS: manual quality checks completed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
