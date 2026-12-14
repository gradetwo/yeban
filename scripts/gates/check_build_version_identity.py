#!/usr/bin/env python3
"""Build-identity gate: nightly carries a build version, releases stay pure.

Audit T-AUDIT-20261213-224 r2 (adjudication 4927) found that nightly binaries and
release binaries both reported `yeban-app 0.0.1`, so a user report could not be
tied to a build, and that the manuals carried no version anchor at all.

This gate pins the three halves of the fix, and nothing else:

1. .github/workflows/nightly.yml derives `<workspace version>+<7-hex short sha>`
   once, writes it to $GITHUB_ENV as YEBAN_BUILD_VERSION (so every matrix leg and
   the installer scripts compile it in), and its smoke check compares the packed
   binary against exactly that string.
2. .github/workflows/release.yml never sets YEBAN_BUILD_VERSION and refuses a
   binary whose version has a "+" suffix (the tag = manifest = binary gate stays).
3. docs-manual.yml passes MANUAL_VERSION, build.sh consumes it (defaulting to the
   same version+sha locally), and common/yeban-manual.sty renders it on the cover
   only when it is supplied -- so no main.tex hardcodes a version.

Run: python3 scripts/gates/check_build_version_identity.py [--selftest]
--selftest removes the nightly injection in memory and requires the check to go red.
"""

import argparse
import glob
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]

NIGHTLY = ROOT / ".github/workflows/nightly.yml"
RELEASE = ROOT / ".github/workflows/release.yml"
DOCS = ROOT / ".github/workflows/docs-manual.yml"
BUILD_SH = ROOT / "docs/manual-latex/common/build.sh"
BUILD_ALL = ROOT / "docs/manual-latex/common/build-all.sh"
STY = ROOT / "docs/manual-latex/common/yeban-manual.sty"

SHORT_SHA = r"[0-9a-f]{7}"


def read(path):
    return path.read_text(encoding="utf-8")


def check(nightly, release, docs, build_sh, build_all, sty):
    problems = []

    # 1. nightly derives and exports the build version.
    if "YEBAN_BUILD_VERSION=$BUILD_VERSION" not in nightly or ">> \"$GITHUB_ENV\"" not in nightly:
        problems.append("[fail] nightly.yml 没有把 YEBAN_BUILD_VERSION 写进 $GITHUB_ENV")
    if 'BUILD_VERSION="${WS_VERSION}+${SHORT_SHA}"' not in nightly:
        problems.append("[fail] nightly.yml 的构建标识不是 <workspace 版本>+<短 sha>")
    if "cut -c1-7" not in nightly or not re.search(r"\+(\[0-9a-f\]){7}", nightly):
        problems.append("[fail] nightly.yml 没有校验 +<7 位十六进制短 sha> 的形状")
    if not re.search(r'case "\$BIN_LINE" in\s*\n\s*"yeban-app \$YEBAN_BUILD_VERSION"\)', nightly):
        problems.append("[fail] nightly.yml 的冒烟没有按 YEBAN_BUILD_VERSION 逐字比对包内二进制")

    # 2. release stays pure.
    if re.search(r"(?m)^\s*(?:export\s+)?YEBAN_BUILD_VERSION\s*=", release) or re.search(
        r"YEBAN_BUILD_VERSION=\$\{?[A-Z_]+\}?\s*>>\s*\"\$GITHUB_ENV", release
    ):
        problems.append("[fail] release.yml 设置了 YEBAN_BUILD_VERSION —— 正式版必须保持纯版本号")
    if not re.search(r'case "\$BIN_LINE" in\s*\n\s*"yeban-app \$VERSION"\)', release):
        problems.append("[fail] release.yml 允许自报版本带后缀（必须逐字等于 'yeban-app $VERSION'）")

    # 3. manual version anchor.
    if "MANUAL_VERSION=" not in docs or "build-all.sh" not in docs:
        problems.append("[fail] docs-manual.yml 没有把 MANUAL_VERSION 传给手册构建")
    if "MANUAL_VERSION" not in build_sh or "\\def\\ManualVersion" not in build_sh:
        problems.append("[fail] build.sh 没有消费/注入 MANUAL_VERSION")
    if not re.search(r"WS_VERSION=|rev-parse --short=7", build_sh):
        problems.append("[fail] build.sh 缺省值没有从 workspace 版本 + 短 sha 推导")
    if "export MANUAL_VERSION" not in build_all:
        problems.append("[fail] build-all.sh 没有把 MANUAL_VERSION 透传给每个卷")
    if "\\ManualVersion" not in sty:
        problems.append("[fail] yeban-manual.sty 封面没有渲染 \\ManualVersion 锚点")

    # 4. No main.tex may hardcode a version: the anchor is a build input.
    for path in glob.glob(str(ROOT / "docs/manual-latex/*/*/main.tex")):
        text = read(pathlib.Path(path))
        rel = pathlib.Path(path).relative_to(ROOT)
        if re.search(r"\d+\.\d+\.\d+", text):
            problems.append(f"[fail] {rel} 里出现了硬编码版本号（版本只能由 MANUAL_VERSION 注入）")

    # 5. Every language's ch10 names both shapes.
    for lang in ["zh", "en", "de", "es", "fr", "ja", "ko", "pt-BR", "ru"]:
        ch10 = ROOT / f"docs/manual-latex/user-guide/{lang}/chapters/ch10-entry-points.tex"
        text = read(ch10)
        if "nightly" not in text:
            problems.append(f"[fail] user-guide/{lang} ch10 没有登记 nightly 构建标识")
        if not re.search(r"0\.0\.1\+" + SHORT_SHA, text):
            problems.append(f"[fail] user-guide/{lang} ch10 没有给出「版本+短 sha」的形状")

    return problems


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--selftest", action="store_true", help="red control: drop the nightly injection and expect failure")
    args = ap.parse_args()

    sources = {p: read(p) for p in (NIGHTLY, RELEASE, DOCS, BUILD_SH, BUILD_ALL, STY)}

    problems = check(
        sources[NIGHTLY], sources[RELEASE], sources[DOCS],
        sources[BUILD_SH], sources[BUILD_ALL], sources[STY],
    )

    if args.selftest:
        broken = sources[NIGHTLY].replace("YEBAN_BUILD_VERSION=$BUILD_VERSION", "YEBAN_BUILD_VERSION_DROPPED")
        red = check(broken, sources[RELEASE], sources[DOCS], sources[BUILD_SH], sources[BUILD_ALL], sources[STY])
        if red:
            print(f"[ok] selftest: 删掉 nightly 的注入行后判据变红（{len(red)} 条），例如：")
            print("     " + red[0])
            print(f"[ok] selftest: 真实数据下 {len(problems)} 条问题")
            return 0
        print("[fail] selftest: 删掉注入行仍绿 —— 判据不咬")
        return 1

    for p in problems:
        print(p)
    if problems:
        print(f"FAIL: {len(problems)} build-identity problem(s)")
        return 1
    print("OK: nightly 注入 <版本>+<短 sha>、正式版保持纯版本号、手册版本锚点由 MANUAL_VERSION 注入、九语 ch10 已登记两形")
    return 0


if __name__ == "__main__":
    sys.exit(main())
