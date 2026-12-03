//! T-FIX-993 判据：`--no-default-features` 下 MCP 相关模块/调用必须门控，
//! 且关闭 feature 时的回退必须**响亮**（⛔ 不静默空转）。
//!
//! 这是源码守卫（纯文本，不建窗）；动态验收是
//! `cargo build -p yeban-app --no-default-features`（回执日志）。

const LIB: &str = include_str!("../src/lib.rs");
const HOST: &str = include_str!("../src/host.rs");
const MAIN: &str = include_str!("../src/main.rs");

#[test]
fn mcp_dependent_modules_are_feature_gated() {
    for decl in [
        "pub mod song_overview;",
        "pub mod otcp_gui;",
        "pub mod phase_align_gui;",
    ] {
        let pos = LIB
            .find(decl)
            .unwrap_or_else(|| panic!("lib.rs 缺 `{decl}`"));
        assert!(
            LIB[..pos]
                .trim_end()
                .ends_with("#[cfg(feature = \"in-process-mcp\")]"),
            "`{decl}` 必须紧邻 in-process-mcp feature 门"
        );
    }
}

#[test]
fn disabled_mcp_fallbacks_are_loud() {
    let anchor = "pub fn wire_preset_library(ui: &MainWindow, _port: Option<Rc<UndoPort>>)";
    let pos = HOST
        .find(anchor)
        .unwrap_or_else(|| panic!("host.rs 缺无 MCP 的 wire_preset_library 回退"));
    assert!(
        HOST[..pos]
            .trim_end()
            .ends_with("#[cfg(not(feature = \"in-process-mcp\"))]"),
        "无 MCP 的 wire_preset_library 必须在 not(in-process-mcp) 门下"
    );
    let block = &HOST[pos..pos + 500];
    assert!(block.contains("report_notice("), "预制库回退必须给可见提示");
    assert!(
        block.contains("预制库需要 in-process-mcp feature"),
        "预制库回退必须写明缺哪个 feature"
    );
    assert!(
        HOST.contains("内嵌预制需要 in-process-mcp feature"),
        "保存时的内嵌预制回退必须响亮"
    );
    assert!(
        HOST.contains("保存不携带内嵌预制"),
        "保存回退必须说明本次保存少了什么"
    );
}

#[test]
fn main_wiring_is_gated() {
    // 当前装配把 OTCP / 相位对齐 / 总览三处放在同一个
    // `#[cfg(feature = "in-process-mcp")]` 块里；判据钉住"三者都在该块内"，
    // 不要求逐调用各贴一行 cfg。
    let gate = "#[cfg(feature = \"in-process-mcp\")]\n    {";
    let start = MAIN
        .find(gate)
        .unwrap_or_else(|| panic!("main.rs 缺装配级 in-process-mcp 门"));
    let block: String = MAIN[start..].chars().take(900).collect();
    for anchor in [
        "yeban_app::otcp_gui::wire_otcp_dialog(",
        "yeban_app::phase_align_gui::wire_phase_align_dialog(",
        "yeban_app::song_overview::wire_song_overview(",
    ] {
        assert!(
            block.contains(anchor),
            "`{anchor}` 必须在 in-process-mcp 装配块内"
        );
    }
}
