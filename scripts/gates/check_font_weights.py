#!/usr/bin/env python3
"""Guard: every font weight the UI asks a packaged font family for must be packaged.

The manual side of this rule lives in `assets/fonts/LICENSES.md`; this script is the
machine check. It answers one question per text element: which family does this
element end up rendering with, and which weights does it request? A request for a
weight we do not ship is not a style detail — Slint then synthesises bold (blurry) or
falls back to a system family (different advance widths, so numeric columns stop
lining up). That is exactly the failure the font registry is supposed to prevent.

What it checks:
  1. manifest <-> disk: every bundled font item matches its recorded size and sha256.
  2. manifest <-> imports: every bundled font file is imported by `ui/tokens.slint`
     (an unimported ttf is bytes in the tree that never reach the binary).
  3. manifest <-> UI: every weight requested from a bundled family is one of the
     weights the manifest declares for that family.

Families are resolved through the component layer: `UiMonoText` sets
`font-family: Tokens.font-mono`, so an instance that overrides `font-weight` inherits
the mono family. Tokens (`Tokens.font-weight-semibold`) are resolved to their integers
from `tokens.slint`, and ternaries contribute every branch.

Usage: python3 scripts/gates/check_font_weights.py [--repo-root DIR]
Exit 0 clean, 1 on any finding.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
from pathlib import Path

TOKENS_REL = Path('crates/yeban-app/ui/tokens.slint')
UI_REL = Path('crates/yeban-app/ui')
MANIFEST_REL = Path('assets/fonts/manifest.json')

ELEMENT_START = re.compile(
    r'^\s*(?:(?P<name>[A-Za-z_][\w-]*)\s*:=\s*)?(?P<type>[A-Za-z_][\w-]*)'
    r'(?:\s+inherits\s+(?P<base>[A-Za-z_][\w-]*))?\s*\{')
FONT_FAMILY = re.compile(r'font-family\s*:\s*([^;]+);')
FONT_WEIGHT = re.compile(r'font-weight\s*:\s*([^;]+);')
WEIGHT_TOKEN = re.compile(r'font-weight-([A-Za-z][\w-]*)\s*:\s*(\d+)\s*;')
INT = re.compile(r'\b(\d{3})\b')


def strip_comment(line: str) -> str:
    out, in_str = [], False
    i = 0
    while i < len(line):
        ch = line[i]
        if ch == '"':
            in_str = not in_str
            out.append(ch)
        elif not in_str and line.startswith('//', i):
            break
        else:
            out.append(ch)
        i += 1
    return ''.join(out)


def weight_tokens(tokens_path: Path) -> dict[str, int]:
    text = tokens_path.read_text(encoding='utf-8')
    return {f'Tokens.font-weight-{m.group(1)}': int(m.group(2))
            for m in WEIGHT_TOKEN.finditer(text)}


def manifest_families(manifest_path: Path) -> dict[str, set[int]]:
    data = json.loads(manifest_path.read_text(encoding='utf-8'))
    fams: dict[str, set[int]] = {}
    for item in data.get('items', []):
        if not item.get('bundled'):
            continue
        fams.setdefault(item['family'], set()).add(int(item['weight']))
    return fams


def component_families(paths: list[Path]) -> dict[str, str]:
    """component name -> 'mono' | 'ui' | '', from `component X inherits Y { font-family: … }`."""
    fams: dict[str, str] = {}
    for path in paths:
        lines = [strip_comment(l) for l in path.read_text(encoding='utf-8').split('\n')]
        for i, line in enumerate(lines):
            m = re.match(r'\s*(?:export\s+)?component\s+([A-Za-z_][\w-]*)'
                         r'(?:\s+inherits\s+([A-Za-z_][\w-]*))?\s*\{', line)
            if not m:
                continue
            body = '\n'.join(lines[i:i + 12])
            fam = FONT_FAMILY.search(body)
            if fam:
                fams[m.group(1)] = 'mono' if 'font-mono' in fam.group(1) else 'ui'
    return fams


def blocks(path: Path):
    """Yield (start_line, end_line, type_name) for every element block in a file."""
    lines = [strip_comment(l) for l in path.read_text(encoding='utf-8').split('\n')]
    stack: list[tuple[int, str]] = []
    starts: dict[int, str] = {}
    for i, line in enumerate(lines):
        m = ELEMENT_START.match(line)
        depth_before = len(stack)
        if m:
            starts[i] = m.group('type')
        for ch in line:
            if ch == '{':
                stack.append((i, starts.get(i, '')))
            elif ch == '}' and stack:
                open_line, type_name = stack.pop()
                for k in range(open_line, i + 1):
                    starts.pop(k, None)
                if type_name:
                    yield open_line, i, type_name


def direct_properties(lines: list[str], start: int, end: int) -> str:
    """Only the lines that are direct properties of the element (not its children)."""
    depth = lines[start].count('{') - lines[start].count('}')
    out: list[str] = []
    for i in range(start + 1, end + 1):
        line = lines[i]
        if depth == 1:
            out.append(line)
        depth += line.count('{') - line.count('}')
        if depth <= 0:
            break
    return '\n'.join(out)


def element_weights(lines: list[str], start: int, end: int, tokens: dict[str, int],
                    fams: dict[str, str], type_name: str) -> list[int]:
    body = direct_properties(lines, start, end)
    fam = FONT_FAMILY.search(body)
    if fam:
        kind = 'mono' if 'font-mono' in fam.group(1) else 'ui'
    else:
        kind = fams.get(type_name, '')
    if kind != 'mono':
        return []
    weights: set[int] = set()
    for m in FONT_WEIGHT.finditer(body):
        expr = m.group(1)
        for tok, val in tokens.items():
            if tok in expr:
                weights.add(val)
                expr = expr.replace(tok, '')
        weights.update(int(w) for w in INT.findall(expr))
    if not weights and type_name != 'UiMonoText':
        weights.add(400)
    return sorted(weights)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument('--repo-root', default='.')
    args = ap.parse_args()
    root = Path(args.repo_root).resolve()

    findings: list[str] = []
    manifest_path = root / MANIFEST_REL
    data = json.loads(manifest_path.read_text(encoding='utf-8'))
    bundled = [i for i in data.get('items', []) if i.get('bundled')]

    tokens_path = root / TOKENS_REL
    tokens_src = tokens_path.read_text(encoding='utf-8')
    imports = set(re.findall(r'import\s+"([^"]+\.(?:ttf|otf|ttc))"', tokens_src))

    for item in bundled:
        rel = item['relative_path']
        path = root / rel
        if not path.exists():
            findings.append(f'manifest lists {rel} but the file is missing')
            continue
        blob = path.read_bytes()
        if len(blob) != item['size_bytes']:
            findings.append(f'{rel}: size {len(blob)} != manifest {item["size_bytes"]}')
        if hashlib.sha256(blob).hexdigest() != item['sha256']:
            findings.append(f'{rel}: sha256 does not match the manifest')
        rel_from_ui = '../../..' + '/' + rel if not rel.startswith('/') else rel
        if rel_from_ui not in imports and rel not in imports:
            findings.append(f'{rel}: bundled but not imported by {TOKENS_REL} '
                            '(the bytes would never reach the binary)')

    for imported in sorted(imports):
        target = (tokens_path.parent / imported).resolve()
        rel = target.relative_to(root).as_posix()
        if rel not in {i['relative_path'] for i in bundled}:
            findings.append(f'{TOKENS_REL} imports {rel} which is not a bundled manifest item')

    fams_by_family = manifest_families(manifest_path)
    uis = sorted((root / UI_REL).rglob('*.slint'))
    fams = component_families(uis)
    tokens = weight_tokens(tokens_path)
    mono_allowed = fams_by_family.get('JetBrains Mono', set())

    mono_elements = 0
    for path in uis:
        lines = [strip_comment(l) for l in path.read_text(encoding='utf-8').split('\n')]
        for start, end, type_name in blocks(path):
            weights = element_weights(lines, start, end, tokens, fams, type_name)
            if not weights:
                continue
            mono_elements += 1
            bad = sorted(set(weights) - mono_allowed)
            if bad:
                rel = path.relative_to(root).as_posix()
                findings.append(
                    f'{rel}:{start + 1} {type_name} asks font-mono for weight(s) '
                    f'{bad} but only {sorted(mono_allowed)} are packaged')

    for line in findings:
        print(f'[fail] {line}')
    print(f'OK: {mono_elements} mono text element(s), packaged mono weights '
          f'{sorted(mono_allowed)}, {len(bundled)} bundled font file(s) verified '
          f'(size+sha256+import)' if not findings else
          f'FAIL: {len(findings)} finding(s)')
    return 0 if not findings else 1


if __name__ == '__main__':
    sys.exit(main())
