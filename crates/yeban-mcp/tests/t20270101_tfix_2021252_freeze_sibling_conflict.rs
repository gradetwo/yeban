//! Regression test for T-FIX-2021252 (ISS-MYCBV793-22B6C0): a pending
//! content proposal on a track (addNotes, autoMerge:false) stranded by
//! `yeban_freeze_track` with autoMerge:true must be disclosed in the freeze
//! receipt as a `siblingProposalConflict` warning naming the affected
//! proposalId, matching the explicit merge_proposal path. The freeze must
//! not succeed with warnings=[] while silently leaving an unmergeable
//! conflicted proposal behind. Exercised through the Dispatcher surface
//! the black-box report read (data plus structuredContent).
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
        "yeban-2021252-{tag}-{}-{}",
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
}

fn sibling_warning(data: &Value) -> Option<Value> {
    data["warnings"]
        .as_array()
        .and_then(|warnings| {
            warnings
                .iter()
                .find(|warning| warning["code"] == "siblingProposalConflict")
        })
        .cloned()
}

#[test]
fn freeze_auto_merge_discloses_pending_add_note_conflict() {
    let mut fx = Fixture::new("freeze-auto");
    let pending_id = fx.pending_add_note();

    let frozen = fx.call(
        "yeban_freeze_track",
        json!({ "trackId": fx.track_id, "autoMerge": true }),
    );
    assert_eq!(frozen["status"], json!("success"), "{frozen}");
    for surface in ["data", "structuredContent"] {
        let warning = sibling_warning(&frozen[surface]).unwrap_or_else(|| {
            panic!("freeze autoMerge {surface} must disclose siblingProposalConflict: {frozen}")
        });
        assert_eq!(warning["conflict"], true, "{warning}");
        assert_eq!(warning["proposalIds"], json!([pending_id]), "{warning}");
        assert!(
            warning["hint"]
                .as_str()
                .is_some_and(|hint| !hint.is_empty()),
            "warning must carry handling advice: {warning}"
        );
    }
    assert_eq!(
        frozen["data"]["pendingProposals"]["conflictProposalIds"],
        json!([pending_id]),
        "{frozen}"
    );

    // The stranded proposal really is conflicted afterwards, as disclosed.
    let list = fx.call("yeban_list_proposals", json!({}));
    let entry = list["data"]["proposals"]
        .as_array()
        .expect("proposals")
        .iter()
        .find(|entry| entry["proposalId"] == pending_id)
        .unwrap_or_else(|| panic!("pending proposal missing from list: {list}"))
        .clone();
    assert_eq!(entry["conflict"], true, "{list}");
    assert_eq!(entry["baseCommitMoved"], true, "{list}");
    let merged = fx.call("yeban_merge_proposal", json!({ "proposalId": pending_id }));
    assert_ne!(
        merged["status"],
        json!("success"),
        "merging the stranded proposal must fail loudly: {merged}"
    );
    let _ = std::fs::remove_dir_all(&fx.dir);
}

#[test]
fn explicit_merge_of_pending_freeze_discloses_same_conflict() {
    // Contrast path from the issue: merging a pending freeze proposal
    // explicitly already disclosed the sibling conflict; both paths must
    // agree on code and affected proposalId.
    let mut fx = Fixture::new("freeze-explicit");
    let pending_id = fx.pending_add_note();
    let freeze = fx.call(
        "yeban_freeze_track",
        json!({ "trackId": fx.track_id, "autoMerge": false }),
    );
    assert_eq!(freeze["status"], json!("success"), "{freeze}");
    let freeze_id = freeze["data"]["proposalId"]
        .as_str()
        .expect("freeze proposalId")
        .to_owned();
    let merged = fx.call("yeban_merge_proposal", json!({ "proposalId": freeze_id }));
    assert_eq!(merged["status"], json!("success"), "{merged}");
    let warning = sibling_warning(&merged["data"]).unwrap_or_else(|| {
        panic!("explicit freeze merge must disclose siblingProposalConflict: {merged}")
    });
    assert_eq!(warning["proposalIds"], json!([pending_id]), "{warning}");
    let _ = std::fs::remove_dir_all(&fx.dir);
}
