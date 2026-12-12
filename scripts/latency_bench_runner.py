#!/usr/bin/env python3
"""T-FIX-2006633 延迟基准运行器（延迟治理第一期）。

五场景 × 固定操作脚本 / 取消脚本 / 失败脚本；每场景多次独立进程运行（每次进程
只跑一个场景，波形缓存等会话状态因此是冷的），逐操作计算 p50/p95/p99/max，再对
多次运行的分位取中位数。输出字段与 `docs/ledger/latency-ledger-measurements.json`
的 `samples_ms` 组同形，`scripts/generate_latency_ledger.py` 直接消费。

判定纪律：
- 运行器本身不改变产品代码路径：所有操作都由
  `crates/yeban-app/examples/latency_bench.rs` 调产品既有入口完成。
- 任一场景跑不通 ⇒ 进程非零退出且把 stderr 原样写进 `failures`，⛔ 不静默跳过。
- 分位用 nearest-rank（与台账生成器同一实现口径）；n < 5 标指示性。
- 绝对值下限（`FLOORS_MS`）只用于“是否值得当回归”的判定，⛔ 不拿来修饰读数：
  低于下限的差值视为共享机器噪声，不判回归。

用法：
    python3 scripts/latency_bench_runner.py --runs 3 --profile release
    python3 scripts/test_latency_bench_runner.py
"""

from __future__ import annotations

import argparse
import json
import math
import os
import platform
import shutil
import socket
import statistics
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_OUT = ROOT / "docs" / "ledger" / "latency-bench-measurements.json"
DEFAULT_RAW = ROOT / "docs" / "ledger" / "latency-bench-raw"

SCENARIOS = {
    "notes-100k": "10 万音符工程",
    "tracks-64": "64 轨工程",
    "sfz-large": "大 SFZ 工程",
    "long-audio": "长音频工程",
    "empty": "空工程",
}

# 固定操作脚本（每场景都跑）。顺序 = 输出顺序。
OPERATIONS = ("open", "play", "drag", "zoom", "save", "export")

# 逐操作绝对值下限（毫秒）。低于它时，运行间差异只可能是共享机器噪声，
# 不作为回归/优化结论；读数照常打印，⛔ 不抹掉。
FLOORS_MS = {
    "open": 0.20,
    "play": 0.20,
    "drag": 0.20,
    "zoom": 0.20,
    "save": 0.50,
    "export": 1.00,
    "waveform-cold-start": 1.00,
}

SCHEMA = "yeban.latency.bench.aggregate.v1"


def nearest_rank(sorted_values, percentile):
    """Nearest-rank percentile: ceil(p/100*n)-th smallest (1-indexed)."""
    if not sorted_values:
        return None
    n = len(sorted_values)
    k = max(1, min(n, math.ceil(percentile / 100.0 * n)))
    return sorted_values[k - 1]


def percentiles(samples):
    """Return (p50, p95, p99, max) or None for an empty sample list."""
    if not samples:
        return None
    ordered = sorted(samples)
    return (
        nearest_rank(ordered, 50),
        nearest_rank(ordered, 95),
        nearest_rank(ordered, 99),
        max(ordered),
    )


def median(values):
    """Median of numeric values; None for empty. Even count = mean of middle two."""
    if not values:
        return None
    return statistics.median(values)


def median_of_run_stats(run_stats):
    """run_stats = [{p50,p95,p99,max}, ...] -> median of each statistic."""
    if not run_stats:
        return None, None, None, None
    return tuple(median([row[key] for row in run_stats]) for key in ("p50", "p95", "p99", "max"))


def us_to_ms(value):
    return None if value is None else value / 1000.0


def floor_for(operation):
    return FLOORS_MS.get(operation, 0.0)


def host_name():
    """Windows 没有 `os.uname()`；用 socket 取主机名，两端同口径。"""
    if hasattr(os, "uname"):
        return os.uname().nodename
    return socket.gethostname()


def platform_machine():
    if hasattr(os, "uname"):
        return os.uname().machine
    return platform.machine()


def above_floor(value_ms, operation):
    """True only when the reading is above the absolute floor (noise guard)."""
    return value_ms is not None and value_ms >= floor_for(operation)


def collect_once(scenario, workdir, out_path, iterations, profile, target_dir):
    # Windows 上示例二进制带 `.exe`；Linux/macOS 不带（同一脚本两端可用）。
    binary_name = "latency_bench.exe" if os.name == "nt" else "latency_bench"
    binary = Path(target_dir) / profile / "examples" / binary_name
    if not binary.exists():
        raise RuntimeError(
            f"采集器不存在：{binary}；先运行 cargo build --profile {profile} "
            "-p yeban-app --example latency_bench"
        )
    cmd = [
        str(binary),
        "--scenario",
        scenario,
        "--workdir",
        str(workdir),
        "--out",
        str(out_path),
        "--iterations",
        str(iterations),
    ]
    env = dict(os.environ)
    env.setdefault("CARGO_TARGET_DIR", str(target_dir))
    completed = subprocess.run(
        cmd,
        cwd=str(ROOT),
        env=env,
        text=True,
        capture_output=True,
        timeout=1800,
    )
    if completed.returncode != 0:
        raise RuntimeError(
            f"场景 {scenario} 采集失败（exit={completed.returncode}）\n"
            f"stdout:\n{completed.stdout}\nstderr:\n{completed.stderr}"
        )
    with open(out_path, encoding="utf-8") as handle:
        return json.load(handle)


def aggregate_scenario(scenario, runs):
    ops = {}
    for operation in OPERATIONS:
        run_stats = []
        all_samples_ms = []
        notes = []
        timings = []
        for run in runs:
            samples_us = run.get("samples_us", {}).get(operation)
            if not samples_us:
                raise RuntimeError(f"场景 {scenario} 第 {len(run_stats) + 1} 次运行缺操作 `{operation}` 样本")
            p50, p95, p99, max_us = percentiles(samples_us)
            run_stats.append(
                {
                    "p50": p50,
                    "p95": p95,
                    "p99": p99,
                    "max": max_us,
                }
            )
            all_samples_ms.extend(us_to_ms(value) for value in samples_us)
            note = run.get("operation_notes", {}).get(operation)
            if note:
                notes.append(note)
            timings.append(run.get("timings", {}).get(operation, {}))
        p50, p95, p99, max_us = median_of_run_stats(run_stats)
        ops[operation] = {
            "op": operation,
            "p50_ms": us_to_ms(p50),
            "p95_ms": us_to_ms(p95),
            "p99_ms": us_to_ms(p99),
            "max_ms": us_to_ms(max_us),
            # 最坏一次运行的最大值（防中位数把尖峰吃掉）
            "worst_run_max_ms": us_to_ms(max(row["max"] for row in run_stats)),
            "samples_ms": all_samples_ms,
            "n": len(all_samples_ms),
            "run_count": len(runs),
            "floor_ms": floor_for(operation),
            "above_floor": above_floor(us_to_ms(p50), operation),
            "first_feedback_ms": us_to_ms(
                median([t.get("first_feedback_us") for t in timings if t.get("first_feedback_us") is not None])
            ),
            "progress_max_gap_ms": None,
            "progress_channel": "none-synchronous",
            "notes": sorted(set(notes)),
        }
    if scenario == "long-audio":
        run_stats = []
        samples_ms = []
        for run in runs:
            values = run.get("samples_us", {}).get("waveform-cold-start")
            if not values:
                raise RuntimeError("长音频场景缺 waveform-cold-start 样本")
            p50, p95, p99, max_us = percentiles(values)
            run_stats.append({"p50": p50, "p95": p95, "p99": p99, "max": max_us})
            samples_ms.extend(us_to_ms(value) for value in values)
        p50, p95, p99, max_us = median_of_run_stats(run_stats)
        ops["waveform-cold-start"] = {
            "op": "waveform-cold-start",
            "p50_ms": us_to_ms(p50),
            "p95_ms": us_to_ms(p95),
            "p99_ms": us_to_ms(p99),
            "max_ms": us_to_ms(max_us),
            "worst_run_max_ms": us_to_ms(max(row["max"] for row in run_stats)),
            "samples_ms": samples_ms,
            "n": len(samples_ms),
            "run_count": len(runs),
            "floor_ms": floor_for("waveform-cold-start"),
            "above_floor": above_floor(us_to_ms(p50), "waveform-cold-start"),
            "first_feedback_ms": us_to_ms(median(samples_ms) if samples_ms else None),
            "progress_max_gap_ms": None,
            "progress_channel": "none-synchronous",
            "notes": ["会话波形缓存冷启动（后台解码线程），首次反馈=缓存可用"],
        }
    main_thread_max_ms = us_to_ms(max(run.get("main_thread_task_max_us", 0) for run in runs))
    return {
        "scenario": scenario,
        "label": SCENARIOS[scenario],
        "description": runs[0].get("description", ""),
        "runs": len(runs),
        "operations": [ops[operation] for operation in (*OPERATIONS, *(["waveform-cold-start"] if scenario == "long-audio" else []))],
        "main_thread_single_task_max_ms": main_thread_max_ms,
    }


def check_cancel(scenario, runs):
    for run in runs:
        cancel = run.get("cancel", {})
        for key in ("target_preserved", "unfinished_outputs_absent"):
            if cancel.get(key) is not True:
                raise RuntimeError(f"场景 {scenario} 取消断言失败：{key}={cancel.get(key)!r}")
        if cancel.get("project_hash_before") != cancel.get("project_hash_after"):
            raise RuntimeError(f"场景 {scenario} 取消后原工程哈希变了")
        if cancel.get("error") != "Cancelled":
            raise RuntimeError(f"场景 {scenario} 取消没有返回 Cancelled：{cancel.get('error')!r}")
    return {
        "scenario": scenario,
        "cancel_effective_ms": us_to_ms(median([r["cancel"]["cancel_effective_us"] for r in runs])),
        "cleanup_ms": us_to_ms(median([r["cancel"]["cleanup_us"] for r in runs])),
        "target_preserved": True,
        "project_hash_unchanged": True,
        "unfinished_outputs_absent": True,
    }


def check_failures(scenario, runs):
    failures = []
    for index, run in enumerate(runs):
        item = run.get("failures", {})
        for key in ("read_failure", "write_failure", "download_interrupted"):
            entry = item.get(key)
            if not entry:
                raise RuntimeError(f"场景 {scenario} 第 {index + 1} 次运行缺失败脚本 `{key}`")
            if entry.get("within_100ms") is not True:
                raise RuntimeError(
                    f"场景 {scenario} `{key}` 失败浮出超过 100ms：{entry.get('surfaced_us')}µs"
                )
        # 断点续传语义（T-FIX-2016164）：网络中断保留 `.part` 是产品行为，
        # 只校验「不落正式文件」并记录保留字节数（ISS-MXJE21MY-7C517F）。
        download = item["download_interrupted"]
        if download.get("no_final_file") is not True:
            raise RuntimeError(
                f"场景 {scenario} 第 {index + 1} 次运行断流下载落成了正式文件"
            )
        failures.append(
            {
                "read_failure_ms": us_to_ms(item["read_failure"]["surfaced_us"]),
                "write_failure_ms": us_to_ms(item["write_failure"]["surfaced_us"]),
                "download_interrupted_ms": us_to_ms(download["surfaced_us"]),
                "resume_kept_bytes": int(download.get("resume_kept_bytes") or 0),
            }
        )
    return {
        "scenario": scenario,
        "read_failure_ms": median([f["read_failure_ms"] for f in failures]),
        "write_failure_ms": median([f["write_failure_ms"] for f in failures]),
        "download_interrupted_ms": median([f["download_interrupted_ms"] for f in failures]),
        "display_within_100ms": True,
        "no_final_download": True,
        "resume_kept_bytes": median([f["resume_kept_bytes"] for f in failures]),
    }


def run_all(args):
    runs_by_scenario = {}
    failures_by_scenario = {}
    cancel_by_scenario = {}
    raw_root = Path(args.raw_dir)
    raw_root.mkdir(parents=True, exist_ok=True)

    work_root = Path(args.work_dir)
    work_root.mkdir(parents=True, exist_ok=True)
    for scenario in args.scenarios:
        scenario_dir = raw_root / scenario
        scenario_dir.mkdir(parents=True, exist_ok=True)
        runs = []
        for index in range(args.runs):
            # 夹具/导出物放 target 下的临时工作区，⛔ 不把 400MB 生成物混进 docs。
            workdir = work_root / scenario / f"run-{index + 1}"
            if workdir.exists():
                shutil.rmtree(workdir)
            workdir.mkdir(parents=True)
            out_path = scenario_dir / f"run-{index + 1}.json"
            print(f"[latency-bench] {scenario} run {index + 1}/{args.runs}", flush=True)
            try:
                runs.append(
                    collect_once(
                        scenario,
                        workdir,
                        out_path,
                        args.iterations,
                        args.profile,
                        args.target_dir,
                    )
                )
            except Exception as error:
                failures_by_scenario[scenario] = str(error)
                print(f"[latency-bench] FAILED {scenario}: {error}", file=sys.stderr, flush=True)
                raise
        runs_by_scenario[scenario] = runs
        cancel_by_scenario[scenario] = check_cancel(scenario, runs)
        failures_by_scenario[scenario] = check_failures(scenario, runs)

    scenarios = [aggregate_scenario(scenario, runs_by_scenario[scenario]) for scenario in args.scenarios]
    doc = {
        "schema_version": 1,
        "schema": SCHEMA,
        "task": "T-FIX-2006633",
        "generated_by": "python3 scripts/latency_bench_runner.py --runs %d --profile %s"
        % (args.runs, args.profile),
        "protocol": {
            "profile": args.profile,
            "runs": args.runs,
            "iterations": args.iterations,
            "scenarios": args.scenarios,
            "host": host_name(),
            "platform": platform_machine(),
            "percentile": "nearest-rank (ceil(p/100*n), 1-indexed)",
            "multi_run": "per-run percentile then median of run statistics; worst_run_max keeps the worst max",
            "raw_dir": str(Path(args.raw_dir).relative_to(ROOT)) if Path(args.raw_dir).is_relative_to(ROOT) else str(args.raw_dir),
            "measurement_only": True,
        },
        "floors_ms": FLOORS_MS,
        "scenarios": scenarios,
        "cancellation": [cancel_by_scenario[s] for s in args.scenarios],
        "failures": [failures_by_scenario[s] for s in args.scenarios],
    }
    out_path = Path(args.out)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(doc, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    return doc


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runs", type=int, default=3, help="每场景独立进程运行次数（>=1）")
    parser.add_argument("--iterations", type=int, default=5, help="每操作采样次数（>=5）")
    parser.add_argument("--profile", default="release", help="cargo profile（release/debug）")
    parser.add_argument("--scenario", action="append", choices=sorted(SCENARIOS), help="只跑一个场景（可重复）")
    parser.add_argument("--out", default=str(DEFAULT_OUT), help="聚合输出 JSON")
    parser.add_argument("--raw-dir", default=str(DEFAULT_RAW), help="逐次原始输出目录（只放 JSON/JSONL）")
    parser.add_argument(
        "--work-dir",
        default=os.environ.get("CARGO_TARGET_DIR", str(ROOT / "target")) + "/latency-bench-work",
        help="夹具/导出物临时工作区（默认 target/latency-bench-work）",
    )
    parser.add_argument(
        "--target-dir",
        default=os.environ.get("CARGO_TARGET_DIR", str(ROOT / "target")),
        help="cargo target 目录（默认 $CARGO_TARGET_DIR 或 repo/target）",
    )
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("--runs 至少为 1")
    if args.iterations < 5:
        parser.error("--iterations 至少为 5（n<5 不构成统计分位）")
    args.scenarios = args.scenario or list(SCENARIOS)
    args.target_dir = str(Path(args.target_dir))
    run_all(args)
    print(f"[latency-bench] wrote {args.out}", flush=True)


if __name__ == "__main__":
    main()
