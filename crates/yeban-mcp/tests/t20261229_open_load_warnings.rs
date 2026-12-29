//! T-FIX-2020281: `yeban_open_project` must surface container load notes
//! (unknown project fields that will be dropped on dirty save) as `warnings[]`.

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::container::{ContainerEntry, ContainerLimits, read_container, write_container};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args)).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn inject_unknown_track_fields(path: &std::path::Path) {
    let bytes = std::fs::read(path).expect("read created project");
    let container = read_container(&bytes, &ContainerLimits::default()).expect("read container");
    let mut entries = Vec::new();
    for entry in container.entries() {
        let mut data = entry.data.clone();
        if entry.name == "project.json" {
            let mut value: Value = serde_json::from_slice(&data).expect("parse project json");
            let first = value["tracks"]
                .as_object()
                .and_then(|tracks| tracks.keys().next().cloned())
                .expect("created project must have a track");
            value["tracks"][&first]["monitor"] = json!(true);
            value["tracks"][&first]["input_monitor"] = json!(true);
            value["tracks"][&first]["record_arm"] = json!(true);
            value["tracks"][&first]["inputChannels"] = json!({
                "mode": "stereoPair",
                "start_channel": 2
            });
            data = serde_json::to_vec(&value).expect("serialize project json");
        }
        entries.push(ContainerEntry::new(entry.name.clone(), data));
    }
    std::fs::write(path, write_container(&entries).expect("write container"))
        .expect("write modified project");
}

#[test]
fn open_surfaces_unknown_track_fields_and_repeat_open_keeps_warning() {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t-fix-2020281-open-warn-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("unknown-track-fields.yeban");

    let mut domain = Domain::new();
    let created = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "create": true, "path": path.display().to_string() }),
    );
    assert_eq!(created["opened"], json!(true), "create response: {created}");
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    inject_unknown_track_fields(&path);

    let opened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.display().to_string() }),
    );
    assert_eq!(opened["opened"], json!(true), "open response: {opened}");
    let warnings = opened["warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("open must include warnings[], got: {opened}"));
    let joined = warnings
        .iter()
        .filter_map(|warning| warning["message"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    for key in ["monitor", "input_monitor", "record_arm"] {
        assert!(
            joined.contains(key),
            "open warnings must name unknown track field `{key}`, got: {joined}"
        );
    }
    assert!(
        !joined.contains("inputChannels"),
        "accepted camelCase inputChannels must not be reported as unknown, got: {joined}"
    );
    assert!(
        warnings
            .iter()
            .all(|warning| warning["code"] == json!("projectLoadNote")),
        "warnings must use projectLoadNote code, got: {warnings:?}"
    );

    let reopened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.display().to_string() }),
    );
    assert_eq!(reopened["alreadyOpen"], json!(true));
    let repeated = reopened["warnings"]
        .as_array()
        .expect("alreadyOpen response must keep warnings");
    assert!(
        repeated
            .iter()
            .filter_map(|warning| warning["message"].as_str())
            .any(|message| message.contains("monitor")),
        "alreadyOpen must repeat the same load warnings, got: {reopened}"
    );

    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&dir);
}
