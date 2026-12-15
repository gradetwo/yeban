#!/usr/bin/env python3
"""Measure yeban-mcp (stdio) process cold-start latency.

# 入口登记（人工测量入口，T-FIX-2019697 / ISS-MXO3JSVA-81D76E）

- **归属台账行**：`docs/ledger/feature-alignment.md` 的「MCP 冷启动 ≤ 20ms（形态 B 目标）」行；
  历史读数另见 `docs/ledger/mcp-core-notes.md`（debug 与 release-small 两次实测）与
  `docs/ledger/tools-domain-notes.md` 的 P2 行。
- **判据**：60 次独立进程启动到首条 `initialize` 响应，**p95 ≤ 20 ms**（超限本脚本退出 1）；
  `first_run` 单列，不混进 p95 —— 页面缓存已热的读数不能冒充真冷盘。
- **复跑**：`python3 scripts/gates/measure_mcp_cold_start.py target/release/yeban-mcp --runs 60`。
- **为什么不进 `run-gates.sh` / CI 断言**：读数依参考机与页面缓存而变，托管 runner 上只能当
  数量级，故与 `measure_rss.py`（`BASELINE-002`）同口径登记为**人工测量入口**，由台账行引用，
  不冒充自动门禁。

Usage:
  python3 scripts/gates/measure_mcp_cold_start.py target/debug/yeban-mcp
  python3 scripts/gates/measure_mcp_cold_start.py target/release/yeban-mcp --runs 60

Each run starts a fresh process, sends `initialize`, waits for the first JSON-RPC
response line, and stops the clock.  The reported p50/p95 are per-process warm-page-
cache startup numbers; the first run is also reported separately so a cold disk
cache is not hidden inside an average.
"""
import argparse
import json
import statistics
import subprocess
import sys
import time


def one_run(binary: str) -> float:
    request = (
        b'{"jsonrpc":"2.0","id":1,"method":"initialize"}\n'
        b'{"jsonrpc":"2.0","method":"notifications/initialized"}\n'
    )
    started = time.perf_counter()
    proc = subprocess.Popen(
        [binary, "--stdio"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
    )
    try:
        assert proc.stdin is not None and proc.stdout is not None
        proc.stdin.write(request)
        proc.stdin.flush()
        proc.stdin.close()
        proc.stdout.readline()
    finally:
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
    return (time.perf_counter() - started) * 1000.0


def percentile(sorted_values: list[float], fraction: float) -> float:
    index = max(0, min(len(sorted_values) - 1, int(fraction * len(sorted_values)) - 1))
    return sorted_values[index]


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    parser.add_argument("--runs", type=int, default=60)
    args = parser.parse_args()
    if args.runs < 2:
        parser.error("--runs must be at least 2")

    samples = [one_run(args.binary) for _ in range(args.runs)]
    first, rest = samples[0], sorted(samples[1:])
    report = {
        "binary": args.binary,
        "runs": args.runs,
        "unit": "ms",
        "first_run": round(first, 2),
        "p50": round(statistics.median(rest), 2),
        "p95": round(percentile(rest, 0.95), 2),
        "p99": round(percentile(rest, 0.99), 2),
        "max": round(rest[-1], 2),
    }
    print(json.dumps(report, indent=2))
    return 0 if report["p95"] < 20.0 else 1


if __name__ == "__main__":
    sys.exit(main())
