//! T-FIX-2019554 F-05：`yeban-plugin-probe scan` 失败必须给脚本一个非零退出码。

use std::process::Command;

fn probe() -> Command {
    Command::new(env!("CARGO_BIN_EXE_yeban-plugin-probe"))
}

/// 扫描不存在的插件：stdout 有 `E` 行，退出码必须是 1（以前是 0，脚本无法判失败）。
#[test]
fn scan_failure_exits_non_zero_and_still_reports_e_line() {
    let output = probe()
        .arg("scan")
        .arg("/nonexistent/yeban-t2019554/not-a-plugin.vst3")
        .output()
        .expect("probe 应能启动");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.starts_with("E\t"),
        "失败的第一行必须是 E 行，实际: {stdout:?}"
    );
    assert_eq!(
        output.status.code(),
        Some(1),
        "扫描失败必须 exit 1（否则 E 行形同静默）"
    );
}

/// 缺参数是用法错误，仍走 2，别和「扫描失败」混成一个码。
#[test]
fn missing_argument_keeps_usage_exit_code() {
    let output = probe().arg("scan").output().expect("probe 应能启动");
    assert_eq!(output.status.code(), Some(2));
}
