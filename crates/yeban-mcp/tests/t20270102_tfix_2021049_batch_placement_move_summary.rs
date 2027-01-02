//! T-FIX-2021049 / ISS-MYBOB1DP-3A4EAC: a pending batch placement move must
//! be fully reviewable before merge: every expanded `MoveClipPlacement` entry
//! in `opSummary` names its placement plus old/new/delta ticks, `title` and
//! `description` name every selected placement (not only the first), and
//! `opKinds` matches `opCount` one-for-one. The pending proposal stays
//! reviewable after save/reopen.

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
        "yeban-t2021049-{tag}-{}-{}",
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

struct Placement {
    id: String,
    start_tick: u64,
}

fn fixture(tag: &str) -> (Domain, PathBuf, Vec<Placement>) {
    let dir = scratch_dir(tag);
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 2 } }),
    );
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["project"]["master_bus_track_id"]
        .as_str()
        .expect("master");
    let mut placements: Vec<Placement> = Vec::new();
    for (track_id, track) in query["project"]["tracks"].as_object().expect("tracks") {
        if track_id == master {
            continue;
        }
        for (id, placement) in track["clips"].as_object().expect("clips") {
            placements.push(Placement {
                id: id.clone(),
                start_tick: placement["start_tick"].as_u64().expect("start_tick"),
            });
        }
    }
    placements.sort_by(|a, b| a.start_tick.cmp(&b.start_tick).then(a.id.cmp(&b.id)));
    assert_eq!(placements.len(), 2, "seeded placements: {query}");
    (domain, path, placements)
}

fn proposal_summary(domain: &mut Domain, proposal_id: &str) -> Value {
    let listed = run_tool(domain, "yeban_list_proposals", json!({}));
    listed["proposals"]
        .as_array()
        .expect("proposals")
        .iter()
        .find(|entry| entry["proposalId"].as_str() == Some(proposal_id))
        .cloned()
        .unwrap_or_else(|| panic!("proposal {proposal_id} not listed: {listed}"))
}

fn assert_reviewable(summary: &Value, placements: &[Placement], delta: i64) {
    let p1 = &placements[0];
    let p2 = &placements[1];
    assert_eq!(summary["opCount"], json!(2), "{summary}");
    assert_eq!(
        summary["opKinds"],
        json!(["MoveClipPlacement", "MoveClipPlacement"]),
        "opKinds must match opCount one-for-one: {summary}"
    );
    let entries = summary["opSummary"].as_array().expect("opSummary");
    assert_eq!(entries.len(), 2, "{summary}");
    for (entry, expected) in entries.iter().zip([p1, p2]) {
        assert_eq!(entry["op"], json!("MoveClipPlacement"), "{entry}");
        assert_eq!(entry["placement_id"], json!(expected.id), "{entry}");
        assert_eq!(entry["oldStartTick"], json!(expected.start_tick), "{entry}");
        assert_eq!(
            entry["newStartTick"],
            json!((expected.start_tick as i64 + delta) as u64),
            "{entry}"
        );
        assert_eq!(entry["deltaTick"], json!(delta), "{entry}");
    }
    for field in ["title", "description"] {
        let text = summary[field].as_str().expect("text field");
        assert!(text.contains(&p1.id), "{field} misses {}: {summary}", p1.id);
        assert!(text.contains(&p2.id), "{field} misses {}: {summary}", p2.id);
    }
}

struct Pending {
    domain: Domain,
    path: PathBuf,
    placements: Vec<Placement>,
    delta: i64,
    data: Value,
    proposal_id: String,
}

fn pending_batch_move(tag: &str) -> Pending {
    let (mut domain, path, placements) = fixture(tag);
    let ids = vec![placements[0].id.clone(), placements[1].id.clone()];
    let delta = 480_i64;
    let data = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": false,
            "ops": [],
            "placement": { "kind": "move", "placementIds": ids, "deltaTick": delta }
        }),
    );
    let proposal_id = data["proposalId"]
        .as_str()
        .unwrap_or_else(|| panic!("proposalId missing: {data}"))
        .to_owned();
    Pending {
        domain,
        path,
        placements,
        delta,
        data,
        proposal_id,
    }
}

#[test]
fn pending_batch_move_op_kinds_match_op_count() {
    let mut pending = pending_batch_move("kinds");
    for summary in [
        &pending.data["proposal"],
        &proposal_summary(&mut pending.domain, &pending.proposal_id),
    ] {
        assert_eq!(summary["opCount"], json!(2), "{summary}");
        assert_eq!(
            summary["opKinds"],
            json!(["MoveClipPlacement", "MoveClipPlacement"]),
            "{summary}"
        );
    }
    let _ = std::fs::remove_dir_all(pending.path.parent().expect("parent"));
}

#[test]
fn pending_batch_move_op_summary_lists_all_placements_and_delta_ticks() {
    let mut pending = pending_batch_move("summary");
    let listed = proposal_summary(&mut pending.domain, &pending.proposal_id);
    let entries = listed["opSummary"].as_array().expect("opSummary");
    assert_eq!(entries.len(), 2, "{listed}");
    for (entry, expected) in entries.iter().zip(&pending.placements) {
        assert_eq!(entry["op"], json!("MoveClipPlacement"), "{entry}");
        assert_eq!(entry["placement_id"], json!(expected.id), "{entry}");
        assert_eq!(entry["oldStartTick"], json!(expected.start_tick), "{entry}");
        assert_eq!(
            entry["newStartTick"],
            json!((expected.start_tick as i64 + pending.delta) as u64),
            "{entry}"
        );
        assert_eq!(entry["deltaTick"], json!(pending.delta), "{entry}");
    }
    let _ = std::fs::remove_dir_all(pending.path.parent().expect("parent"));
}

#[test]
fn pending_batch_move_title_and_description_name_every_selected_placement() {
    let mut pending = pending_batch_move("text");
    for summary in [
        &pending.data["proposal"],
        &proposal_summary(&mut pending.domain, &pending.proposal_id),
    ] {
        for field in ["title", "description"] {
            let text = summary[field].as_str().expect("text field");
            for placement in &pending.placements {
                assert!(
                    text.contains(&placement.id),
                    "{field} misses {}: {summary}",
                    placement.id
                );
            }
        }
    }
    let _ = std::fs::remove_dir_all(pending.path.parent().expect("parent"));
}

#[test]
fn pending_batch_move_summary_survives_save_reopen() {
    let mut pending = pending_batch_move("reopen");
    assert_reviewable(
        &pending.data["proposal"],
        &pending.placements,
        pending.delta,
    );
    assert_reviewable(
        &proposal_summary(&mut pending.domain, &pending.proposal_id),
        &pending.placements,
        pending.delta,
    );

    let _ = run_tool(&mut pending.domain, "yeban_save_project", json!({}));
    let _ = run_tool(&mut pending.domain, "yeban_close_project", json!({}));
    let mut reopened = Domain::new();
    let _ = run_tool(
        &mut reopened,
        "yeban_open_project",
        json!({ "path": pending.path.to_string_lossy() }),
    );
    let replayed = proposal_summary(&mut reopened, &pending.proposal_id);
    assert_reviewable(&replayed, &pending.placements, pending.delta);
    let _ = std::fs::remove_dir_all(pending.path.parent().expect("parent"));
}
