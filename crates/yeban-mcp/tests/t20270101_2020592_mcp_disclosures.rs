//! Regression tests for T-FIX-2020592 MCP disclosure fixes:
//! - ISS-MYA1CDL5-DF5055: edit_notes create/merge receipts disclose conflicted pending proposals.
//! - ISS-MYA08R8H-3DE82A: missing proposals.json entry is loud on open and save.
//! - ISS-MYA08PMB-39FE99: history pruning warns edits and undo clamps/previews retained depth.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use serde_json::{Value, json};
use std::path::PathBuf;
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args }))).expect("parse")
}

fn try_tool(domain: &mut Domain, name: &str, args: Value) -> Result<Value, Value> {
    let plan = domain::plan(domain, &call(name, args))
        .map_err(|error| Value::String(format!("{error:?}")))?;
    let response =
        domain::apply(domain, plan).map_err(|error| Value::String(format!("{error:?}")))?;
    Ok(response.to_value()["data"].clone())
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    try_tool(domain, name, args).unwrap_or_else(|error| panic!("tool {name} failed: {error}"))
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-2020592-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn open_seed(tag: &str) -> (Domain, PathBuf, String) {
    let dir = scratch(tag);
    let path = dir.join("p.yeban");
    let mut domain = Domain::new();
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({"path": path.to_string_lossy(), "create": true, "seed": {"trackCount": 1}}),
    );
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({"fields": ["tracks", "master_bus_track_id"], "limit": 100}),
    );
    let master = query["project"]["master_bus_track_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let track = query["project"]["tracks"]
        .as_object()
        .unwrap()
        .keys()
        .find(|key| *key != &master)
        .unwrap()
        .clone();
    (domain, path, track)
}

fn edit_tempo(domain: &mut Domain, bpm: u64, auto_merge: bool) -> Value {
    run_tool(
        domain,
        "yeban_edit_notes",
        json!({"autoMerge": auto_merge, "ops": [{"kind": "setTempo", "bpm": bpm}]}),
    )
}

fn warnings_contain_code(value: &Value, code: &str) -> bool {
    value["warnings"]
        .as_array()
        .is_some_and(|warnings| warnings.iter().any(|warning| warning["code"] == code))
}

fn proposal_entry<'a>(pending: &'a Value, id: &str) -> &'a Value {
    pending["proposals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["proposalId"] == id)
        .unwrap_or_else(|| panic!("pendingProposals missing {id}: {pending}"))
}

#[test]
fn issue1_mainline_and_merge_and_create_disclose_pending_conflicts() {
    // Repro A: pending setTempo 90 then mainline autoMerge setTempo 140.
    let (mut domain, _path, _track) = open_seed("i1a");
    let p90 = edit_tempo(&mut domain, 90, false);
    let p90_id = p90["proposalId"].as_str().unwrap().to_owned();
    assert!(!warnings_contain_code(&p90, "siblingProposalConflict"));
    assert_eq!(
        proposal_entry(&p90["pendingProposals"], &p90_id)["conflict"],
        false
    );

    let mainline = edit_tempo(&mut domain, 140, true);
    assert!(
        warnings_contain_code(&mainline, "siblingProposalConflict"),
        "{mainline}"
    );
    let warning = mainline["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|warning| warning["code"] == "siblingProposalConflict")
        .unwrap();
    assert_eq!(warning["conflict"], true);
    assert_eq!(warning["proposalIds"], json!([p90_id]));
    let pending = &mainline["pendingProposals"];
    assert_eq!(pending["conflictCount"], 1);
    assert_eq!(pending["conflictProposalIds"], json!([p90_id]));
    let entry = proposal_entry(pending, &p90_id);
    assert_eq!(entry["conflict"], true);
    assert_eq!(entry["conflictWith"], "mainBranch");
    let list = run_tool(&mut domain, "yeban_list_proposals", json!({}));
    assert_eq!(list["proposals"][0]["conflict"], true, "{list}");

    // Repro B: two pending tempo proposals; merging one strands the twin loudly.
    let (mut domain, _path, _track) = open_seed("i1b");
    let p1 = edit_tempo(&mut domain, 90, false);
    let id1 = p1["proposalId"].as_str().unwrap().to_owned();
    let p2 = edit_tempo(&mut domain, 95, false);
    let id2 = p2["proposalId"].as_str().unwrap().to_owned();
    let merge = run_tool(
        &mut domain,
        "yeban_merge_proposal",
        json!({"proposalId": id1}),
    );
    assert!(
        warnings_contain_code(&merge, "siblingProposalConflict"),
        "{merge}"
    );
    let warning = merge["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|warning| warning["code"] == "siblingProposalConflict")
        .unwrap();
    assert_eq!(warning["proposalIds"], json!([id2]));
    assert_eq!(
        merge["pendingProposals"]["conflictProposalIds"],
        json!([id2])
    );
    assert_eq!(
        merge["remainingPendingProposals"]["proposals"][0]["proposalId"],
        id2
    );
    assert_eq!(
        merge["remainingPendingProposals"]["proposals"][0]["conflict"],
        true
    );
    assert_eq!(merge["nextStep"]["tool"], "yeban_save_project");
    let list = run_tool(&mut domain, "yeban_list_proposals", json!({}));
    assert_eq!(list["proposals"][0]["proposalId"], id2);
    assert_eq!(list["proposals"][0]["conflict"], true);

    // Repro C: second pending create receipt discloses sibling mutual exclusion.
    let (mut domain, _path, _track) = open_seed("i1c");
    let first = edit_tempo(&mut domain, 90, false);
    let first_id = first["proposalId"].as_str().unwrap().to_owned();
    let second = edit_tempo(&mut domain, 95, false);
    let second_id = second["proposalId"].as_str().unwrap().to_owned();
    assert!(
        warnings_contain_code(&second, "siblingProposalConflict"),
        "{second}"
    );
    let warning = second["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|warning| warning["code"] == "siblingProposalConflict")
        .unwrap();
    assert_eq!(warning["proposalIds"], json!([first_id]));
    assert_eq!(warning["newProposalId"], second_id);
    let pending = &second["pendingProposals"];
    assert_eq!(pending["conflictCount"], 2);
    assert_eq!(pending["siblingConflictProposalIds"], json!([first_id]));
    for id in [&first_id, &second_id] {
        let entry = proposal_entry(pending, id);
        assert_eq!(entry["conflict"], true);
        assert_eq!(entry["siblingConflict"], true);
        assert_eq!(entry["conflictWith"], "siblingProposal");
    }
}

#[test]
fn issue2_missing_proposals_entry_is_loud_on_open_and_save() {
    let (mut domain, path, _track) = open_seed("i2");
    let proposal = edit_tempo(&mut domain, 90, false);
    assert!(proposal["proposalId"].is_string());
    run_tool(&mut domain, "yeban_save_project", json!({}));
    run_tool(&mut domain, "yeban_close_project", json!({}));

    let bytes = std::fs::read(&path).unwrap();
    let archive = yeban_model::container::read_container(
        &bytes,
        &yeban_model::container::ContainerLimits::default(),
    )
    .unwrap();
    assert!(archive.names().any(|name| name == "proposals.json"));
    let entries: Vec<_> = archive
        .entries()
        .iter()
        .filter(|entry| entry.name != "proposals.json")
        .cloned()
        .collect();
    let repacked = yeban_model::container::write_container(&entries).unwrap();
    let repack_path = path.with_file_name("repacked.yeban");
    std::fs::write(&repack_path, repacked).unwrap();

    let mut reopened = Domain::new();
    let open = run_tool(
        &mut reopened,
        "yeban_open_project",
        json!({"path": repack_path.to_string_lossy()}),
    );
    assert!(
        warnings_contain_code(&open, "proposalsSegmentMissing"),
        "{open}"
    );
    let warning = open["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|warning| warning["code"] == "proposalsSegmentMissing")
        .unwrap();
    assert_eq!(warning["containerEntry"], "proposals.json");
    assert_eq!(warning["blocking"], false);
    assert_eq!(open["pendingProposals"]["count"], 0);
    assert_eq!(open["dirty"], false);

    let listed = run_tool(&mut reopened, "yeban_list_proposals", json!({}));
    assert_eq!(listed["openCount"], 0);

    let saved = run_tool(&mut reopened, "yeban_save_project", json!({"force": true}));
    assert!(
        warnings_contain_code(&saved, "proposalsSegmentMissing"),
        "{saved}"
    );
    let skipped = run_tool(&mut reopened, "yeban_save_project", json!({}));
    assert!(
        warnings_contain_code(&skipped, "proposalsSegmentMissing"),
        "{skipped}"
    );

    // Compat: a normal container without proposals.json and without proposal
    // branches must not emit the missing-segment warning.
    let (mut clean, clean_path, _track) = open_seed("i2clean");
    run_tool(&mut clean, "yeban_save_project", json!({}));
    run_tool(&mut clean, "yeban_close_project", json!({}));
    let mut clean_reopened = Domain::new();
    let clean_open = run_tool(
        &mut clean_reopened,
        "yeban_open_project",
        json!({"path": clean_path.to_string_lossy()}),
    );
    assert!(
        !warnings_contain_code(&clean_open, "proposalsSegmentMissing"),
        "{clean_open}"
    );
}

#[test]
fn issue3_pruning_warns_edits_and_undo_clamps_previews_then_boundary_is_loud() {
    let (mut domain, path, track) = open_seed("i3");
    let mut prune_warning = None;
    let mut prune_warning_count = 0usize;
    let mut last_pruned_total = 0u64;
    for index in 0..1100u32 {
        let receipt = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "autoMerge": true,
                "ops": [{"kind": "setTrackName", "trackId": track, "name": format!("N{index}")}]
            }),
        );
        if let Some(warning) = receipt["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|warning| warning["code"] == "historyPruned")
        {
            prune_warning_count += 1;
            let pruned_total = warning["prunedTotal"].as_u64().unwrap();
            assert!(warning["prunedThisCall"].as_u64().unwrap() > 0, "{warning}");
            assert!(pruned_total > last_pruned_total, "{warning}");
            last_pruned_total = pruned_total;
            prune_warning = Some(warning.clone());
        }
    }
    let warning = prune_warning.expect("edit crossing prune threshold must warn historyPruned");
    assert!(prune_warning_count > 0);
    assert!(warning["undoableSteps"].as_u64().unwrap() > 0);

    let dry = domain::preview(
        &domain,
        &call("yeban_undo", json!({"steps": 100000, "dryRun": true})),
    )
    .expect("dryRun preview must not error");
    let undoable = dry["undoableSteps"].as_u64().unwrap();
    assert!(undoable > 0);
    assert_eq!(dry["willUndoSteps"], undoable);
    assert_eq!(dry["clamped"], true);
    assert_eq!(dry["historyPruned"], true);
    assert!(dry["prunedTotal"].as_u64().unwrap() > 0);
    assert!(warnings_contain_code(&dry, "undoStepsClamped"), "{dry}");
    let dry_warning = dry["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|warning| warning["code"] == "undoStepsClamped")
        .unwrap();
    assert_eq!(dry_warning["historyPruned"], true);
    assert_eq!(dry_warning["undoableSteps"], undoable);

    let undo = run_tool(&mut domain, "yeban_undo", json!({"steps": 100000}));
    assert_eq!(undo["steps"], undoable);
    assert_eq!(undo["clamped"], true);
    assert!(warnings_contain_code(&undo, "undoStepsClamped"), "{undo}");
    let undo_warning = undo["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|warning| warning["code"] == "undoStepsClamped")
        .unwrap();
    assert_eq!(undo_warning["historyPruned"], true);
    assert_eq!(undo_warning["undoableSteps"], undoable);

    // Boundary: undo at the retained-depth boundary is a loud history-depth
    // refusal, not a misleading model-layer op mismatch.
    let boundary = try_tool(&mut domain, "yeban_undo", json!({}));
    match boundary {
        Ok(value) => panic!("undo past retained depth unexpectedly succeeded: {value}"),
        Err(error) => {
            let text = format!("{error:?}");
            assert!(text.contains("undoDepthExhausted"), "{text}");
            assert!(text.contains("historyDepthExhausted"), "{text}");
            assert!(text.contains("historyPruned"), "{text}");
            assert!(
                !text.contains("does not match the document state"),
                "{text}"
            );
        }
    }

    // Save/close/reopen keeps the same loud boundary behavior.
    run_tool(&mut domain, "yeban_save_project", json!({}));
    run_tool(&mut domain, "yeban_close_project", json!({}));
    let reopened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({"path": path.to_string_lossy()}),
    );
    assert!(reopened["historyCommits"].as_u64().unwrap() > 0);
    let after_reopen = try_tool(&mut domain, "yeban_undo", json!({}));
    match after_reopen {
        Ok(value) => {
            panic!("undo past retained depth unexpectedly succeeded after reopen: {value}")
        }
        Err(error) => {
            let text = format!("{error:?}");
            assert!(text.contains("undoDepthExhausted"), "{text}");
            assert!(text.contains("historyPruned"), "{text}");
            assert!(
                !text.contains("does not match the document state"),
                "{text}"
            );
        }
    }
}
