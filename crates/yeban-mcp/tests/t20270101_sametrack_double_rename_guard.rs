//! T-FIX-2021221 (ISS-MYCA6V7S-E12231): renaming the same track twice in
//! one batch must be rejected with the same guard on every face. Before
//! the fix only autoMerge:true rejected (fast-edit precheck against the
//! pre-batch document), dryRun reported wouldChangeState=true success,
//! and an autoMerge:false proposal merged last-wins with no warning.
//! The merge face for proposals persisted before the guard lives in the
//! proposal_rebase unit tests; here the three edit_notes faces plus the
//! legal two-track rename are pinned end to end.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::EntityId;

// dryRun is a dispatcher-level preview, so every face goes through the
// real JSON-RPC entry point exactly as an MCP client would call it.
fn run_result(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": args },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(resp).expect("serialize response")["result"].clone()
}

fn run_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let value = run_result(dispatcher, name, args);
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "yeban_sametrack_rename_{tag}_{}_{}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ))
}

struct Fixture {
    domain: Dispatcher,
    path: PathBuf,
    a: String,
    b: String,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let path = scratch_path(tag);
        let token = BearerToken::generate().token;
        let mut domain = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
        let _ = run_tool(
            &mut domain,
            "yeban_open_project",
            json!({
                "path": path.to_string_lossy(),
                "create": true,
                "seed": { "trackCount": 0 }
            }),
        );
        let a = EntityId::new().to_canonical_string();
        let b = EntityId::new().to_canonical_string();
        let _ = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "autoMerge": true,
                "ops": [
                    { "kind": "addTrack", "trackId": a, "name": "Alpha", "trackKind": "Midi" },
                    { "kind": "addTrack", "trackId": b, "name": "Beta", "trackKind": "Midi" },
                ]
            }),
        );
        Self { domain, path, a, b }
    }

    fn double_rename(&self) -> Vec<Value> {
        vec![
            json!({ "kind": "setTrackName", "trackId": self.a, "name": "First" }),
            json!({ "kind": "setTrackName", "trackId": self.a, "name": "Second" }),
        ]
    }

    fn track_names(&mut self) -> Vec<String> {
        let query = run_tool(
            &mut self.domain,
            "yeban_query_project",
            json!({ "fields": ["tracks"], "limit": 1000 }),
        );
        let mut names: Vec<String> = query["project"]["tracks"]
            .as_object()
            .expect("tracks")
            .values()
            .filter_map(|track| track["name"].as_str().map(str::to_owned))
            .collect();
        names.sort();
        names
    }

    fn assert_guard_rejection(&mut self, args: Value, face: &str) {
        let resp = run_result(&mut self.domain, "yeban_edit_notes", args);
        assert_eq!(
            resp["status"],
            json!("error"),
            "{face} must reject the same-track double rename, not succeed: {resp}"
        );
        let data = &resp["data"];
        assert_eq!(
            data["reason"],
            json!("duplicateSetTrackNameTarget"),
            "{face} reason: {resp}"
        );
        assert_eq!(data["trackId"], json!(self.a), "{face} trackId: {resp}");
        assert_eq!(
            data["firstOpIndex"],
            json!(0),
            "{face} firstOpIndex: {resp}"
        );
        assert_eq!(data["opIndex"], json!(1), "{face} opIndex: {resp}");
        assert_eq!(data["stateChanged"], json!(false), "{face} state: {resp}");
        let names = self.track_names();
        assert!(
            names.contains(&"Alpha".to_owned()),
            "{face} names: {names:?}"
        );
        assert!(
            !names.contains(&"First".to_owned()) && !names.contains(&"Second".to_owned()),
            "{face} must not apply either rename: {names:?}"
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[test]
fn same_track_double_rename_rejected_on_all_edit_faces() {
    let mut fx = Fixture::new("faces");
    let ops = fx.double_rename();

    // dryRun must not report a would-change success for a batch the real
    // call rejects.
    fx.assert_guard_rejection(
        json!({ "autoMerge": true, "dryRun": true, "ops": ops }),
        "dryRun",
    );
    // Proposal creation must not accept a batch that would merge
    // last-wins silently.
    fx.assert_guard_rejection(
        json!({ "autoMerge": false, "ops": fx.double_rename() }),
        "autoMerge:false",
    );
    let listed = run_tool(&mut fx.domain, "yeban_list_proposals", json!({}));
    assert_eq!(
        listed["openCount"],
        json!(0),
        "no proposal may be created: {listed}"
    );
    // autoMerge:true keeps rejecting, now with the structured guard
    // naming the track and both op indices.
    fx.assert_guard_rejection(
        json!({ "autoMerge": true, "ops": fx.double_rename() }),
        "autoMerge:true",
    );
}

#[test]
fn two_track_rename_batch_stays_legal() {
    let mut fx = Fixture::new("legal");
    let data = run_tool(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": false,
            "ops": [
                { "kind": "setTrackName", "trackId": fx.a, "name": "Lead" },
                { "kind": "setTrackName", "trackId": fx.b, "name": "Drums" },
            ]
        }),
    );
    let proposal_id = data["proposal"]["proposalId"]
        .as_str()
        .unwrap_or_else(|| panic!("proposalId missing: {data}"))
        .to_owned();
    let merged = run_tool(
        &mut fx.domain,
        "yeban_merge_proposal",
        json!({ "proposalId": proposal_id }),
    );
    assert_eq!(merged["merged"], json!(true), "legal merge: {merged}");
    let names = fx.track_names();
    assert!(names.contains(&"Lead".to_owned()), "{names:?}");
    assert!(names.contains(&"Drums".to_owned()), "{names:?}");
}
