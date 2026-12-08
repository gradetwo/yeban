//! **非 macOS 的 VST3 GUI 编辑器平台门**（T-FIX-2004904 现状判据）。

#![cfg(not(target_os = "macos"))]

use std::process::Command;

#[test]
fn non_macos_editor_smoke_fails_loudly_instead_of_compiling_macos_types() {
    let output = Command::new(env!("CARGO_BIN_EXE_yeban-editor-smoke"))
        .output()
        .expect("非 macOS 也应能构建并运行 editor-smoke 二进制");

    assert_eq!(
        output.status.code(),
        Some(2),
        "非 macOS 必须显式退出 2（未实现），而不是 panic 或静默成功"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("macOS-only") || stderr.contains("未实现"),
        "非 macOS 必须打印响亮的平台未实现说明，实际 stderr: {stderr}"
    );
    assert!(
        !stderr.contains("panicked"),
        "非 macOS 不应把类型错误降级成 panic，实际 stderr: {stderr}"
    );
}
