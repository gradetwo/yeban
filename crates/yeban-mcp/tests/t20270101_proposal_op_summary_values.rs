//! Regression tests (ISS-MYBOITYB-0C6DCD): pending proposal `opSummary`
//! entries must disclose each op target and proposed value, not a bare op
//! kind, and creating a pending proposal through `yeban_edit_notes` must
//! return its `proposalId` at the top level of the receipt.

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
        "yeban-op-summary-values-{tag}-{}-{}",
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

struct Fixture {
    domain: Domain,
    dir: PathBuf,
    track_id: String,
    clip_id: String,
    placement_id: String,
}

fn fixture(tag: &str) -> Fixture {
    let dir = scratch_dir(tag);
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
    let (track_id, track) = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .iter()
        .find(|(id, _)| id.as_str() != master)
        .map(|(id, val)| (id.clone(), val.clone()))
        .expect("seeded track");
    let (placement_id, placement) = track["clips"]
        .as_object()
        .expect("clips")
        .iter()
        .next()
        .map(|(id, val)| (id.clone(), val.clone()))
        .expect("seeded placement");
    let clip_id = placement["clip_id"]
        .as_str()
        .expect("placement clip_id")
        .to_owned();
    Fixture {
        domain,
        dir,
        track_id,
        clip_id,
        placement_id,
    }
}

impl Fixture {
    fn propose(&mut self, ops: Value) -> Value {
        run_tool(
            &mut self.domain,
            "yeban_edit_notes",
            json!({ "trackId": self.track_id, "autoMerge": false, "ops": ops }),
        )
    }

    fn listed_summary(&mut self, proposal_id: &str) -> Vec<Value> {
        let listed = run_tool(&mut self.domain, "yeban_list_proposals", json!({}));
        let entry = listed["proposals"]
            .as_array()
            .expect("proposals")
            .iter()
            .find(|entry| entry["proposalId"].as_str() == Some(proposal_id))
            .unwrap_or_else(|| panic!("proposal not listed: {listed}"))
            .clone();
        entry["opSummary"].as_array().expect("opSummary").clone()
    }
}

#[test]
fn pending_op_summary_discloses_name_and_cue_targets_and_values() {
    let mut fx = fixture("names");
    let receipt = fx.propose(json!([
        { "kind": "setTrackName", "trackId": fx.track_id, "name": "Merged Track" },
        { "kind": "setClipName", "clipId": fx.clip_id, "name": "Merged Clip" },
        { "kind": "setTempo", "bpm": 132 },
        { "kind": "setPlacementCue", "trackId": fx.track_id,
          "placementId": fx.placement_id, "name": "Merged Cue",
          "number": "M-1", "notes": "merged note", "standby": true }
    ]));
    let proposal_id = receipt["proposalId"]
        .as_str()
        .unwrap_or_else(|| panic!("top-level proposalId missing: {receipt}"))
        .to_owned();
    assert_eq!(
        receipt["proposal"]["proposalId"],
        json!(proposal_id),
        "receipt proposalId must match nested summary: {receipt}"
    );

    let summary = fx.listed_summary(&proposal_id);
    assert_eq!(summary.len(), 4, "{summary:?}");

    let track_name = &summary[0];
    assert_eq!(track_name["op"], json!("SetTrackName"), "{track_name}");
    assert_eq!(track_name["track_id"], json!(fx.track_id), "{track_name}");
    assert_eq!(track_name["name"], json!("Merged Track"), "{track_name}");
    assert!(track_name["oldName"].is_string(), "{track_name}");

    let clip_name = &summary[1];
    assert_eq!(clip_name["op"], json!("SetClipName"), "{clip_name}");
    assert_eq!(clip_name["clip_id"], json!(fx.clip_id), "{clip_name}");
    assert_eq!(clip_name["name"], json!("Merged Clip"), "{clip_name}");
    assert!(clip_name["oldName"].is_string(), "{clip_name}");

    let tempo = &summary[2];
    assert_eq!(tempo["op"], json!("SetTempo"), "{tempo}");
    assert_eq!(tempo["bpm"], json!(132.0), "{tempo}");
    assert_eq!(tempo["oldBpm"], json!(120.0), "{tempo}");

    let cue = &summary[3];
    assert_eq!(cue["op"], json!("SetClipPlacementCue"), "{cue}");
    assert_eq!(cue["track_id"], json!(fx.track_id), "{cue}");
    assert_eq!(cue["placement_id"], json!(fx.placement_id), "{cue}");
    assert_eq!(cue["name"], json!("Merged Cue"), "{cue}");
    assert_eq!(cue["number"], json!("M-1"), "{cue}");
    assert_eq!(cue["notes"], json!("merged note"), "{cue}");
    assert_eq!(cue["standby"], json!(true), "{cue}");

    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn pending_op_summary_discloses_other_ops_targets_and_values() {
    let mut fx = fixture("audit");
    let receipt = fx.propose(json!([
            { "kind": "setTrackSolo", "trackIds": [fx.track_id], "value": true },
            { "kind": "setTrackColor", "trackId": fx.track_id, "color": "#2C3A63" },
    { "kind": "setTitle", "title": "Pending Title" }
        ]));
    let proposal_id = receipt["proposalId"]
        .as_str()
        .unwrap_or_else(|| panic!("top-level proposalId missing: {receipt}"))
        .to_owned();
    let summary = fx.listed_summary(&proposal_id);
    assert_eq!(summary.len(), 3, "{summary:?}");
    for entry in &summary {
        let keys = entry.as_object().expect("summary entry object").len();
        assert!(
            keys > 2,
            "summary entry must carry target and value: {entry}"
        );
    }

    let solo = &summary[0];
    assert_eq!(solo["op"], json!("SetTrackSolo"), "{solo}");
    assert_eq!(solo["track_id"], json!(fx.track_id), "{solo}");
    assert_eq!(solo["oldSolo"], json!(false), "{solo}");
    assert_eq!(solo["newSolo"], json!(true), "{solo}");

    let color = &summary[1];
    assert_eq!(color["op"], json!("SetTrackColor"), "{color}");
    assert_eq!(color["track_id"], json!(fx.track_id), "{color}");
    assert_eq!(color["color"], json!("#2C3A63"), "{color}");

    let title = &summary[2];
    assert_eq!(title["op"], json!("SetTitle"), "{title}");
    assert_eq!(title["title"], json!("Pending Title"), "{title}");
    assert!(title["oldTitle"].is_string(), "{title}");

    let _ = std::fs::remove_dir_all(&fx.dir);
}
