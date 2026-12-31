//! T-FIX-2020556: freeze_track 真冻结（ISS-MY9T7IFP-CA6C4F）。
//!
//! 此前 MCP freeze 只置 flag，渲染仍实时渲染冻结轨且无烘焙披露；
//! 冻结后混音/自动化编辑静默改变渲染。修复后：渲染期烘焙冻结轨并以
//! 烘焙 PCM 替代轨源，回执 `frozenBakes` 披露、源 kind=`frozen-bake`；
//! 冻结轨混音编辑带 `frozenTrackMixEdit` 警告。

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn call(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": args },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(resp).expect("serialize response")["result"].clone()
}

#[test]
fn frozen_track_is_baked_at_render_and_mix_edit_warns() {
    let token = BearerToken::generate().token;
    let mut d = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    let opened = call(&mut d, "yeban_open_project", json!({ "sample": "demo" }));
    assert_eq!(opened["status"], "success", "{opened}");
    let query = call(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["data"]["project"]["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    let track_id = query["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("non-master track")
        .clone();

    let frozen = call(
        &mut d,
        "yeban_freeze_track",
        json!({ "trackId": track_id, "autoMerge": true }),
    );
    assert_eq!(frozen["status"], "success", "{frozen}");

    // 混音编辑仍被接受，但必须响亮披露会改变渲染。
    let mix = call(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [{ "kind": "setTrackVolume", "value": -9.0 }]
        }),
    );
    assert_eq!(mix["status"], "success", "{mix}");
    let mix_text = serde_json::to_string(&mix).unwrap();
    assert!(
        mix_text.contains("frozenTrackMixEdit"),
        "mix edit on frozen track must warn: {mix_text}"
    );

    let dir = std::env::temp_dir().join(format!("yeban-t2020556-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let out = dir.join("frozen.wav");
    let rendered = call(
        &mut d,
        "yeban_render_master",
        json!({
            "path": out.display().to_string(),
            "format": "wav",
            "durationSeconds": 1.0,
        }),
    );
    assert_eq!(rendered["status"], "success", "{rendered}");
    let data = &rendered["data"];
    let bakes = data["frozenBakes"].as_array().expect("frozenBakes array");
    assert!(
        bakes.iter().any(|bake| bake["trackId"] == json!(track_id)
            && bake["digest"]
                .as_str()
                .is_some_and(|digest| !digest.is_empty())
            && bake["frames"].as_u64().is_some_and(|frames| frames > 0)),
        "render must bake the frozen track and disclose it: {data}"
    );
    let sources = data["sources"].as_array().expect("sources array");
    assert!(
        sources
            .iter()
            .any(|source| source["kind"] == json!("frozen-bake")),
        "frozen track source kind must be frozen-bake: {data}"
    );
    assert!(
        !data["warnings"]
            .as_array()
            .map(|warnings| {
                warnings
                    .iter()
                    .any(|warning| warning["code"] == json!("frozenBakeFailed"))
            })
            .unwrap_or(false),
        "bake must not fail: {data}"
    );
}
