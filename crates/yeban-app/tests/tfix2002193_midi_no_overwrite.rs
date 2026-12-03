//! T-FIX-2002193：MIDI 导出不得静默覆盖已存在文件 —— **接线判据**。
//!
//! 行为判据（拒绝策略 / `overwritten` 回执 / 红对照）住在
//! `src/export_midi.rs` 的 `export_midi::tests` 与 `src/cli.rs` 的
//! `cli::author_report_tests`。本文件只钉**三条用户面确实接上了拒绝策略**：
//!
//! 1. CLI `--export-midi` 走 `export_project_to_file_with_policy(..., false)`；
//! 2. GUI `export-midi` 仅在用户确认替换已有文件时允许覆盖；
//! 3. 两份回执（CLI `exported-midi:` / GUI `midi_export_receipt_fields`）都带 `overwritten`。
//!
//! 无条件覆盖或回执省略 `overwritten` 均会使本判据失败。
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
fn gui_export_midi_requires_confirmation_to_overwrite() {
    let flat: String = HOST.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains(
            "let allow_overwrite = target.exists() && picker.confirm_overwrite(&target);"
        ) && flat
            .contains("export_project_to_file_with_policy( &project, &target, allow_overwrite,"),
        "GUI export-midi 必须把用户确认结果传给覆盖策略"
    );
}

#[test]
fn both_cli_and_gui_receipts_report_overwritten() {
    let (_, cli_midi) = CLI
        .split_once("fn exported_midi_line(")
        .expect("CLI MIDI receipt");
    let (cli_midi, _) = cli_midi.split_once("\n}").expect("end of CLI MIDI receipt");
    assert!(
        cli_midi.contains("overwritten={}") && cli_midi.contains("report.overwritten,"),
        "CLI exported-midi 回执必须报告是否覆盖"
    );

    let (_, gui_midi) = HOST
        .split_once("fn midi_export_receipt_fields(")
        .expect("GUI MIDI receipt");
    let (gui_midi, _) = gui_midi.split_once("\n}").expect("end of GUI MIDI receipt");
    assert!(
        gui_midi.contains("format!(\"overwritten={}\", report.overwritten)"),
        "GUI MIDI 模块回执必须报告是否覆盖"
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
