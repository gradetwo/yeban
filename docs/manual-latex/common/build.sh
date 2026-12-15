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

# 版本锚点（T-FIX-2019472）：MANUAL_VERSION 由调用方给（CI 传 workspace 版本 +g<12 位短 sha>，
# 与二进制自报同形状），缺省时本地算同样的串——唯一事实源仍是根 Cargo.toml 的
# [workspace.package] version，短 sha 取 git HEAD 前 12 位；不在任何 main.tex 里写死版本号。
REPO_ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../../.." && pwd)
if [ -z "${MANUAL_VERSION:-}" ]; then
  WS_VERSION="$(python3 - "$REPO_ROOT/Cargo.toml" <<'PY_MANUAL_VERSION'
import pathlib, re, sys
text = pathlib.Path(sys.argv[1]).read_text(encoding="utf-8")
try:
    import tomllib
    print(tomllib.loads(text)["workspace"]["package"]["version"])
except ModuleNotFoundError:
    inside = False
    for line in text.splitlines():
        s = line.strip()
        if s.startswith("["):
            inside = (s == "[workspace.package]")
        elif inside:
            m = re.match(r'^version\s*=\s*"([^"]+)"', s)
            if m:
                print(m.group(1))
                break
PY_MANUAL_VERSION
  )"
  SHORT_SHA=$(git -C "$REPO_ROOT" rev-parse --short=12 HEAD 2>/dev/null || true)
  [ -n "$SHORT_SHA" ] || SHORT_SHA=$(printf '%s' "${GITHUB_SHA:-nogit}" | cut -c1-12)
  MANUAL_VERSION="${WS_VERSION}+g${SHORT_SHA}"
fi
export MANUAL_VERSION
echo "Manual version anchor: $MANUAL_VERSION"

# 标题日期（T-FIX-2019649）：与版本锚点同路注入构建年月，月份名本地化在
# yeban-manual.sty 的 \ManualBuildDate 单一定义；缺省取构建当日，
# MANUAL_BUILD_YEAR/MANUAL_BUILD_MONTH 可由调用方钉住（复现构建）。
MANUAL_BUILD_YEAR="${MANUAL_BUILD_YEAR:-$(date +%Y)}"
MANUAL_BUILD_MONTH="${MANUAL_BUILD_MONTH:-$(date +%m | sed 's/^0//')}"
export MANUAL_BUILD_YEAR MANUAL_BUILD_MONTH
echo "Manual build date: $MANUAL_BUILD_YEAR-$MANUAL_BUILD_MONTH"

cd "$DIR"
export TEXINPUTS="../../common:${TEXINPUTS:-}"
# -jobname main 保持 main.pdf/main.log/main.aux 的既有文件名；\ManualVersion 由此注入，
# 封面只在拿到它时印锚点（见 common/yeban-manual.sty 的 maketitle）。
xelatex -interaction=nonstopmode -halt-on-error -jobname main "\def\ManualVersion{${MANUAL_VERSION}}\def\ManualBuildYear{${MANUAL_BUILD_YEAR}}\def\ManualBuildMonth{${MANUAL_BUILD_MONTH}}\input{main.tex}"
if [ -f main.idx ]; then makeindex main.idx || true; fi
xelatex -interaction=nonstopmode -halt-on-error -jobname main "\def\ManualVersion{${MANUAL_VERSION}}\def\ManualBuildYear{${MANUAL_BUILD_YEAR}}\def\ManualBuildMonth{${MANUAL_BUILD_MONTH}}\input{main.tex}"
xelatex -interaction=nonstopmode -halt-on-error -jobname main "\def\ManualVersion{${MANUAL_VERSION}}\def\ManualBuildYear{${MANUAL_BUILD_YEAR}}\def\ManualBuildMonth{${MANUAL_BUILD_MONTH}}\input{main.tex}"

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
