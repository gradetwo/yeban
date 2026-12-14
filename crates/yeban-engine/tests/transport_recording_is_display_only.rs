// declaration-guard: 静态源码钉——TransportState::Recording 仅 TUI 读数构造、引擎不得构造（T-FIX-2019257 登记）。
//! T-FIX-2019257 B 部分判据：`TransportState::Recording` 是 **TUI 显示态**，
//! 不是实时走带状态机的一档。处置结论与 grep 证据见 `docs/transport-state.md`。
//!
//! 这里把登记钉成机器判据：
//! 1) 引擎 crate 源码里没有构造点（只有枚举定义、`match` 与编解码）；
//! 2) 全仓唯一构造点在 `yeban-tui` 的读数；
//! 3) 枚举上的登记注释与开发者文档都在位。

use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    // crates/yeban-engine -> 仓库根
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("CARGO_MANIFEST_DIR 必须有 crates/<crate> 两级")
        .to_path_buf()
}

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rs_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            // 判据自己与其它测试文件里出现的是字符串字面量，不算构造点。
            let is_test_file = path
                .components()
                .any(|component| component.as_os_str() == "tests");
            if !is_test_file {
                out.push(path);
            }
        }
    }
}

/// 一行里出现 `TransportState::Recording` 但**不是**构造（赋值/初始化/参数）的写法。
fn is_construction(line: &str) -> bool {
    let trimmed = line.trim_start();
    if trimmed.starts_with("//") || trimmed.starts_with("///") {
        return false;
    }
    // 允许：match 臂（`TransportState::Recording =>`）、`| TransportState::Recording` 或前置 `|`
    let after = line.split("TransportState::Recording").nth(1).unwrap_or("");
    let before = line.split("TransportState::Recording").next().unwrap_or("");
    let arm = after.trim_start().starts_with("=>") || after.trim_start().starts_with("|");
    let or_prefix = before.trim_end().ends_with('|');
    !(arm || or_prefix)
}

#[test]
fn engine_never_constructs_the_recording_state() {
    let mut files = Vec::new();
    rs_files(&repo_root().join("crates/yeban-engine/src"), &mut files);
    let mut hits = Vec::new();
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        for (index, line) in text.lines().enumerate() {
            if line.contains("TransportState::Recording") && is_construction(line) {
                hits.push(format!("{}:{}: {}", file.display(), index + 1, line.trim()));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "yeban-engine 的实时走带状态机不得构造 TransportState::Recording：{hits:#?}"
    );
}

#[test]
fn the_only_constructor_is_the_tui_readout() {
    let mut files = Vec::new();
    rs_files(&repo_root().join("crates"), &mut files);
    let mut constructors = Vec::new();
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        for (index, line) in text.lines().enumerate() {
            if line.contains("TransportState::Recording") && is_construction(line) {
                constructors.push(format!("{}:{}", file.display(), index + 1));
            }
        }
    }
    assert_eq!(
        constructors.len(),
        1,
        "TransportState::Recording 只允许 TUI 读数这一处构造，实际：{constructors:#?}"
    );
    assert!(
        constructors[0].contains("yeban-tui"),
        "唯一构造点必须在 yeban-tui：{constructors:#?}"
    );
}

#[test]
fn the_display_only_decision_is_registered() {
    let root = repo_root();
    let engine = std::fs::read_to_string(root.join("crates/yeban-engine/src/transport.rs"))
        .expect("读 transport.rs");
    let anchor = engine
        .find("Recording,")
        .expect("枚举里必须有 Recording 变体");
    let head = &engine[anchor.saturating_sub(700)..anchor];
    assert!(
        head.contains("显示态") && head.contains("TUI"),
        "枚举变体上必须写明它是 TUI 显示态（不是实时走带的一档）"
    );
    let doc = std::fs::read_to_string(root.join("docs/transport-state.md"))
        .expect("开发者文档 docs/transport-state.md 必须在位");
    assert!(
        doc.contains("UI 录音态不是 `TransportState::Recording`"),
        "文档必须写明「UI 录音态不是 TransportState::Recording」"
    );
}
