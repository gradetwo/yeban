#!/usr/bin/env bash
# 入口（T-FIX-2019670 登记）：人工：release 计时节流探针（crates/yeban-dsp/tests/song_overview.rs:686 的 ignore 注释指向本脚本）。CI：不接线——计时类判据在共享 runner 上不稳定。
# 4 分钟全曲分析的耗时回归门禁（T-FIX-2002008）。
#
# ## 为什么有这条门禁
#
# `crates/yeban-dsp/tests/song_overview.rs` 里有三条**量测探针**：
# `four_minute_timing_probe` / `dense_song_timing_probe` /
# `dense_song_with_stems_timing_probe`。它们量的都是设计稿 §9.1 的
# "4 分钟全曲 < 30 ms（realfft 口径）"这一条设计目标。在此之前：
#   * 三条探针都是**裸 `#[ignore]`**（只写了"release 档手动跑"的注释，没有 reason）；
#   * `.github/` 里没有对应的 job，**也没有任何阈值断言** —— `dense_*` 两条只
#     `eprintln!("…best: …")` 就结束，跑出来的数字没有人判；
#   * 于是"设计目标 < 30 ms"在 2026-11-30 之前**没有任何自动回归保护**：即使某次
#     改动把耗时推到 3 s，常规 `cargo test` 也不会响（探针被 ignore 掉了）。
#
# 这次补的正是下半截：探针内部用 `assert_within_timing_budget` 把 `best` 跟预算比，
# 超了当场 panic；本脚本负责**在 release 档把三条探针真的跑起来**并汇总判定结果。
#
# ## 用法
#
#   scripts/gates/check_song_overview_timing.sh              # 默认预算按可用并行度分档
#   SONG_OVERVIEW_BUDGET_MS=900 scripts/gates/check_song_overview_timing.sh
#
# 产物：每次都落一份日志目录（默认 `target/song-overview-timing/<时间戳>/`，
# 可用 `SONG_OVERVIEW_TIMING_LOG_DIR` 指定），内含
#   machines.txt        本次机器规格（nproc / 内存 / rustc 版本）
#   <probe>.log         该探针的完整 cargo test 输出（`TIMING-GATE` 行在里面）
#   summary.txt         三条的 best / 预算 / 判定
# 需要把结果留成 CI artifact 时，把日志目录指到 artifact 路径即可。
#
# ## 判据
#
# 三条探针**都**必须跑通、且内部预算断言通过；任一条失败 ⇒ 本脚本非零退出。
# 预算被 `SONG_OVERVIEW_BUDGET_MS` 放宽时，summary 会写明"预算来源"，不静默变宽。
#
# 分档默认值的依据（T-FIX-2005976 打底，T-FIX-2016200 分档）：2026-12-05 在
# 96 核 / 219.6 GiB 参考机上两轮实测 best 为 301/301、309/317、359/350 ms；
# 30 ms 设计目标在 realfft 优化后也从未达到（历史 220/220/754 ms，2 vCPU 机器）。
# 但探针耗时随可用并行度缩放（rayon 并行分轨/逐拍分析）：2026-12-10 同机 taskset
# 对照（活尖端 0973ccaa，Kunpeng-920，dense+stems best-of-3）为 96 核 211 ms、
# 16 核 297 ms、8 核 418 ms、4 核 670 ms、2 核 1258 ms、1 核 2532 ms；上报机
# 4 vCPU 读数 1194–1428 ms。档位（tests/song_overview.rs）：≥16 核 800 ms、
# 8–15 核 1000 ms、4–7 核 1800 ms、2–3 核 2800 ms、1 核 5600 ms；每档取参考
# 读数 ×2.2 取整，仍能拦截数量级回归。不用环境变量放宽冒充默认门禁通过。
set -uo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT" || exit 1

PROBES=(
  four_minute_timing_probe
  dense_song_timing_probe
  dense_song_with_stems_timing_probe
)

if [ -n "${SONG_OVERVIEW_BUDGET_MS:-}" ]; then
  BUDGET="${SONG_OVERVIEW_BUDGET_MS} ms"
else
  BUDGET="分档"
fi
STAMP="$(date +%Y%m%dT%H%M%S)"
LOG_DIR="${SONG_OVERVIEW_TIMING_LOG_DIR:-$ROOT/target/song-overview-timing/$STAMP}"
mkdir -p "$LOG_DIR" || exit 1

if [ -n "${SONG_OVERVIEW_BUDGET_MS:-}" ]; then
  BUDGET_SOURCE="SONG_OVERVIEW_BUDGET_MS（显式放宽，非默认值）"
else
  BUDGET_SOURCE="分档默认值（tests/song_overview.rs 按可用并行度分档）"
fi

{
  printf 'date: %s\n' "$(date -Is)"
  printf 'nproc: %s\n' "$(nproc 2>/dev/null || echo '?')"
  printf 'mem_total: %s\n' "$(awk '/MemTotal/{printf "%.1f GiB", $2/1048576}' /proc/meminfo 2>/dev/null || echo '?')"
  printf 'budget_ms: %s (%s)\n' "$BUDGET" "$BUDGET_SOURCE"
  printf 'rustc: %s\n' "$(rustc --version 2>/dev/null || echo '未找到 rustc')"
} > "$LOG_DIR/machines.txt" 2>&1

printf 'check_song_overview_timing: 预算 %s（%s），日志目录 %s\n' "$BUDGET" "$BUDGET_SOURCE" "$LOG_DIR"
cat "$LOG_DIR/machines.txt"

fail=0
: > "$LOG_DIR/summary.txt"
for probe in ${PROBES[@]+"${PROBES[@]}"}; do
  log="$LOG_DIR/$probe.log"
  printf '\n== %s（release 档，--ignored --nocapture --test-threads=1）\n' "$probe"
  cargo test -p yeban-dsp --release --test song_overview "$probe" -- \
    --exact --ignored --nocapture --test-threads=1 > "$log" 2>&1
  rc=$?
  gate="$(grep -m1 '^TIMING-GATE ' "$log" 2>/dev/null)"
  if [ -z "$gate" ]; then
    gate="(无 TIMING-GATE 行：探针未跑到预算判定)"
  fi
  if [ "$rc" -eq 0 ]; then
    printf 'PASS %s | %s\n' "$probe" "$gate"
    printf 'PASS\t%s\t%s\n' "$probe" "$gate" >> "$LOG_DIR/summary.txt"
  else
    printf 'FAIL %s | rc=%s | %s\n' "$probe" "$rc" "$gate"
    grep -E "超出耗时预算|panicked at|assertion|error\[|^error:" "$log" 2>/dev/null | head -6 | sed 's/^/    /'
    printf 'FAIL\trc=%s\t%s\t%s\n' "$probe" "$rc" "$gate" >> "$LOG_DIR/summary.txt"
    fail=1
  fi
done

if [ "$fail" -eq 0 ]; then
  printf '\ncheck_song_overview_timing: 通过（三条探针均在预算内，档位见 TIMING-GATE 行）\n'
  exit 0
fi
printf '\ncheck_song_overview_timing: 失败 —— 至少一条探针超预算或未跑通；明细见 %s\n' "$LOG_DIR" >&2
exit 1
