//! Regression tests for T-FIX-2021311 (ISS-MYCD0C6R-4A1418): dryRun
//! previews must disclose `siblingProposalConflict` exactly like the real
//! call. A freeze_track autoMerge preview over a pending freeze/content
//! proposal and a merge_proposal preview over sibling pending proposals
//! previously previewed `warnings=[]` (or no warnings at all) while the
//! real call warned and stranded the sibling as conflicted. Exercised
//! through the Dispatcher surface the black-box report read.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use serde_json::{Value, json};
use std::path::PathBuf;
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

struct Fixture {
    dispatcher: Dispatcher,
    authorization: String,
    dir: PathBuf,
    track_id: String,
    clip_id: String,
    seq: u64,
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-2021311-{tag}-{}-{}",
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

impl Fixture {
    fn new(tag: &str) -> Self {
        let dir = scratch_dir(tag);
        let token = BearerToken::generate().token;
        let authorization = format!("Bearer {}", token.expose());
        let mut fixture = Self {
            dispatcher: Dispatcher::new(token, ScopeSet::all(), RunMode::Production),
            authorization,
            dir: dir.clone(),
            track_id: String::new(),
            clip_id: String::new(),
            seq: 0,
        };
        fixture.dispatcher.domain_mut().set_now_ms(0);
        let path = dir.join("proj.yeban");
        let opened = fixture.call(
            "yeban_open_project",
            json!({ "path": path.to_string_lossy(), "create": true,
                    "seed": { "trackCount": 1 } }),
        );
        assert_eq!(opened["status"], json!("success"), "open failed: {opened}");
        let query = fixture.call(
            "yeban_query_project",
            json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
        );
        let master = query["data"]["project"]["master_bus_track_id"]
            .as_str()
            .expect("master")
            .to_owned();
        let (track_id, track) = query["data"]["project"]["tracks"]
            .as_object()
            .expect("tracks")
            .iter()
            .find(|(id, _)| id.as_str() != master)
            .expect("seeded track");
        fixture.track_id = track_id.clone();
        fixture.clip_id = track["clips"]
            .as_object()
            .expect("clips")
            .values()
            .next()
            .expect("seeded clip")["clip_id"]
            .as_str()
            .expect("clip id")
            .to_owned();
        fixture
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        self.seq += 1;
        let line = json!({
            "jsonrpc": "2.0",
            "id": self.seq,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        })
        .to_string();
        let outcome = self
            .dispatcher
            .handle_line(Channel::Http, Some(&self.authorization), &line);
        let response = outcome.response.expect("response");
        match response.result {
            Some(result) => result,
            None => response
                .error
                .map(|error| serde_json::to_value(error).expect("error value"))
                .unwrap_or(Value::Null),
        }
    }

    fn pending_add_note(&mut self) -> String {
        let pending = self.call(
            "yeban_edit_notes",
            json!({
                "autoMerge": false,
                "trackId": self.track_id,
                "clipId": self.clip_id,
                "ops": [{ "kind": "addNotes", "notes": [
                    { "pitch": 60, "startTick": 0, "durationTicks": 960, "velocity": 100 }
                ] }]
            }),
        );
        assert_eq!(pending["status"], json!("success"), "{pending}");
        pending["data"]["proposalId"]
            .as_str()
            .expect("pending proposalId")
            .to_owned()
    }

    fn pending_tempo(&mut self, bpm: u64) -> String {
        let pending = self.call(
            "yeban_edit_notes",
            json!({ "autoMerge": false,
                    "ops": [{ "kind": "setTempo", "bpm": bpm }] }),
        );
        assert_eq!(pending["status"], json!("success"), "{pending}");
        pending["data"]["proposalId"]
            .as_str()
            .expect("pending proposalId")
            .to_owned()
    }
}

fn sibling_warning(container: &Value) -> Option<Value> {
    container["warnings"]
        .as_array()
        .and_then(|warnings| {
            warnings
                .iter()
                .find(|warning| warning["code"] == "siblingProposalConflict")
        })
        .cloned()
}

fn structured_surfaces_sibling_warning(preview: &Value) -> bool {
    preview["structuredContent"]["warningCodes"]
        .as_str()
        .is_some_and(|codes| codes.contains("siblingProposalConflict"))
        || sibling_warning(&preview["structuredContent"]["preview"]).is_some()
}

#[test]
fn freeze_auto_merge_dry_run_discloses_sibling_conflict() {
    let mut fx = Fixture::new("freeze-dry");
    let pending_id = fx.pending_add_note();

    let preview = fx.call(
        "yeban_freeze_track",
        json!({ "trackId": fx.track_id, "autoMerge": true, "dryRun": true }),
    );
    assert_eq!(preview["status"], json!("success"), "{preview}");
    let warning = sibling_warning(&preview["data"]["preview"]).unwrap_or_else(|| {
        panic!("freeze dryRun preview must disclose siblingProposalConflict: {preview}")
    });
    assert_eq!(warning["conflict"], true, "{warning}");
    assert_eq!(warning["proposalIds"], json!([pending_id]), "{warning}");
    assert!(
        warning["hint"]
            .as_str()
            .is_some_and(|hint| !hint.is_empty()),
        "warning must carry handling advice: {warning}"
    );
    assert!(
        structured_surfaces_sibling_warning(&preview),
        "structuredContent must surface the warning: {preview}"
    );

    // The preview itself changed nothing: the sibling is still open and
    // not yet conflicted.
    let list = fx.call("yeban_list_proposals", json!({}));
    let entry = list["data"]["proposals"]
        .as_array()
        .expect("proposals")
        .iter()
        .find(|entry| entry["proposalId"] == pending_id)
        .unwrap_or_else(|| panic!("pending proposal missing from list: {list}"))
        .clone();
    assert_eq!(entry["conflict"], false, "{list}");

    // The real call warns about the same proposalId the preview named.
    let frozen = fx.call(
        "yeban_freeze_track",
        json!({ "trackId": fx.track_id, "autoMerge": true }),
    );
    assert_eq!(frozen["status"], json!("success"), "{frozen}");
    let warning = sibling_warning(&frozen["data"])
        .unwrap_or_else(|| panic!("real freeze must warn: {frozen}"));
    assert_eq!(warning["proposalIds"], json!([pending_id]), "{warning}");
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn merge_proposal_dry_run_discloses_sibling_conflict() {
    let mut fx = Fixture::new("merge-dry");
    let first_id = fx.pending_tempo(90);
    let second_id = fx.pending_tempo(95);

    let preview = fx.call(
        "yeban_merge_proposal",
        json!({ "proposalId": first_id, "dryRun": true }),
    );
    assert_eq!(preview["status"], json!("success"), "{preview}");
    let warning = sibling_warning(&preview["data"]["preview"]).unwrap_or_else(|| {
        panic!("merge dryRun preview must disclose siblingProposalConflict: {preview}")
    });
    assert_eq!(warning["conflict"], true, "{warning}");
    assert_eq!(warning["proposalIds"], json!([second_id]), "{warning}");
    assert!(
        structured_surfaces_sibling_warning(&preview),
        "structuredContent must surface the warning: {preview}"
    );
    assert_eq!(
        preview["data"]["preview"]["wouldApply"],
        json!(true),
        "{preview}"
    );

    // The preview merged nothing: both siblings remain open.
    let list = fx.call("yeban_list_proposals", json!({}));
    assert_eq!(
        list["data"]["proposals"].as_array().map(Vec::len),
        Some(2),
        "{list}"
    );

    // The real merge warns about the same proposalId the preview named.
    let merged = fx.call("yeban_merge_proposal", json!({ "proposalId": first_id }));
    assert_eq!(merged["status"], json!("success"), "{merged}");
    let warning = sibling_warning(&merged["data"])
        .unwrap_or_else(|| panic!("real merge must warn: {merged}"));
    assert_eq!(warning["proposalIds"], json!([second_id]), "{warning}");
    let _ = std::fs::remove_dir_all(&fx.dir);
}
