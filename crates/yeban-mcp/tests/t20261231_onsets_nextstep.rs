//! T-FIX-2020898 (ISS-MYB2JS31-736B4D): `propose_section` with
//! `onsetsPerBar` above the meter grid bound (16 for 4/4) rejected
//! loudly with `maxOnsetsPerBar`, but `nextStep.arguments` kept the
//! illegal value verbatim, so replaying the template hit the same
//! error forever. The template must carry the corrected bound (like
//! `swingPermille` / `harmonyMaxVoiceJump` already do) and replay
//! verbatim into success. The `onsetsPerBar: 0` lower-bound error
//! carries the same `range` shape and must likewise replay.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_tool(dispatcher: &mut Dispatcher, tool: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    let value = serde_json::to_value(resp).expect("serialize response");
    value["result"].clone()
}

fn open_scratch_project(dispatcher: &mut Dispatcher) -> std::path::PathBuf {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "yeban_onsets_nextstep_{}_{}_{seq}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    let opened = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "seed": { "trackCount": 0 }
        }),
    );
    assert_eq!(opened["status"], "success", "create scratch: {opened}");
    path
}

fn propose_onsets(dispatcher: &mut Dispatcher, onsets: u64) -> Value {
    call_tool(
        dispatcher,
        "yeban_propose_section",
        json!({
            "sectionName": "Onsets",
            "stylePreset": "pop",
            "bars": 2,
            "materialSource": "theory",
            "dryRun": true,
            "includeDrums": true,
            "onsetsPerBar": onsets,
        }),
    )
}

/// Replay `nextStep.arguments` verbatim; it must succeed.
fn replay_next_step(dispatcher: &mut Dispatcher, result: &Value) -> Value {
    let next = &result["error"]["data"]["nextStep"];
    assert_ne!(
        next["needsReplacement"], true,
        "corrected template must not demand replacement: {next}"
    );
    let arguments = next["arguments"].clone();
    assert!(arguments.is_object(), "nextStep arguments: {next}");
    call_tool(dispatcher, "yeban_propose_section", arguments)
}

#[test]
fn onsets_above_grid_bound_next_step_clamps_to_bound_and_replays() {
    let mut dispatcher = new_dispatcher();
    let path = open_scratch_project(&mut dispatcher);

    for onsets in [17_u64, 100_000] {
        let result = propose_onsets(&mut dispatcher, onsets);
        assert_eq!(
            result["isError"], true,
            "onsets {onsets} must reject: {result}"
        );
        let data = &result["error"]["data"];
        assert_eq!(
            data["maxOnsetsPerBar"], 16,
            "pop is 4/4, grid bound 16: {data}"
        );
        assert_eq!(
            data["nextStep"]["arguments"]["onsetsPerBar"], 16,
            "nextStep must correct onsetsPerBar {onsets} to the bound, \
             not echo it verbatim: {data}"
        );
        let replay = replay_next_step(&mut dispatcher, &result);
        assert_eq!(
            replay["status"], "success",
            "verbatim replay of corrected template must succeed: {replay}"
        );
    }

    let _ = std::fs::remove_file(path);
}

#[test]
fn onsets_zero_next_step_replays() {
    let mut dispatcher = new_dispatcher();
    let path = open_scratch_project(&mut dispatcher);

    let result = propose_onsets(&mut dispatcher, 0);
    assert_eq!(result["isError"], true, "onsets 0 must reject: {result}");
    let corrected = &result["error"]["data"]["nextStep"]["arguments"]["onsetsPerBar"];
    assert!(
        corrected.is_null() || corrected.as_u64().is_some_and(|v| (1..=16).contains(&v)),
        "nextStep must drop or correct onsetsPerBar 0: {result}"
    );
    let replay = replay_next_step(&mut dispatcher, &result);
    assert_eq!(
        replay["status"], "success",
        "verbatim replay of corrected template must succeed: {replay}"
    );

    let _ = std::fs::remove_file(path);
}
