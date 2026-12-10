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
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path

VOLUMES = ("user-guide", "instruments", "music-theory", "arrangement", "mixing")
LANGUAGES = ("zh", "en", "fr", "de", "es", "ja", "ko", "pt-BR", "ru")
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


def main() -> int:
    parser = argparse.ArgumentParser(description="Check Yeban LaTeX manual quality gates.")
    parser.add_argument("--root", default="docs/manual-latex", help="Manual LaTeX root")
    parser.add_argument("--strict-screenshots", action="store_true", help="Fail if real images < screenshots")
    parser.add_argument("--strict-help-map", action="store_true", help="Fail if any volume lacks HELP-MAP.tsv")
    parser.add_argument("--screenshot-check-only", action="store_true", help="Run only the screenshot checks (counts + reference completeness) and exit on their result")
    parser.add_argument("--check-links", action="store_true", help="Also run check_manual_links.py if present")
    args = parser.parse_args()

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

    # 4. User-guide epigraph coverage
    citation_failures = check_user_guide_epigraphs(root)
    print(f"[citations] failures={len(citation_failures)}")
    failures.extend(citation_failures)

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
