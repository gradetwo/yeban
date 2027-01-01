//! T-FIX-2020590: `yeban_propose_section` must never silently ignore an
//! explicit parameter.
//!
//! ISS-MYA1CCON-89C6B6: theory mode with an explicit `progression` and a
//! `harmonySeed` (no `scale`) succeeded with `warnings=[]` and identical
//! output for every seed; the no-slot guard only fired when `scale` was
//! explicit too.
//!
//! ISS-MYA0TRYS-8DB4A4: default project mode silently dropped an explicit
//! `progression` (garbage, empty, huge, or valid) with `warnings=[]`,
//! unlike the companion theory-only parameters that reject loudly.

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
        "yeban_2020590_{}_{}_{seq}.yeban",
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

fn propose(dispatcher: &mut Dispatcher, args: Value) -> Value {
    call_tool(dispatcher, "yeban_propose_section", args)
}

fn assert_rejected(result: &Value, needle: &str, context: &str) {
    assert_eq!(
        result["isError"], true,
        "{context} must be rejected loudly: {result}"
    );
    let rendered = result.to_string();
    assert!(
        rendered.contains("INVALID_PARAMETER_RANGE"),
        "{context} must carry INVALID_PARAMETER_RANGE: {result}"
    );
    assert!(
        rendered.contains(needle),
        "{context} rejection must name {needle}: {result}"
    );
}

#[test]
fn harmony_seed_with_explicit_progression_is_rejected_without_scale() {
    let mut dispatcher = new_dispatcher();
    let path = open_scratch_project(&mut dispatcher);

    // Roman and absolute progressions, several seeds, no scale: the seed
    // has no slot once the progression is pinned, so this must not
    // silently succeed with identical output.
    for progression in ["I-V", "Dm7-G7"] {
        for seed in [1_u64, 999] {
            let result = propose(
                &mut dispatcher,
                json!({
                    "sectionName": "S",
                    "bars": 2,
                    "stylePreset": "ballad",
                    "materialSource": "theory",
                    "progression": progression,
                    "harmonySeed": seed,
                    "dryRun": true,
                }),
            );
            assert_rejected(
                &result,
                "harmonySeed",
                &format!("theory progression={progression} harmonySeed={seed}"),
            );
        }
    }

    // Controls: explicit progression without a seed still works, and a
    // seed with an explicit scale (no progression) still draws the
    // progression.
    let pinned = propose(
        &mut dispatcher,
        json!({
            "sectionName": "S",
            "bars": 2,
            "stylePreset": "ballad",
            "materialSource": "theory",
            "progression": "I-V",
            "dryRun": true,
        }),
    );
    assert_eq!(pinned["status"], "success", "pinned progression: {pinned}");

    let seeded = propose(
        &mut dispatcher,
        json!({
            "sectionName": "S",
            "bars": 2,
            "stylePreset": "ballad",
            "materialSource": "theory",
            "scale": "D major",
            "harmonySeed": 999,
            "dryRun": true,
        }),
    );
    assert_eq!(
        seeded["status"], "success",
        "seed draws progression: {seeded}"
    );

    let _ = std::fs::remove_file(path);
}

#[test]
fn progression_in_project_mode_is_rejected_loudly() {
    let mut dispatcher = new_dispatcher();
    let path = open_scratch_project(&mut dispatcher);

    let huge = "I ".repeat(100_000);
    for progression in ["ZZZZ !!!", "", "I-V", huge.as_str()] {
        for source in [None, Some("project")] {
            let mut args = json!({
                "sectionName": "V",
                "bars": 4,
                "stylePreset": "pop",
                "progression": progression,
                "dryRun": true,
            });
            if let Some(source) = source {
                args["materialSource"] = json!(source);
            }
            let result = propose(&mut dispatcher, args);
            assert_rejected(
                &result,
                "progression",
                &format!(
                    "project progression len={} source={source:?}",
                    progression.len()
                ),
            );
        }
    }

    let _ = std::fs::remove_file(path);
}

#[test]
fn theory_resolved_params_echoes_canonical_progression_text() {
    let mut dispatcher = new_dispatcher();
    let path = open_scratch_project(&mut dispatcher);

    for (input, expected) in [("I - V", "I-V"), ("Dm7 - G7", "Dm7-G7")] {
        let result = propose(
            &mut dispatcher,
            json!({
                "sectionName": "S",
                "bars": 2,
                "stylePreset": "ballad",
                "materialSource": "theory",
                "progression": input,
                "dryRun": true,
            }),
        );
        assert_eq!(result["status"], "success", "progression={input}: {result}");
        let resolved = result["data"]["resolvedParams"]
            .as_array()
            .or_else(|| result["data"]["preview"]["resolvedParams"].as_array())
            .unwrap_or_else(|| panic!("resolvedParams array missing: {result}"));
        let progression = resolved
            .iter()
            .find(|item| item["name"] == "progression")
            .unwrap_or_else(|| panic!("progression echo missing: {resolved:?}"));
        assert_eq!(
            progression["value"],
            json!(expected),
            "resolvedParams must echo canonical progression for input {input}: {result}"
        );
    }
    let _ = std::fs::remove_file(path);
}
