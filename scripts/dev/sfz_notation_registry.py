#!/usr/bin/env python3
"""Generate and validate the SFZ notation registry.

The registry is a generated artifact. It records every *written* key spelling
found in a physical ``.sfz`` file together with the sample reference as it can
be resolved through ``assets/samples/manifest.json``.

This tool deliberately does not infer a sample root from a filename.  A WAV
root is only accepted from the WAV ``smpl`` chunk (``dwMIDIUnityNote``).  In the
current registry-only checkout there are no audio bytes, so all rows are
``unverified``; that is not a pass.

Standard library only.  Do not hand-edit the CSV.
"""

from __future__ import annotations

import argparse
import bisect
import csv
import json
import re
import struct
import sys
from pathlib import Path
from typing import Iterable, Sequence

REPO_ROOT = Path(__file__).resolve().parents[2]
SAMPLES_ROOT = REPO_ROOT / "assets" / "samples"
REGISTRY_PATH = REPO_ROOT / "docs" / "ledger" / "sfz-notation-registry.csv"
REPORT_PATH = REPO_ROOT / "docs" / "ledger" / "sfz-notation-registry-report.md"
MANIFEST_PATH = SAMPLES_ROOT / "manifest.json"

COLUMNS = [
    "instrument",
    "sfz_path",
    "sample_path",
    "written_key",
    "spelling",
    "octave_shift",
    "sample_root_midi",
    "evidence_source",
    "verdict",
]
KEY_OPCODES = ("key", "lokey", "hikey", "pitch_keycenter")
ALLOWED_OCTAVE = {"-24", "-12", "0", "+12", "+24", "null"}
ALLOWED_VERDICT = {"match", "mismatch", "unverified"}
ALLOWED_SPELLING = {"name", "number"}

HEADER_RE = re.compile(r"<([A-Za-z][A-Za-z0-9_]*)>")
OPCODE_RE = re.compile(r"(?<![A-Za-z0-9_])([A-Za-z_][A-Za-z0-9_]*)\s*=")
INCLUDE_RE = re.compile(r'#include\s+"([^"]+)"', re.IGNORECASE)
DEFINE_RE = re.compile(r"\s*#define\s+(\$[A-Za-z_][A-Za-z0-9_]*)\s+(.*?)\s*$", re.IGNORECASE)
NAME_RE = re.compile(r"^([A-Ga-g])([#b]?)([+-]?[0-9]+)?$")
NUMBER_RE = re.compile(r"^[+-]?[0-9]+$")


def strip_comments(text: str) -> str:
    """Remove ``//`` and ``/* ... */`` comments outside quoted strings."""
    out: list[str] = []
    i = 0
    quote = False
    while i < len(text):
        ch = text[i]
        if ch == '"':
            quote = not quote
            out.append(ch)
            i += 1
            continue
        if not quote and text.startswith("//", i):
            nl = text.find("\n", i)
            if nl < 0:
                break
            i = nl
            continue
        if not quote and text.startswith("/*", i):
            end = text.find("*/", i + 2)
            i = len(text) if end < 0 else end + 2
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def iter_opcodes(segment: str) -> Iterable[tuple[str, str]]:
    """Yield ``(opcode, value)`` from a header body.

    Sample values with spaces are legal in the corpus, so a value is the text
    from ``=`` to the next ``name=`` token, not merely the next whitespace.
    """
    segment = HEADER_RE.sub(" ", segment)
    starts = list(OPCODE_RE.finditer(segment))
    for idx, match in enumerate(starts):
        end = starts[idx + 1].start() if idx + 1 < len(starts) else len(segment)
        value = segment[match.end() : end].strip().strip("\"'")
        yield match.group(1), value


def classify_spelling(value: str) -> str | None:
    value = value.strip().strip("\"'")
    if NAME_RE.fullmatch(value):
        return "name"
    if NUMBER_RE.fullmatch(value):
        return "number"
    return None


def note_to_midi(value: str) -> int | None:
    match = NAME_RE.fullmatch(value.strip())
    if not match or not match.group(3):
        return None
    pc = {"c": 0, "d": 2, "e": 4, "f": 5, "g": 7, "a": 9, "b": 11}[match.group(1).lower()]
    accidental = match.group(2)
    if accidental == "#":
        pc += 1
    elif accidental == "b":
        pc -= 1
    octave = int(match.group(3))
    midi = (octave + 1) * 12 + pc
    return midi if 0 <= midi <= 127 else None


def read_wav_smpl_root(path: Path) -> int | None:
    """Return ``dwMIDIUnityNote`` from a RIFF/WAVE ``smpl`` chunk, else None."""
    if not path.is_file() or path.suffix.lower() != ".wav":
        return None
    try:
        with path.open("rb") as handle:
            data = handle.read()
        if len(data) < 12 or data[:4] != b"RIFF" or data[8:12] != b"WAVE":
            return None
        pos = 12
        while pos + 8 <= len(data):
            chunk_id = data[pos : pos + 4]
            size = struct.unpack_from("<I", data, pos + 4)[0]
            body = pos + 8
            if chunk_id == b"smpl" and size >= 16 and body + 16 <= len(data):
                midi = struct.unpack_from("<I", data, body + 12)[0]
                return midi if 0 <= midi <= 127 else None
            pos = body + size + (size & 1)
    except OSError:
        return None
    return None


def scan_defines(text: str) -> dict[str, str]:
    out: dict[str, str] = {}
    for line in strip_comments(text).splitlines():
        match = DEFINE_RE.match(line)
        if match:
            out[match.group(1)] = match.group(2).strip()
    return out


def collect_file_macros(path: Path, seen: set[Path] | None = None, depth: int = 0) -> dict[str, str]:
    """Collect defines from a file and its includes (macro scope approximation)."""
    seen = set() if seen is None else seen
    if depth > 12 or path in seen or not path.is_file():
        return {}
    seen = seen | {path}
    text = path.read_text(errors="replace")
    macros = scan_defines(text)
    for match in INCLUDE_RE.finditer(text):
        target = path.parent / match.group(1)
        if target.is_file():
            macros.update(collect_file_macros(target, seen, depth + 1))
    return macros


def expand_macros(text: str, macros: dict[str, str]) -> tuple[str, list[str]]:
    unresolved: list[str] = []
    for _ in range(8):
        changed = False

        def repl(match: re.Match[str]) -> str:
            nonlocal changed
            name = match.group(0)
            if name in macros:
                changed = True
                return macros[name]
            return name

        text = re.sub(r"\$[A-Za-z_][A-Za-z0-9_]*", repl, text)
        if not changed:
            break
    for name in re.findall(r"\$[A-Za-z_][A-Za-z0-9_]*", text):
        if name not in unresolved:
            unresolved.append(name)
    return text, unresolved


def load_manifest(path: Path = MANIFEST_PATH) -> tuple[dict[str, dict], dict[tuple[str, str], list[str]], dict[str, list[str]]]:
    payload = json.loads(path.read_text())
    items = {entry["relative_path"]: entry for entry in payload["items"]}
    by_basename: dict[tuple[str, str], list[str]] = {}
    by_basename_any: dict[str, list[str]] = {}
    for rel, entry in items.items():
        instrument = str(entry.get("instrument") or "")
        base = rel.rsplit("/", 1)[-1].lower()
        by_basename.setdefault((instrument, base), []).append(rel)
        by_basename_any.setdefault(base, []).append(rel)
    return items, by_basename, by_basename_any


def normalize_ref(ref: str) -> str:
    return ref.strip().strip("\"'").replace("\\", "/")


def resolve_sample(
    sfz_path: Path,
    sample_ref: str,
    default_path: str,
    instrument: str,
    items: dict[str, dict],
    by_basename: dict[tuple[str, str], list[str]],
    by_basename_any: dict[str, list[str]],
) -> tuple[str | None, str]:
    """Resolve a sample ref to a manifest relative path, or a loud reason."""
    ref = normalize_ref(sample_ref)
    if ref == "*silence":
        return None, "silence"
    if not ref:
        return None, "empty-sample-ref"
    if ref.startswith("/") or re.match(r"^[A-Za-z]:", ref):
        return None, "absolute-sample-ref"

    dp = normalize_ref(default_path)
    instrument_root = SAMPLES_ROOT / instrument
    bases: list[Path] = [sfz_path.parent]
    for parent in sfz_path.parents:
        bases.append(parent)
        if parent == instrument_root:
            break
    bases.append(instrument_root)

    candidates: list[Path] = []
    for base in bases:
        for prefix in (dp, ""):
            if not prefix and not ref:
                continue
            candidates.append(base / prefix / ref)
    candidates.append(instrument_root / dp / ref)
    candidates.append(instrument_root / ref)

    low_items = {key.lower(): key for key in items}
    for candidate in candidates:
        try:
            rel = candidate.resolve().relative_to(REPO_ROOT.resolve()).as_posix()
        except (OSError, ValueError):
            continue
        if rel in items:
            return rel, "manifest-exact"
        if rel.lower() in low_items:
            return low_items[rel.lower()], "manifest-casefold"

    ref_norm = ref.lstrip("./")
    base_name = ref_norm.rsplit("/", 1)[-1].lower()
    per_instrument = by_basename.get((instrument, base_name), [])
    if len(per_instrument) == 1:
        return per_instrument[0], "manifest-unique-basename"
    if len(per_instrument) > 1:
        return None, f"manifest-ambiguous-basename({len(per_instrument)})"
    global_hits = by_basename_any.get(base_name, [])
    if len(global_hits) == 1:
        return global_hits[0], "manifest-unique-basename-global"
    if len(global_hits) > 1:
        return None, f"manifest-ambiguous-basename-global({len(global_hits)})"
    return None, "manifest-no-entry"


def parse_regions(text: str, source_rel: str) -> tuple[list[dict], list[dict], dict]:
    """Parse physical regions. Returns regions, unsupported headers, stats."""
    clean = strip_comments(text)
    matches = list(HEADER_RE.finditer(clean))
    line_starts = [0] + [idx + 1 for idx, char in enumerate(clean) if char == "\n"]
    global_scope: dict[str, str] = {}
    master_scope: dict[str, str] = {}
    group_scope: dict[str, str] = {}
    control: dict[str, str] = {}
    regions: list[dict] = []
    unsupported: list[dict] = []
    stats = {"headers": 0, "regions": 0, "regions_without_key": 0}

    for idx, match in enumerate(matches):
        header = match.group(1).lower()
        end = matches[idx + 1].start() if idx + 1 < len(matches) else len(clean)
        body = clean[match.end() : end]
        pairs = list(iter_opcodes(body))
        kv = {key.lower(): value for key, value in pairs}
        stats["headers"] += 1
        line = bisect.bisect_right(line_starts, match.start())

        if header == "global":
            global_scope = kv
            master_scope = dict(global_scope)
            group_scope = dict(master_scope)
        elif header == "master":
            master_scope = {**global_scope, **kv}
            group_scope = dict(master_scope)
        elif header == "group":
            group_scope = {**master_scope, **kv}
        elif header == "control":
            control.update(kv)
        elif header == "region":
            stats["regions"] += 1
            effective = {**global_scope, **master_scope, **group_scope, **control, **kv}
            region = {
                "source_rel": source_rel,
                "line": line,
                "opcodes": kv,
                "effective": effective,
            }
            regions.append(region)
            if not any(key in kv for key in KEY_OPCODES):
                stats["regions_without_key"] += 1
        elif header in {"curve", "effect", "midi"}:
            pass
        else:
            unsupported.append({"source_rel": source_rel, "line": line, "header": header})

    return regions, unsupported, stats


def make_evidence(
    source_rel: str,
    line: int,
    opcode: str,
    written: str,
    sample_rel: str,
    root_midi: int | None,
    reason: str,
) -> str:
    root = "null" if root_midi is None else str(root_midi)
    return (
        f"sfz:{source_rel}:{line}:{opcode}={written};"
        f"manifest:{sample_rel};wav_smpl:dwMIDIUnityNote={root};reason:{reason}"
    )


def build_registry(
    samples_root: Path = SAMPLES_ROOT,
    manifest_path: Path = MANIFEST_PATH,
) -> tuple[list[dict], dict]:
    items, by_basename, by_basename_any = load_manifest(manifest_path)
    sfz_paths = sorted(samples_root.rglob("*.sfz"))
    global_define_values: dict[str, set[str]] = {}
    for path in sfz_paths:
        for name, value in scan_defines(path.read_text(errors="replace")).items():
            global_define_values.setdefault(name, set()).add(value)
    global_macros = {
        name: next(iter(values))
        for name, values in global_define_values.items()
        if len(values) == 1
    }

    rows: list[dict] = []
    sample_cache: dict[tuple[str, str, str, str], tuple[str | None, str]] = {}
    root_cache: dict[str, int | None] = {}
    unresolved_samples: list[dict] = []
    unparsed_keys: list[dict] = []
    unknown_headers: list[dict] = []
    no_sample_regions = 0
    silence_regions = 0
    name_files: set[str] = set()
    name_declarations = 0
    numeric_declarations = 0
    numeric_only_files = 0
    total_regions = 0
    regions_without_key = 0

    for path in sfz_paths:
        rel = path.relative_to(REPO_ROOT).as_posix()
        manifest_entry = items.get(rel, {})
        instrument = str(manifest_entry.get("instrument") or rel.split("/")[2])
        raw = path.read_text(errors="replace")
        macros = collect_file_macros(path)
        for name, value in global_macros.items():
            macros.setdefault(name, value)
        expanded, unresolved_macros = expand_macros(raw, macros)
        regions, unsupported, stats = parse_regions(expanded, rel)
        total_regions += stats["regions"]
        regions_without_key += stats["regions_without_key"]
        unknown_headers.extend(unsupported)

        file_has_name = False
        for region in regions:
            for opcode in KEY_OPCODES:
                if opcode not in region["opcodes"]:
                    continue
                spelling = classify_spelling(region["opcodes"][opcode])
                if spelling == "name":
                    file_has_name = True
                    name_declarations += 1
                elif spelling == "number":
                    numeric_declarations += 1
        if file_has_name:
            name_files.add(rel)
        else:
            numeric_only_files += 1
            continue

        for region in regions:
            effective = region["effective"]
            written_scope = region["opcodes"]
            if not any(key in written_scope for key in KEY_OPCODES):
                continue
            sample_ref = effective.get("sample")
            if not sample_ref:
                no_sample_regions += 1
                continue
            if normalize_ref(sample_ref) == "*silence":
                silence_regions += 1
                continue
            cache_key = (rel, normalize_ref(sample_ref), effective.get("default_path", ""), instrument)
            if cache_key not in sample_cache:
                sample_cache[cache_key] = resolve_sample(
                    path,
                    sample_ref,
                    effective.get("default_path", ""),
                    instrument,
                    items,
                    by_basename,
                    by_basename_any,
                )
            sample_rel, sample_issue = sample_cache[cache_key]
            if sample_rel is None:
                unresolved_samples.append(
                    {
                        "sfz_path": rel,
                        "line": region["line"],
                        "sample_ref": normalize_ref(sample_ref),
                        "reason": sample_issue,
                    }
                )
                continue

            if sample_rel not in root_cache:
                root_cache[sample_rel] = read_wav_smpl_root(REPO_ROOT / sample_rel)
            root_midi = root_cache[sample_rel]
            for opcode in KEY_OPCODES:
                if opcode not in written_scope:
                    continue
                written = written_scope[opcode].strip().strip("\"'")
                spelling = classify_spelling(written)
                if spelling is None:
                    unparsed_keys.append(
                        {
                            "sfz_path": rel,
                            "line": region["line"],
                            "opcode": opcode,
                            "value": written,
                            "reason": "unparsed-key-value",
                        }
                    )
                    continue
                written_midi = note_to_midi(written) if spelling == "name" else None

                octave_shift = "null"
                if root_midi is None:
                    verdict = "unverified"
                    reason = "no-audio-bytes"
                elif spelling == "number":
                    verdict = "unverified"
                    reason = "number-spelling-not-octave-evidence"
                elif written_midi is None:
                    verdict = "unverified"
                    reason = "name-without-octave"
                else:
                    delta = root_midi - written_midi
                    if delta == 0:
                        verdict = "match"
                        octave_shift = "0"
                        reason = "exact-root-match"
                    else:
                        verdict = "mismatch"
                        reason = "root-mismatch"
                        if delta in (-24, -12, 12, 24):
                            octave_shift = f"{delta:+d}"
                rows.append(
                    {
                        "instrument": instrument,
                        "sfz_path": rel,
                        "sample_path": sample_rel,
                        "written_key": written,
                        "spelling": spelling,
                        "octave_shift": octave_shift,
                        "sample_root_midi": "null" if root_midi is None else str(root_midi),
                        "evidence_source": make_evidence(
                            rel, region["line"], opcode, written, sample_rel, root_midi, reason
                        ),
                        "verdict": verdict,
                    }
                )

    counts = {
        "sfz_scanned": len(sfz_paths),
        "sfz_with_name_spelling": len(name_files),
        "sfz_numeric_only_skipped": numeric_only_files,
        "name_declarations": name_declarations,
        "numeric_declarations_all_files": numeric_declarations,
        "regions_total": total_regions,
        "regions_without_key": regions_without_key,
        "registry_rows": len(rows),
        "match": sum(1 for row in rows if row["verdict"] == "match"),
        "mismatch": sum(1 for row in rows if row["verdict"] == "mismatch"),
        "unverified": sum(1 for row in rows if row["verdict"] == "unverified"),
        "unresolved_samples": len(unresolved_samples),
        "unparsed_keys": len(unparsed_keys),
        "no_sample_regions": no_sample_regions,
        "silence_regions": silence_regions,
        "unknown_headers": len(unknown_headers),
        "manifest_items": len(items),
        "unresolved_macros": len(unresolved_macros),
    }
    issues = {
        "unresolved_samples": unresolved_samples,
        "unparsed_keys": unparsed_keys,
        "unknown_headers": unknown_headers,
        "unresolved_macros": unresolved_macros,
    }
    return rows, {"counts": counts, "issues": issues}


def write_registry(rows: Sequence[dict], path: Path = REGISTRY_PATH) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", newline="", encoding="utf-8") as handle:
        writer = csv.DictWriter(handle, fieldnames=COLUMNS, lineterminator="\n")
        writer.writeheader()
        for row in rows:
            writer.writerow(row)


def write_report(rows: Sequence[dict], summary: dict, path: Path = REPORT_PATH) -> None:
    counts = summary["counts"]
    issues = summary["issues"]
    lines = [
        "# SFZ 记谱注册表报告",
        "",
        "本文件由 `scripts/dev/sfz_notation_registry.py generate` 生成，不要手工编辑。",
        "",
        "## 对账",
        "",
        f"- 扫描 SFZ 文件：{counts['sfz_scanned']}",
        f"- 含音名写法（`key/lokey/hikey/pitch_keycenter`）的 SFZ：{counts['sfz_with_name_spelling']}",
        f"- 仅数字写法、按覆盖口径跳过且不进入注册表的 SFZ：{counts['sfz_numeric_only_skipped']}",
        f"- 音名声明数：{counts['name_declarations']}",
        f"- 全库数字 key 声明（仅计数，不进入注册表）：{counts['numeric_declarations_all_files']}",
        f"- 解析到的 region：{counts['regions_total']}",
        f"- 无 key 声明的 region：{counts['regions_without_key']}",
        f"- 注册表行数：{counts['registry_rows']}",
        f"- match：{counts['match']}",
        f"- mismatch：{counts['mismatch']}",
        f"- unverified：{counts['unverified']}",
        f"- 未解析 sample：{counts['unresolved_samples']}",
        f"- 未解析 key/opcode：{counts['unparsed_keys']}",
        f"- 无 sample 的 region：{counts['no_sample_regions']}",
        f"- `*silence` region：{counts['silence_regions']}",
        f"- 未识别 header：{counts['unknown_headers']}",
        "",
        "`match + mismatch + unverified = registry_rows`。`unverified` 不是通过。",
        "",
        "## Mismatch 可立线清单",
        "",
    ]
    mismatches = [row for row in rows if row["verdict"] == "mismatch"]
    if not mismatches:
        lines.append("当前为 0 行：本仓没有音频字节，所有行都无法取得 WAV `smpl` root。")
    else:
        for row in mismatches:
            lines.append(
                f"- `{row['sfz_path']}`：`{row['written_key']}` vs root "
                f"`{row['sample_root_midi']}`；证据 `{row['evidence_source']}`；"
                f"建议落点 `yeban-services` 采样根音校验/装载前诊断。"
            )

    lines.extend(
        [
            "",
            "## Unverified 原因汇总",
            "",
            "- `no-audio-bytes`：注册表行数全部属于此类；manifest 只有 registry-only 指针，没有 WAV/FLAC/OGG/MP3/AIF 字节。",
            "- `number-spelling-not-octave-evidence`：数字写法不作为八度证据；即使未来有音频，也不据此判 match。",
            "- `name-without-octave`：音名缺八度时无法换算 MIDI。",
            "- 未进入注册表的 region：无 sample、`*silence`、sample 无 manifest 条目；数量见上表。",
            "",
            "## 未解析 sample（响亮列出）",
            "",
        ]
    )
    if not issues["unresolved_samples"]:
        lines.append("无。")
    else:
        for issue in issues["unresolved_samples"]:
            lines.append(
                f"- `{issue['sfz_path']}:{issue['line']}` sample=`{issue['sample_ref']}` "
                f"reason=`{issue['reason']}`"
            )

    lines.extend(["", "## 未解析 key/opcode（响亮列出）", ""])
    if not issues["unparsed_keys"]:
        lines.append("无。")
    else:
        for issue in issues["unparsed_keys"]:
            lines.append(
                f"- `{issue['sfz_path']}:{issue['line']}` {issue['opcode']}=`{issue['value']}` "
                f"reason=`{issue['reason']}`"
            )

    lines.extend(["", "## 未识别 header", ""])
    if not issues["unknown_headers"]:
        lines.append("无。")
    else:
        for issue in issues["unknown_headers"]:
            lines.append(f"- `{issue['source_rel']}:{issue['line']}` `<{issue['header']}>`")

    lines.extend(["", "## 未解析宏", ""])
    if not issues["unresolved_macros"]:
        lines.append("无。")
    else:
        for macro in issues["unresolved_macros"]:
            lines.append(f"- `{macro}`")

    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def load_registry(path: Path = REGISTRY_PATH) -> list[dict[str, str]]:
    with path.open(newline="", encoding="utf-8") as handle:
        reader = csv.DictReader(handle)
        if reader.fieldnames != COLUMNS:
            raise ValueError(f"{path}: header mismatch: {reader.fieldnames!r}")
        return list(reader)


def validate_rows(
    rows: Sequence[dict[str, str]],
    manifest_items: dict[str, dict],
    repo_root: Path = REPO_ROOT,
) -> list[str]:
    errors: list[str] = []
    if not rows:
        errors.append("registry has no data rows")
        return errors

    for number, row in enumerate(rows, 2):
        label = f"row {number} ({row.get('sfz_path', '?')})"
        for column in COLUMNS:
            if column not in row:
                errors.append(f"{label}: missing column {column}")
        sfz_path = row.get("sfz_path", "")
        sample_path = row.get("sample_path", "")
        spelling = row.get("spelling", "")
        octave_shift = row.get("octave_shift", "")
        sample_root = row.get("sample_root_midi", "")
        verdict = row.get("verdict", "")
        evidence = row.get("evidence_source", "")
        written_key = row.get("written_key", "")

        if not (repo_root / sfz_path).is_file():
            errors.append(f"{label}: sfz_path missing: {sfz_path}")
        if sample_path not in manifest_items:
            errors.append(f"{label}: sample_path missing from manifest: {sample_path}")
        if spelling not in ALLOWED_SPELLING:
            errors.append(f"{label}: invalid spelling: {spelling!r}")
        if octave_shift not in ALLOWED_OCTAVE:
            errors.append(f"{label}: invalid octave_shift: {octave_shift!r}")
        if verdict not in ALLOWED_VERDICT:
            errors.append(f"{label}: invalid verdict: {verdict!r}")
        if not written_key:
            errors.append(f"{label}: empty written_key")
        if sample_root != "null":
            try:
                root = int(sample_root)
            except ValueError:
                errors.append(f"{label}: sample_root_midi is not integer/null: {sample_root!r}")
            else:
                if root < 0 or root > 127:
                    errors.append(f"{label}: sample_root_midi out of range: {root}")
        if verdict == "match":
            if sample_root == "null":
                errors.append(f"{label}: match without sample_root_midi")
            if "wav_smpl:dwMIDIUnityNote=" not in evidence:
                errors.append(f"{label}: match without WAV smpl evidence")
        if verdict == "mismatch" and sample_root == "null":
            errors.append(f"{label}: mismatch without sample_root_midi")

    counts = {verdict: sum(1 for row in rows if row.get("verdict") == verdict) for verdict in ALLOWED_VERDICT}
    if sum(counts.values()) != len(rows):
        errors.append(f"verdict counts do not sum to rows: {counts} != {len(rows)}")
    return errors


def validate_file(
    registry_path: Path = REGISTRY_PATH,
    manifest_path: Path = MANIFEST_PATH,
    repo_root: Path = REPO_ROOT,
) -> list[str]:
    rows = load_registry(registry_path)
    items, _, _ = load_manifest(manifest_path)
    return validate_rows(rows, items, repo_root)


def red_control(registry_path: Path = REGISTRY_PATH, manifest_path: Path = MANIFEST_PATH) -> list[str]:
    """Generate a temp registry with three planted bad rows; every one must fail."""
    rows = load_registry(registry_path)
    items, _, _ = load_manifest(manifest_path)
    if not rows:
        return ["base registry is empty"]
    base = dict(rows[0])
    bad_rows = [base, dict(base), dict(base)]
    bad_rows[0]["sfz_path"] = "assets/samples/__missing__.sfz"
    bad_rows[1]["octave_shift"] = "+6"
    bad_rows[2]["verdict"] = "match"
    bad_rows[2]["sample_root_midi"] = "null"
    errors = validate_rows(bad_rows, items, REPO_ROOT)
    expected = [
        "sfz_path missing",
        "invalid octave_shift",
        "match without sample_root_midi",
    ]
    missing = [needle for needle in expected if not any(needle in error for error in errors)]
    if missing:
        return [f"red control did not fail: {needle}" for needle in missing]
    return []


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command")
    gen = sub.add_parser("generate", help="generate CSV and report")
    gen.add_argument("--samples-root", type=Path, default=SAMPLES_ROOT)
    gen.add_argument("--manifest", type=Path, default=MANIFEST_PATH)
    gen.add_argument("--registry", type=Path, default=REGISTRY_PATH)
    gen.add_argument("--report", type=Path, default=REPORT_PATH)
    check = sub.add_parser("check", help="validate the generated CSV")
    check.add_argument("--registry", type=Path, default=REGISTRY_PATH)
    check.add_argument("--manifest", type=Path, default=MANIFEST_PATH)
    check.add_argument("--red-control", action="store_true")

    args = parser.parse_args(argv)
    if args.command == "generate":
        rows, summary = build_registry(args.samples_root, args.manifest)
        write_registry(rows, args.registry)
        write_report(rows, summary, args.report)
        print(json.dumps(summary["counts"], ensure_ascii=False, sort_keys=True))
        return 0
    if args.command == "check":
        errors = validate_file(args.registry, args.manifest)
        if args.red_control:
            red_errors = red_control(args.registry, args.manifest)
            if red_errors:
                errors.extend(red_errors)
            else:
                print("red-control: 3/3 planted bad rows rejected")
        if errors:
            for error in errors:
                print(f"ERROR: {error}", file=sys.stderr)
            return 1
        print("OK")
        return 0
    parser.print_help()
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
