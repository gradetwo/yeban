#!/bin/sh
# Build one manual volume in any shipped language directory:
#   ./build.sh <volume> <language-dir>
# language-dir is one of zh, en, fr, de, es, pt-BR, ja, ko, ru.
# Requires XeLaTeX (TeX Live with ctex for zh, polyglossia for the other languages).
# Run from docs/manual-latex/.
set -eu
VOL="${1:?volume slug required}"
LANG_DIR="${2:?language directory required (e.g. zh, en, es, pt-BR, ru)}"
DIR="$VOL/$LANG_DIR"

if [ ! -d "$DIR" ]; then
  echo "ERROR: language directory not found: $DIR" >&2
  echo "BLOCKED: $VOL/$LANG_DIR has no source directory." >&2
  exit 2
fi

if [ ! -f "$DIR/main.tex" ]; then
  echo "ERROR: $DIR/main.tex is missing." >&2
  echo "BLOCKED: $VOL/$LANG_DIR has no main.tex; the chapter source set is incomplete, so this language cannot be built without translating missing chapters." >&2
  exit 2
fi

cd "$DIR"
export TEXINPUTS="../../common:${TEXINPUTS:-}"
xelatex -interaction=nonstopmode -halt-on-error main.tex
if [ -f main.idx ]; then makeindex main.idx || true; fi
xelatex -interaction=nonstopmode -halt-on-error main.tex
xelatex -interaction=nonstopmode -halt-on-error main.tex

MISSING=$(grep -c "Missing character" main.log || true)
if [ "$MISSING" -gt 0 ]; then
  echo "ERROR: $MISSING Missing character(s) in $DIR/main.log" >&2
  grep "Missing character" main.log >&2 || true
  echo "Build failed: fix the missing glyphs above; do not ship a PDF with blank characters." >&2
  exit 1
fi

MISSING_SHOTS=$(grep -c "MISSING SCREENSHOT" main.log || true)
if [ "$MISSING_SHOTS" -gt 0 ]; then
  echo "WARNING: $MISSING_SHOTS screenshot placeholder(s) in $DIR/main.log; see SCREENSHOT-STATUS.md for the unreachable set." >&2
fi

echo "Built: $DIR/main.pdf (Missing character: 0, missing screenshots: $MISSING_SHOTS)"
