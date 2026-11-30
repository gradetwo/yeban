//! T-FIX-2002208：插件失败按 classId 去重 + 持久化 last_result/crash_count —— 接线判据。
//!
//! 行为判据住在 `src/plugin_panel.rs` 的 `plugin_panel::tests`（dedup / 台账读写 /
//! 损坏回退）。本文件钉三条生产接线：
//! 1. `scan()` 在产出后按 classId 去重；
//! 2. `scan()` 把结果写进失败台账（best-effort）；
//! 3. 计数从去重后的行重算（⛔ 不沿用旧计数造成"报告与界面不一致"）。
//!
//! 任一处退回"原样返回 scan_paths 结果"⇒ 本判据红。

const PANEL: &str = include_str!("../src/plugin_panel.rs");

fn flatten(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn scan_applies_class_id_dedup() {
    let panel = flatten(PANEL);
    assert!(
        panel.contains("let deduped_rows = dedup_rows_by_class_id(report.rows.clone())"),
        "scan() 必须对扫描结果按 classId 去重"
    );
}

#[test]
fn scan_persists_failure_ledger_best_effort() {
    let panel = flatten(PANEL);
    assert!(
        panel.contains("PluginFailureLedger::load(&ledger_path).updated_from(&deduped_rows)"),
        "scan() 必须把失败结果写入台账"
    );
    assert!(
        panel.contains("updated.save(&ledger_path)"),
        "台账必须落盘（best-effort：失败只记日志）"
    );
}

#[test]
fn scan_recomputes_counts_from_deduped_rows() {
    let panel = flatten(PANEL);
    assert!(
        panel.contains("ScanReport::from_rows(deduped_rows, report.scope)"),
        "去重后必须从新行重算计数，⛔ 不沿用 scan_paths 旧计数"
    );
}

#[test]
fn ledger_has_last_result_and_crash_count_fields() {
    let panel = flatten(PANEL);
    assert!(
        panel.contains("pub last_result: String"),
        "台账必须有 last_result 字段"
    );
    assert!(
        panel.contains("pub crash_count: u32"),
        "台账必须有 crash_count 字段"
    );
}
