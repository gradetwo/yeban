//! T-65 / ISS-MY81W06B-18C6D9: explicit documented defaults in
//! `yeban_propose_section` must behave exactly like omitting the key
//! (omitted == explicit-default); non-default companion values without
//! their companion feature must still be rejected loudly.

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
        "yeban_t65_defaults_{}_{}_{seq}.yeban",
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

fn propose(dispatcher: &mut Dispatcher, extra: Value) -> Value {
    let mut args = json!({
        "sectionName": "DS",
        "stylePreset": "pop",
        "bars": 2,
        "materialSource": "theory",
        "dryRun": true,
    });
    for (key, value) in extra.as_object().expect("extra object") {
        args[key] = value.clone();
    }
    call_tool(dispatcher, "yeban_propose_section", args)
}

/// The parts of a dry-run receipt that must be identical between the
/// omitted and explicit-default spellings.
fn receipt_core(result: &Value) -> Value {
    json!({
        "willCreate": result["data"]["willCreate"],
        "resolvedParams": result["data"]["resolvedParams"],
        "soundSources": result["data"]["soundSources"],
    })
}

#[test]
fn explicit_documented_defaults_equal_omitted() {
    let mut dispatcher = new_dispatcher();
    let path = open_scratch_project(&mut dispatcher);

    let baseline = propose(&mut dispatcher, json!({}));
    assert_eq!(baseline["status"], "success", "baseline: {baseline}");
    let baseline_core = receipt_core(&baseline);

    // Each documented default, one at a time, without its companion
    // feature (no includeDrums / includeMelody).
    let singles: Vec<Value> = vec![
        json!({ "drumDensity": "normal" }),
        json!({ "drumStyle": "metric" }),
        json!({ "swingPermille": 500 }),
        json!({ "melodyLower": 48 }),
        json!({ "melodyUpper": 84 }),
        json!({ "melodyMaxLeap": 12 }),
        json!({ "onsetsPerBar": 16 }),
        json!({ "includeDrums": false, "includeMelody": false }),
    ];
    for extra in &singles {
        let result = propose(&mut dispatcher, extra.clone());
        assert_eq!(
            result["status"], "success",
            "explicit default {extra} must be accepted: {result}"
        );
        assert_eq!(
            receipt_core(&result),
            baseline_core,
            "explicit default {extra} must equal omitted"
        );
    }

    // All of them combined.
    let combined = propose(
        &mut dispatcher,
        json!({
            "drumDensity": "normal",
            "drumStyle": "metric",
            "swingPermille": 500,
            "melodyLower": 48,
            "melodyUpper": 84,
            "melodyMaxLeap": 12,
            "onsetsPerBar": 16,
            "velocityMin": 96,
            "velocityMax": 112,
            "voiceSubdivision": 1,
            "voiceSubdivisions": {},
            "harmonyMaxVoiceJump": 12,
            "includeDrums": false,
            "includeMelody": false,
        }),
    );
    assert_eq!(combined["status"], "success", "combined: {combined}");
    assert_eq!(
        receipt_core(&combined),
        baseline_core,
        "combined == omitted"
    );

    let _ = std::fs::remove_file(path);
}

#[test]
fn explicit_defaults_on_project_source_equal_omitted() {
    let mut dispatcher = new_dispatcher();
    let path = open_scratch_project(&mut dispatcher);

    // materialSource omitted == "project": velocity / voice subdivision /
    // harmony jump defaults must not demand theory or generation. The
    // scratch project has an empty clip pool, so the omitted baseline
    // reaches the downstream CLIP_NOT_FOUND; explicit defaults must reach
    // exactly the same downstream outcome instead of dying at a companion
    // guard (INVALID_PARAMETER_RANGE).
    let baseline = call_tool(
        &mut dispatcher,
        "yeban_propose_section",
        json!({
            "sectionName": "DS",
            "stylePreset": "pop",
            "bars": 2,
            "dryRun": true,
        }),
    );
    assert_eq!(
        baseline["error"]["code"], "CLIP_NOT_FOUND",
        "baseline downstream outcome: {baseline}"
    );

    let singles: Vec<Value> = vec![
        json!({ "velocityMin": 96 }),
        json!({ "velocityMax": 112 }),
        json!({ "velocityMin": 96, "velocityMax": 112 }),
        json!({ "voiceSubdivision": 1 }),
        json!({ "voiceSubdivisions": {} }),
        json!({ "voiceSubdivisions": { "Bass": 1 } }),
        json!({ "harmonyMaxVoiceJump": 12 }),
        json!({ "drumDensity": "normal" }),
        json!({ "melodyLower": 48, "melodyUpper": 84, "melodyMaxLeap": 12 }),
    ];
    for extra in &singles {
        let mut args = json!({
            "sectionName": "DS",
            "stylePreset": "pop",
            "bars": 2,
            "dryRun": true,
        });
        for (key, value) in extra.as_object().expect("extra object") {
            args[key] = value.clone();
        }
        let result = call_tool(&mut dispatcher, "yeban_propose_section", args);
        assert_eq!(
            result["error"]["code"], baseline["error"]["code"],
            "project explicit default {extra} must pass the companion guard \
             and reach the same downstream outcome as omitted: {result}"
        );
        assert_eq!(
            result["error"]["message"], baseline["error"]["message"],
            "project explicit default {extra} must equal omitted downstream"
        );
    }

    let _ = std::fs::remove_file(path);
}

#[test]
fn non_default_companion_values_still_rejected() {
    let mut dispatcher = new_dispatcher();
    let path = open_scratch_project(&mut dispatcher);

    // (extra args on the theory baseline, needle in the error message)
    let theory_cases: Vec<(Value, &str)> = vec![
        (json!({ "drumDensity": "sparse" }), "drumDensity"),
        (json!({ "drumStyle": "four-on-the-floor" }), "drumStyle"),
        (json!({ "swingPermille": 600 }), "swingPermille"),
        (json!({ "melodyLower": 40 }), "melodyLower"),
        (json!({ "melodyUpper": 90 }), "melodyUpper"),
        (json!({ "melodyMaxLeap": 7 }), "melodyMaxLeap"),
        (json!({ "melodySeed": 1 }), "melodySeed"),
        (json!({ "onsetsPerBar": 8 }), "onsetsPerBar"),
        // A default next to a non-default sibling must not launder it.
        (
            json!({ "melodyLower": 48, "melodyUpper": 90 }),
            "melodyUpper",
        ),
        (
            json!({ "drumDensity": "normal", "swingPermille": 600 }),
            "swingPermille",
        ),
    ];
    for (extra, needle) in &theory_cases {
        let result = propose(&mut dispatcher, extra.clone());
        assert_eq!(
            result["isError"], true,
            "non-default {extra} without companion must be rejected: {result}"
        );
        let rendered = result.to_string();
        assert!(
            rendered.contains(needle),
            "rejection for {extra} must name {needle}: {result}"
        );
    }

    // Project source (materialSource omitted): non-default velocity /
    // subdivision / harmony jump still demand theory or generation.
    let project_cases: Vec<(Value, &str)> = vec![
        (json!({ "velocityMin": 80 }), "velocityMin"),
        (json!({ "velocityMax": 120 }), "velocityMax"),
        (
            json!({ "velocityMin": 96, "velocityMax": 120 }),
            "velocityMax",
        ),
        (json!({ "voiceSubdivision": 2 }), "voiceSubdivision"),
        (
            json!({ "voiceSubdivisions": { "Bass": 2 } }),
            "voiceSubdivisions",
        ),
        (json!({ "harmonyMaxVoiceJump": 5 }), "harmonyMaxVoiceJump"),
        (json!({ "harmonySeed": 1 }), "harmonySeed"),
    ];
    for (extra, needle) in &project_cases {
        let mut args = json!({
            "sectionName": "DS",
            "stylePreset": "pop",
            "bars": 2,
            "dryRun": true,
        });
        for (key, value) in extra.as_object().expect("extra object") {
            args[key] = value.clone();
        }
        let result = call_tool(&mut dispatcher, "yeban_propose_section", args);
        assert_eq!(
            result["isError"], true,
            "project non-default {extra} must be rejected: {result}"
        );
        assert!(
            result.to_string().contains(needle),
            "rejection for {extra} must name {needle}: {result}"
        );
    }

    let _ = std::fs::remove_file(path);
}
