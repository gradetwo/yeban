#!/usr/bin/env python3
"""T-FIX-2019449: every `accessible-role: slider` element must expose a
complete accessible range (minimum + maximum + step) in its own element
block, so screen readers can announce limits and step, matching the
nine-language ch09 registration.

Named exemptions live in EXEMPT_IDS (accessible-id values) with a reason;
anything missing range props and not exempt is red. `--self-test` injects
a rangeless slider sample and asserts this gate goes red.
"""

from __future__ import annotations

import re
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
UI = REPO / "crates" / "yeban-app" / "ui"

# accessible-id -> reason. Empty: every slider currently carries its range.
EXEMPT_IDS: dict[str, str] = {}

REQUIRED = (
    "accessible-value-minimum",
    "accessible-value-maximum",
    "accessible-value-step",
)


def _mask(text: str) -> str:
    """Blank out string literals and // comments, preserving offsets."""
    out = list(text)
    i, n = 0, len(text)
    while i < n:
        if text.startswith("//", i):
            j = text.find("\n", i)
            j = n if j < 0 else j
            for k in range(i, j):
                out[k] = " "
            i = j
        elif text[i] == '"':
            j = i + 1
            while j < n and text[j] != '"':
                j += 2 if text[j] == "\\" else 1
            for k in range(i, min(j + 1, n)):
                if out[k] != "\n":
                    out[k] = " "
            i = j + 1
        else:
            i += 1
    return "".join(out)


def _spans(masked: str) -> list[tuple[int, int]]:
    """All brace-block spans (start, end) in masked text."""
    stack: list[int] = []
    spans: list[tuple[int, int]] = []
    for i, ch in enumerate(masked):
        if ch == "{":
            stack.append(i)
        elif ch == "}" and stack:
            spans.append((stack.pop(), i))
    return spans


def check_file(path: Path) -> list[str]:
    text = path.read_text(encoding="utf-8")
    masked = _mask(text)
    spans = _spans(masked)
    problems: list[str] = []
    for m in re.finditer(r"accessible-role:\s*slider\s*;", masked):
        enclosing = [s for s in spans if s[0] < m.start() < s[1]]
        if not enclosing:
            problems.append(f"{path}: slider outside any element block")
            continue
        start, end = min(enclosing, key=lambda s: s[1] - s[0])
        # Own props only: cut out direct child blocks.
        own = list(masked[start:end])
        children = [
            s
            for s in spans
            if start < s[0] and s[1] < end
            and not any(start < o[0] < s[0] and s[1] < o[1] < end for o in spans)
        ]
        for cs, ce in children:
            for k in range(cs - start, ce - start + 1):
                if own[k] != "\n":
                    own[k] = " "
        own_text = "".join(own)
        id_match = re.search(
            r'accessible-id:\s*"([^"]*)"', text[start:end]
        )
        acc_id = id_match.group(1) if id_match else "<no-id>"
        if acc_id in EXEMPT_IDS:
            continue
        missing = [p for p in REQUIRED if not re.search(rf"{p}\s*:", own_text)]
        if missing:
            line = text.count("\n", 0, m.start()) + 1
            problems.append(
                f"{path.relative_to(REPO) if path.is_relative_to(REPO) else path}"
                f":{line} slider {acc_id!r} missing {', '.join(missing)}"
            )
    return problems


def run(root: Path) -> int:
    problems: list[str] = []
    total = 0
    for path in sorted(root.rglob("*.slint")):
        total += len(
            re.findall(r"accessible-role:\s*slider\s*;", _mask(path.read_text(encoding="utf-8")))
        )
        problems.extend(check_file(path))
    if problems:
        print(f"FAIL: {len(problems)} slider(s) without complete accessible range:")
        for p in problems:
            print(f"  {p}")
        return 1
    print(f"OK: {total} slider(s), all expose minimum/maximum/step "
          f"({len(EXEMPT_IDS)} named exemption(s))")
    return 0


def self_test() -> int:
    sample = (
        "component X inherits Rectangle {\n"
        "    accessible-role: slider;\n"
        '    accessible-id: "self-test-rangeless";\n'
        "}\n"
    )
    with tempfile.TemporaryDirectory() as td:
        p = Path(td) / "sample.slint"
        p.write_text(sample, encoding="utf-8")
        problems = check_file(p)
    if not problems:
        print("FAIL: self-test rangeless slider was not flagged")
        return 1
    print("OK: self-test rangeless slider flagged red")
    return 0


if __name__ == "__main__":
    if "--self-test" in sys.argv[1:]:
        raise SystemExit(self_test())
    raise SystemExit(run(UI))
