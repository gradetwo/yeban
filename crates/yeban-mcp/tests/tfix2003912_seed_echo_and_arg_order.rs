//! T-FIX-2003912 判据：两处 MCP 表面行为修复。
//!
//! (a) `create:true` 默认创建的回执点名种子内容（回显种子音高）；显式 `notes:[]`
//!     建空片段行为不回退。
//! (b) 无工程时坏参数先报自己的参数错误（STYLE_NOT_FOUND / 预制不存在），
//!     不被 NO_ACTIVE_PROJECT 掩盖；有工程时三工具既有成功路径不回退。
//!
//! 红对照：改动前 `seed_summary` 无 `seedNotes` 字段、三处 plan 首行 `require_active`
//! ⇒ 本判据 (a) 缺字段、(b) 报 NO_ACTIVE_PROJECT 而红。

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::domain::project_create::{CreateConfig, build, seed_summary};
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "yeban-mcp-tfix2003912-{}-{tag}.yeban",
        std::process::id()
    ))
}

fn bare_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    dispatcher // 故意不 open_in_memory：无活跃工程
}

fn call_any(dispatcher: &mut Dispatcher, name: &str, arguments: Value) -> Value {
    let auth = format!("Bearer {}", dispatcher.expected_token().expose());
    let line = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(&auth), &line);
    assert_eq!(
        outcome.error_code(),
        None,
        "`{name}` 不得产出 JSON-RPC 层错误: {outcome:?}"
    );
    outcome.response.expect("响应").result.expect("result")
}

// ---------- (a) 种子音高回显 ----------

#[test]
fn default_seed_notes_are_echoed_in_summary() {
    let created = build(&CreateConfig::default(), &path("default")).expect("建工程");
    let summary = seed_summary(&created).expect("seed receipt");
    assert_eq!(
        summary["seedNotes"],
        json!([60, 62, 64, 67]),
        "缺省种子 C4 D4 E4 G4 必须在 data.seed 回显音高: {summary}"
    );
    assert_eq!(
        summary["seedNotes"].as_array().map_or(0, Vec::len),
        summary["noteCount"].as_u64().unwrap_or(0) as usize,
        "seedNotes.len() 必须等于 noteCount（都从文档读）"
    );
}

#[test]
fn explicit_empty_seed_has_no_clip_and_empty_echo() {
    let config = CreateConfig {
        notes: vec![],
        ..CreateConfig::default()
    };
    let created = build(&config, &path("empty")).expect("建工程");
    let summary = seed_summary(&created).expect("seed receipt");
    assert_eq!(
        summary["seedNotes"],
        json!([]),
        "显式空种子回显必须为空数组: {summary}"
    );
    assert_eq!(summary["seedClips"], json!([]));
    assert_eq!(summary["noteCount"], json!(0));
    assert_eq!(summary["renderReady"], json!(false));
}

// ---------- (b) 无工程时参数错误不被 NO_ACTIVE_PROJECT 掩盖 ----------

#[test]
fn no_project_bad_propose_section_style_reports_style_not_found() {
    let mut d = bare_dispatcher();
    let result = call_any(
        &mut d,
        "yeban_propose_section",
        json!({"sectionName": "Intro", "stylePreset": "__no_such_style__", "bars": 8}),
    );
    assert_eq!(
        result["error"]["code"], "STYLE_NOT_FOUND",
        "无工程坏风格名必须先报 STYLE_NOT_FOUND，不被 NO_ACTIVE_PROJECT 掩盖: {result}"
    );
}

#[test]
fn no_project_bad_drum_style_reports_style_not_found() {
    let mut d = bare_dispatcher();
    let result = call_any(
        &mut d,
        "yeban_generate_drum_pattern",
        json!({"style": "__no_such_style__"}),
    );
    assert_eq!(
        result["error"]["code"], "STYLE_NOT_FOUND",
        "无工程坏鼓风格必须先报 STYLE_NOT_FOUND: {result}"
    );
}

#[test]
fn no_project_bad_preset_reports_parameter_error_not_no_active_project() {
    let mut d = bare_dispatcher();
    let result = call_any(
        &mut d,
        "yeban_apply_preset",
        json!({
            "trackId": "01J8ZQ00000000000000000002",
            "presetId": "__no_such_preset__",
            "categories": ["instrument"],
        }),
    );
    let code = result["error"]["code"].as_str().unwrap_or_default();
    assert_ne!(
        code, "NO_ACTIVE_PROJECT",
        "无工程坏 preset 不得先报 NO_ACTIVE_PROJECT: {result}"
    );
    assert!(!code.is_empty(), "坏 preset 必须报自己的参数错误: {result}");
}

#[test]
fn no_project_well_formed_call_still_reports_no_active_project() {
    // 守卫：参数都合法时仍然如实报 NO_ACTIVE_PROJECT（不因重排而丢失会话检查）。
    let mut d = bare_dispatcher();
    let result = call_any(
        &mut d,
        "yeban_generate_drum_pattern",
        json!({"style": "trap"}),
    );
    assert_eq!(
        result["error"]["code"], "NO_ACTIVE_PROJECT",
        "合法参数无工程仍须 NO_ACTIVE_PROJECT: {result}"
    );
}
