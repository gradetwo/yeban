//! 覆盖审计缺口收口（#2/#3/#4/#6）的端到端集成测试。

use serde_json::{Value, json};
use yeban_mcp::domain::error::Fault;
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn scratch_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-audit-gaps-{tag}-{}-{}",
        std::process::id(),
        yeban_model::EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .unwrap_or_else(|error| panic!("parse ToolCall {name}: {error}"))
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args))
        .unwrap_or_else(|error| panic!("{name} plan failed: {error:?}"));
    let resp = domain::apply(domain, plan)
        .unwrap_or_else(|error| panic!("{name} apply failed: {error:?}"));
    let value = resp.to_value();
    assert_eq!(value["status"].as_str(), Some("success"), "{name}: {value}");
    value["data"].clone()
}

fn run_tool_err_reason(domain: &mut Domain, name: &str, args: Value) -> Option<String> {
    let tool_call = call(name, args);
    let fault = match domain::plan(domain, &tool_call) {
        Err(fault) => fault,
        Ok(plan) => domain::apply(domain, plan).expect_err("expected domain fault"),
    };
    match fault {
        Fault::Domain { data, .. } => data
            .as_ref()
            .and_then(|d| d.get("reason"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        other => panic!("unexpected fault variant: {other:?}"),
    }
}

fn open_seed_project(dir: &std::path::Path) -> (Domain, String, String) {
    let project_path = dir.join("audit_gaps.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": project_path.display().to_string(),
            "create": true,
            "seed": {
                "trackCount": 1,
                "notes": [{
                    "pitch": 69,
                    "startTick": 0,
                    "durationTicks": 1920,
                    "velocity": 100
                }]
            }
        }),
    );
    let project = domain.active_project().expect("active project");
    let track_id = project
        .tracks
        .keys()
        .next()
        .expect("seed track")
        .to_canonical_string();
    let clip_id = project
        .clip_pool
        .keys()
        .next()
        .expect("seed clip")
        .to_canonical_string();
    (domain, track_id, clip_id)
}

#[test]
fn articulation_model_list_cc20_and_keyswitch_validation() {
    let dir = scratch_dir("art");
    let (mut domain, track_id, clip_id) = open_seed_project(&dir);

    // 1. yeban_list_instruments(includeArticulations: true)
    let list = run_tool(
        &mut domain,
        "yeban_list_instruments",
        json!({ "includeArticulations": true }),
    );
    assert_eq!(
        list["articulationSpec"]["folkArticulations"]
            .as_array()
            .map(Vec::len),
        Some(7),
        "{list}"
    );
    assert!(
        list["midiCcSupport"]["folk"]
            .as_array()
            .is_some_and(|arr| arr.contains(&json!(20))),
        "{list}"
    );

    // 2. controller > 127 is loudly rejected
    let reason = run_tool_err_reason(
        &mut domain,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "MidiCc",
            "controller": 200,
            "point": { "tick": 0, "value": 64 }
        }),
    );
    assert_eq!(reason.as_deref(), Some("invalidMidiController"));

    // 3. CC20 named articulation resolves to canonical value 80
    let cc_res = run_tool(
        &mut domain,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "MidiCc",
            "controller": 20,
            "point": { "tick": 0, "articulation": "花舌" }
        }),
    );
    let written_val = cc_res["written"]["value"].as_f64();
    assert_eq!(written_val, Some(80.0), "{cc_res}");

    // 4. Mismatched CC20 articulation + value is loudly rejected
    let mismatch = run_tool_err_reason(
        &mut domain,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "MidiCc",
            "controller": 20,
            "point": { "tick": 480, "articulation": "normal", "value": 96 }
        }),
    );
    assert_eq!(mismatch.as_deref(), Some("articulationValueMismatch"));

    // 5. Keyswitch-only articulation on CC20 is loudly rejected
    let ks_only = run_tool_err_reason(
        &mut domain,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "MidiCc",
            "controller": 20,
            "point": { "tick": 480, "articulation": "finger_tap" }
        }),
    );
    assert_eq!(ks_only.as_deref(), Some("articulationKeyswitchOnly"));

    // 6. yeban_edit_notes resolves keyswitch articulation "绰音" -> MIDI 13
    let ks_res = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "startTick": 0, "articulation": "绰音" } }
            ]
        }),
    );
    assert!(ks_res["autoMerged"].as_bool().unwrap_or(false), "{ks_res}");
    assert_eq!(
        ks_res["addedNotes"][0]["pitch"].as_u64(),
        Some(13),
        "{ks_res}"
    );
    assert_eq!(
        ks_res["addedNotes"][0]["durationTicks"].as_u64(),
        Some(60),
        "{ks_res}"
    );

    // 7. CC20-only articulation in note.articulation is loudly rejected
    let cc_only = run_tool_err_reason(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "startTick": 0, "articulation": "花舌" } }
            ]
        }),
    );
    assert_eq!(cc_only.as_deref(), Some("articulationCc20Only"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mastering_limiter_integrates_with_render_master_and_loudness_receipt() {
    let dir = scratch_dir("lim");
    let (mut domain, _track_id, _clip_id) = open_seed_project(&dir);
    let out_path = dir.join("limited.wav");
    let res = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "path": out_path.display().to_string(),
            "format": "wav",
            "durationSeconds": 1.0,
            "masteringLimiter": {
                "ceilingDb": -1.0,
                "releaseMs": 60.0,
                "lookahead": 48,
                "truePeak": true
            }
        }),
    );
    assert_eq!(
        res["request"]["limiterPolicy"].as_str(),
        Some("brickwall-explicit"),
        "{res}"
    );
    assert_eq!(
        res["request"]["masteringLimiter"]["ceilingDb"].as_f64(),
        Some(-1.0),
        "{res}"
    );
    assert_eq!(
        res["loudness"]["masteringLimiter"]["truePeak"].as_bool(),
        Some(true),
        "{res}"
    );
    assert!(out_path.exists());
    let _ = std::fs::remove_dir_all(&dir);
}
