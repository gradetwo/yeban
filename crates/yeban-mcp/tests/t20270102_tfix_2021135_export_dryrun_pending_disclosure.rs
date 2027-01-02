//! T-FIX-2021135 / ISS-MYC75SIC-D22B0A:
//! `yeban_export_musicxml` dryRun (musicxml + cueSheetText) must disclose
//! open pending proposals exactly like the real export and export_stems
//! dryRun (`preview.pendingProposals` + `preview.warnings[kind=pendingProposals]`),
//! never a clean `warnings=[]` preview. Same root cause `yeban_render_master`
//! dryRun must use the real render pending-attachment shape. Clean projects
//! must not false-positive.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_raw(dispatcher: &mut Dispatcher, id: &str, tool: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    })
    .to_string();
    let response = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(&response).expect("serialize response")
}

fn call_ok(dispatcher: &mut Dispatcher, id: &str, tool: &str, arguments: Value) -> Value {
    let response = call_raw(dispatcher, id, tool, arguments);
    let result = response["result"].clone();
    assert_eq!(
        result["status"],
        json!("success"),
        "{tool} failed: {result}"
    );
    assert_eq!(result["isError"], json!(false), "{tool}: {result}");
    result
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-export-dryrun-pending-{tag}-{}-{}",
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

fn open_seed(dispatcher: &mut Dispatcher, dir: &Path) -> (String, String) {
    let path = dir.join("p.yeban");
    call_ok(
        dispatcher,
        "open",
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "seed": { "trackCount": 2 }
        }),
    );
    let q = call_ok(
        dispatcher,
        "q",
        "yeban_query_project",
        json!({ "fields": ["tracks", "clip_pool"], "limit": 1000 }),
    );
    let project = &q["data"]["project"];
    let master = project["master_bus_track_id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    for (track_id, track) in project["tracks"].as_object().expect("tracks") {
        if track_id == &master || track["kind"] == json!("Master") {
            continue;
        }
        if let Some((placement_id, _)) = track["clips"]
            .as_object()
            .and_then(|clips| clips.iter().next())
        {
            return (track_id.clone(), placement_id.clone());
        }
    }
    panic!("seed trackCount=2 must contain a placement: {q}");
}

fn add_pending(
    dispatcher: &mut Dispatcher,
    id: &str,
    track_id: &str,
    placement_id: &str,
    name: &str,
    expected_count: u64,
) -> String {
    let edited = call_ok(
        dispatcher,
        id,
        "yeban_edit_notes",
        json!({
            "autoMerge": false,
            "ops": [{
                "kind": "setPlacementCue",
                "trackId": track_id,
                "placementId": placement_id,
                "name": name
            }]
        }),
    );
    let pending = &edited["data"]["pendingProposals"];
    assert_eq!(pending["count"], json!(expected_count), "{edited}");
    let proposal_id = pending["proposalIds"][0]
        .as_str()
        .expect("pending proposal id")
        .to_owned();
    edited["data"]["proposalId"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or(proposal_id)
}

fn pending_warning<'a>(preview: &'a Value, surface: &str) -> &'a Value {
    preview["warnings"]
        .as_array()
        .and_then(|warnings| {
            warnings
                .iter()
                .find(|warning| warning["kind"] == json!("pendingProposals"))
        })
        .unwrap_or_else(|| panic!("{surface}: pendingProposals warning missing: {preview}"))
}

fn assert_preview_discloses_pending(preview: &Value, expected_count: u64, surface: &str) {
    let pending = &preview["pendingProposals"];
    assert_eq!(
        pending["count"].as_u64(),
        Some(expected_count),
        "{surface}: pendingProposals count missing/wrong: {preview}"
    );
    assert_eq!(
        pending["proposalIds"]
            .as_array()
            .map(|ids| ids.len() as u64),
        Some(
            expected_count.min(
                pending["proposalIds"]
                    .as_array()
                    .map_or(0, |a| a.len() as u64)
            )
        ),
        "{surface}: proposalIds missing: {preview}"
    );
    let warning = pending_warning(preview, surface);
    assert_eq!(
        warning["count"].as_u64(),
        Some(expected_count),
        "{surface}: warning count: {warning}"
    );
    assert!(
        warning["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()),
        "{surface}: warning message missing: {warning}"
    );
}

fn assert_preview_clean(preview: &Value, surface: &str) {
    assert!(
        preview.get("pendingProposals").is_none(),
        "{surface}: clean project must not carry pendingProposals: {preview}"
    );
    let has_pending_warning = preview["warnings"].as_array().is_some_and(|warnings| {
        warnings
            .iter()
            .any(|warning| warning["kind"] == json!("pendingProposals"))
    });
    assert!(
        !has_pending_warning,
        "{surface}: clean project must not warn pendingProposals: {preview}"
    );
}

#[test]
fn export_musicxml_and_render_master_dryrun_disclose_pending_proposals() {
    let dir = scratch_dir("pending");
    let mut d = new_dispatcher();
    let (track_id, placement_id) = open_seed(&mut d, &dir);
    let proposal_id = add_pending(&mut d, "p1", &track_id, &placement_id, "PendingCue", 1);

    let stems_preview = call_ok(
        &mut d,
        "stems-dry",
        "yeban_export_stems",
        json!({ "outDir": dir.join("stems").display().to_string(), "dryRun": true }),
    );
    assert_preview_discloses_pending(
        &stems_preview["data"]["preview"],
        1,
        "export_stems dryRun control",
    );
    assert!(
        stems_preview["data"]["preview"]["pendingProposals"]["proposalIds"]
            .as_array()
            .is_some_and(|ids| ids.contains(&json!(proposal_id))),
        "control should name proposal {proposal_id}: {stems_preview}"
    );

    for (tag, format) in [("musicxml-dry", "musicxml"), ("cue-dry", "cueSheetText")] {
        let dry = call_ok(
            &mut d,
            tag,
            "yeban_export_musicxml",
            json!({ "format": format, "dryRun": true }),
        );
        let preview = &dry["data"]["preview"];
        assert_preview_discloses_pending(preview, 1, tag);
        let warning = pending_warning(preview, tag);
        assert_eq!(
            warning["code"],
            json!("pendingProposals"),
            "{tag}: {warning}"
        );
        assert_eq!(warning["blocking"], json!(false), "{tag}: {warning}");
        assert!(
            preview["pendingProposals"]["proposalIds"]
                .as_array()
                .is_some_and(|ids| ids.contains(&json!(proposal_id))),
            "{tag}: proposal id missing: {preview}"
        );
    }

    // Same root cause: export_midi's real apply already attaches the pending
    // export disclosure; its dryRun preview must match it too.
    let midi_dry = call_ok(
        &mut d,
        "midi-dry",
        "yeban_export_midi",
        json!({
            "path": dir.join("dry.mid").display().to_string(),
            "overwrite": true,
            "dryRun": true
        }),
    );
    assert_preview_discloses_pending(&midi_dry["data"]["preview"], 1, "export_midi dryRun");

    for (tag, format, file) in [
        ("musicxml-real", "musicxml", "out.musicxml"),
        ("cue-real", "cueSheetText", "out.txt"),
    ] {
        let real_path = dir.join(file);
        let real = call_ok(
            &mut d,
            tag,
            "yeban_export_musicxml",
            json!({
                "format": format,
                "path": real_path.display().to_string(),
                "overwrite": true
            }),
        );
        assert_eq!(
            real["data"]["pendingProposals"]["count"].as_u64(),
            Some(1),
            "{tag}: real export pending count: {real}"
        );
        assert_eq!(
            pending_warning(&real["data"], tag)["kind"],
            json!("pendingProposals"),
            "{tag}: real export warning: {real}"
        );
    }

    // Same root cause: sync render_master dryRun must carry the real render
    // pending attachment (`pendingProposals` + warning kind) rather than []
    // while render_master_start's real receipt does disclose it.
    let render_dry = call_ok(
        &mut d,
        "render-dry",
        "yeban_render_master",
        json!({
            "format": "wav",
            "durationSeconds": 0.5,
            "path": dir.join("dry-render.wav").display().to_string(),
            "dryRun": true
        }),
    );
    let render_preview = &render_dry["data"]["preview"];
    assert_preview_discloses_pending(render_preview, 1, "render_master dryRun");
    assert_eq!(
        render_preview["pendingProposals"]["proposalIds"]
            .as_array()
            .map(|ids| ids.len()),
        Some(1),
        "render dryRun pending ids: {render_preview}"
    );

    let render_start_dry = call_ok(
        &mut d,
        "render-start-dry",
        "yeban_render_master_start",
        json!({
            "format": "wav",
            "durationSeconds": 0.5,
            "path": dir.join("dry-render-start.wav").display().to_string(),
            "dryRun": true
        }),
    );
    assert_preview_discloses_pending(
        &render_start_dry["data"]["preview"],
        1,
        "render_master_start dryRun",
    );

    // Add two more open proposals and verify count=3 is reflected dynamically
    // by both dryRun formats and render_master dryRun.
    add_pending(&mut d, "p2", &track_id, &placement_id, "PendingCue2", 2);
    let p3 = add_pending(&mut d, "p3", &track_id, &placement_id, "PendingCue3", 3);
    assert!(!p3.is_empty());
    for (tag, tool, args) in [
        (
            "musicxml-3",
            "yeban_export_musicxml",
            json!({ "format": "musicxml", "dryRun": true }),
        ),
        (
            "cue-3",
            "yeban_export_musicxml",
            json!({ "format": "cueSheetText", "dryRun": true }),
        ),
        (
            "render-3",
            "yeban_render_master",
            json!({
                "format": "wav",
                "durationSeconds": 0.5,
                "path": dir.join("dry-render-3.wav").display().to_string(),
                "dryRun": true
            }),
        ),
    ] {
        let dry = call_ok(&mut d, tag, tool, args);
        assert_preview_discloses_pending(&dry["data"]["preview"], 3, tag);
    }
}

#[test]
fn export_and_render_dryrun_do_not_false_positive_without_pending() {
    let dir = scratch_dir("clean");
    let mut d = new_dispatcher();
    let _ = open_seed(&mut d, &dir);
    for (tag, tool, args) in [
        (
            "clean-musicxml",
            "yeban_export_musicxml",
            json!({ "format": "musicxml", "dryRun": true }),
        ),
        (
            "clean-cue",
            "yeban_export_musicxml",
            json!({ "format": "cueSheetText", "dryRun": true }),
        ),
        (
            "clean-render",
            "yeban_render_master",
            json!({
                "format": "wav",
                "durationSeconds": 0.5,
                "path": dir.join("clean-render.wav").display().to_string(),
                "dryRun": true
            }),
        ),
        (
            "clean-render-start",
            "yeban_render_master_start",
            json!({
                "format": "wav",
                "durationSeconds": 0.5,
                "path": dir.join("clean-render-start.wav").display().to_string(),
                "dryRun": true
            }),
        ),
    ] {
        let dry = call_ok(&mut d, tag, tool, args);
        assert_preview_clean(&dry["data"]["preview"], tag);
    }
    let stems = call_ok(
        &mut d,
        "clean-stems",
        "yeban_export_stems",
        json!({ "outDir": dir.join("clean-stems").display().to_string(), "dryRun": true }),
    );
    assert_preview_clean(&stems["data"]["preview"], "clean-stems");
}
