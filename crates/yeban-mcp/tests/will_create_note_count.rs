//! T-FIX-1155：`yeban_edit_notes {create:true}` 的 `willCreate` 必须直接给出音符数。
//!
//! | # | 判据 | 用例 |
//! | :--- | :--- | :--- |
//! | ① | 32 / 64 条 add 提交后 `willCreate.noteCount` 与 `clipPoolEntries[0].notes` 一致 | `note_count_is_explicit_for_32_and_64_adds` |
//! | ② | `opCount` 是编译后模型 op 数（不含逐音符 op），dryRun 与真调用同一摘要 | `op_count_semantics_and_dry_run_share_the_summary` |
//! | ③ | 非 create 的普通编辑（add 到既有片段）摘要不回归 | `non_create_summary_still_works` |
//!
//! 红对照：从 `summarize_ops` 移除 `noteCount` 字段后 ① 变红。

use serde_json::{Value, json};
use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::samples::filled_project;

fn dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    dispatcher
        .domain_mut()
        .open_in_memory(
            std::env::temp_dir().join(format!(
                "yeban-t1155-{}-{}",
                std::process::id(),
                yeban_model::EntityId::new().to_canonical_string()
            )),
            filled_project(),
            false,
        )
        .expect("注入工程");
    dispatcher
}

fn call(dispatcher: &mut Dispatcher, arguments: Value) -> Value {
    let auth = format!("Bearer {}", dispatcher.expected_token().expose());
    let line = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": "yeban_edit_notes", "arguments": arguments},
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(&auth), &line);
    assert_eq!(outcome.error_code(), None, "{outcome:?}");
    outcome.response.expect("响应").result.expect("result")
}

fn add_ops(count: usize) -> Vec<Value> {
    (0..count)
        .map(|index| {
            json!({
                "kind": "add",
                "note": {
                    "startTick": index as u64 * 960,
                    "pitch": 60 + (index % 4) as u8,
                    "durationTicks": 480,
                }
            })
        })
        .collect()
}

fn source_track(dispatcher: &Dispatcher) -> String {
    dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .tracks
        .values()
        .find(|track| track.kind == yeban_model::TrackKind::Midi)
        .expect("MIDI 轨")
        .id
        .to_canonical_string()
}

#[test]
fn note_count_is_explicit_for_32_and_64_adds() {
    for count in [32usize, 64] {
        let mut dispatcher = dispatcher();
        let track = source_track(&dispatcher);
        let clip = yeban_mcp::domain::ids::deterministic_id(&format!("clip:t1155:{count}"))
            .to_canonical_string();
        let created = call(
            &mut dispatcher,
            json!({
                "trackId": track,
                "clipId": clip,
                "create": true,
                "ops": add_ops(count),
            }),
        );
        assert_eq!(created["status"], "success", "{created}");
        let summary = &created["data"]["willCreate"];
        assert_eq!(
            summary["noteCount"].as_u64(),
            Some(count as u64),
            "willCreate 必须直接给出音符数: {summary}"
        );
        let entries = summary["clipPoolEntries"]
            .as_array()
            .expect("clipPoolEntries");
        assert_eq!(entries.len(), 1, "{summary}");
        assert_eq!(
            entries[0]["notes"].as_u64(),
            Some(count as u64),
            "显式音符数须与 clipPoolEntries 一致: {summary}"
        );
    }
}

#[test]
fn op_count_semantics_and_dry_run_share_the_summary() {
    let mut dispatcher = dispatcher();
    let track = source_track(&dispatcher);
    let arguments = json!({
        "trackId": track,
        "clipId": yeban_mcp::domain::ids::deterministic_id("clip:t1155:dry").to_canonical_string(),
        "create": true,
        "ops": add_ops(32),
        "dryRun": true,
    });
    let preview = call(&mut dispatcher, arguments.clone());
    assert_eq!(preview["status"], "success", "{preview}");
    let summary = &preview["data"]["preview"]["willCreate"];
    assert_eq!(summary["noteCount"].as_u64(), Some(32));
    let op_count = summary["opCount"].as_u64().expect("opCount");
    assert!(
        op_count < 32,
        "opCount 统计编译后模型 op，不是 32 条音符 op: {summary}"
    );
    let kinds = summary["opKinds"].as_array().expect("opKinds");
    assert!(
        !kinds.iter().any(|kind| kind == "AddNote"),
        "编译后模型 op 不含 AddNote: {summary}"
    );
    // dryRun 与真调用共用同一摘要形状（同一 noteCount / 同一 opCount）。
    let mut real_args = arguments;
    real_args.as_object_mut().expect("对象").remove("dryRun");
    let real = call(&mut dispatcher, real_args);
    assert_eq!(real["status"], "success", "{real}");
    assert_eq!(
        real["data"]["willCreate"]["noteCount"],
        summary["noteCount"]
    );
    assert_eq!(real["data"]["willCreate"]["opCount"], summary["opCount"]);
}

#[test]
fn non_create_summary_still_works() {
    let mut dispatcher = dispatcher();
    let track = source_track(&dispatcher);
    let clip = dispatcher
        .domain()
        .active_project()
        .expect("工程")
        .clip_pool
        .values()
        .find(|entry| entry.content.notes().is_some())
        .expect("MIDI 片段")
        .id
        .to_canonical_string();
    let edited = call(
        &mut dispatcher,
        json!({
            "trackId": track,
            "clipId": clip,
            "ops": add_ops(2),
        }),
    );
    assert_eq!(edited["status"], "success", "{edited}");
    let summary = &edited["data"]["willCreate"];
    assert_eq!(summary["noteCount"].as_u64(), Some(2), "{summary}");
    assert!(summary.get("opCount").is_some(), "非 create 摘要不回归");
}
