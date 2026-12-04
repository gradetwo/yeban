//! **非 macOS 的 VST3 GUI 编辑器平台门**（T-FIX-2004904 现状判据）。
//!
//! 2026-12-04 复核发现原 T-FIX-2002112 的修复已在 main 以 `98cda5ac3` 落地：
//! `yeban-editor-smoke` 的真机 `main` 与 `PluginEditor` 引用都只在 macOS 编译，
//! 非 macOS 走一条**响亮**的“未实现”错误并 `exit(2)`。本判据钉住这条行为，
//! 避免以后把 `open_editor()` 返回的 `()` 当 `PluginEditor` 用、重新引入
//! T-FIX-2002112 要修的 `E0599` 类型错误。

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
