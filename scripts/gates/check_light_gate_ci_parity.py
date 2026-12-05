#!/usr/bin/env python3
"""Meta gate: every Python gate reachable from `run-gates.sh light` must run in CI.

This closes the recurrence hole described in T-FIX-2006117: `checks` used to
call only a subset of the light gates, so a new local guard could stay green locally
and never run in CI.  The check is deliberately textual and zero-compile:

1. Parse the `light)` branch of `scripts/gates/run-gates.sh` and the functions it
   reaches (including `gate_docs` -> `gate_latex_table_terminators`).
2. Collect every `python3 scripts/...py` invocation in that reachable set.
3. Collect every `python3 scripts/...py` invocation in the `checks` job of
   `.github/workflows/ci.yml` (other jobs do not satisfy the CI contract).
4. Require the former to be a subset of the latter; name every missing script.

Exit 0 = CI covers the local light set; exit 1 = at least one gate is missing.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
RUN_GATES = ROOT / "scripts/gates/run-gates.sh"
CI = ROOT / ".github/workflows/ci.yml"

PYTHON_SCRIPT = re.compile(r"python3\s+(scripts/[^\s;|&]+\.py)")
FUNCTION = re.compile(r"^(gate_[A-Za-z0-9_]+)\(\)\s*\{", re.MULTILINE)


def strip_comments(text: str) -> str:
    """Drop shell/YAML full-line and trailing comments without touching quoted text."""
    lines = []
    for line in text.splitlines():
        quote = None
        out = []
        for ch in line:
            if quote:
                out.append(ch)
                if ch == quote:
                    quote = None
                continue
            if ch in "'\"":
                quote = ch
                out.append(ch)
                continue
            if ch == "#":
                break
            out.append(ch)
        lines.append("".join(out))
    return "\n".join(lines)


def function_bodies(text: str) -> dict[str, str]:
    """Return `gate_*` bodies by brace matching (shell functions here are simple)."""
    bodies: dict[str, str] = {}
    for match in FUNCTION.finditer(text):
        name = match.group(1)
        start = match.end() - 1
        depth = 0
        for index in range(start, len(text)):
            if text[index] == "{":
                depth += 1
            elif text[index] == "}":
                depth -= 1
                if depth == 0:
                    bodies[name] = text[match.end() : index]
                    break
    return bodies


def light_functions(text: str) -> set[str]:
    """Find the gate calls directly listed in the `light)` case branch."""
    branch = re.search(r"^\s*light\)\s*$(.*?)^\s*;;", text, re.MULTILINE | re.DOTALL)
    if not branch:
        raise SystemExit("[red] run-gates.sh: `light)` branch not found")
    return set(re.findall(r"^\s*(gate_[A-Za-z0-9_]+)\s*$", branch.group(1), re.MULTILINE))


def reachable_scripts(text: str) -> set[str]:
    bodies = function_bodies(text)
    reached: set[str] = set()
    stack = list(light_functions(text))
    while stack:
        name = stack.pop()
        if name in reached:
            continue
        reached.add(name)
        body = bodies.get(name, "")
        stack.extend(re.findall(r"\b(gate_[A-Za-z0-9_]+)\b", body))
    scripts: set[str] = set()
    for name in reached:
        scripts.update(PYTHON_SCRIPT.findall(bodies.get(name, "")))
    return scripts


def checks_job(text: str) -> str:
    """Return the body of the top-level `checks:` job, stopping at the next job."""
    match = re.search(r"^  checks:\s*$", text, re.MULTILINE)
    if not match:
        raise SystemExit("[red] ci.yml: `checks:` job not found")
    rest = text[match.end() :]
    end = re.search(r"^  [A-Za-z0-9_-]+:\s*$", rest, re.MULTILINE)
    return rest[: end.start()] if end else rest


def main() -> int:
    for path in (RUN_GATES, CI):
        if not path.is_file():
            print(f"[red] missing {path.relative_to(ROOT)}")
            return 1
    local = reachable_scripts(strip_comments(RUN_GATES.read_text(encoding="utf-8")))
    ci_text = strip_comments(CI.read_text(encoding="utf-8"))
    ci = set(PYTHON_SCRIPT.findall(checks_job(ci_text)))
    missing = sorted(local - ci)
    print(f"light scripts: {len(local)}; ci checks scripts: {len(ci)}")
    for script in sorted(local):
        print(f"  {'[ok]' if script in ci else '[MISSING]'} {script}")
    if missing:
        print(f"[red] CI checks missing {len(missing)} light gate(s):")
        for script in missing:
            print(f"  - {script}")
        return 1
    print("[ok] every Python gate reachable from `run-gates.sh light` runs in CI checks")
    return 0


if __name__ == "__main__":
    sys.exit(main())
