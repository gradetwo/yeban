//! Regression tests (T-84 / ISS-MY7VJDTQ-D6E3D5): the analysis/state read
//! surfaces — `get_song_overview` (JSON + HTML), `compare_song_snapshots`
//! and `yeban_query_engine_state` — must disclose unmerged proposals the
//! same way query/export/render/save already do: `pendingProposals`
//! present only when count > 0, absent otherwise. Overview/compare/engine
//! numbers are main-branch only, so a pending proposal must never be
//! invisible on these surfaces (128 pending previously disclosed nothing).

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
        "yeban-pending-read-surfaces-{tag}-{}-{}",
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
}

fn fixture(tag: &str) -> Fixture {
    let dir = scratch_dir(tag);
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    domain.install_real_providers();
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
    Fixture {
        domain,
        dir,
        track_id,
        clip_id,
    }
}

impl Fixture {
    fn propose_rename(&mut self, name: &str) -> String {
        let data = run_tool(
            &mut self.domain,
            "yeban_edit_notes",
            json!({
                "trackId": self.track_id, "clipId": self.clip_id,
                "autoMerge": false,
                "ops": [{ "kind": "setClipName", "clipId": self.clip_id, "name": name }]
            }),
        );
        data["proposal"]["proposalId"]
            .as_str()
            .unwrap_or_else(|| panic!("proposalId missing: {data}"))
            .to_owned()
    }
    fn overview(&mut self, args: Value) -> Value {
        run_tool(&mut self.domain, "get_song_overview", args)
    }
}

#[test]
fn overview_json_and_html_disclose_pending_only_when_present() {
    let mut fx = fixture("overview");
    let clean = fx.overview(json!({}));
    assert!(
        clean.get("pendingProposals").is_none(),
        "no proposals => no disclosure key: {clean}"
    );
    let clean_html = fx.overview(json!({ "format": "html" }));
    let clean_html = clean_html.as_str().expect("html data is a string");
    assert!(
        !clean_html.contains("pendingProposals"),
        "clean HTML must not claim pending proposals"
    );

    let proposal_id = fx.propose_rename("PendingName");
    let overview = fx.overview(json!({}));
    let pending = &overview["pendingProposals"];
    assert_eq!(pending["count"], json!(1), "{overview}");
    assert_eq!(pending["proposalIds"], json!([proposal_id]), "{overview}");
    assert_eq!(pending["proposalIdsTruncated"], json!(false));
    assert!(
        pending["note"].as_str().is_some_and(|n| !n.is_empty()),
        "{overview}"
    );

    let html = fx.overview(json!({ "format": "html" }));
    let html = html.as_str().expect("html data is a string");
    assert!(html.contains("pendingProposals"), "HTML must disclose");
    assert!(html.contains(&proposal_id), "HTML must name the proposal");
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn engine_state_discloses_pending_only_when_present() {
    let mut fx = fixture("engine");
    let clean = run_tool(&mut fx.domain, "yeban_query_engine_state", json!({}));
    assert!(
        clean.get("pendingProposals").is_none(),
        "no proposals => no disclosure key: {clean}"
    );

    let proposal_id = fx.propose_rename("PendingName");
    for args in [
        json!({}),
        json!({ "trackId": fx.track_id }),
        json!({ "transportOnly": true }),
    ] {
        let state = run_tool(&mut fx.domain, "yeban_query_engine_state", args.clone());
        let pending = &state["pendingProposals"];
        assert_eq!(pending["count"], json!(1), "{args}: {state}");
        assert_eq!(pending["proposalIds"], json!([proposal_id]), "{state}");
    }
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn compare_discloses_snapshot_and_current_pending() {
    let mut fx = fixture("compare");
    // Compare input must be a full (non-scoreOnly) overview: scoreOnly
    // strips the audio fields SongOverview deserialization requires.
    let snapshot_a = fx.overview(json!({ "scoreOnly": false }));
    assert!(snapshot_a.get("pendingProposals").is_none());

    // Clean compare: no disclosure key at all.
    let clean = run_tool(
        &mut fx.domain,
        "compare_song_snapshots",
        json!({ "snapshot_a": snapshot_a, "snapshot_b": snapshot_a }),
    );
    assert!(
        clean.get("pendingProposals").is_none(),
        "clean compare must not invent disclosure: {clean}"
    );

    let proposal_id = fx.propose_rename("PendingName");
    let snapshot_b = fx.overview(json!({ "scoreOnly": false }));
    assert_eq!(snapshot_b["pendingProposals"]["count"], json!(1));

    // Same session: snapshot-carried (B) and current-session disclosure.
    let diff = run_tool(
        &mut fx.domain,
        "compare_song_snapshots",
        json!({ "snapshot_a": snapshot_a, "snapshot_b": snapshot_b }),
    );
    let pending = &diff["pendingProposals"];
    assert!(
        pending.get("snapshotA").is_none(),
        "A was captured clean: {diff}"
    );
    assert_eq!(pending["snapshotB"]["count"], json!(1), "{diff}");
    assert_eq!(
        pending["snapshotB"]["proposalIds"],
        json!([proposal_id]),
        "{diff}"
    );
    assert_eq!(pending["current"]["count"], json!(1), "{diff}");
    assert!(
        pending["note"].as_str().is_some_and(|n| !n.is_empty()),
        "{diff}"
    );

    // Fresh session with no active project: the snapshot-carried disclosure
    // alone must still surface (the original repro shape).
    let mut fresh = Domain::new();
    let diff = run_tool(
        &mut fresh,
        "compare_song_snapshots",
        json!({ "snapshot_a": snapshot_a, "snapshot_b": snapshot_b }),
    );
    let pending = &diff["pendingProposals"];
    assert_eq!(pending["snapshotB"]["count"], json!(1), "{diff}");
    assert!(
        pending.get("current").is_none(),
        "no active project => no current disclosure: {diff}"
    );
    let _ = std::fs::remove_dir_all(&fx.dir);
}
