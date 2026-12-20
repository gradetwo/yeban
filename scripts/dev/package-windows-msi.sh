#!/usr/bin/env bash
# 把 workflow 已生成的 stage 目录 (yeban-app.exe / yeban-mcp.exe /
# yeban-plugin-probe.exe / LICENSE / BUILD-INFO.txt, 与 tar.gz 同一份) 打成
# Windows .msi 安装包 (WiX Toolset v4+).
#
# 用法 (在 windows runner 的 Git Bash 里跑):
#   bash scripts/dev/package-windows-msi.sh <stage目录> <target> <输出目录>
#   bash scripts/dev/package-windows-msi.sh --print-name <target>
#
# 产物命名 (稳定模板, 渠道清单靠它拼 URL, 不许改形):
#   yeban-<工作区版本>-x86_64-pc-windows-msvc.msi (+ 同名 .sha256 侧车)
#
# 安装行为 (源文件 resources/windows/yeban.wxs, 产品身份 GUID 写死在那里):
#   装三个 exe（app / mcp / 插件探针）+ LICENSE + BUILD-INFO.txt 到
#   Program Files\Yeban、开始菜单快捷方式、
#   注册卸载项、MajorUpgrade 就地升级。perMachine, 需要管理员权限安装 ——
#   桌面 DAW 的常态。BUILD-INFO.txt 与 Linux 包字段一致 (commit / rustc /
#   features / sha256), 用于确认 nightly 构建来源。
#   yeban-tui.exe 是条件纳入 (T-FIX-2005122): stage 里有才装, 没有就跳过 ——
#   本脚本与 release.yml 共用, release 的 staging 不含 yeban-tui, 强制要求
#   会让 release 构建红。开关经 WiX 预处理变量 YEBAN_INCLUDE_TUI 传入 .wxs。
#
# 工具来源 (仓库纪律: 只用发行版工具, 不下随机二进制):
#   PATH 里有现成的就用; 没有就 `choco install wixtoolset -y` (Chocolatey 是
#   runner 自带的包管理器), 装完再找一遍; 仍找不到 ⇒ 响亮失败, 不静默换别的打包路。
#   ⚠ 实测 (2026-11-16 nightly 分支 run 43820577463 Windows 腿日志): choco 的
#   wixtoolset 是 **3.14.1** (candle/light, 没有 v4 的 wix CLI)。故两条路都支持:
#   有 v4+ 的 `wix` 就编 yeban.wxs (v4 语法); 只有 v3 就 candle+light 编
#   yeban-v3.wxs (同一产品身份的 v3 方言)。用哪条路由日志如实打印。
#   WiX v5+ 首次 build 会要求接受 OSMF EULA: v4 路第一次 build 若失败, 带
#   `-acceptEula wix0001` 重试一次 (重试的输出原样留在日志里, 不吞)。
#
# 版本: 根 Cargo.toml 的 [workspace.package] version; MSI 的 ProductVersion
#   只接受数字形态 ⇒ 剥掉 `-预发布后缀` 再写进 .wxs (工作区现版本 0.0.1 无后缀;
#   真出现后缀时, MSI 版本与清单版本在此分叉, 发布说明须注明)。
#   两份 .wxs 的 MajorUpgrade 带 AllowSameVersionUpgrades="yes"
#   (T-FIX-2019375): 版本固定 0.0.1 期间, 新 nightly MSI 可同版本覆盖升级。
#
# 自验 (脚本内, 失败即非零退出):
#   msiexec /a 管理安装 (只解包不注册) 到临时目录 —— 经 PowerShell
#   Start-Process -Wait 调用 (msiexec 本体不等完成, 裸调会假绿) ——
#   断言 yeban-app.exe / yeban-mcp.exe / yeban-plugin-probe.exe / BUILD-INFO.txt
#   落地, 再跑解出的 yeban-app.exe --version 与清单版本逐字对账;
#   yeban-tui.exe 在 stage 里有时也断言落地, 且与 BUILD-INFO 的 sha256(yeban-tui) 对账;
#   BUILD-INFO.txt 必须与 stage 源文件逐字相同 (即与 Linux tar.gz 里的构建元数据
#   同源), 且其中 sha256(yeban-plugin-probe) 必须与落地探针的实算哈希一致。
#
# 退出码: 0 = 成功; 非 0 = 任一环节失败。
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

step() { printf '\n[pkg-msi] %s\n' "$*"; }
die() { printf '[pkg-msi][fail] %s\n' "$*" >&2; exit 1; }

validate_version() {
  local v="$1"
  [[ "$v" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?(\+[0-9A-Za-z.]+)?$ ]] \
    || die "非法版本号 '$v': 必须符合 SemVer x.y.z[-prerelease][+build] 形态"
}

validate_target() {
  [[ "$1" == "x86_64-pc-windows-msvc" ]] \
    || die "MSI 只支持 x86_64-pc-windows-msvc, 收到: $1"
}

read_version() {
  local v
  if [[ -n "${YEBAN_PKG_VERSION:-}" ]]; then
    v="$YEBAN_PKG_VERSION"
  else
    v="$(python3 - "$repo_root/Cargo.toml" <<'PY'
import pathlib, sys, tomllib
print(tomllib.loads(pathlib.Path(sys.argv[1]).read_text(encoding="utf-8"))["workspace"]["package"]["version"])
PY
)"
  fi
  [[ -n "$v" ]] || die "版本解析为空"
  validate_version "$v"
  printf '%s' "$v"
}

write_sha256_sidecar() {
  local dir="$1" fname="$2"
  python3 - "$dir" "$fname" <<'PY'
import hashlib, pathlib, sys
d = pathlib.Path(sys.argv[1])
fname = sys.argv[2]
h = hashlib.sha256()
with open(d / fname, "rb") as f:
    for chunk in iter(lambda: f.read(65536), b""):
        h.update(chunk)
(d / (fname + ".sha256")).write_text(f"{h.hexdigest()}  {fname}\n", encoding="utf-8")
PY
}

write_admin_install_ps1() {
  local dest="$1"
  cat > "$dest" <<'PS1'
param([string]$Msi, [string]$Target)
$quotedMsi = '"' + $Msi + '"'
$quotedTarget = 'TARGETDIR="' + $Target + '"'
$p = Start-Process msiexec -ArgumentList @('/a', $quotedMsi, '/qn', $quotedTarget) -Wait -PassThru
exit $p.ExitCode
PS1
}

validate_build_info() {
  local f="$1"
  [[ -s "$f" ]] || die "BUILD-INFO.txt 为空: $f"
  local key
  for key in 'target:' 'source commit:' 'rustc:' 'features:' 'built at' \
             'sha256(yeban-app):' 'sha256(yeban-mcp):' 'sha256(yeban-plugin-probe):'; do
    grep -Fq -- "$key" "$f" \
      || die "BUILD-INFO.txt 缺字段 '$key': $f"
  done
}

# T-FIX-2019783 F1：BUILD-INFO 必须是**这次**构建的元数据，不许是陈年模板。
# 陈旧包（实测出现过 source 96b5032 / built 2025-10-05，却装着 2026-12-05 的菜单）
# 会让「这个包从哪来」彻底不可追溯 ⇒ 这里硬核对，不一致直接让打包红。
assert_build_info_fresh() {
  local stage="$1"
  python3 - "$stage/BUILD-INFO.txt" "$repo_root" <<'PY'
import datetime, pathlib, re, subprocess, sys

info_path, repo = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2])
lines = info_path.read_text(encoding="utf-8").splitlines()


def one(prefix):
    hits = [line.split(":", 1)[1].strip() for line in lines if line.startswith(prefix)]
    if len(hits) != 1:
        raise SystemExit(
            f"BUILD-INFO.txt 必须恰有一行 {prefix!r}（实际 {len(hits)} 行）: {info_path}"
        )
    return hits[0]


declared_short = one("source commit (short):")
declared_commit = one("source commit:")
declared_built = one("built at (")
print(f"[pkg-msi] BUILD-INFO: source={declared_commit} built={declared_built}")

# 1) 声明的提交必须就是当前源码树的 HEAD（在 git 检出里打包时）。
try:
    head = subprocess.run(
        ["git", "-C", str(repo), "rev-parse", "HEAD"],
        capture_output=True, text=True, check=True,
    ).stdout.strip()
    commit_time = int(subprocess.run(
        ["git", "-C", str(repo), "show", "-s", "--format=%ct", head],
        capture_output=True, text=True, check=True,
    ).stdout.strip())
except (OSError, subprocess.CalledProcessError) as exc:
    raise SystemExit(f"无法读取源码树提交，拒绝打包不可追溯的包: {exc}")
if declared_commit != head or not head.startswith(declared_short):
    raise SystemExit(
        "BUILD-INFO.txt 的 source commit 与当前源码树 HEAD 不一致 ⇒ 包内身份陈旧\n"
        f"  BUILD-INFO: {declared_commit} (short {declared_short})\n"
        f"  源码树 HEAD: {head}\n"
        "  处理：用当前源码重跑 nightly 的 stage 步骤（BUILD-INFO 由 CI 生成），"
        "不要再手工拼 stage 目录。"
    )

# 2) built at 的语义分两种，不许混判：
#    - 带 SOURCE_DATE_EPOCH 标注（nightly/release 的固定复现 epoch 1759638400，
#      不是提交时间）：只核时刻与标注 epoch 逐秒一致；包的新鲜度已由上面
#      source commit == HEAD 硬核，固定 epoch 早于提交是复现约定、不是陈旧。
#      （2026-12-15 nightly run 49533922436 实证：旧判据把固定 epoch 当提交
#      时间判，Windows 腿安装包步必红。）
#    - 无标注的真实构建时刻：必须落在该提交附近（留 2 天容差）。
match = re.search(r"(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})Z", declared_built)
if match is None:
    raise SystemExit(f"BUILD-INFO.txt 的 built at 不是 ISO-8601 UTC 时刻: {declared_built!r}")
built = datetime.datetime(*map(int, match.groups()), tzinfo=datetime.timezone.utc).timestamp()
epoch_match = re.search(
    r"^built at \(SOURCE_DATE_EPOCH=(\d+)\):", "\n".join(lines), re.MULTILINE
)
if epoch_match is not None:
    if built != int(epoch_match.group(1)):
        raise SystemExit(
            "BUILD-INFO.txt 的 built at 与标注的 SOURCE_DATE_EPOCH 不一致 ⇒ 元数据被改写\n"
            f"  built at: {declared_built}\n"
            f"  SOURCE_DATE_EPOCH: {epoch_match.group(1)}\n"
            "  处理：重新生成 stage 的 BUILD-INFO.txt（见 .github/workflows/nightly.yml 打包步）。"
        )
elif built < commit_time - 2 * 86400:
    raise SystemExit(
        "BUILD-INFO.txt 的 built at 早于源码提交时间 ⇒ 元数据陈旧（旧模板未更新）\n"
        f"  built at: {declared_built}\n"
        f"  commit:   {declared_commit}\n"
        "  处理：重新生成 stage 的 BUILD-INFO.txt（见 .github/workflows/nightly.yml 打包步）。"
    )
print(f"[pkg-msi] BUILD-INFO 新鲜度核对通过：commit={head[:7]} built={declared_built}")
PY
}

assert_probe_sha256() {
  local stage="$1" installed_dir="$2"
  python3 - "$stage/BUILD-INFO.txt" "$installed_dir/yeban-plugin-probe.exe" <<'PY'
import hashlib, pathlib, sys
info = pathlib.Path(sys.argv[1]).read_text(encoding="utf-8").splitlines()
declared = [line.split(":", 1)[1].strip() for line in info
            if line.startswith("sha256(yeban-plugin-probe):")]
if len(declared) != 1:
    raise SystemExit("BUILD-INFO.txt 必须恰有一行 sha256(yeban-plugin-probe)")
actual = hashlib.sha256(pathlib.Path(sys.argv[2]).read_bytes()).hexdigest()
if actual != declared[0]:
    raise SystemExit(f"探针哈希不一致: {actual} != {declared[0]}")
print(f"[pkg-msi] 探针哈希与 BUILD-INFO 一致: {actual}")
PY
}

# T-FIX-2005122：与探针同一口径；只在 stage 里有 yeban-tui.exe 时调用。
assert_tui_sha256() {
  local stage="$1" installed_dir="$2"
  python3 - "$stage/BUILD-INFO.txt" "$installed_dir/yeban-tui.exe" <<'PY'
import hashlib, pathlib, sys
info = pathlib.Path(sys.argv[1]).read_text(encoding="utf-8").splitlines()
declared = [line.split(":", 1)[1].strip() for line in info
            if line.startswith("sha256(yeban-tui):")]
if len(declared) != 1:
    raise SystemExit("BUILD-INFO.txt 必须恰有一行 sha256(yeban-tui)")
actual = hashlib.sha256(pathlib.Path(sys.argv[2]).read_bytes()).hexdigest()
if actual != declared[0]:
    raise SystemExit(f"yeban-tui 哈希不一致: {actual} != {declared[0]}")
print(f"[pkg-msi] yeban-tui 哈希与 BUILD-INFO 一致: {actual}")
PY
}

assert_same_bytes() {
  python3 - "$1" "$2" <<'PY'
import pathlib, sys
left = pathlib.Path(sys.argv[1])
right = pathlib.Path(sys.argv[2])
if left.read_bytes() != right.read_bytes():
    print(f"[pkg-msi][fail] 文件内容不一致: {left} != {right}", file=sys.stderr)
    raise SystemExit(1)
PY
}

# Icon 引用配对自检。两种引用不可混, 且与直觉相反 (2026-12-15 nightly
# 三轮实证): ProgId/@Icon 引用 <File> 元素 Id, Shortcut/@Icon 引用 <Icon>
# 元素 Id。run 49492438646 两处同写 fil.YebanApp, light 报 'Icon:fil.YebanApp'
# (Shortcut 处); run 49508468067 两处同写 ico.YebanApp, light 报
# 'File:ico.YebanApp' (ProgId 处); run 49547762552 按反语义各写一处,
# light 双报, 语义由此定版。编译前按引用方分别机械核对, 写反在此响亮失败,
# 不等 light。
assert_wxs_icon_pairing() {
  python3 - "$1" <<'PYEOF'
import pathlib, re, sys
text = pathlib.Path(sys.argv[1]).read_text(encoding="utf-8")
text = re.sub(r"<!--.*?-->", "", text, flags=re.S)
icon_defs = set(re.findall(r'<Icon\s+Id="([^"]+)"', text))
file_defs = set(re.findall(r'<File\s+Id="([^"]+)"', text))

def icon_refs(tag):
    refs = set()
    for element in re.findall(rf"<{tag}\b[^>]*>", text, flags=re.S):
        match = re.search(r'\bIcon="([^"]+)"', element)
        if match:
            refs.add(match.group(1))
    return refs

progid_refs = icon_refs("ProgId")
shortcut_refs = icon_refs("Shortcut")
problems = []
if not progid_refs:
    problems.append("未找到 ProgId/@Icon 引用")
if not shortcut_refs:
    problems.append("未找到 Shortcut/@Icon 引用")
if progid_refs - file_defs:
    problems.append(
        f"ProgId/@Icon 须引用 <File> Id, 悬空: {sorted(progid_refs - file_defs)}"
        f" (已定义 <File>: {sorted(file_defs)})")
if shortcut_refs - icon_defs:
    problems.append(
        f"Shortcut/@Icon 须引用 <Icon> Id, 悬空: {sorted(shortcut_refs - icon_defs)}"
        f" (已定义 <Icon>: {sorted(icon_defs)})")
if problems:
    for problem in problems:
        print(f"[pkg-msi][fail] .wxs {problem}", file=sys.stderr)
    raise SystemExit(1)
print(f"[pkg-msi] Icon 配对 OK: ProgId->{sorted(progid_refs)}"
      f" Shortcut->{sorted(shortcut_refs)}")
PYEOF
}

if [[ "${1:-}" == "--dump-admin-install-ps1" ]]; then
  out_ps1="${2:?用法: package-windows-msi.sh --dump-admin-install-ps1 <path>}"
  write_admin_install_ps1 "$out_ps1"
  exit 0
fi

# --- --print-name: 渠道清单机械引用的命名模板 -------------------------------
if [[ "${1:-}" == "--print-name" ]]; then
  target="${2:?用法: package-windows-msi.sh --print-name <target>}"
  validate_target "$target"
  ver="$(read_version)"
  printf 'yeban-%s-%s.msi\n' "$ver" "$target"
  exit 0
fi

stage_dir="${1:?用法: package-windows-msi.sh <stage目录> <target> <输出目录>}"
target="${2:?用法: package-windows-msi.sh <stage目录> <target> <输出目录>}"
out_dir="${3:?用法: package-windows-msi.sh <stage目录> <target> <输出目录>}"

validate_target "$target"
for f in yeban-app.exe yeban-mcp.exe yeban-plugin-probe.exe LICENSE BUILD-INFO.txt assets/samples/manifest.json scripts/dev/fetch-samples.py; do
  [[ -f "$stage_dir/$f" ]] || die "stage 目录缺 $f: $stage_dir"
done
validate_build_info "$stage_dir/BUILD-INFO.txt"
# T-FIX-2019783 F1：断言不是陈年模板（源码树 HEAD ＋ 提交时间双向核对）。
assert_build_info_fresh "$stage_dir"
# T-FIX-2005122：yeban-tui 条件纳入 —— stage 里有才装进 MSI（nightly 的 stage
# 一定有；release 的 staging 没有，缺了不许让本脚本红）。开关以 WiX 预处理变量
# YEBAN_INCLUDE_TUI 传给 .wxs（v4 与 v3 皆用 -d 定义，见下）。
include_tui=false
if [[ -f "$stage_dir/yeban-tui.exe" ]]; then
  include_tui=true
fi

version="$(read_version)"
[[ -n "$version" ]] || die "版本解析为空"
msi_version="${version%%-*}"
[[ "$msi_version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] \
  || die "版本 '$version' 剥后缀后 '$msi_version' 不是 MSI 可接受的 x.y.z 形态"
name="yeban-${version}-${target}"

stage_abs="$(cd "$stage_dir" && pwd)"
mkdir -p "$out_dir"
out_abs="$(cd "$out_dir" && pwd)"

# --- 1. 找到 WiX (v4 的 wix CLI 或 v3 的 candle, 见头部实测注) ----------------
find_wix4() {
  if command -v wix >/dev/null 2>&1; then command -v wix; return 0; fi
  local d
  for d in "/c/Program Files (x86)"/WiX\ Toolset\ v*/bin "/c/Program Files"/WiX\ Toolset\ v*/bin; do
    [[ -x "$d/wix.exe" ]] && { printf '%s' "$d/wix.exe"; return 0; }
  done
  return 1
}
find_candle() {
  if command -v candle.exe >/dev/null 2>&1; then command -v candle.exe; return 0; fi
  local d
  # WiX v3 安装器会设 WIX 环境变量指向安装根。
  if [[ -n "${WIX:-}" ]]; then
    d="$(cygpath -u "$WIX" 2>/dev/null || true)"
    [[ -n "$d" && -x "$d/bin/candle.exe" ]] && { printf '%s' "$d/bin/candle.exe"; return 0; }
  fi
  for d in "/c/Program Files (x86)"/WiX\ Toolset\ v3*/bin "/c/Program Files"/WiX\ Toolset\ v3*/bin; do
    [[ -x "$d/candle.exe" ]] && { printf '%s' "$d/candle.exe"; return 0; }
  done
  return 1
}

WIX4="$(find_wix4 || true)"
CANDLE="$(find_candle || true)"
if [[ -z "$WIX4" && -z "$CANDLE" ]]; then
  step "没有现成的 WiX ⇒ choco install wixtoolset"
  command -v choco >/dev/null 2>&1 || die "没有 WiX 也没有 choco, 无法按既定路安装 WiX"
  choco install wixtoolset -y --no-progress
  WIX4="$(find_wix4 || true)"
  CANDLE="$(find_candle || true)"
fi
[[ -n "$WIX4" || -n "$CANDLE" ]] \
  || die "choco install wixtoolset 后仍找不到 wix.exe (v4) 或 candle.exe (v3)"

# --- 2. 生成 .wxs 并 build ---------------------------------------------------
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

icon_file="$repo_root/resources/windows/yeban.ico"
[[ -f "$icon_file" ]] || die "MSI 图标文件缺失: $icon_file"
icon_win="$(cygpath -w "$icon_file")"
src_win="$(cygpath -w "$stage_abs")"
out_win="$(cygpath -w "$out_abs/$name.msi")"

if [[ -n "$WIX4" ]]; then
  echo "[pkg-msi] 工具链: WiX v4+ CLI: $WIX4"
  "$WIX4" --version || true
  sed "s/__YEBAN_VERSION__/$msi_version/g" \
    "$repo_root/resources/windows/yeban.wxs" > "$work/yeban.wxs"
  grep -q -- "$msi_version" "$work/yeban.wxs" || die ".wxs 版本占位符替换失败"
  assert_wxs_icon_pairing "$work/yeban.wxs" || die ".wxs Icon 定义/引用不配对"
  step "wix build → $out_dir/$name.msi"
  if ! "$WIX4" build -arch x64 -d "SourceDir=$src_win" -d "YEBAN_INCLUDE_TUI=$include_tui" -d "IconFile=$icon_win" -o "$out_win" "$(cygpath -w "$work/yeban.wxs")"; then
    echo "[pkg-msi] 首次 build 失败, 带 -acceptEula wix0001 重试一次 (WiX v5+ 的 EULA 门)"
    "$WIX4" build -acceptEula wix0001 -arch x64 -d "SourceDir=$src_win" -d "YEBAN_INCLUDE_TUI=$include_tui" -d "IconFile=$icon_win" -o "$out_win" "$(cygpath -w "$work/yeban.wxs")" \
      || die "wix build 两次都失败 (原因见上面输出)"
  fi
else
  LIGHT="$(dirname "$CANDLE")/light.exe"
  [[ -x "$LIGHT" ]] || die "有 candle.exe 但同目录没有 light.exe: $CANDLE"
  echo "[pkg-msi] 工具链: WiX v3: $CANDLE + $LIGHT"
  "$CANDLE" -help >/dev/null 2>&1 || true
  sed "s/__YEBAN_VERSION__/$msi_version/g" \
    "$repo_root/resources/windows/yeban-v3.wxs" > "$work/yeban.wxs"
  grep -q -- "$msi_version" "$work/yeban.wxs" || die ".wxs 版本占位符替换失败"
  assert_wxs_icon_pairing "$work/yeban.wxs" || die ".wxs Icon 定义/引用不配对"
  step "candle + light → $out_dir/$name.msi"
  ( cd "$work" && "$CANDLE" -arch x64 -d"SourceDir=$src_win" -d"YEBAN_INCLUDE_TUI=$include_tui" -d"IconFile=$icon_win" yeban.wxs \
      && "$LIGHT" -o "$out_win" yeban.wixobj ) \
    || die "candle/light 失败 (原因见上面输出)"
fi
[[ -f "$out_abs/$name.msi" ]] || die "build 退出 0 但 MSI 不在: $out_abs/$name.msi"
# WiX (v3 light / v4 build 都会) 在 MSI 旁边留一个 $name.wixpdb 调试符号文件;
# 它不是发布物, 不删会被 workflow 的 dist/* 一并上传到 Release 里
# (2026-11-16 run 43823130284 的 Windows artifact 实证混入)。
rm -f "$out_abs/$name.wixpdb"
write_sha256_sidecar "$out_abs" "$name.msi"

# --- 3. 自验: msiexec /a 解包到临时目录"
step "自验: msiexec /a 解包到临时目录"
write_admin_install_ps1 "$work/admin-install.ps1"
admin_dir="$work/admin"
powershell.exe -NoProfile -ExecutionPolicy Bypass \
  -File "$(cygpath -w "$work/admin-install.ps1")" \
         "$out_win" "$(cygpath -w "$admin_dir")" \
  || die "msiexec /a 管理安装失败 (退出码见上)"
[[ -f "$admin_dir/Yeban/yeban-app.exe" ]] || die "管理安装后 yeban-app.exe 没落地: $admin_dir/Yeban"
[[ -f "$admin_dir/Yeban/yeban-mcp.exe" ]] || die "管理安装后 yeban-mcp.exe 没落地: $admin_dir/Yeban"
[[ -f "$admin_dir/Yeban/yeban-plugin-probe.exe" ]] || die "管理安装后 yeban-plugin-probe.exe 没落地（含插件工程导出会失败）: $admin_dir/Yeban"
if [[ "$include_tui" == "true" ]]; then
  [[ -f "$admin_dir/Yeban/yeban-tui.exe" ]] || die "管理安装后 yeban-tui.exe 没落地: $admin_dir/Yeban"
  assert_tui_sha256 "$stage_abs" "$admin_dir/Yeban" \
    || die "MSI 内 yeban-tui 与 BUILD-INFO 哈希不一致 (终端界面缺失或被改写)"
fi
[[ -f "$admin_dir/Yeban/BUILD-INFO.txt" ]] || die "管理安装后 BUILD-INFO.txt 没落地: $admin_dir/Yeban"
# T-FIX-852：内置音源清单必须随 MSI 落地，且与仓库清单逐字节相同。
[[ -f "$admin_dir/Yeban/assets/samples/manifest.json" ]] || die "管理安装后 assets/samples/manifest.json 没落地: $admin_dir/Yeban"
installed_hash="$(sha256sum "$admin_dir/Yeban/assets/samples/manifest.json" | cut -d' ' -f1)"
repo_hash="$(sha256sum "$repo_root/assets/samples/manifest.json" | cut -d' ' -f1)"
[[ "$installed_hash" == "$repo_hash" ]] || die "MSI 里清单哈希 $installed_hash != 仓库清单 $repo_hash"
# T-FIX-2003114：官方 demo 封面必须随 MSI 落到 exe 旁 assets/demo-covers。
for cover in "雨声太吵.png" "潮.png" "失重.png" "失语.jpg" "呢喃.jpg" "下一个路口.png" "回头路.png" "那个午后.png"; do
  [[ -f "$admin_dir/Yeban/assets/demo-covers/$cover" ]] \
    || die "管理安装后缺官方 demo 封面: $cover"
done
assert_same_bytes "$stage_abs/BUILD-INFO.txt" "$admin_dir/Yeban/BUILD-INFO.txt" \
  || die "MSI 内 BUILD-INFO.txt 与 stage 不一致 (构建元数据被改写或缺失)"
assert_probe_sha256 "$stage_abs" "$admin_dir/Yeban" \
  || die "MSI 内插件探针与 BUILD-INFO 哈希不一致 (探针缺失或被改写)"
got="$("$admin_dir/Yeban/yeban-app.exe" --version)"
echo "msi --version: $got"
case "$got" in
  "yeban-app $version"|"yeban-app $version+"*) ;;
  *) die "MSI 里二进制 --version '$got' != 'yeban-app $version[+...]'" ;;
esac
echo "[pkg-msi] 自验通过"

bytes="$(stat -c %s "$out_abs/$name.msi")"
sha="$(cut -d' ' -f1 < "$out_abs/$name.msi.sha256")"
printf '\n[pkg-msi] 产物: %s | %s B | sha256 %s\n' "$name.msi" "$bytes" "$sha"
