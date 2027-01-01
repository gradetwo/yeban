//! T-FIX-2021345: the setTrackSampler missing-path warning must carry a
//! machine-readable `code` like other warnings, and its `detail` must be
//! prose, not a raw Rust Debug dump of the internal Fault object
//! (ISS-MYCETS7T-3DE091). Success-with-warning itself is fine.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = domain::execute(domain, &call(name, args)).expect("execute tool");
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix-2021345-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn find_track_id(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => {
            if let Some(id) = map.get("trackId").and_then(Value::as_str) {
                return Some(id.to_owned());
            }
            map.values().find_map(find_track_id)
        }
        Value::Array(items) => items.iter().find_map(find_track_id),
        _ => None,
    }
}

fn sampler_binding_warnings(value: &Value, out: &mut Vec<Value>) {
    match value {
        Value::Object(map) => {
            if map.get("kind").and_then(Value::as_str) == Some("samplerBinding") {
                out.push(value.clone());
            }
            for child in map.values() {
                sampler_binding_warnings(child, out);
            }
        }
        Value::Array(items) => {
            for child in items {
                sampler_binding_warnings(child, out);
            }
        }
        _ => {}
    }
}

fn bind(domain: &mut Domain, track_id: &str, binding: &str) -> Vec<Value> {
    let data = run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setTrackSampler", "trackId": track_id,
                      "sampler": binding }],
        }),
    );
    let mut warnings = Vec::new();
    sampler_binding_warnings(&data, &mut warnings);
    warnings
}

fn assert_warning_contract(warnings: &[Value], binding: &str) {
    let warning = warnings
        .iter()
        .find(|w| w["binding"].as_str() == Some(binding))
        .unwrap_or_else(|| panic!("samplerBinding warning for {binding}: {warnings:?}"));
    assert_eq!(
        warning["code"],
        json!("samplerSfzMissing"),
        "warning must carry a machine-readable code: {warning}"
    );
    assert_eq!(warning["reason"], json!("sfz_missing"), "{warning}");
    let detail = warning["detail"]
        .as_str()
        .unwrap_or_else(|| panic!("detail must be prose text: {warning}"));
    assert!(
        !detail.contains("Domain {")
            && !detail.contains("RenderFailed")
            && !detail.contains("Some(Object"),
        "detail must be prose, not a Debug dump: {detail}"
    );
    let file_name = binding.rsplit('/').next().unwrap_or(binding);
    assert!(
        detail.contains(file_name),
        "detail should name the binding file: {detail}"
    );
}

#[test]
fn missing_sampler_path_warning_has_code_and_prose_detail() {
    let dir = scratch_dir("missing");
    let mut domain = Domain::default();
    let path = dir.join("proj.yeban");
    let created = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "title": "SamplerWarn" }),
    );
    let queried = run_tool(&mut domain, "yeban_query_project", json!({}));
    let track_id = find_track_id(&queried)
        .or_else(|| find_track_id(&created))
        .expect("trackId discoverable");

    // Missing file face.
    let missing = dir.join("nope.sfz");
    let missing = missing.to_string_lossy().into_owned();
    let warnings = bind(&mut domain, &track_id, &missing);
    assert_warning_contract(&warnings, &missing);

    // Existing non-SFZ file face (probe failure path).
    let wav = dir.join("tone.wav");
    std::fs::write(&wav, b"not an sfz").expect("write wav face");
    let wav = wav.to_string_lossy().into_owned();
    let warnings = bind(&mut domain, &track_id, &wav);
    assert_warning_contract(&warnings, &wav);

    let _ = std::fs::remove_dir_all(&dir);
}
