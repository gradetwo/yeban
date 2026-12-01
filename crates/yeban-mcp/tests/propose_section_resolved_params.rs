//! T-FIX-2003910：`yeban_propose_section` 的 `resolvedParams` 回响解析结果。
//!
//! 由来：`propose_draft_impl` 的 `param_echoes` 在**所有**经 `propose_draft`
//! 走的提案里恒为空数组 ⇒ 段落提案的 `resolvedParams` 恒 `[]`，调用方要验证
//! 走向只能事后读 `project.json` 逐音推断。`section_build::theory_spans`
//! 早就做了 `Progression::parse + with_bars + expand`，本判据钉住的是
//! "那份解析结果**回显**到回执里"（同一次解析，⛔ 第二套）。
//!
//! 两条判据：
//! 1. 显式 `progression: "I-V-vi-IV"` + `scale: "C major"` ⇒ 顶层
//!    `data.resolvedParams` 非空、含 `scale` / `progression` / `chords` 三条，
//!    四条区段的根音恰是 `C / G / A / F`，`bar` 从 1 起逐小节推进；
//! 2. `materialSource: "project"` 没有走向可解析 ⇒ 键仍恒发（空数组），
//!    不是"有内容才带"。

use std::fs;
use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::EntityId;

/// 一个临时目录，`Drop` 时删除自己。
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-section-echo-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn fresh_dispatcher() -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    (dispatcher, auth)
}

fn call_tool(dispatcher: &mut Dispatcher, auth: &str, name: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(auth), &line);
    let response = outcome.response.expect("必须有响应");
    response.result.unwrap_or_else(|| {
        panic!(
            "工具 {name} 必须成功: {}",
            serde_json::to_string(&response.error).unwrap_or_default()
        )
    })
}

/// 取一条 `resolvedParams` 元素的 `name == wanted` 的值。
fn echo<'a>(resolved: &'a Value, wanted: &str) -> &'a Value {
    resolved
        .as_array()
        .unwrap_or_else(|| panic!("resolvedParams 必须是数组: {resolved}"))
        .iter()
        .find(|entry| entry["name"] == wanted)
        .map(|entry| &entry["value"])
        .unwrap_or_else(|| panic!("resolvedParams 必须含 {wanted}: {resolved}"))
}

#[test]
fn a_theory_section_echoes_the_parsed_key_progression_and_chord_roots() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = fresh_dispatcher();
    let path = scratch.dir.join("echo.yeban");
    let opened = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "title": "Section Echo",
            "bpm": 120,
        }),
    );
    assert_eq!(opened["data"]["created"], true, "{opened}");

    let proposed = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        json!({
            "sectionName": "Chorus",
            "stylePreset": "pop",
            "materialSource": "theory",
            "scale": "C major",
            "progression": "I-V-vi-IV",
            "bars": 4,
            "includeDrums": false,
            "includeMelody": false,
            "autoMerge": false,
        }),
    );
    let data = &proposed["data"];
    let resolved = &data["resolvedParams"];

    assert_eq!(echo(resolved, "scale"), "C major", "{data}");
    assert_eq!(echo(resolved, "progression"), "I-V-vi-IV", "{data}");

    let chords = echo(resolved, "chords")
        .as_array()
        .unwrap_or_else(|| panic!("chords 必须是数组: {data}"));
    assert_eq!(chords.len(), 4, "四小节进行必须回显四条区段: {data}");
    let roots: Vec<&str> = chords
        .iter()
        .map(|chord| chord["root"].as_str().expect("根音必须是字符串"))
        .collect();
    assert_eq!(roots, ["C", "G", "A", "F"], "{data}");
    let bars: Vec<u64> = chords
        .iter()
        .map(|chord| chord["bar"].as_u64().expect("bar 必须是整数"))
        .collect();
    assert_eq!(bars, [1, 2, 3, 4], "{data}");
    assert_eq!(chords[0]["symbol"], "C", "{data}");
    assert_eq!(chords[0]["degree"], "I", "{data}");
    assert_eq!(chords[2]["degree"], "vi", "{data}");
}

#[test]
fn a_project_sourced_section_still_sends_an_empty_echo_array() {
    let scratch = Scratch::new();
    let (mut dispatcher, auth) = fresh_dispatcher();
    let path = scratch.dir.join("project-source.yeban");
    let opened = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "title": "Project Source Echo",
            "bpm": 120,
            "seed": {
                "trackCount": 1,
                "clipName": "Harmony",
                "notes": [
                    {"startTick": 0, "durationTicks": 960, "pitch": 60, "velocity": 96},
                    {"startTick": 960, "durationTicks": 960, "pitch": 67, "velocity": 96},
                ],
            },
        }),
    );
    assert_eq!(opened["data"]["created"], true, "{opened}");

    let proposed = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        json!({
            "sectionName": "Verse",
            "stylePreset": "pop",
            "materialSource": "project",
            "bars": 2,
            "includeDrums": false,
            "includeMelody": false,
            "autoMerge": false,
        }),
    );
    assert_eq!(
        proposed["data"]["resolvedParams"],
        json!([]),
        "project 材料源没有走向可解析，键仍须恒发空数组: {proposed}"
    );
}
