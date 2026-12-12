#!/usr/bin/env python3
"""Generate docs/ledger/latency-ledger.md (T-FIX-2006634).

Reads docs/ledger/latency-ledger-measurements.json (checked-in measurements:
MCP probe results, caller-verification verdicts, hotspot findings, UI-op rows)
and renders the ledger markdown. The whole file is a generated region: do not
edit by hand; regenerate with:

    python3 scripts/generate_latency_ledger.py

Percentiles use nearest-rank (same as T-FIX-2006632 dispatch_timing.rs):
sort ascending, take the ceil(p/100 * n)-th smallest (1-indexed). Rows with
n < 5 are labelled indicative, not statistical. Target p95 =
min(baseline p95 * 0.7, budget p95) -- p95 down at least 30% or reach the
operation's budget, whichever is stricter. Items without a baseline or a
budget are marked missing-data, never silently blank, never fabricated.

Deterministic: sorted tool order, fixed float formatting, no timestamps.
Re-running the script on the same measurements file reproduces the ledger
byte-identically.
"""
import argparse
import json
import math
import os
import sys

MISSING = "缺数据"


def nearest_rank(sorted_values, percentile):
    """Nearest-rank percentile: ceil(p/100 * n)-th smallest (1-indexed)."""
    n = len(sorted_values)
    k = math.ceil(percentile / 100.0 * n)
    return sorted_values[max(0, min(k, n) - 1)]


def cell(text):
    """Escape pipes so a value never splits a markdown table row."""
    return str(text).replace("|", "\\|")


def fmt_ms(value):
    return "%.3f" % value


def percentiles(samples):
    """Return (p50, p95, p99, max) for a sample list, or None if empty."""
    if not samples:
        return None
    ordered = sorted(samples)
    return (
        nearest_rank(ordered, 50),
        nearest_rank(ordered, 95),
        nearest_rank(ordered, 99),
        max(ordered),
    )


def budget_for(category, budgets):
    key = {"Query": "query", "Edit": "edit", "LongTask": "long_task"}.get(category)
    return budgets.get(key) if key else None


def target_p95(p95, budget):
    """Stricter of p95 down 30% and the budget p95; None if either missing."""
    if p95 is None or budget is None or budget.get("p95_ms") is None:
        return None
    return min(p95 * 0.7, budget["p95_ms"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--data",
        default="docs/ledger/latency-ledger-measurements.json",
        help="checked-in measurements JSON",
    )
    parser.add_argument(
        "--out",
        default="docs/ledger/latency-ledger.md",
        help="ledger markdown to write",
    )
    parser.add_argument(
        "--bench",
        default="docs/ledger/latency-bench-measurements.json",
        help="T-FIX-2006633 五场景延迟基准聚合输出（可选；缺文件时如实记缺数据）",
    )
    args = parser.parse_args()

    with open(args.data, encoding="utf-8") as f:
        data = json.load(f)

    budgets = data["budgets"]
    probe = data["probe"]
    lines = []
    add = lines.append

    add("<!-- BEGIN GENERATED: do not edit by hand. -->")
    add(
        "<!-- Regenerate with: python3 scripts/generate_latency_ledger.py -->"
    )
    add(
        "<!-- Source of truth: docs/ledger/latency-ledger-measurements.json -->"
    )
    add("")
    add("# 延迟台账（首版）")
    add("")
    add("任务：T-FIX-2006634 热点测量、同步调用方核查与延迟台账首版（延迟治理第一期）。")
    add("")
    add(
        "本期只加测量，不改行为。本台账由测量脚本生成，生成区禁止手工编辑；"
        "测量数据未到位的登记项写明缺数据状态，不静默留空，不编造数值。"
    )
    add("")
    add("## 元信息")
    add("")
    add("- 任务：T-FIX-2006634")
    add("- 基线：`%s`" % data["base_sha"])
    review = data.get("evidence_review") or {}
    if review.get("base_sha"):
        add("- 静态证据测量基线：`%s`" % review["base_sha"])
        add(
            "- 锚点口径：锚点以符号名为主，附测量基线 sha；"
            "行号为该基线下的参考读数。"
        )
        if review.get("note"):
            add("- 静态证据复核说明：%s" % review["note"])
    add("- MCP 探针：%s，%s" % (probe["binary"], probe["profile"]))
    add("- 探针提交：`%s`" % probe["commit"])
    add("- 探针环境：%s" % probe["host"])
    add("- 探针调用数：%d（stdio JSON-RPC tools/call，逐调用墙钟）" % probe["n_calls"])
    add("- 工具总数：54（任务单称 50 个；活尖端 TOOL_COUNT = 54，见 T-FIX-2006632）")
    add(
        "- 预算口径：T-FIX-2006632（已验收；dispatch_timing.rs 尚未合入本尖端，"
        "预算以其 REPORT.md 为准）：查询类 p95 100ms / p99 250ms；"
        "编辑类 p95 250ms / p99 500ms；长任务类启动调用 p95 100ms / p99 无。"
    )
    add("- 优化目标口径：%s" % data["target_rule"])
    add(
        "- 分位方法：nearest-rank（与 T-FIX-2006632 dispatch_timing.rs 同口径）；"
        "n < 5 的行标注为提示性，非统计结论。"
    )
    add("")

    # ---- headline summary -------------------------------------------------
    measured = [t for t in data["mcp_tools"] if t["sample_groups"]]
    missing_tools = [t for t in data["mcp_tools"] if not t["sample_groups"]]
    over = []
    for t in measured:
        for g in t["sample_groups"]:
            p = percentiles(g["samples_ms"])
            b = budget_for(t["category"], budgets)
            if p and b and b.get("p95_ms") is not None and p[1] > b["p95_ms"]:
                over.append((t["name"], g["condition"], p[1], b["p95_ms"]))
    add("## 结论摘要")
    add("")
    add(
        "- MCP 工具 54 个中，9 个有实测样本（含 1 个仅错误样本），"
        "%d 个无样本（缺数据）。" % len(missing_tools)
    )
    if over:
        add("- 超预算工具：")
        for name, cond, p95, budget in over:
            add(
                "  - %s（%s）：p95 %sms，预算 p95 %sms，约 %.1f 倍。"
                % (name, cond, fmt_ms(p95), fmt_ms(budget), p95 / budget)
            )
    else:
        add("- 超预算工具：无。")
    add(
        "- 头号热点：yeban_list_presets 逐调用恒约 17.7s（首调用与热调用相同），"
        "为查询类预算的约 178 倍；根因见 H-03。"
    )
    add(
        "- 调用方核查 9 项全部有结论：同步 2 项（保存工程、冻结烘焙）、"
        "异步 5 项（WAV 导出、SFZ 装载、插件目录下载、demo 下载、插件扫描）、"
        "分路径 1 项（打开工程）、同步于调用线程 1 项（渲染，经导出工作线程异步）。"
    )
    add(
        "- 结构性风险：冻结烘焙在 60Hz 心跳驱动的 publish 路径上同步执行，"
        "会阻塞 UI 线程（H-02/H-05）。"
    )
    add("")

    # ---- caller verification ----------------------------------------------
    add("## 调用方核查（9 项）")
    add("")
    add("| 操作 | 结论 | 行号证据 |")
    add("| --- | --- | --- |")
    for c in data["callers"]:
        evidence = "<br>".join("`%s`" % e for e in c["evidence"])
        add("| %s | %s | %s |" % (cell(c["op"]), cell(c["verdict"]), cell(evidence)))
    add("")
    add("逐项说明：")
    add("")
    for c in data["callers"]:
        add("- %s（%s）：%s。" % (c["op"], c["verdict"], c["conclusion"]))
    add("")

    # ---- hotspots ----------------------------------------------------------
    add("## 热点测量")
    add("")
    add("| 编号 | 热点 | 种类 | 证据 | 根因分类 |")
    add("| --- | --- | --- | --- | --- |")
    for h in data["hotspots"]:
        add(
            "| %s | %s | %s | %s | %s |"
            % (
                cell(h["id"]),
                cell(h["title"]),
                cell(h["kind"]),
                cell(h["evidence"]),
                cell(h["root_cause"]),
            )
        )
    add("")
    add("根因分类口径（任务单）：主线程同步重活、投影全量重算、心跳重活堆积、")
    add("锁竞争、IO 阻塞、绘制过载、内存分配风暴、重复计算、可并行串行化。")
    add("本期实测覆盖：CPU 热点（H-03 墙钟 + strace）、分配量与拷贝量（H-01/H-06 静态计数）、")
    add("锁等待（H-04 仅结构，未实测竞争）、IO 等待（H-03 strace）、全量重算次数（H-02 静态计数）。")
    add("绘制过载与可并行串行化本期无测量，记缺数据。")
    add("")

    # ---- UI ops ------------------------------------------------------------
    add("## UI 操作台账（15 项）")
    add("")
    add("| 操作 | 预算 | 基线 p50 | 基线 p95 | 基线 p99 | 基线 max | 热点根因 | 优化目标 |")
    add("| --- | --- | --- | --- | --- | --- | --- | --- |")
    for op in data["ui_ops"]:
        add(
            "| %s | %s | %s | %s | %s | %s | %s | %s |"
            % (
                cell(op["op"]),
                cell(op["budget"]),
                cell(op["baseline"]),
                cell(op["baseline"]),
                cell(op["baseline"]),
                cell(op["baseline"]),
                cell(op["hotspot"]),
                cell(op["target"]),
            )
        )
    add("")
    add("说明：UI 侧本期无逐操作耗时测量，基线分位与优化目标全部记缺数据；")
    add("异步状态与热点根因见下节长操作表与调用方核查表。")
    add("")

    # ---- long ops ----------------------------------------------------------
    add("## 长操作台账")
    add("")
    add(
        "| 长操作 | 异步状态 | 首次反馈延迟 | 进展刷新最大间隔 | 取消生效时间 | 取消后状态 |"
    )
    add("| --- | --- | --- | --- | --- | --- |")
    for op in data["long_ops"]:
        add(
            "| %s | %s | %s | %s | %s | %s |"
            % (
                cell(op["op"]),
                cell(op["async_status"]),
                cell(op["first_feedback"]),
                cell(op["progress_interval"]),
                cell(op["cancel_effective"]),
                cell(op["clean_state"]),
            )
        )
    add("")
    add("说明：长操作指耗时可能超过一帧或需后台执行的操作；取消生效时间与取消后状态")
    add("本期均未实测，记缺数据，不编造数值。")
    add("")

    # ---- five-scenario latency bench (T-FIX-2006633) ----------------------
    add("## 五场景延迟基准（T-FIX-2006633）")
    add("")
    add("口径：五场景 × 固定操作脚本（打开/播放/拖动/缩放/保存/导出），每场景多次独立进程运行，")
    add("逐操作 nearest-rank 分位后对运行间分位取中位数；`worst run max` 保留最坏一次运行的最大值。")
    add("分位与台账共用 nearest-rank；`samples_ms` 组与 UI 操作台账同形。")
    add("")
    bench_path = args.bench
    if os.path.exists(bench_path):
        with open(bench_path, encoding="utf-8") as f:
            bench = json.load(f)
        protocol = bench.get("protocol", {})
        add("- 采集 profile：`%s`；每场景运行 %s 次；每操作采样 %s 次" % (
            protocol.get("profile", MISSING),
            protocol.get("runs", MISSING),
            protocol.get("iterations", MISSING),
        ))
        add("- 采集主机：`%s`（%s）" % (
            protocol.get("host", MISSING),
            protocol.get("platform", MISSING),
        ))
        add("")
        add("| 场景 | 操作 | n | p50 | p95 | p99 | max | 最坏运行 max | 主线程单任务 max | 首次反馈 | 进展最大间隔 | 绝对值下限 | 噪声判定 |")
        add("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |")
        for scenario in bench.get("scenarios", []):
            for op in scenario.get("operations", []):
                add(
                    "| %s | %s | %s | %s | %s | %s | %s | %s | %s | %s | %s | %s | %s |"
                    % (
                        cell(scenario["label"]),
                        cell(op["op"]),
                        cell(str(op["n"]) + ("（指示性，n<5）" if isinstance(op["n"], int) and op["n"] < 5 else "")),
                        cell(fmt_ms(op["p50_ms"]) if op["p50_ms"] is not None else MISSING),
                        cell(fmt_ms(op["p95_ms"]) if op["p95_ms"] is not None else MISSING),
                        cell(fmt_ms(op["p99_ms"]) if op["p99_ms"] is not None else MISSING),
                        cell(fmt_ms(op["max_ms"]) if op["max_ms"] is not None else MISSING),
                        cell(fmt_ms(op["worst_run_max_ms"]) if op["worst_run_max_ms"] is not None else MISSING),
                        cell(fmt_ms(scenario["main_thread_single_task_max_ms"]) if scenario.get("main_thread_single_task_max_ms") is not None else MISSING),
                        cell(fmt_ms(op["first_feedback_ms"]) if op.get("first_feedback_ms") is not None else MISSING),
                        cell(MISSING if op.get("progress_max_gap_ms") is None else fmt_ms(op["progress_max_gap_ms"])),
                        cell(fmt_ms(op["floor_ms"]) if op.get("floor_ms") is not None else MISSING),
                        cell("高于下限" if op.get("above_floor") else "低于下限（噪声保护）"),
                    )
                )
        add("")
        add("同步操作没有中间进度通道，首次反馈=完成返回，进展最大间隔记缺数据（⛔ 不编造 0）。")
        add("")
        add("### 预算对照（逐场景逐操作）")
        add("")
        add("预算口径：帧 16.7 ms；输入到响应 p95 ≤50 ms、p99 ≤100 ms；主线程单任务 >50 ms 为卡顿事件、>200 ms 为缺陷；首次反馈 ≤50 ms；进展刷新最大间隔 ≤100 ms；取消确认 ≤50 ms。")
        add("同步导出是整段同步块，其总耗时按主线程单任务预算判，不把同步完成返回冒充异步首次反馈，也不要求中间进度。")
        add("")
        add("| 场景 | 操作 | n | 适用预算 | p95 / p99 / max (ms) | 预算判定 | 单任务 max (ms) | 单任务判定 | 首次反馈 (ms) | 反馈判定 | 进展间隔 (ms) | 进展判定 |")
        add("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |")
        long_ops = {"open", "save", "export", "waveform-cold-start"}
        for scenario in bench.get("scenarios", []):
            for op in scenario.get("operations", []):
                n = op.get("n")
                sample = str(n) + ("（指示性，n<5）" if isinstance(n, int) and n < 5 else "")
                main_max = op.get("max_ms")
                main_verdict = (
                    "不适用" if main_max is None
                    else "通过（≤50）" if main_max <= 50
                    else "卡顿事件（>50，≤200）" if main_max <= 200
                    else "缺陷（>200）"
                )
                if op["op"] in long_ops:
                    budget = "主线程单任务 >50 卡顿 / >200 缺陷；首次反馈≤50"
                    p95_verdict = "不适用（改判单任务）"
                    if op["op"] == "export":
                        feedback_verdict = "不适用（同步导出块）"
                    elif op.get("first_feedback_ms") is None:
                        feedback_verdict = "缺数据"
                    else:
                        feedback_verdict = "通过（≤50）" if op["first_feedback_ms"] <= 50 else "超预算（完成返回>50）"
                else:
                    budget = "输入到响应 p95≤50 / p99≤100"
                    ok = op.get("p95_ms") is not None and op.get("p99_ms") is not None and op["p95_ms"] <= 50 and op["p99_ms"] <= 100
                    p95_verdict = "通过" if ok else "超预算"
                    if op.get("first_feedback_ms") is None:
                        feedback_verdict = "缺数据"
                    else:
                        feedback_verdict = "通过（≤50）" if op["first_feedback_ms"] <= 50 else "超预算（完成返回>50）"
                gap = op.get("progress_max_gap_ms")
                if gap is None:
                    gap_text = "缺数据"
                    gap_verdict = "缺数据：同步块无中间进度，不记 0"
                elif gap <= 100:
                    gap_text = fmt_ms(gap)
                    gap_verdict = "通过（≤100）"
                else:
                    gap_text = fmt_ms(gap)
                    gap_verdict = "超预算（>100）"
                add("| %s | %s | %s | %s | %s / %s / %s | %s | %s | %s | %s | %s | %s | %s |" % (
                    cell(scenario["label"]),
                    cell(op["op"]),
                    cell(sample),
                    cell(budget),
                    cell(fmt_ms(op["p95_ms"]) if op.get("p95_ms") is not None else MISSING),
                    cell(fmt_ms(op["p99_ms"]) if op.get("p99_ms") is not None else MISSING),
                    cell(fmt_ms(op["max_ms"]) if op.get("max_ms") is not None else MISSING),
                    cell(p95_verdict),
                    cell(fmt_ms(main_max) if main_max is not None else MISSING),
                    cell(main_verdict),
                    cell(fmt_ms(op["first_feedback_ms"]) if op.get("first_feedback_ms") is not None else MISSING),
                    cell(feedback_verdict),
                    cell(gap_text),
                    cell(gap_verdict),
                ))
        add("")
        add("### 取消脚本")
        add("")
        add("| 场景 | 取消生效 | ≤50 ms 判定 | 收尾 | ≤50 ms 判定 | 正式文件保持 | 原工程哈希不变 | 未完成产物不出现 |")
        add("| --- | --- | --- | --- | --- | --- | --- | --- |")
        for row in bench.get("cancellation", []):
            eff = row.get("cancel_effective_ms")
            clean = row.get("cleanup_ms")
            add("| %s | %s | %s | %s | %s | %s | %s | %s |" % (
                cell(row["scenario"]),
                cell(fmt_ms(eff) if eff is not None else MISSING),
                cell("通过" if eff is not None and eff <= 50 else "超预算"),
                cell(fmt_ms(clean) if clean is not None else MISSING),
                cell("通过" if clean is not None and clean <= 50 else "超预算"),
                cell("是" if row.get("target_preserved") else "否"),
                cell("是" if row.get("project_hash_unchanged") else "否"),
                cell("是" if row.get("unfinished_outputs_absent") else "否"),
            ))
        add("")
        add("### 失败注入")
        add("")
        add("| 场景 | 读盘失败浮出 | 读盘≤100 ms | 写盘失败浮出 | 写盘≤100 ms | 下载中断浮出 | 下载≤100 ms | 100ms 内显示 | 不落正式文件 |")
        add("| --- | --- | --- | --- | --- | --- | --- | --- | --- |")
        for row in bench.get("failures", []):
            rd = row.get("read_failure_ms")
            wr = row.get("write_failure_ms")
            dl = row.get("download_interrupted_ms")
            add("| %s | %s | %s | %s | %s | %s | %s | %s | %s |" % (
                cell(row["scenario"]),
                cell(fmt_ms(rd) if rd is not None else MISSING),
                cell("通过" if rd is not None and rd <= 100 else "超预算"),
                cell(fmt_ms(wr) if wr is not None else MISSING),
                cell("通过" if wr is not None and wr <= 100 else "超预算"),
                cell(fmt_ms(dl) if dl is not None else MISSING),
                cell("通过" if dl is not None and dl <= 100 else "超预算"),
                cell("是" if row.get("display_within_100ms") else "否"),
                # 断点续传语义（T-FIX-2016164）下「无 .part」不再是断言口径，
                # 新口径是「不落正式文件」（ISS-MXJE21MY-7C517F）；旧账本仍按旧键回退。
                cell("是" if row.get("no_final_download", row.get("no_partial_download")) else "否"),
            ))
        add("")
        add("写盘失败用最小探针工程把“写边界失败浮出”与夹具序列化耗时隔离（大夹具序列化本身可达 1s，")
        add("算进去会测成另一个对象）；失败注入与场景无关，每场景跑同一套探针。")
        add("")
    else:
        add("缺数据：未找到 `%s`（先运行 `python3 scripts/latency_bench_runner.py`）。" % bench_path)
        add("")

    # ---- MCP tools ---------------------------------------------------------
    add("## MCP 工具台账（54 个）")
    add("")
    add(
        "| 工具 | 类别 | 预算 p95 / p99 | n | 基线 p50 | 基线 p95 | 基线 p99 | 基线 max | 结论 | 优化目标 p95 |"
    )
    add("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |")
    for t in data["mcp_tools"]:
        budget = budget_for(t["category"], budgets)
        budget_cell = (
            "%sms / %s"
            % (
                fmt_ms(budget["p95_ms"]),
                fmt_ms(budget["p99_ms"]) if budget.get("p99_ms") is not None else "无",
            )
            if budget
            else MISSING
        )
        if not t["sample_groups"]:
            add(
                "| %s | %s | %s | 0 | %s | %s | %s | %s | %s | %s |"
                % (
                    cell(t["name"]),
                    cell(t["category"]),
                    cell(budget_cell),
                    MISSING,
                    MISSING,
                    MISSING,
                    MISSING,
                    MISSING,
                    MISSING,
                )
            )
            continue
        for g in t["sample_groups"]:
            p = percentiles(g["samples_ms"])
            n = len(g["samples_ms"])
            name = t["name"]
            if g["condition"] != "default":
                name = "%s（%s）" % (t["name"], g["condition"])
            if g.get("note"):
                name = "%s（%s）" % (name, g["note"])
            note = t.get("note", "")
            if "无有效耗时样本" in note:
                add(
                    "| %s | %s | %s | %d（仅错误样本） | %s | %s | %s | %s | %s | %s |"
                    % (
                        cell(name),
                        cell(t["category"]),
                        cell(budget_cell),
                        n,
                        MISSING,
                        MISSING,
                        MISSING,
                        MISSING,
                        MISSING,
                        MISSING,
                    )
                )
                continue
            indicative = "（提示性，n=%d）" % n if n < 5 else ""
            if budget and budget.get("p95_ms") is not None:
                verdict = "超预算" if p[1] > budget["p95_ms"] else "预算内"
            else:
                verdict = MISSING
            tgt = target_p95(p[1], budget)
            tgt_cell = (
                "p95 ≤ %sms%s" % (fmt_ms(tgt), indicative) if tgt is not None else MISSING
            )
            add(
                "| %s | %s | %s | %d%s | %sms | %sms | %sms | %sms | %s | %s |"
                % (
                    cell(name),
                    cell(t["category"]),
                    cell(budget_cell),
                    n,
                    indicative,
                    fmt_ms(p[0]),
                    fmt_ms(p[1]),
                    fmt_ms(p[2]),
                    fmt_ms(p[3]),
                    verdict,
                    tgt_cell,
                )
            )
    add("")
    add("协议行（非工具，仅供参考）：")
    add("")
    add("| 调用 | n | 基线 p50 | 基线 p95 | 基线 p99 | 基线 max | 结论 |")
    add("| --- | --- | --- | --- | --- | --- | --- |")
    for row in data["protocol"]:
        p = percentiles(row["samples_ms"])
        n = len(row["samples_ms"])
        indicative = "（提示性，n=%d）" % n if n < 5 else ""
        if row["name"] == "tools/list":
            verdict = "超预算（按查询类预算对照）" if p[1] > 100 else "预算内"
        else:
            verdict = "无预算口径"
        add(
            "| %s | %d%s | %sms | %sms | %sms | %sms | %s |"
            % (
                cell(row["name"] + ("（%s）" % row["note"] if row.get("note") else "")),
                n,
                indicative,
                fmt_ms(p[0]),
                fmt_ms(p[1]),
                fmt_ms(p[2]),
                fmt_ms(p[3]),
                verdict,
            )
        )
    add("")

    # ---- missing data ------------------------------------------------------
    add("## 缺数据清单")
    add("")
    add("以下登记项本期无测量数据，明确记缺数据，不编造数值：")
    add("")
    add("- MCP 工具：%d 个无样本（见上表）。" % len(missing_tools))
    add("- MCP 工具：yeban_scan_plugins 仅 1 次错误样本（INVALID_PARAMETER_RANGE），无有效样本。")
    add("- UI 操作：15 项全部无基线分位实测；15 项无预算定义。")
    add("- 长操作：取消生效时间与取消后状态全部未实测；进展刷新最大间隔仅导出/渲染有设计值 2s（未实测上界）。")
    add("- 热点：绘制过载与可并行串行化无测量；锁等待无竞争数据；H-03 剩余约 15s 进程内 CPU 未做 perf 归因（本机无 perf）。")
    add("- 预算：UI 操作预算未定义；initialize 无工具类别预算。")
    add("")
    add("## 再生方法")
    add("")
    add("```sh")
    add("python3 scripts/generate_latency_ledger.py")
    add("```")
    add("")
    add(
        "输入：docs/ledger/latency-ledger-measurements.json（已入库的测量数据）。"
        "输出：本文件。同一份输入重跑，输出逐字节一致。"
    )
    add("")
    add("<!-- END GENERATED -->")

    text = "\n".join(lines) + "\n"
    out_dir = os.path.dirname(os.path.abspath(args.out))
    if out_dir:
        os.makedirs(out_dir, exist_ok=True)
    with open(args.out, "w", encoding="utf-8") as f:
        f.write(text)
    print("wrote %s (%d lines)" % (args.out, len(lines)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
