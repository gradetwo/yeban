//! Regression tests (T-FIX-2020698 / ISS-MYABJ107-A94D9D): an idempotent
//! replay of a proposal-creating call must return the original structured
//! receipt at the top level (`status` / `isError` / `data` with
//! `proposal.proposalId` and `nextStep`), not a text-only success whose
//! structured payload is buried inside the `response` envelope. A client
//! that lost the first response retries with the same key precisely to
//! recover that receipt so it can merge / reject / audition the proposal.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

struct Fixture {
    dispatcher: Dispatcher,
    authorization: String,
    dir: PathBuf,
    track_id: String,
    placement_id: String,
    seq: u64,
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-proposal-replay-{tag}-{}-{}",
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
            placement_id: String::new(),
            seq: 0,
        };
        fixture.dispatcher.domain_mut().set_now_ms(0);
        let path = dir.join("proj.yeban");
        let opened = fixture.call(
            "yeban_open_project",
            json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                    "seed": { "trackCount": 2 } }),
        );
        assert_eq!(opened["status"], json!("success"), "open failed: {opened}");
        let query = fixture.data(
            "yeban_query_project",
            json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
        );
        let master = query["project"]["master_bus_track_id"]
            .as_str()
            .expect("master")
            .to_owned();
        let mut pairs: Vec<(String, String)> = query["project"]["tracks"]
            .as_object()
            .expect("tracks")
            .iter()
            .filter(|(id, _)| id.as_str() != master)
            .map(|(id, val)| {
                let placement = val["clips"]
                    .as_object()
                    .expect("clips")
                    .keys()
                    .next()
                    .cloned()
                    .expect("seeded placement");
                (id.clone(), placement)
            })
            .collect();
        pairs.sort();
        let (track_id, placement_id) = pairs.into_iter().next().expect("seeded track");
        fixture.track_id = track_id;
        fixture.placement_id = placement_id;
        fixture
    }

    /// Raw MCP result value (success envelope, replay envelope, or error value).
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
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The replay must carry the first call's structured receipt at the top
/// level, identical to the first call, plus `replayed: true`.
fn assert_replay_receipt(first: &Value, replay: &Value) {
    assert_eq!(first["status"], json!("success"), "first failed: {first}");
    assert_ne!(first["replayed"], json!(true), "first must not replay");
    let proposal_id = first["data"]["proposal"]["proposalId"]
        .as_str()
        .unwrap_or_else(|| panic!("first proposalId missing: {first}"))
        .to_owned();

    assert_eq!(replay["replayed"], json!(true), "replay: {replay}");
    assert_eq!(
        replay["status"],
        json!("success"),
        "replay must carry top-level status, not text only: {replay}"
    );
    assert_eq!(
        replay["isError"],
        json!(false),
        "replay must carry top-level isError: {replay}"
    );
    assert_eq!(
        replay["data"]["proposal"]["proposalId"],
        json!(proposal_id),
        "replay must name the original proposal: {replay}"
    );
    assert_eq!(
        replay["data"], first["data"],
        "replay data must equal the first structured receipt (incl. nextStep)"
    );
    assert_eq!(
        replay.pointer("/response/result/data"),
        Some(&first["data"]),
        "contract envelope response.result must keep the first receipt"
    );
}

#[test]
fn edit_notes_proposal_replay_returns_structured_receipt() {
    let mut fx = Fixture::new("edit-notes");
    let args = json!({
        "ops": [{ "kind": "setClipPlacementMuted", "trackId": fx.track_id,
                  "placementIds": [fx.placement_id], "muted": true }],
        "autoMerge": false,
        "idempotencyKey": "verify-key"
    });
    let first = fx.call("yeban_edit_notes", args.clone());
    // Identical replay: the lost-response retry from the issue.
    let replay = fx.call("yeban_edit_notes", args);
    assert_replay_receipt(&first, &replay);
    assert_eq!(fx.dispatcher.replayed(), 1);

    // Dedupe contrast: the replay created no second proposal.
    let listed = fx.data("yeban_list_proposals", json!({}));
    let proposals = listed["proposals"].as_array().expect("proposals");
    assert_eq!(proposals.len(), 1, "exactly one proposal: {listed}");
    assert_eq!(
        proposals[0]["proposalId"], first["data"]["proposal"]["proposalId"],
        "the single open proposal is the replayed one: {listed}"
    );
}

#[test]
fn freeze_track_proposal_replay_returns_structured_receipt() {
    let mut fx = Fixture::new("freeze");
    let args = json!({
        "trackId": fx.track_id,
        "autoMerge": false,
        "idempotencyKey": "freeze-key"
    });
    let first = fx.call("yeban_freeze_track", args.clone());
    let replay = fx.call("yeban_freeze_track", args);
    assert_replay_receipt(&first, &replay);
    assert_eq!(fx.dispatcher.replayed(), 1);
}
