#!/usr/bin/env python3
"""GUI beat-file import wiring gate (T-FIX-2019680).

Pins the single write path of the GUI beat import: the file menu entry must
reach the existing MCP tool ``yeban_import_beats`` through the proposal
machinery, and every translated catalogue must carry the new strings. The gate
fails loudly (non-zero exit) when any link of the chain is missing, when the GUI
layer grows a second tempo-map write path of its own, or when a catalogue is
missing a string -- a silently skipped check is a bug, not a pass.

Run from the repository root:  python3 scripts/gates/check_beat_import_wiring.py
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

#: Strings the GUI beat-import leg introduces; every catalogue must translate
#: them (Chinese is the source language and has no catalogue).
REQUIRED_MSGS = (
    "导入 beat 速度图文件",
    "导入 beat 速度图...",
    "已按 {} 建成待审提案：到提案抽屉「采纳」后才写速度图",
    "已按 {} 规划 beat 速度图，但工具面没有返回提案身份",
)

CATALOGUES = ("de-DE", "en-US", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU")


def read(rel: str) -> str:
    path = ROOT / rel
    if not path.is_file():
        raise SystemExit(f"FATAL: missing file {rel}")
    return path.read_text(encoding="utf-8")


def po_pairs(text: str) -> dict[str, str]:
    """Map msgid -> msgstr for a flat (non-plural) catalogue."""
    pairs: dict[str, str] = {}
    msgid: str | None = None
    for raw in text.splitlines():
        line = raw.strip()
        if line.startswith("msgid "):
            msgid = line[len("msgid ") :].strip()
        elif line.startswith("msgstr ") and msgid is not None:
            pairs[msgid.strip('"')] = line[len("msgstr ") :].strip().strip('"')
            msgid = None
    return pairs


def check_menu_and_callback(slint: str, failures: list[str]) -> None:
    if "callback import-beats();" not in slint:
        failures.append("app.slint: missing `callback import-beats();`")
    if not re.search(r'command-execute\(\s*"import-beats"\s*\)', slint):
        failures.append("app.slint: no menu item dispatching command-execute(\"import-beats\")")
    if not re.search(r"activated\s*=>\s*\{[^}]*import-beats", slint, re.S):
        failures.append("app.slint: the import-beats command is not wired from a MenuItem")


def check_host_chain(failures: list[str]) -> None:
    help_src = read("crates/yeban-app/src/host/aether_help.rs")
    if not re.search(r'"import-beats"\s*=>\s*ui\.invoke_import_beats\(\)', help_src):
        failures.append("aether_help.rs: no `\"import-beats\" => ui.invoke_import_beats()` dispatch")

    exports = read("crates/yeban-app/src/host/exports_library.rs")
    if "pub fn wire_beat_import" not in exports:
        failures.append("exports_library.rs: missing `pub fn wire_beat_import`")
    if "PickerTitle::BeatFile" not in exports:
        failures.append("exports_library.rs: beat import does not open the BeatFile picker")
    if "import_beats(" not in exports:
        failures.append("exports_library.rs: beat import does not call ProposalSource::import_beats")

    host_mod = read("crates/yeban-app/src/host/mod.rs")
    if "wire_beat_import" not in host_mod:
        failures.append("host/mod.rs: wire_beat_import is not re-exported")

    main_src = read("crates/yeban-app/src/main.rs")
    if not re.search(r"wire_beat_import\(", main_src):
        failures.append("main.rs: wire_beat_import is never called at start-up")

    picker = read("crates/yeban-app/src/file_picker.rs")
    if "BeatFile" not in picker:
        failures.append("file_picker.rs: PickerTitle::BeatFile is not defined")

    proposals = read("crates/yeban-app/src/proposals.rs")
    if "pub fn import_beats" not in proposals:
        failures.append("proposals.rs: missing `pub fn import_beats` on ProposalSource")

    mount = read("crates/yeban-app/src/mcp_mount.rs")
    if "pub fn import_beats" not in mount:
        failures.append("mcp_mount.rs: missing ProjectAuthorityHandle::import_beats")
    if '"yeban_import_beats"' not in mount:
        failures.append("mcp_mount.rs: the host leg must call the existing `yeban_import_beats` tool")

    http = read("crates/yeban-mcp/src/transport/http.rs")
    if "pub fn host_tool_call" not in http:
        failures.append("transport/http.rs: missing HttpServer::host_tool_call")


def check_no_second_write_path(failures: list[str]) -> None:
    """The GUI must not plan tempo ops itself: it only rides the proposal tool."""
    for rel in (
        "crates/yeban-app/src/host/exports_library.rs",
        "crates/yeban-app/src/proposals.rs",
        "crates/yeban-app/src/mcp_mount.rs",
    ):
        code = "\n".join(
            line for line in read(rel).splitlines() if not line.lstrip().startswith("//")
        )
        if "BeatImportProposal::plan_file" in code or "beat_import::" in code:
            failures.append(
                f"{rel}: the GUI leg reaches into the beat planner directly; "
                "it must go through `yeban_import_beats` only"
            )


def check_catalogues(failures: list[str]) -> None:
    for locale in CATALOGUES:
        rel = f"crates/yeban-app/translations/{locale}/LC_MESSAGES/yeban-app.po"
        pairs = po_pairs(read(rel))
        for msg in REQUIRED_MSGS:
            if msg not in pairs:
                failures.append(f"{locale}: msgid missing from catalogue: {msg}")
            elif not pairs[msg]:
                failures.append(f"{locale}: empty msgstr for: {msg}")
            elif pairs[msg] == msg:
                failures.append(f"{locale}: untranslated msgstr (identical to msgid): {msg}")


def main() -> int:
    failures: list[str] = []
    slint = read("crates/yeban-app/ui/app.slint")
    check_menu_and_callback(slint, failures)
    check_host_chain(failures)
    check_no_second_write_path(failures)
    check_catalogues(failures)

    if failures:
        print("check_beat_import_wiring: FAIL", file=sys.stderr)
        for item in failures:
            print(f"  - {item}", file=sys.stderr)
        return 1
    print(
        "check_beat_import_wiring: OK "
        f"(menu -> callback -> aether dispatch -> wire_beat_import -> import_beats -> "
        f"yeban_import_beats; {len(CATALOGUES)} catalogues x {len(REQUIRED_MSGS)} strings)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
