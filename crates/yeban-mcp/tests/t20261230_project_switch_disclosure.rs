//! Regression tests (T-78, ISS-MY7WPULO-5A36AF): project-switch lifecycle
//! receipts (open / alreadyOpen / close / anotherProjectActive) must disclose
//! dirty + pending proposals, and a `saveFirst:false` close must distinguish
//! "pending already persisted, preserved" from "pending unsaved, discarded"
//! with counts/ids — previously both outcomes returned the identical warning
//! text and no pending/dirty fields at all.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

struct Fixture {
    dispatcher: Dispatcher,
    authorization: String,
    dir: PathBuf,
    path: PathBuf,
    track_id: String,
    clip_id: String,
    seq: u64,
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t78-switch-{tag}-{}-{}",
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
            path: dir.join("proj.yeban"),
            dir,
            track_id: String::new(),
            clip_id: String::new(),
            seq: 0,
        };
        fixture.dispatcher.domain_mut().set_now_ms(0);
        let opened = fixture.data(
            "yeban_open_project",
            json!({ "path": fixture.path.to_string_lossy(), "create": true, "bpm": 120,
                    "seed": { "trackCount": 2 } }),
        );
        assert_eq!(opened["dirty"], json!(false), "fresh open: {opened}");
        assert_eq!(
            opened["pendingProposals"]["count"],
            json!(0),
            "fresh open must disclose pending count: {opened}"
        );
        let query = fixture.data(
            "yeban_query_project",
            json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
        );
        let master = query["project"]["master_bus_track_id"]
            .as_str()
            .expect("master")
            .to_owned();
        let mut tracks: Vec<String> = query["project"]["tracks"]
            .as_object()
            .expect("tracks")
            .keys()
            .filter(|id| id.as_str() != master)
            .cloned()
            .collect();
        tracks.sort();
        fixture.track_id = tracks[0].clone();
        let created = fixture.data(
            "yeban_edit_notes",
            json!({
                "trackId": fixture.track_id,
                "create": true,
                "clipName": "LeadClip",
                "autoMerge": true,
                "ops": [
                    { "kind": "add", "note": { "pitch": 69, "startTick": 0, "durationTicks": 480, "velocity": 100 } }
                ],
                "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 }
            }),
        );
        fixture.clip_id = created["clip"]["clipId"]
            .as_str()
            .expect("clipId")
            .to_owned();
        fixture.data("yeban_save_project", json!({}));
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

    fn data(&mut self, name: &str, args: Value) -> Value {
        let value = self.call(name, args);
        assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
        value["data"].clone()
    }

    fn propose_color(&mut self, color: &str) -> String {
        let data = self.data(
            "yeban_edit_notes",
            json!({
                "trackId": self.track_id,
                "clipId": self.clip_id,
                "autoMerge": false,
                "ops": [{ "kind": "setTrackColor", "trackId": self.track_id, "color": color }],
            }),
        );
        data["proposal"]["proposalId"]
            .as_str()
            .unwrap_or_else(|| panic!("proposalId missing: {data}"))
            .to_owned()
    }

    fn dirty_mainline_edit(&mut self) {
        self.data(
            "yeban_edit_notes",
            json!({
                "trackId": self.track_id,
                "clipId": self.clip_id,
                "autoMerge": true,
                "ops": [
                    { "kind": "add", "note": { "pitch": 72, "startTick": 480, "durationTicks": 480, "velocity": 80 } }
                ],
            }),
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn lifecycle_receipts_disclose_dirty_and_pending_and_close_distinguishes_discard() {
    let mut fx = Fixture::new("discard");

    // One persisted proposal, then one unsaved proposal + unsaved mainline edit.
    let preserved_id = fx.propose_color("#2C3A63");
    fx.data("yeban_save_project", json!({}));
    let discarded_id = fx.propose_color("#7A3B2E");
    fx.dirty_mainline_edit();

    // alreadyOpen discloses current dirty + pending.
    let again = fx.data(
        "yeban_open_project",
        json!({ "path": fx.path.to_string_lossy() }),
    );
    assert_eq!(again["alreadyOpen"], json!(true), "{again}");
    assert_eq!(again["dirty"], json!(true), "alreadyOpen dirty: {again}");
    assert_eq!(again["pendingProposals"]["count"], json!(2), "{again}");
    assert_eq!(
        again["pendingProposals"]["persisted"],
        json!(false),
        "{again}"
    );

    // anotherProjectActive discloses active dirty/pending and makes the
    // saveFirst default explicit instead of a silent save via arguments:{}.
    let other = fx.dir.join("other.yeban");
    let conflict = fx.call(
        "yeban_open_project",
        json!({ "path": other.to_string_lossy(), "create": true }),
    );
    let err = &conflict["error"]["data"];
    assert_eq!(err["reason"], json!("anotherProjectActive"), "{conflict}");
    assert_eq!(err["activeDirty"], json!(true), "{conflict}");
    assert_eq!(err["activePendingCount"], json!(2), "{conflict}");
    assert_eq!(
        err["nextStep"]["arguments"]["saveFirst"],
        json!(true),
        "{conflict}"
    );
    assert!(
        err["nextStep"]["action"]
            .as_str()
            .is_some_and(|action| action.contains("saveFirst:false")),
        "nextStep must name the discard alternative: {conflict}"
    );

    // Close preview carries the same counts before anything is discarded.
    let preview = fx.data(
        "yeban_close_project",
        json!({ "saveFirst": false, "dryRun": true }),
    );
    let preview = &preview["preview"];
    assert_eq!(preview["pendingCount"], json!(2), "{preview}");
    assert_eq!(preview["discardedPendingCount"], json!(1), "{preview}");
    assert_eq!(preview["preservedPendingCount"], json!(1), "{preview}");
    assert!(
        preview["warning"]
            .as_str()
            .is_some_and(|w| !w.contains("与/或")),
        "warning must not hide behind 与/或: {preview}"
    );

    // Actual discard close: counts/ids distinguish preserved vs discarded.
    let closed = fx.data("yeban_close_project", json!({ "saveFirst": false }));
    assert_eq!(closed["dirty"], json!(true), "{closed}");
    assert_eq!(closed["pendingProposals"]["count"], json!(2), "{closed}");
    assert_eq!(closed["discardedPendingCount"], json!(1), "{closed}");
    assert_eq!(
        closed["discardedProposalIds"],
        json!([discarded_id]),
        "{closed}"
    );
    assert_eq!(closed["preservedPendingCount"], json!(1), "{closed}");
    assert_eq!(closed["restoredPendingCount"], json!(0), "{closed}");
    let warning = closed["warning"].as_str().expect("warning");
    assert!(!warning.contains("与/或"), "warning: {warning}");
    assert!(warning.contains("工程文档"), "warning: {warning}");
    assert!(
        warning.contains("1 条未保存的未合并提案"),
        "warning: {warning}"
    );
    assert!(warning.contains("1 条已落盘"), "warning: {warning}");

    // Reopen proves the receipt: only the persisted proposal survived.
    let reopened = fx.data(
        "yeban_open_project",
        json!({ "path": fx.path.to_string_lossy() }),
    );
    assert_eq!(reopened["dirty"], json!(false), "{reopened}");
    assert_eq!(
        reopened["pendingProposals"]["count"],
        json!(1),
        "{reopened}"
    );
    assert_eq!(
        reopened["pendingProposals"]["proposalIds"],
        json!([preserved_id]),
        "{reopened}"
    );
    assert_eq!(
        reopened["pendingProposals"]["persisted"],
        json!(true),
        "{reopened}"
    );
}

#[test]
fn close_save_first_false_with_only_persisted_pending_says_preserved() {
    let mut fx = Fixture::new("preserved");
    fx.propose_color("#2C3A63");
    fx.data("yeban_save_project", json!({}));
    // Unsaved document edit only; the proposal is already on disk.
    fx.dirty_mainline_edit();

    let closed = fx.data("yeban_close_project", json!({ "saveFirst": false }));
    assert_eq!(closed["discardedPendingCount"], json!(0), "{closed}");
    assert_eq!(closed["discardedProposalIds"], json!([]), "{closed}");
    assert_eq!(closed["preservedPendingCount"], json!(1), "{closed}");
    let warning = closed["warning"].as_str().expect("warning");
    assert!(!warning.contains("与/或"), "warning: {warning}");
    assert!(warning.contains("工程文档"), "warning: {warning}");
    assert!(
        !warning.contains("丢弃了 1 条未保存的未合并提案"),
        "persisted proposal must not be reported discarded: {warning}"
    );
    assert!(warning.contains("1 条已落盘"), "warning: {warning}");

    let reopened = fx.data(
        "yeban_open_project",
        json!({ "path": fx.path.to_string_lossy() }),
    );
    assert_eq!(
        reopened["pendingProposals"]["count"],
        json!(1),
        "{reopened}"
    );
}

#[test]
fn close_default_save_first_discloses_pending_without_discard_fields() {
    let mut fx = Fixture::new("savefirst");
    fx.propose_color("#2C3A63");
    fx.dirty_mainline_edit();

    let closed = fx.data("yeban_close_project", json!({}));
    assert_eq!(closed["saved"], json!(true), "{closed}");
    assert_eq!(closed["dirty"], json!(true), "{closed}");
    assert_eq!(closed["pendingProposals"]["count"], json!(1), "{closed}");
    assert_eq!(
        closed["pendingProposals"]["persisted"],
        json!(true),
        "{closed}"
    );
    assert!(
        closed.get("discardedPendingCount").is_none(),
        "saveFirst close must not claim discards: {closed}"
    );
}
