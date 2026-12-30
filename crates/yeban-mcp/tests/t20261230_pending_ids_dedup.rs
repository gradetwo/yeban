//! Regression tests (T-85 / ISS-MY7VJEM0-AAB399): pending proposal ids must
//! not bypass sparse query fields, and export/render warnings must not
//! duplicate the id list already disclosed in `pendingProposals`.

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
        "yeban-pending-ids-dedup-{tag}-{}-{}",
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

fn pending_warning(data: &Value) -> Value {
    data["warnings"]
        .as_array()
        .expect("warnings array")
        .iter()
        .find(|w| w["kind"] == json!("pendingProposals"))
        .unwrap_or_else(|| panic!("pendingProposals warning missing: {data}"))
        .clone()
}

#[test]
fn sparse_query_and_export_warnings_do_not_repeat_pending_ids() {
    let dir = scratch_dir("dedup");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 1 } }),
    );
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["project"]["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    let track_id = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("seeded track")
        .clone();
    let created = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "create": true, "clipName": "LeadClip",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": 69, "startTick": 0,
                      "durationTicks": 480, "velocity": 100 } }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    for index in 0..40 {
        let _ = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": track_id, "clipId": clip_id, "autoMerge": false,
                "ops": [{ "kind": "setClipName", "clipId": clip_id,
                          "name": format!("Name{index}") }]
            }),
        );
    }

    // Sparse query that did not ask for pendingProposals: count-level
    // summary only (ids capped well below the full disclosure cap).
    let sparse = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["title"], "limit": 1 }),
    );
    let pending = &sparse["pendingProposals"];
    assert_eq!(pending["count"], json!(40), "{sparse}");
    let sparse_ids = pending["proposalIds"].as_array().expect("ids");
    assert!(
        sparse_ids.len() <= 8,
        "sparse query must shrink pending ids, got {}: {sparse}",
        sparse_ids.len()
    );
    assert_eq!(pending["proposalIdsTruncated"], json!(true), "{sparse}");
    assert_eq!(
        pending["omittedProposalIdCount"],
        json!(40 - sparse_ids.len()),
        "{sparse}"
    );

    // Explicitly requested: full bounded disclosure (cap 32).
    let explicit = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["pendingProposals"], "limit": 10 }),
    );
    let pending = &explicit["pendingProposals"];
    assert_eq!(pending["count"], json!(40), "{explicit}");
    assert_eq!(
        pending["proposalIds"].as_array().expect("ids").len(),
        32,
        "{explicit}"
    );
    assert_eq!(pending["omittedProposalIdCount"], json!(8), "{explicit}");

    // Export: ids disclosed once in pendingProposals, not again in warning.
    let exported = run_tool(&mut domain, "yeban_export_midi", json!({}));
    assert_eq!(
        exported["pendingProposals"]["proposalIds"]
            .as_array()
            .expect("ids")
            .len(),
        32,
        "{exported}"
    );
    let warning = pending_warning(&exported);
    assert_eq!(warning["count"], json!(40), "{exported}");
    assert!(
        warning.get("proposalIds").is_none(),
        "export warning must not duplicate ids: {warning}"
    );

    // Render: same, and the warning list must not be the unbounded full set.
    let wav = dir.join("out.wav");
    let rendered = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({ "path": wav.display().to_string(), "format": "wav",
                "durationSeconds": 0.1 }),
    );
    assert_eq!(
        rendered["pendingProposals"]["proposalIds"]
            .as_array()
            .expect("ids")
            .len(),
        32,
        "{rendered}"
    );
    assert_eq!(
        rendered["pendingProposals"]["omittedProposalIdCount"],
        json!(8),
        "{rendered}"
    );
    let warning = pending_warning(&rendered);
    assert_eq!(warning["count"], json!(40), "{rendered}");
    assert!(
        warning.get("proposalIds").is_none(),
        "render warning must not duplicate ids: {warning}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
