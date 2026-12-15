#!/usr/bin/env python3
"""Generate and validate the SFZ notation registry.

口径文档（手工维护，本脚本不写它）：``docs/ledger/sfz-notation-registry.md``；
本脚本只写 CSV 与 report（见下方 REGISTRY_PATH / REPORT_PATH）。

The registry is a generated artifact. It records every *written* key spelling
found in a physical ``.sfz`` file together with the sample reference as it can
be resolved through ``assets/samples/manifest.json``.

This tool deliberately does not infer a sample root from a filename.  A WAV
root is only accepted from the WAV ``smpl`` chunk (``dwMIDIUnityNote``).  In the
current registry-only checkout there are no audio bytes, so all rows are
``unverified``; that is not a pass.

Byte evidence comes from ``--sample-root <path>`` (or the
``SFZ_NOTATION_SAMPLE_ROOT`` environment variable when the flag is absent;
the flag wins).  The sample root mirrors the repo layout, so a sample
``assets/samples/<instrument>/.../x.wav`` is read from
``<sample-root>/assets/samples/<instrument>/.../x.wav``.  Bytes are only
accepted as evidence when their sha256 matches the manifest entry; a
mismatch (or missing bytes) is listed loudly and the row stays
``unverified``.  Fetched bytes live outside the repo and are never committed;
the registry-only policy is unchanged.

Root sources, per format: WAV reads the ``smpl`` chunk ``dwMIDIUnityNote``
(offset 12 in the chunk body); a WAV without a usable ``smpl`` chunk yields
no root.  FLAC/OGG/MP3/AIF carry no readable embedded root here, so they
yield ``null`` with a format reason.  No root is ever invented from a
filename.  Written keys convert to MIDI on the IPN scale (C4 = 60):
``midi = (octave + 1) * 12 + pitch-class``.

Standard library only.  Do not hand-edit the CSV.
"""

from __future__ import annotations

import argparse
import bisect
import csv
import hashlib
import json
import os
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
SAMPLE_ROOT_ENV = "SFZ_NOTATION_SAMPLE_ROOT"

COLUMNS = [
    "instrument",
    "sfz_path",
    "sample_path",
    "resolution_mode",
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
ALLOWED_RESOLUTION_MODES = {
    "manifest-exact",
    "manifest-casefold",
    "manifest-unique-basename",
    "manifest-unique-basename-global",
}

# Human-readable notes for unverified/match reasons, rendered in the report.
REASON_NOTES = {
    "no-audio-bytes": "没有提供 --sample-root，仓库里也没有音频字节。",
    "sample-root-missing": "已提供 --sample-root，但该 sample 字节不在其中（也不在仓库里）。",
    "sha256-mismatch": "字节存在，但 sha256 与 manifest 不一致，已拒绝作证据。",
    "no-smpl-chunk": "WAV 字节存在且 sha 一致，但没有可用的 smpl 块。",
    "non-wav-no-root-metadata": "非 WAV 字节存在且 sha 一致，但该格式没有可读的嵌入根音元数据。",
    "number-spelling-not-octave-evidence": "数字写法不作为八度证据；即使未来有音频，也不据此判 match。",
    "name-without-octave": "音名缺八度时无法换算 MIDI。",
    "exact-root-match": "written_key 换算 MIDI 与 WAV root 精确相等。",
    "root-mismatch": "WAV root 与 written_key 换算 MIDI 不相等。",
}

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


def sha256_file(path: Path) -> str:
    """Stream-hash a file. Bytes are only read, never executed."""
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def locate_sample_bytes(sample_rel: str, sample_root: Path | None, repo_root: Path) -> Path | None:
    """Return the byte file for a manifest sample, preferring --sample-root.

    The sample root mirrors the repo layout: ``<root>/assets/samples/...``.
    Bytes fetched for verification live outside the repo and are never
    committed; the registry-only policy is unchanged.
    """
    if sample_root is not None:
        candidate = sample_root / sample_rel
        if candidate.is_file():
            return candidate
    candidate = repo_root / sample_rel
    if candidate.is_file():
        return candidate
    return None


def sample_root_info(
    sample_rel: str,
    expected_sha256: str,
    sample_root: Path | None,
    repo_root: Path,
) -> dict:
    """Verify bytes for one sample and read an embedded root, if any.

    Returns ``{"status", "root_midi", "actual_sha256", "suffix"}`` where
    status is one of ``ok`` (WAV smpl root found), ``missing`` (no bytes),
    ``sha-mismatch`` (bytes present, sha256 differs from the manifest),
    ``no-smpl`` (WAV, sha ok, no usable smpl chunk) or ``non-wav``
    (sha ok, format carries no readable embedded root).
    """
    suffix = Path(sample_rel).suffix.lower()
    path = locate_sample_bytes(sample_rel, sample_root, repo_root)
    if path is None:
        return {"status": "missing", "root_midi": None, "actual_sha256": None, "suffix": suffix}
    actual = sha256_file(path)
    if actual != expected_sha256:
        return {"status": "sha-mismatch", "root_midi": None, "actual_sha256": actual, "suffix": suffix}
    if suffix != ".wav":
        return {"status": "non-wav", "root_midi": None, "actual_sha256": actual, "suffix": suffix}
    root = read_wav_smpl_root(path)
    if root is None:
        return {"status": "no-smpl", "root_midi": None, "actual_sha256": actual, "suffix": suffix}
    return {"status": "ok", "root_midi": root, "actual_sha256": actual, "suffix": suffix}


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
    repo_root: Path = REPO_ROOT,
    samples_root: Path = SAMPLES_ROOT,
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
    instrument_root = samples_root / instrument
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
            rel = candidate.resolve().relative_to(repo_root.resolve()).as_posix()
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
    byte_note: str = "",
) -> str:
    root = "null" if root_midi is None else str(root_midi)
    evidence = (
        f"sfz:{source_rel}:{line}:{opcode}={written};"
        f"manifest:{sample_rel};wav_smpl:dwMIDIUnityNote={root};reason:{reason}"
    )
    if byte_note:
        evidence += f";{byte_note}"
    return evidence


def build_registry(
    samples_root: Path = SAMPLES_ROOT,
    manifest_path: Path = MANIFEST_PATH,
    sample_root: Path | None = None,
    repo_root: Path | None = None,
) -> tuple[list[dict], dict]:
    if repo_root is None:
        if samples_root.name == "samples" and samples_root.parent.name == "assets":
            repo_root = samples_root.parent.parent
        else:
            repo_root = REPO_ROOT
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
    root_cache: dict[str, dict] = {}
    unresolved_samples: list[dict] = []
    unparsed_keys: list[dict] = []
    unknown_headers: list[dict] = []
    unresolved_macros: list[str] = []
    sha_mismatches: list[dict] = []
    missing_sample_bytes: list[dict] = []
    unverified_reason_counts: dict[str, int] = {}
    no_sample_regions = 0
    silence_regions = 0
    name_files: set[str] = set()
    name_declarations = 0
    numeric_declarations = 0
    numeric_only_files = 0
    total_regions = 0
    regions_without_key = 0

    for path in sfz_paths:
        rel = path.relative_to(repo_root).as_posix()
        manifest_entry = items.get(rel, {})
        instrument = str(manifest_entry.get("instrument") or rel.split("/")[2])
        raw = path.read_text(errors="replace")
        macros = collect_file_macros(path)
        for name, value in global_macros.items():
            macros.setdefault(name, value)
        expanded, file_unresolved_macros = expand_macros(raw, macros)
        for name in file_unresolved_macros:
            if name not in unresolved_macros:
                unresolved_macros.append(name)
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
            # Audit 513 F-02: numeric-only files contribute no registry
            # rows, but their regions ARE counted in the four full-corpus
            # counts below (no_sample / silence / unresolved samples /
            # unparsed keys). Do not skip the loop.
            numeric_only_files += 1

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
                    repo_root=repo_root,
                    samples_root=samples_root,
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

            if not file_has_name:
                # Audit 513 F-02: numeric-only files get full-corpus
                # counting only. Record unparseable key values, but build
                # no registry rows (and no byte-evidence work) for them.
                for opcode in KEY_OPCODES:
                    if opcode not in written_scope:
                        continue
                    written = written_scope[opcode].strip().strip("\"'")
                    if classify_spelling(written) is None:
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

            if sample_rel not in root_cache:
                expected_sha = str(items.get(sample_rel, {}).get("sha256") or "")
                root_cache[sample_rel] = sample_root_info(
                    sample_rel, expected_sha, sample_root, repo_root
                )
                info = root_cache[sample_rel]
                if info["status"] == "sha-mismatch":
                    sha_mismatches.append(
                        {
                            "sample_path": sample_rel,
                            "expected_sha256": expected_sha,
                            "actual_sha256": info["actual_sha256"],
                            "sfz_path": rel,
                            "line": region["line"],
                        }
                    )
                elif info["status"] == "missing" and sample_root is not None:
                    missing_sample_bytes.append(
                        {
                            "sample_path": sample_rel,
                            "sfz_path": rel,
                            "line": region["line"],
                        }
                    )
            info = root_cache[sample_rel]
            root_midi = info["root_midi"]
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
                status = info["status"]
                if status == "missing":
                    byte_note = "bytes=missing" if sample_root is not None else ""
                elif status == "sha-mismatch":
                    byte_note = f"sha256=mismatch;format={info['suffix'].lstrip('.')}"
                else:
                    byte_note = f"sha256=ok;format={info['suffix'].lstrip('.')}"
                if status == "missing":
                    verdict = "unverified"
                    reason = "sample-root-missing" if sample_root is not None else "no-audio-bytes"
                elif status == "sha-mismatch":
                    verdict = "unverified"
                    reason = "sha256-mismatch"
                elif status == "no-smpl":
                    verdict = "unverified"
                    reason = "no-smpl-chunk"
                elif status == "non-wav":
                    verdict = "unverified"
                    reason = "non-wav-no-root-metadata"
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
                if verdict == "unverified":
                    unverified_reason_counts[reason] = unverified_reason_counts.get(reason, 0) + 1
                rows.append(
                    {
                        "instrument": instrument,
                        "sfz_path": rel,
                        "sample_path": sample_rel,
                        "resolution_mode": sample_issue,
                        "written_key": written,
                        "spelling": spelling,
                        "octave_shift": octave_shift,
                        "sample_root_midi": "null" if root_midi is None else str(root_midi),
                        "evidence_source": make_evidence(
                            rel, region["line"], opcode, written, sample_rel, root_midi, reason, byte_note
                        ),
                        "verdict": verdict,
                    }
                )

    resolution_modes: dict[str, int] = {}
    for row in rows:
        mode = str(row["resolution_mode"])
        resolution_modes[mode] = resolution_modes.get(mode, 0) + 1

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
        "unverified_reasons": dict(sorted(unverified_reason_counts.items())),
        "resolution_modes": dict(sorted(resolution_modes.items())),
        "sample_root": str(sample_root) if sample_root is not None else None,
        "sha_checked": sum(1 for info in root_cache.values() if info["status"] != "missing"),
        "sha_ok": sum(
            1 for info in root_cache.values() if info["status"] in ("ok", "no-smpl", "non-wav")
        ),
        "sha_mismatch": sum(1 for info in root_cache.values() if info["status"] == "sha-mismatch"),
        "sample_bytes_missing": sum(
            1 for info in root_cache.values() if info["status"] == "missing"
        ),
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
        "sha_mismatches": sha_mismatches,
        "missing_sample_bytes": missing_sample_bytes,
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
        f"- 仅数字写法、不进入注册表的 SFZ：{counts['sfz_numeric_only_skipped']}",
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
        f"- 四项计数（未解析 sample、未解析 key/opcode、无 sample 的 region、`*silence` region）为全库统计，覆盖全部 {counts['sfz_scanned']} 个 SFZ（含仅数字写法文件）；注册表行仅含音名写法声明。",
        f"- 未识别 header：{counts['unknown_headers']}",
        "",
        "`match + mismatch + unverified = registry_rows`。`unverified` 不是通过。",
        "",
        "## Sample 路径解析模式",
        "",
        "`resolution_mode` 记录 SFZ 的 `sample` 引用如何落到 manifest 路径："
        "`manifest-exact` 为精确命中；`manifest-casefold` 为大小写归一；"
        "`manifest-unique-basename` / `manifest-unique-basename-global` 为按 basename 唯一回退。"
        "回退行的 `sample_path` 是 manifest 路径，不是 SFZ 里的字面引用。",
        "",
    ]
    resolution_modes = counts.get("resolution_modes", {})
    for mode, number in sorted(resolution_modes.items()):
        lines.append(f"- `{mode}`：{number} 行。")
    fallback_modes = ("manifest-unique-basename", "manifest-unique-basename-global")
    fallback_rows = [row for row in rows if row["resolution_mode"] in fallback_modes]
    if fallback_rows:
        fallback_paths = sorted({row["sfz_path"] for row in fallback_rows})
        shown = "、".join(f"`{path}`" for path in fallback_paths[:6])
        if len(fallback_paths) > 6:
            shown += f" 等 {len(fallback_paths)} 个"
        lines.append(
            f"- basename 唯一回退：{len(fallback_rows)} 行，涉及 {len(fallback_paths)} 个 SFZ：{shown}。"
        )
        lines.append(
            "- 回退行不能当作“精确路径”证据；例如 SitarSliding 的 "
            "`IndianStrings/Sitar/SsldNN.flac` 回退到 `105-Sitar/SsldNN.flac` 时，"
            "`resolution_mode` 必须显示 `manifest-unique-basename`。"
        )
    else:
        lines.append("- basename 唯一回退：0 行。")
    lines.extend(
        [
            "",
            "## Mismatch 可立线清单",
            "",
        ]
    )
    mismatches = [row for row in rows if row["verdict"] == "mismatch"]
    if not mismatches:
        if counts.get("sample_root"):
            lines.append(
                "当前为 0 行：已提供 sample root 并核对 sha，但没有行同时满足"
                "（WAV smpl root + 音名写法换算）而判 mismatch。"
            )
        else:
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
            "## Sample-root 字节核对",
            "",
            f"- sample root：`{counts.get('sample_root') or '未提供（干净基线：不读仓库外字节）'}`",
            f"- sha 已核对（去重 sample）：{counts.get('sha_checked', 0)}；"
            f"通过：{counts.get('sha_ok', 0)}；"
            f"不一致：{counts.get('sha_mismatch', 0)}；"
            f"缺字节：{counts.get('sample_bytes_missing', 0)}",
            "- 根音来源（逐格式）：WAV 取 `smpl` 块 `dwMIDIUnityNote`（块内偏移 12）；"
            "FLAC/OGG/MP3/AIF 无可读嵌入根音，写 `null`，原因 `non-wav-no-root-metadata`；"
            "WAV 无 smpl 时原因 `no-smpl-chunk`。",
            "- sha256 必须与 manifest 一致才可作证据；不一致的字节已拒绝，见下表。",
        ]
    )
    if issues.get("sha_mismatches"):
        for issue in issues["sha_mismatches"]:
            lines.append(
                f"- sha 不一致：`{issue['sample_path']}` manifest "
                f"`{issue['expected_sha256'][:16]}…` vs 字节 `{issue['actual_sha256'][:16]}…`"
            )
    else:
        lines.append("- sha 不一致：无。")
    if issues.get("missing_sample_bytes"):
        for issue in issues["missing_sample_bytes"]:
            lines.append(
                f"- 缺字节：`{issue['sample_path']}`（引自 `{issue['sfz_path']}:{issue['line']}`）"
            )
    elif counts.get("sample_root"):
        lines.append("- 缺字节：无。")
    else:
        lines.append("- 缺字节：未提供 sample root，不逐项列出（见 `no-audio-bytes` 原因计数）。")

    lines.extend(
        [
            "",
            "## Unverified 原因汇总",
            "",
        ]
    )
    reasons = counts.get("unverified_reasons", {})
    if reasons:
        for reason, number in sorted(reasons.items()):
            note = REASON_NOTES.get(reason, "")
            lines.append(f"- `{reason}`：{number} 行。{note}")
    else:
        lines.append("无 unverified 行。")
    lines.extend(
        [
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
    sample_root: Path | None = None,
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
        sample_root_midi = row.get("sample_root_midi", "")
        verdict = row.get("verdict", "")
        evidence = row.get("evidence_source", "")
        resolution_mode = row.get("resolution_mode", "")
        written_key = row.get("written_key", "")

        if not (repo_root / sfz_path).is_file():
            errors.append(f"{label}: sfz_path missing: {sfz_path}")
        if sample_path not in manifest_items:
            errors.append(f"{label}: sample_path missing from manifest: {sample_path}")
        if resolution_mode not in ALLOWED_RESOLUTION_MODES:
            errors.append(f"{label}: invalid resolution_mode: {resolution_mode!r}")
        if spelling not in ALLOWED_SPELLING:
            errors.append(f"{label}: invalid spelling: {spelling!r}")
        if octave_shift not in ALLOWED_OCTAVE:
            errors.append(f"{label}: invalid octave_shift: {octave_shift!r}")
        if verdict not in ALLOWED_VERDICT:
            errors.append(f"{label}: invalid verdict: {verdict!r}")
        if not written_key:
            errors.append(f"{label}: empty written_key")
        if sample_root_midi != "null":
            try:
                root = int(sample_root_midi)
            except ValueError:
                errors.append(f"{label}: sample_root_midi is not integer/null: {sample_root_midi!r}")
            else:
                if root < 0 or root > 127:
                    errors.append(f"{label}: sample_root_midi out of range: {root}")
        if verdict == "match":
            if sample_root_midi == "null":
                errors.append(f"{label}: match without sample_root_midi")
            if "wav_smpl:dwMIDIUnityNote=" not in evidence:
                errors.append(f"{label}: match without WAV smpl evidence")
        if verdict == "mismatch" and sample_root_midi == "null":
            errors.append(f"{label}: mismatch without sample_root_midi")

    counts = {verdict: sum(1 for row in rows if row.get("verdict") == verdict) for verdict in ALLOWED_VERDICT}
    if sum(counts.values()) != len(rows):
        errors.append(f"verdict counts do not sum to rows: {counts} != {len(rows)}")

    if sample_root is not None:
        errors.extend(validate_sample_bytes(rows, manifest_items, repo_root, sample_root))
    return errors


def validate_sample_bytes(
    rows: Sequence[dict[str, str]],
    manifest_items: dict[str, dict],
    repo_root: Path,
    sample_root: Path,
) -> list[str]:
    """Re-verify byte evidence under --sample-root.

    For every distinct sample: bytes that exist must sha-match the manifest
    (a mismatch is rejected as evidence); a match/mismatch row must have
    bytes present, sha ok, a WAV smpl root equal to ``sample_root_midi``,
    and a written key whose IPN conversion agrees with the verdict.  An
    unverified row that claims ``no-audio-bytes``/``sample-root-missing``
    while matching bytes exist is stale evidence and fails too.  A row that
    honestly reports ``sha256-mismatch`` while staying ``unverified`` is
    consistent and passes: the bytes were rejected as evidence, as claimed.
    """
    errors: list[str] = []
    checked: set[str] = set()
    for number, row in enumerate(rows, 2):
        sample_path = row.get("sample_path", "")
        if not sample_path or sample_path in checked:
            continue
        checked.add(sample_path)
        entry = manifest_items.get(sample_path)
        if entry is None:
            continue  # already reported by the structural pass
        verdict = row.get("verdict", "")
        evidence = row.get("evidence_source", "")
        reason = evidence.rsplit("reason:", 1)[-1].split(";")[0] if "reason:" in evidence else ""
        byte_path = locate_sample_bytes(sample_path, sample_root, repo_root)
        if byte_path is None:
            if verdict in ("match", "mismatch"):
                errors.append(
                    f"row {number} ({sample_path}): {verdict} without sample bytes under sample root"
                )
            continue
        expected = str(entry.get("sha256") or "")
        actual = sha256_file(byte_path)
        if actual != expected:
            if verdict == "unverified" and reason == "sha256-mismatch":
                continue  # honest rejection: bytes refused as evidence, as claimed
            errors.append(
                f"row {number} ({sample_path}): sha256 mismatch: manifest "
                f"{expected[:16]}... vs bytes {actual[:16]}... (rejected as evidence)"
            )
            continue
        if verdict in ("match", "mismatch"):
            root = read_wav_smpl_root(byte_path)
            if root is None:
                errors.append(f"row {number} ({sample_path}): {verdict} without WAV smpl root")
            elif str(root) != row.get("sample_root_midi", ""):
                errors.append(
                    f"row {number} ({sample_path}): {verdict} root mismatch: "
                    f"bytes say {root}, row says {row.get('sample_root_midi', '')}"
                )
            else:
                written_midi = (
                    note_to_midi(row.get("written_key", ""))
                    if row.get("spelling") == "name"
                    else None
                )
                if written_midi is None:
                    errors.append(
                        f"row {number} ({sample_path}): {verdict} without a convertible written_key"
                    )
                elif verdict == "match" and written_midi != root:
                    errors.append(
                        f"row {number} ({sample_path}): match but written_key "
                        f"{row.get('written_key', '')}={written_midi} != root {root} (IPN C4=60)"
                    )
                elif verdict == "mismatch" and written_midi == root:
                    errors.append(
                        f"row {number} ({sample_path}): mismatch but written_key "
                        f"{row.get('written_key', '')}={written_midi} == root {root} (IPN C4=60)"
                    )
        elif verdict == "unverified":
            if reason in ("no-audio-bytes", "sample-root-missing"):
                errors.append(
                    f"row {number} ({sample_path}): claims {reason} but bytes exist "
                    "under sample root with matching sha"
                )
    return errors


def validate_file(
    registry_path: Path = REGISTRY_PATH,
    manifest_path: Path = MANIFEST_PATH,
    repo_root: Path | None = None,
    sample_root: Path | None = None,
) -> list[str]:
    if repo_root is None:
        if (
            manifest_path.name == "manifest.json"
            and manifest_path.parent.name == "samples"
            and manifest_path.parent.parent.name == "assets"
        ):
            repo_root = manifest_path.parent.parent.parent
        else:
            repo_root = REPO_ROOT
    rows = load_registry(registry_path)
    items, _, _ = load_manifest(manifest_path)
    return validate_rows(rows, items, repo_root, sample_root)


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


def resolve_sample_root(args: argparse.Namespace) -> Path | None:
    """--sample-root wins; otherwise SFZ_NOTATION_SAMPLE_ROOT; else None."""
    if getattr(args, "sample_root", None):
        return args.sample_root
    env = os.environ.get(SAMPLE_ROOT_ENV)
    return Path(env) if env else None


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command")
    gen = sub.add_parser("generate", help="generate CSV and report")
    gen.add_argument("--samples-root", type=Path, default=SAMPLES_ROOT)
    gen.add_argument("--manifest", type=Path, default=MANIFEST_PATH)
    gen.add_argument("--registry", type=Path, default=REGISTRY_PATH)
    gen.add_argument("--report", type=Path, default=REPORT_PATH)
    gen.add_argument(
        "--sample-root",
        type=Path,
        default=None,
        help="directory holding retrieved sample bytes, mirroring assets/samples/; "
        f"or set {SAMPLE_ROOT_ENV} (flag wins)",
    )
    check = sub.add_parser("check", help="validate the generated CSV")
    check.add_argument("--registry", type=Path, default=REGISTRY_PATH)
    check.add_argument("--manifest", type=Path, default=MANIFEST_PATH)
    check.add_argument("--red-control", action="store_true")
    check.add_argument(
        "--sample-root",
        type=Path,
        default=None,
        help="re-verify byte evidence (sha256 + WAV smpl root) against this root; "
        f"or set {SAMPLE_ROOT_ENV} (flag wins)",
    )

    args = parser.parse_args(argv)
    if args.command == "generate":
        sample_root = resolve_sample_root(args)
        if sample_root is not None and not sample_root.is_dir():
            print(
                f"WARNING: --sample-root {sample_root} is not a directory; "
                "all bytes treated as missing",
                file=sys.stderr,
            )
        rows, summary = build_registry(args.samples_root, args.manifest, sample_root=sample_root)
        write_registry(rows, args.registry)
        write_report(rows, summary, args.report)
        print(json.dumps(summary["counts"], ensure_ascii=False, sort_keys=True))
        return 0
    if args.command == "check":
        sample_root = resolve_sample_root(args)
        if sample_root is not None and not sample_root.is_dir():
            print(
                f"WARNING: --sample-root {sample_root} is not a directory; "
                "all bytes treated as missing",
                file=sys.stderr,
            )
        errors = validate_file(args.registry, args.manifest, sample_root=sample_root)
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
