//! Regression tests (T-80 / ISS-MY7NDWJF-923A78): `yeban_list_proposals`
//! count fields must keep one disclosed caliber under a `kind` filter.
//! `openCount` is always ALL open proposals (unfiltered), `filteredCount`
//! is the returned (kind-filtered) count, `kindFilter` echoes the filter
//! (`null` when absent), and `totalCount` is every proposal record
//! (open + merged + rejected). Before the fix a kind filter silently
//! turned `openCount` into the filtered count while `totalCount` stayed
//! unfiltered, so an agent reading only `openCount` could conclude no
//! unmerged proposals exist while other kinds were still pending.

use std::path::{Path, PathBuf};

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
        "yeban-list-proposals-counts-{tag}-{}-{}",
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

/// Create a project with one pending (unmerged) notes proposal.
fn project_with_proposal(domain: &mut Domain, path: &Path) {
    let _ = run_tool(
        domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 1 } }),
    );
    let query = run_tool(
        domain,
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
        domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "LeadClip",
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "pitch": 69, "startTick": 0, "durationTicks": 480, "velocity": 100 } }
            ],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clipId")
        .to_owned();
    let _ = run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": false,
            "ops": [
                { "kind": "add", "note": { "pitch": 72, "startTick": 480, "durationTicks": 480, "velocity": 80 } }
            ]
        }),
    );
}

#[test]
fn kind_filter_keeps_open_count_unfiltered_and_discloses_filter() {
    let dir = scratch_dir("kind");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    project_with_proposal(&mut domain, &path);

    // Unfiltered: openCount == filteredCount, no filter echoed.
    let all = run_tool(&mut domain, "yeban_list_proposals", json!({}));
    assert_eq!(all["openCount"], json!(1), "{all}");
    assert_eq!(all["filteredCount"], json!(1), "{all}");
    assert_eq!(all["kindFilter"], Value::Null, "{all}");
    let total = all["totalCount"].as_u64().expect("totalCount");
    assert!(total >= 1, "{all}");
    let own_kind = all["proposals"][0]["kind"]
        .as_str()
        .expect("proposal kind")
        .to_owned();
    let other_kind = if own_kind == "section" {
        "notes"
    } else {
        "section"
    };

    // Filtered to a kind with no open proposals: the list is empty, but
    // openCount must still report the pending proposal of the other kind.
    let filtered = run_tool(
        &mut domain,
        "yeban_list_proposals",
        json!({ "kind": other_kind }),
    );
    assert_eq!(filtered["proposals"], json!([]), "{filtered}");
    assert_eq!(
        filtered["openCount"],
        json!(1),
        "openCount must stay the unfiltered open total: {filtered}"
    );
    assert_eq!(filtered["filteredCount"], json!(0), "{filtered}");
    assert_eq!(filtered["kindFilter"], json!(other_kind), "{filtered}");
    assert_eq!(filtered["totalCount"], json!(total), "{filtered}");
    let note = filtered["note"].as_str().expect("note");
    assert!(
        note.contains('1'),
        "note must disclose the other-kind open proposal: {note}"
    );

    // Filtered to the proposal's own kind: both counts agree.
    let own = run_tool(
        &mut domain,
        "yeban_list_proposals",
        json!({ "kind": own_kind }),
    );
    assert_eq!(own["openCount"], json!(1), "{own}");
    assert_eq!(own["filteredCount"], json!(1), "{own}");
    assert_eq!(own["kindFilter"], json!(own_kind), "{own}");
    assert_eq!(own["proposals"].as_array().map(Vec::len), Some(1), "{own}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn no_active_project_echoes_filter_with_zero_counts() {
    let mut domain = Domain::new();
    let listed = run_tool(
        &mut domain,
        "yeban_list_proposals",
        json!({ "kind": "section" }),
    );
    assert_eq!(listed["openCount"], json!(0), "{listed}");
    assert_eq!(listed["filteredCount"], json!(0), "{listed}");
    assert_eq!(listed["totalCount"], json!(0), "{listed}");
    assert_eq!(listed["kindFilter"], json!("section"), "{listed}");
    assert_eq!(listed["activeProject"], json!(false), "{listed}");
}
