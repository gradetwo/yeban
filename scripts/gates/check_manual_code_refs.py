#!/usr/bin/env python3
"""Check code line-references in the LaTeX manuals for existence.

Usage:
    python3 scripts/gates/check_manual_code_refs.py [--root .] [--volume user-guide] [--include-md]

Scans docs/manual-latex for code references of the form
    <path>.rs:<line> / <path>.rs:<a>-<b>
    <path>.slint:<line> / <path>.slint:<a>-<b>
    (also .py / .sh / .toml / .json)
and verifies each one resolves to a real file and the line range exists.
Pass --include-md to also scan docs/manual/ (the Markdown manual); by
default only the LaTeX manuals are covered.

Path resolution (in order):
  1. Repo-root-relative paths (starting with crates/, docs/, scripts/, ui/,
     crates/yeban-app/, ...) resolve from the repo root.
  2. Module-relative paths (e.g. host/tracks_mixer.rs) resolve under
     crates/yeban-app/src/ first, then anywhere in the repo.
  3. Bare filenames (e.g. bridge.rs, elements.rs) resolve by basename search
     under crates/ and ui/; exactly one match is required, otherwise the
     reference is reported ambiguous (fail) or missing (fail).

Exit code 0 = all references resolve and lines exist; 1 = any failure.
This gate exists because crates/yeban-app/src/host.rs was modularized into
crates/yeban-app/src/host/*.rs (T-FIX-2016364, ruling 3417 G1): 63 manual
references to host.rs:<line> silently pointed at a file that no longer
existed. A line-existence check makes that class of drift fail loudly.
"""
from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

REF_RE = re.compile(
    r"(?<![\w./-])"
    r"([A-Za-z0-9_][A-Za-z0-9_./-]*(?:\.rs|\.slint|\.py|\.sh|\.toml|\.json))"
    r":(\d+)(?:-(\d+))?"
)

# Directories searched for bare-filename / module-relative resolution.
SEARCH_ROOTS = ("crates", "ui")

# Anchor needles: existence + in-range is not enough. A reference is only
# trustworthy if the cited lines contain the construct the manual claims
# (T-FIX-2019739, audit R1743-4 F1: four ch08 references pointed at real but
# unrelated lines and passed every gate). Every manual reference to a file
# whose path ends with a key below must find its needle inside the cited
# lines, so both a stale line number and a shifted implementation turn red.
ANCHOR_NEEDLES = {
    ("host/exports_library.rs", 6217, 6243): ("get_export_wav_bit_depth_auto",),
    ("dialogs/export_wav_dialog.slint", 30, 30): ("bit-depth-options",),
    # ch03's negative claim: the run button carries no `enabled:` binding at all.
    ("dialogs/export_wav_dialog.slint", 1276, 1276): ("export-wav-run-button",),
    ("musicxml_export.rs", 344, 344): ("note-lyrics-not-exported",),
    ("als.rs", 506, 506): ("LOSS_UNMAPPED_PREFIX",),
}


def anchor_needles(ref_path: str, start: int, end: int) -> tuple[str, ...]:
    """Needles for this exact citation (any one suffices); () when unanchored."""
    for (suffix, a, b), needles in ANCHOR_NEEDLES.items():
        if (a, b) == (start, end) and (ref_path == suffix or ref_path.endswith("/" + suffix)):
            return needles
    return ()


def resolve(repo: Path, ref_path: str) -> tuple[Path | None, str]:
    """Resolve a reference path to a real file. Returns (path, how)."""
    # 1. Repo-root-relative.
    cand = repo / ref_path
    if cand.is_file():
        return cand, "root-relative"
    # 2. Module-relative under crates/yeban-app/src/.
    cand = repo / "crates" / "yeban-app" / "src" / ref_path
    if cand.is_file():
        return cand, "yeban-app/src-relative"
    # 3. Bare filename or suffix match anywhere under SEARCH_ROOTS.
    matches = []
    for root in SEARCH_ROOTS:
        for p in (repo / root).rglob("*"):
            if p.is_file() and p.as_posix().endswith("/" + ref_path):
                matches.append(p)
            elif p.is_file() and p.name == ref_path and "/" not in ref_path:
                matches.append(p)
    matches = sorted(set(matches))
    if len(matches) == 1:
        return matches[0], "basename/suffix"
    if len(matches) > 1:
        return None, f"ambiguous ({len(matches)} matches)"
    return None, "not found"



def line_count(path: Path) -> int:
    with open(path, encoding="utf-8", errors="replace") as f:
        return sum(1 for _ in f)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--root", default=".", help="repo root (default: .)")
    ap.add_argument("--volume", default=None, help="only scan one manual-latex volume")
    ap.add_argument("--include-md", action="store_true",
                    help="also scan docs/manual/ (Markdown manual)")
    ap.add_argument("--self-test", action="store_true",
                    help="red-control: corrupt one anchor and assert this gate fails")
    args = ap.parse_args()

    repo = Path(args.root).resolve()
    manual = repo / "docs" / "manual-latex"
    roots = [manual / args.volume] if args.volume else [manual]
    if args.include_md:
        roots.append(repo / "docs" / "manual")

    if args.self_test:
        ANCHOR_NEEDLES[("host/exports_library.rs", 6217, 6243)] = (
            "SENTINEL-THAT-CANNOT-EXIST",
        )
        print("self-test: poisoned one anchor needle, expecting FAIL")
    failures: list[str] = []
    total = 0
    checked_files = 0
    for scan_root in roots:
        if not scan_root.is_dir():
            failures.append(f"scan root missing: {scan_root}")
            continue
        for tex in sorted(scan_root.rglob("*.tex")) + sorted(scan_root.rglob("*.md")):
            checked_files += 1
            rel = tex.relative_to(repo).as_posix()
            try:
                text = tex.read_text(encoding="utf-8")
            except OSError as exc:
                failures.append(f"{rel}: unreadable ({exc})")
                continue
            for lineno, line in enumerate(text.splitlines(), start=1):
                # TeX escapes underscores in filenames (drum\_pattern.rs);
                # unescape before matching so the ref resolves to the real file.
                line = line.replace("\\_", "_")
                for m in REF_RE.finditer(line):
                    total += 1
                    ref_path, start, end = m.group(1), int(m.group(2)), m.group(3)
                    end = int(end) if end else start
                    target, how = resolve(repo, ref_path)
                    if target is None:
                        failures.append(
                            f"{rel}:{lineno}: {ref_path}:{start}"
                            + (f"-{end}" if end != start else "")
                            + f" -> {how}"
                        )
                        continue
                    n = line_count(target)
                    if start < 1 or end > n or start > end:
                        failures.append(
                            f"{rel}:{lineno}: {ref_path}:{start}"
                            + (f"-{end}" if end != start else "")
                            + f" -> {target.relative_to(repo)} has {n} lines"
                            + f" (resolved {how})"
                        )
                        continue
                    needles = anchor_needles(ref_path, start, end)
                    if needles:
                        lines = target.read_text(
                            encoding="utf-8", errors="replace"
                        ).splitlines()
                        window = "\n".join(lines[start - 1 : end])
                        if not any(n in window for n in needles):
                            failures.append(
                                f"{rel}:{lineno}: {ref_path}:{start}"
                                + (f"-{end}" if end != start else "")
                                + f" -> cited lines contain none of {needles}"
                            )
    if checked_files == 0 or total == 0:
        failures.append(
            f"zero scan: checked {checked_files} manual files, {total} code references"
        )
    print(f"checked {checked_files} manual files, {total} code references")
    if failures:
        print(f"FAIL: {len(failures)} broken code reference(s):")
        for f in failures:
            print("  " + f)
        return 1
    print("PASS: all code references resolve to existing lines")
    return 0


if __name__ == "__main__":
    sys.exit(main())
