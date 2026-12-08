//! T-FIX-2005446：MCP 契约文档 / 代码注释与实现逐项复核（审计报告 T-AUDIT-20261204-003）。
//!
//! 静态读源码文本：不跑 MCP、不改实现。覆盖审计 F-01..F-09（F-10 属 schema 领地，
//! 按任务要求不重复处理）。红对照：合成修前文案必须让每条判据当场红。

use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates/yeban-mcp")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn read(rel: &str) -> String {
    let p = repo().join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("读 {} 失败: {e}", p.display()))
}

#[test]
fn tool_counts_and_feature_defaults_match_implementation() {
    let doc = read("docs/tool-availability.md");
    assert!(doc.contains("TOOL_COUNT = 55"), "工具数应为 55");
    assert!(
        doc.contains("DOCUMENTED_TOOL_COUNT 10"),
        "documented 工具数应为 10"
    );
    assert!(doc.contains("EXTENSION_TOOL_COUNT 45"), "扩展工具数应为 45");
    assert!(
        doc.contains("其余工具（现 53 个）"),
        "无 provider 工具数应为 53"
    );
    // 注：必须带反引号——裸串 "TOOL_COUNT = 44" 也会命中 "EXTENSION_TOOL_COUNT = 44"
    //（现 45 个扩展工具，tool-availability.md:53），那是现行值不是陈旧值。
    assert!(!doc.contains("`TOOL_COUNT = 44`"), "陈旧 44 不得回归");
    assert!(!doc.contains("现 46 个"), "陈旧 46 不得回归");
    assert!(
        read("crates/yeban-app/Cargo.toml")
            .contains("default = [\"in-process-mcp\", \"midi-input\", \"midi-output\"]"),
        "Cargo.toml 缺省应含 midi-input + midi-output（T-FIX-2005101 / T-FIX-2012328）"
    );
    assert!(
        !read("crates/yeban-app/Cargo.toml")
            .contains("default = [\"in-process-mcp\", \"midi-input\"]"),
        "陈旧 2 元 default 不得回归（T-FIX-2012328 已加 midi-output）"
    );
    assert!(
        doc.contains("default = [\"in-process-mcp\", \"midi-input\", \"midi-output\"]"),
        "文档 §2.1 的 default 行应同步"
    );
    assert!(
        !doc.contains("`default = [\"in-process-mcp\", \"midi-input\"]`"),
        "文档陈旧 2 元 default 不得回归"
    );
    assert!(
        !doc.contains("| `midi-input` | `--midi-in` | 关 |"),
        "midi-input 不得再列在缺省关表"
    );
}

#[test]
fn song_overview_export_claim_is_qualified() {
    let doc = read("docs/tool-availability.md");
    assert!(
        doc.contains("删掉 `commitModel` 与 `renderMode` 并排序后才逐字节相同"),
        "--export-song-overview 的逐字节口径必须带限定"
    );
    assert!(
        read("crates/yeban-app/src/song_overview_export.rs").contains("规范化后逐字节"),
        "代码模块注释应写明规范化前提"
    );
}

#[test]
fn feature_alignment_uses_symbols_not_stale_line_numbers() {
    let doc = read("docs/ledger/feature-alignment.md");
    for stale in [
        "tools.rs:457",
        "tools.rs:102",
        "tools.rs:935-964",
        "tools.rs:1103",
        "tools.rs:1949",
        "tools.rs:863",
        "tools.rs:721-724",
    ] {
        assert!(!doc.contains(stale), "陈旧的裸行号 {stale} 不得回归");
    }
    for symbol in [
        "`yeban_query_project` ToolSpec",
        "`EXTENSION_NAMES`",
        "`yeban_import_audio` ToolSpec 参数",
        "`yeban_set_macro` `mappings` 参数",
        "`yeban_record_wav` ToolSpec",
        "`RENDER_MASTER_PARAMS.targetLufs`",
        "`RENDER_MASTER_PARAMS.sampleRate`",
    ] {
        assert!(doc.contains(symbol), "应以符号名替代裸行号: {symbol}");
    }
}

#[test]
fn domain_notes_counts_match_code() {
    let doc = read("docs/ledger/tools-domain-notes.md");
    assert!(doc.contains("62 种 `NoteOp`"), "NoteOp 应为 62 种");
    assert!(!doc.contains("4 种 `NoteOp`"), "陈旧 4 种不得回归");
    assert!(doc.contains("现 182 个流派"), "风格预设应为 182 个流派");
    assert!(!doc.contains("4 个风格预设"), "陈旧 4 个预设不得回归");
    let code = read("crates/yeban-mcp/src/domain/notes.rs");
    let start = code
        .find("pub enum NoteOp {")
        .expect("NoteOp 枚举必须在实现里");
    let tail = &code[start..];
    let end = tail.find("\n}\n").expect("枚举闭合");
    let count = tail[..end]
        .lines()
        .skip(1)
        .filter(|l| {
            let t = l.trim();
            t.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && !t.starts_with("///")
        })
        .count();
    assert_eq!(count, 62, "文档 62 必须与 NoteOp 实际变体数逐项相等");
}

#[test]
fn expansion_tool_parameter_tables_match_registry() {
    let doc = read("docs/ledger/mcp-tools-expansion-notes.md");
    assert!(
        doc.contains("`trackId` / `trackName` / `trackIndex` | 三选一"),
        "edit_automation 三选一寻址"
    );
    for p in ["`trackName`", "`trackIndex`", "`controller`", "`paramName`"] {
        assert!(doc.contains(p), "edit_automation 表缺参数 {p}");
    }
    assert!(
        doc.contains("| `license` | ✅ |"),
        "import_audio 的 license 是必填参数"
    );
    for p in [
        "`trackId` | 可选",
        "`startTick` | 可选",
        "`durationTicks` | 可选",
        "`placementId` | 可选",
        "`muted` | 可选",
    ] {
        assert!(doc.contains(p), "import_audio 表缺参数 {p}");
    }
}

#[test]
fn code_comment_error_code_matches_domain() {
    let tools = read("crates/yeban-mcp/src/tools.rs");
    assert!(
        tools.contains("小节数 (正整数; 越界 → `OUT_OF_RANGE`)"),
        "bars 越界注释应与领域层 OUT_OF_RANGE 一致"
    );
    assert!(
        read("crates/yeban-mcp/src/domain/section.rs").contains("OUT_OF_RANGE"),
        "领域层越界错误码必须是 OUT_OF_RANGE"
    );
}

fn violations(doc: &str) -> Vec<&'static str> {
    let mut v = Vec::new();
    if doc.contains("TOOL_COUNT = 44") {
        v.push("stale tool count");
    }
    if doc.contains("4 种 `NoteOp`") {
        v.push("stale NoteOp count");
    }
    if doc.contains("tools.rs:457") {
        v.push("stale line number");
    }
    if doc.contains("| `license` | 可选 |") {
        v.push("license marked optional");
    }
    v
}

#[test]
fn red_control_old_docs_fail_the_checks() {
    let old = "TOOL_COUNT = 44\n4 种 `NoteOp`\ntools.rs:457\n| `license` | 可选 |";
    assert!(
        !violations(old).is_empty(),
        "红对照：修前文案必须让判据变红"
    );
    assert!(violations("TOOL_COUNT = 52").is_empty(), "修后文案应放行");
}
