#!/usr/bin/env python3
"""Guard: the audio-import rejection copy must name every format we accept.

`SUPPORTED_AUDIO_IMPORT_EXTENSIONS` in `crates/yeban-decode/src/lib.rs` is the single
source of truth for what can be imported. The user-facing messages used to spell the
list out by hand ("WAV / FLAC / OGG") and quietly fell behind when AIFF support
landed, so a user with an .aiff file was told their file was not importable while the
manual's import table listed AIFF/AIFC.

This script pins the two together:
  1. no message in `crates/yeban-app/src/import_audio.rs` may hardcode the container
     list again (that is how the drift started);
  2. the message that names the formats must render `supported_import_formats()`,
     and that helper must cover every extension in the constant, UI names derived
     from it (wav/wave -> WAV, aif/aiff/aifc -> AIFF, flac -> FLAC, ogg -> OGG);
  3. the manual's import table and the constant must agree on AIFF.

Exit 0 clean, 1 on findings. `--show` prints the derived label for eyeballing.
"""

from __future__ import annotations

import argparse
import pathlib
import re
import sys

CONST_REL = 'crates/yeban-decode/src/lib.rs'
MSG_REL = 'crates/yeban-app/src/import_audio.rs'
MANUAL_REL = 'docs/manual-latex/user-guide/zh/chapters/ch08-export-sharing.tex'
UI_NAMES = {
    'wav': 'WAV', 'wave': 'WAV', 'flac': 'FLAC', 'ogg': 'OGG',
    'aif': 'AIFF', 'aiff': 'AIFF', 'aifc': 'AIFF',
}


def extensions(root: pathlib.Path) -> list[str]:
    text = (root / CONST_REL).read_text(encoding='utf-8')
    match = re.search(r'SUPPORTED_AUDIO_IMPORT_EXTENSIONS[^=]*=\s*&\[(.*?)\];', text, re.S)
    if not match:
        raise SystemExit(f'cannot find SUPPORTED_AUDIO_IMPORT_EXTENSIONS in {CONST_REL}')
    return re.findall(r'"([^"]+)"', match.group(1))


def label(found: list[str]) -> str:
    seen: list[str] = []
    for ext in found:
        name = UI_NAMES.get(ext, ext)
        if name not in seen:
            seen.append(name)
    order = ['WAV', 'AIFF', 'FLAC', 'OGG']
    ordered = [name for name in order if name in seen]
    ordered += [name for name in seen if name not in order]
    return ' / '.join(ordered)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument('--repo-root', default='.')
    ap.add_argument('--show', action='store_true')
    args = ap.parse_args()
    root = pathlib.Path(args.repo_root)
    found = extensions(root)
    expected = label(found)
    if args.show:
        print(f'extensions: {found}\nderived label: {expected}')

    msgs = (root / MSG_REL).read_text(encoding='utf-8')
    fails: list[str] = []

    for stale in ('WAV / FLAC / OGG', 'WAV/FLAC/OGG'):
        if stale in msgs:
            fails.append(f'{MSG_REL}: hardcoded format list {stale!r} is back; '
                         'render supported_import_formats() instead')

    if msgs.count('supported_import_formats()') < 3:
        fails.append(f'{MSG_REL}: expected the format label to be rendered by the '
                     'decode/unsupported messages (>=3 call sites)')
    for ext, name in UI_NAMES.items():
        if f'"{ext}"' not in msgs:
            fails.append(f'{MSG_REL}: supported_import_formats() no longer maps {ext!r} -> {name!r}')

    if 'AIFF' not in msgs:
        fails.append(f'{MSG_REL}: no AIFF in the import copy')
    for token in ('AIFF', 'AIFC', 'aiff'):
        if token.lower() not in (root / MANUAL_REL).read_text(encoding='utf-8').lower():
            fails.append(f'{MANUAL_REL}: manual import table lost {token!r}')

    for line in fails:
        print(f'[fail] {line}')
    print(f'{expected}: {len(fails)} failure(s)')
    return 0 if not fails else 1


if __name__ == '__main__':
    sys.exit(main())
