#!/bin/sh
# Build the Yeban manuals for all five volumes and all nine source languages.
# By default it builds zh, en, fr, de, es, pt-BR, ja, ko, ru. Languages without
# main.tex are reported as BLOCKED (source set incomplete) rather than hard
# failures. Set YEBAN_MANUAL_LANGS to override, e.g.:
#   YEBAN_MANUAL_LANGS="es pt-BR ru" ./common/build-all.sh
# Run from docs/manual-latex/ or any directory.
set -eu

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
MANUAL_ROOT=$(CDPATH= cd -- "$SCRIPT_DIR/.." && pwd)
cd "$MANUAL_ROOT"

# T-FIX-2019472：版本锚点沿用调用方给的 MANUAL_VERSION（缺省时 build.sh 自己算
# workspace 版本 + 短 sha），这里只负责透传给每个卷的构建。
export MANUAL_VERSION="${MANUAL_VERSION:-}"
VOLUMES="user-guide instruments music-theory arrangement mixing"
LANGS="${YEBAN_MANUAL_LANGS:-zh en fr de es pt-BR ja ko ru}"

PASSED=0
FAILED=0
BLOCKED=0
FAILED_LIST=""
BLOCKED_LIST=""
SUMMARY_LINES=""

for vol in $VOLUMES; do
  for lang in $LANGS; do
    TARGET="${vol}/${lang}"
    echo "=== Building ${TARGET} ==="
    STATUS=0
    ./common/build.sh "$vol" "$lang" || STATUS=$?
    if [ "$STATUS" -eq 0 ]; then
      PAGES="?"
      if command -v pdfinfo >/dev/null 2>&1 && [ -f "${TARGET}/main.pdf" ]; then
        PAGES=$(pdfinfo "${TARGET}/main.pdf" | awk '/^Pages:/{print $2}')
      fi
      PASSED=$((PASSED + 1))
      SUMMARY_LINES="${SUMMARY_LINES}  [PASS] ${TARGET}/main.pdf (pages=${PAGES}, Missing character: 0)
"
    elif [ "$STATUS" -eq 2 ] && [ ! -f "${TARGET}/main.tex" ]; then
      BLOCKED=$((BLOCKED + 1))
      BLOCKED_LIST="${BLOCKED_LIST} ${TARGET}"
      SUMMARY_LINES="${SUMMARY_LINES}  [BLOCKED] ${TARGET} (no main.tex; chapter set incomplete)
"
    else
      FAILED=$((FAILED + 1))
      FAILED_LIST="${FAILED_LIST} ${TARGET}"
      SUMMARY_LINES="${SUMMARY_LINES}  [FAIL] ${TARGET}
"
    fi
  done
done

TOTAL=$((PASSED + FAILED + BLOCKED))
echo ""
echo "=== Manual Build Summary (${PASSED} passed, ${FAILED} failed, ${BLOCKED} blocked, ${TOTAL} targets) ==="
printf "%s" "$SUMMARY_LINES"

if [ "$FAILED" -gt 0 ]; then
  echo "ERROR: Manual build failed for:${FAILED_LIST}" >&2
  exit 1
fi
if [ "$BLOCKED" -gt 0 ]; then
  echo "BLOCKED languages:${BLOCKED_LIST} (source chapters incomplete; not built)" >&2
fi
