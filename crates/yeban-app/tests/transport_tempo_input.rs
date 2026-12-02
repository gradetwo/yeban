//! **走带条 TEMPO 输入仍然活着** —— 源码契约层判据（T-FIX-2004618 重做 T-FIX-162）。
//!
//! 原来 `T-FIX-162` 的两条符号在合并轮次里被判定缺失；本文件把它们钉回当前 main：
//!
//! 1. `transport_bar.slint` 的 `bpm-input` 是可达的 `ImeAwareTextInput`，绑草稿
//!    `bpm-draft`，回车把原样文本交给 `bpm-commit`；
//! 2. `app.slint` 把 `bpm-commit` 原样转给主窗口，`live_surface` 接到
//!    `host::wire_bpm_commit`；
//! 3. 宿主解析 `f64`（小数 BPM 可达）、按 `MIN_BPM..=MAX_BPM` 校验、提交
//!    `Op::SetTempo`，不是旧的整数循环。
//!
//! 行为端到端（输入 140 ⇒ 恰好一条 SetTempo、非法回退）由
//! `tests/ui_bpm_field.rs` 与 `tests/d_ui_24_bpm_draft_survives_reprojection.rs`
//! 覆盖；本文件只证明**接线没有断**，不重复建窗口。

use std::path::{Path, PathBuf};

fn crate_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(crate_root().join(rel)).unwrap_or_else(|e| panic!("读 {rel} 失败: {e}"))
}

/// 走带条输入 → app 转发 → live_surface → host 提交通路，逐段都必须有活接线。
fn assert_bpm_commit_has_live_trigger() {
    let bar = read("ui/transport_bar.slint");
    let app = read("ui/app.slint");
    let live = read("src/live_surface.rs");
    let host = read("src/host.rs");
    let elements = read("src/elements.rs");

    assert!(
        bar.contains("bpm-input := ImeAwareTextInput"),
        "`bpm-input` 必须是可达的 IME-aware 文本输入框"
    );
    assert!(
        bar.contains("text <=> root.bpm-draft"),
        "编辑框必须绑草稿 bpm-draft，不能直接绑权威读数"
    );
    assert!(
        bar.contains("root.bpm-commit(root.bpm-draft)"),
        "回车必须把草稿原样交给 bpm-commit"
    );
    assert!(
        bar.contains("callback bpm-commit(string)"),
        "TransportHeaderBar 必须声明 bpm-commit(string)"
    );
    assert!(
        app.contains("bpm-commit(text) => { root.bpm-commit(text); }"),
        "app.slint 必须把 bpm-commit 原样转给主窗口"
    );
    assert!(
        live.contains("host::wire_bpm_commit(&window, undo)"),
        "live_surface 必须把主窗口接到 host::wire_bpm_commit"
    );
    assert!(
        host.contains("ui.on_bpm_commit"),
        "宿主必须注册 on_bpm_commit"
    );
    assert!(
        host.contains("text.trim().parse::<f64>()"),
        "宿主必须解析 f64，小数 BPM 才可达"
    );
    assert!(
        host.contains("yeban_model::project::MIN_BPM..=yeban_model::project::MAX_BPM"),
        "宿主必须按模型合法区间校验"
    );
    assert!(
        host.contains("yeban_model::Op::SetTempo { old_bpm, new_bpm }"),
        "合法输入必须走 Op::SetTempo"
    );
    assert!(
        elements.contains(
            "registry.add(\n            \"transport-bpm-field\",\n            ElementKind::TextInput,"
        ),
        "transport-bpm-field 必须仍是真实 TextInput 登记"
    );
}

#[test]
fn transport_tempo_input_is_wired_and_commits_fractional_bpm() {
    assert_bpm_commit_has_live_trigger();
}
