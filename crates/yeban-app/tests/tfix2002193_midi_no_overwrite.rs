//! T-FIX-2002193：MIDI 导出不得静默覆盖已存在文件 —— **接线判据**。
//!
//! 行为判据（拒绝策略 / `overwritten` 回执 / 红对照）住在
//! `src/export_midi.rs` 的 `export_midi::tests` 与 `src/cli.rs` 的
//! `cli::author_report_tests`。本文件只钉**三条用户面确实接上了拒绝策略**：
//!
//! 1. CLI `--export-midi` 走 `export_project_to_file_with_policy(..., false)`；
//! 2. GUI `export-midi` 分支同样走 `overwrite=false`（固定 `ui-export.mid` 那个入口）；
//! 3. 两份回执（CLI `exported-midi:` / GUI `midi_export_receipt_fields`）都带 `overwritten`。
//!
//! 任何一处把 `false` 改回无条件覆盖入口、或把 `overwritten` 从回执拿掉 ⇒ 本判据红。
//! 这是源码级判据：只断言调用点与字段存在，不重复跑行为测试（行为测试在单测里）。

const CLI: &str = include_str!("../src/cli.rs");
const HOST: &str = include_str!("../src/host.rs");
const EXPORT_MIDI: &str = include_str!("../src/export_midi.rs");
const EXPORT_RS: &str = include_str!("../../yeban-midi/src/export.rs");

#[test]
fn cli_export_midi_uses_the_refuse_overwrite_policy() {
    // CLI 的 `--export-midi` 分支必须显式传 false（拒绝覆盖），而不是旧的无条件入口。
    assert!(
        CLI.contains("export_project_to_file_with_policy(&loaded.archive.project, path, false)"),
        "CLI --export-midi 必须走拒绝覆盖策略（overwrite=false）"
    );
}

#[test]
fn gui_export_midi_uses_the_refuse_overwrite_policy() {
    // GUI 的 export-midi 分支（固定缺省 ui-export.mid）必须同样传 false。
    // 先把连续空白折叠成单空格，避免 rustfmt 的换行差异造成假红。
    let flat: String = HOST.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains("export_project_to_file_with_policy( &project, &target, false,"),
        "GUI export-midi 必须走拒绝覆盖策略（缺省 ui-export.mid 不得静默替换）"
    );
}

#[test]
fn both_cli_and_gui_receipts_report_overwritten() {
    // CLI 回执行带 `overwritten={}`。
    assert!(
        CLI.contains("temp={} overwritten={} from={}"),
        "CLI exported-midi: 回执必须报 overwritten"
    );
    // GUI 回执字段带 `overwritten=`。
    assert!(
        HOST.contains("format!(\"overwritten={}\", report.overwritten)"),
        "GUI module-status 回执必须报 overwritten"
    );
}

#[test]
fn the_export_error_and_report_carry_the_no_overwrite_contract() {
    // 领域错误有 TargetExists 变体（响亮拒绝）。
    assert!(
        EXPORT_MIDI.contains("TargetExists {"),
        "MidiExportError 必须有 TargetExists 变体"
    );
    assert!(
        EXPORT_MIDI.contains("if existed && !overwrite"),
        "落盘前必须做 exists + 策略判断"
    );
    // 回执结构体有 overwritten 字段。
    assert!(
        EXPORT_RS.contains("pub overwritten: bool"),
        "MidiExportReport 必须带 overwritten 字段"
    );
}
