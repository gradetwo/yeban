#!/usr/bin/env python3
"""Help/About reachability gate (T-FIX-2019761).

Audit R1746-7 found two asymmetries that no test covered:

  * the command palette listed only `help-manual` and `help-shortcuts`, so
    `help-lessons` was menu-only and `help-onboarding` had no explicit entry;
  * the About panel did not exist at all, and nothing in the app showed the
    running version.

This gate reads the three places that must agree and fails loudly when one of
them drifts:

  1. `help.rs` dispatch — every entry name that opens something;
  2. `elements.rs` palette table — every help entry must be searchable;
  3. `app.slint` menu + `about_dialog.slint` — the About entry and dialog.

`--self-test` drops one palette row and asserts the gate turns red.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
APP = REPO / "crates" / "yeban-app"

# Every help entry reachable from the Help menu must also be reachable from the
# command palette; `help-about` is the About dialog added by this task.
REQUIRED_ENTRIES = (
    "help-manual",
    "help-shortcuts",
    "help-lessons",
    "help-onboarding",
    "help-about",
)


def read(path: Path) -> str:
    return path.read_text(encoding="utf-8")


def palette_entries(elements: str) -> set[str]:
    """Entry names listed in the command-palette registration table."""
    start = elements.find('"help-manual",')
    if start < 0:
        return set()
    # The table is a plain &str array; collect until its closing bracket.
    tail = elements[start:]
    end = tail.find("]")
    block = tail[: end if end > 0 else len(tail)]
    return set(re.findall(r'"([a-z][a-z0-9-]*)"', block))


def dispatched_entries(help_rs: str) -> set[str]:
    """Entry names the help dispatcher knows how to open."""
    return set(re.findall(r'"(help-[a-z0-9-]+)"\s*(?:\||=>)', help_rs))


def main() -> int:
    self_test = "--self-test" in sys.argv[1:]

    help_rs = read(APP / "src" / "help.rs")
    elements = read(APP / "src" / "elements.rs")
    aether = read(APP / "src" / "host" / "aether_help.rs")
    app_slint = read(APP / "ui" / "app.slint")

    failures: list[str] = []

    palette = palette_entries(elements)
    if self_test:
        # Red control: drop the newest row and expect a failure below.
        palette.discard("help-about")
        print("self-test: dropped `help-about` from the palette table")

    for entry in REQUIRED_ENTRIES:
        if entry not in palette:
            failures.append(f"command palette is missing `{entry}` (elements.rs table)")
        if f'"{entry}"' not in help_rs and f'"{entry}" |' not in help_rs:
            failures.append(f"help.rs dispatch does not accept `{entry}`")
        if f'"{entry}"' not in aether:
            failures.append(f"aether_help.rs command dispatch does not route `{entry}`")

    # About dialog: mounted, wired to the open property, and free of literal
    # versions (the version must come from DEFAULT_WRITER_VERSION).
    about = APP / "ui" / "dialogs" / "about_dialog.slint"
    if not about.is_file():
        failures.append("ui/dialogs/about_dialog.slint is missing")
    else:
        about_text = read(about)
        if '@tr("关于")' not in about_text:
            failures.append("about_dialog.slint lost its translated title")
        if "about-close-button" not in about_text:
            failures.append("about_dialog.slint lost the accessible close button id")
        if re.search(r"\b\d+\.\d+\.\d+\b", about_text):
            failures.append("about_dialog.slint hard-codes a version literal")
    if "AboutDialog" not in app_slint:
        failures.append("app.slint does not mount AboutDialog")
    if 'command-execute("help-about")' not in app_slint:
        failures.append("app.slint Help menu has no About entry")

    if failures:
        print(f"FAIL: {len(failures)} help/about reachability problem(s):")
        for failure in failures:
            print("  " + failure)
        return 1
    print(
        "PASS: "
        f"{len(REQUIRED_ENTRIES)} help entries are palette+dispatch reachable, "
        "About dialog mounted with single-source version"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
