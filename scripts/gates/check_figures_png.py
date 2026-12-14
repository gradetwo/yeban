#!/usr/bin/env python3
"""T-FIX-2019473 (audit 219 OBS-1): every manual figures PNG must be the
stored screenshot size 560x315 (16:9).

The LaTeX \\screenshot macro only checks that the file exists, so a
wrong-size capture used to be stored silently. This gate reads each
PNG's IHDR (and pHYs, for the DPI census) under
docs/manual-latex/*/figures/ and fails loudly, naming the file and the
expected/actual size. Missing pHYs is reported as unregistered, never
defaulted to 96/144 DPI. `--self-test` injects a wrong-size sample and
asserts this gate goes red.
"""

from __future__ import annotations

import struct
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
MANUAL = REPO / "docs" / "manual-latex"
EXPECTED = (560, 315)  # stored screenshot size, 16:9


def read_png_header(path: Path) -> tuple[int, int, int | None]:
    """(width, height, pHYs DPI or None) from IHDR + pHYs chunks."""
    data = path.read_bytes()
    if data[:8] != b"\x89PNG\r\n\x1a\n" or len(data) < 24:
        raise ValueError(f"{path}: not a PNG file")
    width, height = struct.unpack(">II", data[16:24])
    dpi: int | None = None
    offset = 8
    while offset + 8 <= len(data):
        length = struct.unpack(">I", data[offset : offset + 4])[0]
        kind = data[offset + 4 : offset + 8]
        if kind == b"pHYs" and length >= 9:
            x_ppm, _y_ppm, unit = struct.unpack(
                ">IIB", data[offset + 8 : offset + 17]
            )
            if unit == 1:  # pixels per metre
                dpi = round(x_ppm * 0.0254)
        if kind == b"IDAT":
            break
        offset += 12 + length
    return width, height, dpi


def check(root: Path) -> list[str]:
    problems: list[str] = []
    figures = sorted(root.glob("*/figures/*.png"))
    if not figures:
        return [f"no figures PNG found under {root} (parse failure, not a pass)"]
    dpi_counts: dict[int | None, int] = {}
    for path in figures:
        try:
            width, height, dpi = read_png_header(path)
        except (OSError, ValueError, struct.error) as err:
            problems.append(str(err))
            continue
        dpi_counts[dpi] = dpi_counts.get(dpi, 0) + 1
        if (width, height) != EXPECTED:
            shown = path.relative_to(REPO) if path.is_relative_to(REPO) else path
            problems.append(
                f"{shown}: expected "
                f"{EXPECTED[0]}x{EXPECTED[1]} (16:9), actual {width}x{height}"
            )
    census = ", ".join(
        f"{count} at {dpi} DPI" if dpi else f"{count} without pHYs (unregistered)"
        for dpi, count in sorted(dpi_counts.items(), key=lambda kv: (kv[0] is None, kv[0]))
    )
    print(f"figures PNG: {len(figures)} checked, pHYs census: {census}")
    return problems


def _png_bytes(width: int, height: int) -> bytes:
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    chunk = struct.pack(">I", len(ihdr)) + b"IHDR" + ihdr + b"\x00\x00\x00\x00"
    return b"\x89PNG\r\n\x1a\n" + chunk


def self_test() -> int:
    with tempfile.TemporaryDirectory() as tmp:
        figures = Path(tmp) / "user-guide" / "figures"
        figures.mkdir(parents=True)
        (figures / "ok.png").write_bytes(_png_bytes(*EXPECTED))
        (figures / "wrong-size.png").write_bytes(_png_bytes(1920, 1080))
        problems = check(Path(tmp))
    if len(problems) == 1 and "wrong-size.png" in problems[0]:
        print("self-test: wrong-size sample correctly red")
        return 0
    print(f"self-test FAILED: expected one red for wrong-size.png, got {problems}")
    return 1


def main() -> int:
    if "--self-test" in sys.argv[1:]:
        return self_test()
    problems = check(MANUAL)
    for problem in problems:
        print(f"ERROR: {problem}", file=sys.stderr)
    if problems:
        print(f"figures PNG gate: {len(problems)} problem(s)", file=sys.stderr)
        return 1
    print("figures PNG gate: all stored screenshots are 560x315 (16:9)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
