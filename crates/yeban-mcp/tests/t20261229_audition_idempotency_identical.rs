//! Regression tests (T-FIX-2020331, ISS-MY7MCD45-76ECA9 / ISS-MY7MCFUM-54E481):
//! `yeban_audition_proposal` without `outputPath` must honour `idempotencyKey`
//! like every other tool (same key+args replay from cache, same key with
//! different args is a loud conflict with zero execution, replay after the
//! proposal reaches a terminal state returns the cache), and
//! `identicalToMain` must compare rendered bytes against the mainline in the
//! same window, not project structure (freeze / setTrackColor / muted-track
//! transpose proposals render byte-identical audio and must say so).

use std::path::PathBuf;

use serde_json::{Value, json};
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
        "yeban-audition-idem-{tag}-{}-{}",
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
                    { "kind": "add", "note": { "pitch": 69, "startTick": 0, "durationTicks": 480, "velocity": 100 } },
                    { "kind": "add", "note": { "pitch": 72, "startTick": 480, "durationTicks": 480, "velocity": 80 } }
                ],
                "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 }
            }),
        );
        fixture.clip_id = created["clip"]["clipId"]
            .as_str()
            .expect("clipId")
            .to_owned();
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

    fn propose_ops(&mut self, ops: Value) -> String {
        let data = self.data(
            "yeban_edit_notes",
            json!({
                "trackId": self.track_id,
                "clipId": self.clip_id,
                "autoMerge": false,
                "ops": ops,
            }),
        );
        data["proposal"]["proposalId"]
            .as_str()
            .unwrap_or_else(|| panic!("proposalId missing: {data}"))
            .to_owned()
    }

    fn audition(&mut self, proposal_id: &str, extra: Value) -> Value {
        let mut args = json!({ "proposalId": proposal_id, "seconds": 1.0 });
        if let (Some(dst), Some(src)) = (args.as_object_mut(), extra.as_object()) {
            for (key, value) in src {
                dst.insert(key.clone(), value.clone());
            }
        }
        self.call("yeban_audition_proposal", args)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn audition_without_output_path_honours_idempotency_key() {
    let mut fx = Fixture::new("idem");
    let proposal_id = fx.propose_ops(json!([
        { "kind": "setTrackColor", "trackId": fx.track_id, "color": "#2C3A63" }
    ]));

    // First call executes and renders.
    let first = fx.audition(&proposal_id, json!({ "idempotencyKey": "aud-key-1" }));
    assert_eq!(
        first["status"],
        json!("success"),
        "first audition status={} replayed={}",
        first["status"],
        first["replayed"]
    );
    assert_ne!(first["replayed"], json!(true), "first must not replay");
    let first_data = first["data"].clone();
    assert!(first_data["wavBase64"].is_string());

    // Same key + same args: replayed from cache, no re-render.
    let replay = fx.audition(&proposal_id, json!({ "idempotencyKey": "aud-key-1" }));
    assert_eq!(
        replay["replayed"],
        json!(true),
        "same-key replay must set replayed:true"
    );
    assert_eq!(fx.dispatcher.replayed(), 1);
    assert_eq!(
        replay.pointer("/response/result/data"),
        Some(&first_data),
        "replay payload must equal first data"
    );

    // Same key + different args: loud conflict, zero execution.
    let conflict = fx.audition(
        &proposal_id,
        json!({ "idempotencyKey": "aud-key-1", "seconds": 2.0 }),
    );
    assert_eq!(
        conflict["status"],
        json!("error"),
        "conflict status={}",
        conflict["status"]
    );
    assert_eq!(
        conflict.pointer("/error/data/reason"),
        Some(&json!("idempotencyKeyConflict")),
        "conflict reason"
    );
    assert_eq!(
        fx.dispatcher.replayed(),
        1,
        "conflict must not replay/execute"
    );
    // Proposal is still open (the conflicting call executed nothing).
    let listed = fx.data("yeban_list_proposals", json!({}));
    assert!(
        listed["proposals"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|r| r["proposalId"] == json!(proposal_id))),
        "proposal must still be open after conflict: {listed}"
    );

    // Terminal state (reject): same key + same args still returns the cache,
    // not proposalNotOpen.
    let rejected = fx.data(
        "yeban_reject_proposal",
        json!({ "proposalId": proposal_id, "reason": "done testing" }),
    );
    assert_eq!(rejected["rejected"], json!(true), "{rejected}");
    let after_terminal = fx.audition(&proposal_id, json!({ "idempotencyKey": "aud-key-1" }));
    assert_eq!(
        after_terminal["replayed"],
        json!(true),
        "terminal-state replay must hit cache, status={}",
        after_terminal["status"]
    );
    assert_eq!(
        after_terminal.pointer("/response/result/data"),
        Some(&first_data)
    );

    // Terminal state via merge behaves the same.
    let proposal_id = fx.propose_ops(json!([
        { "kind": "setTrackColor", "trackId": fx.track_id, "color": "#633A2C" }
    ]));
    let first = fx.audition(&proposal_id, json!({ "idempotencyKey": "aud-key-2" }));
    assert_eq!(first["status"], json!("success"));
    let first_data = first["data"].clone();
    let merged = fx.data("yeban_merge_proposal", json!({ "proposalId": proposal_id }));
    assert_eq!(merged["merged"], json!(true), "{merged}");
    let after_merge = fx.audition(&proposal_id, json!({ "idempotencyKey": "aud-key-2" }));
    assert_eq!(
        after_merge["replayed"],
        json!(true),
        "post-merge replay must hit cache, status={}",
        after_merge["status"]
    );
    assert_eq!(
        after_merge.pointer("/response/result/data"),
        Some(&first_data)
    );
}

#[test]
fn identical_to_main_compares_rendered_bytes_not_structure() {
    let mut fx = Fixture::new("identical");

    // 1) setTrackColor: metadata only, rendered bytes identical to mainline.
    let color_id = fx.propose_ops(json!([
        { "kind": "setTrackColor", "trackId": fx.track_id, "color": "#2C3A63" }
    ]));
    let audition = fx.audition(&color_id, json!({}));
    assert_eq!(audition["status"], json!("success"));
    let data = &audition["data"];
    assert_eq!(
        data["identicalToMain"],
        json!(true),
        "color-only proposal must report identicalToMain, got {}",
        data["identicalToMain"]
    );
    assert_eq!(
        data["mainlineSha256"], data["sha256"],
        "identicalToMain={} sha={} mainlineSha={}",
        data["identicalToMain"], data["sha256"], data["mainlineSha256"]
    );
    assert!(
        data["noDifferenceReason"].is_string(),
        "no-difference reason must be disclosed"
    );
    let _ = fx.data(
        "yeban_reject_proposal",
        json!({ "proposalId": color_id, "reason": "done" }),
    );

    // 2) freeze: baked bypass renders the same bytes as the live track.
    let freeze = fx.data("yeban_freeze_track", json!({ "trackId": fx.track_id }));
    let freeze_id = freeze["proposal"]["proposalId"]
        .as_str()
        .unwrap_or_else(|| panic!("freeze proposalId missing: {freeze}"))
        .to_owned();
    let audition = fx.audition(&freeze_id, json!({}));
    assert_eq!(audition["status"], json!("success"));
    let data = &audition["data"];
    assert_eq!(
        data["identicalToMain"],
        json!(true),
        "freeze proposal must report identicalToMain, got {}",
        data["identicalToMain"]
    );
    assert_eq!(
        data["mainlineSha256"], data["sha256"],
        "identicalToMain={} sha={} mainlineSha={}",
        data["identicalToMain"], data["sha256"], data["mainlineSha256"]
    );
    let _ = fx.data(
        "yeban_reject_proposal",
        json!({ "proposalId": freeze_id, "reason": "done" }),
    );

    // 3) transpose +12 on a muted track: no audible difference.
    let _ = fx.data(
        "yeban_edit_notes",
        json!({
            "trackId": fx.track_id,
            "clipId": fx.clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "setTrackMute", "trackId": fx.track_id, "value": true }],
        }),
    );
    let transpose_id = fx.propose_ops(json!([
        { "kind": "transposeClip", "deltaPitch": 12 }
    ]));
    let audition = fx.audition(&transpose_id, json!({}));
    assert_eq!(audition["status"], json!("success"));
    let data = &audition["data"];
    assert_eq!(
        data["identicalToMain"],
        json!(true),
        "muted-track transpose must report identicalToMain, got {}",
        data["identicalToMain"]
    );
    assert_eq!(
        data["mainlineSha256"], data["sha256"],
        "identicalToMain={} sha={} mainlineSha={}",
        data["identicalToMain"], data["sha256"], data["mainlineSha256"]
    );
    let _ = fx.data(
        "yeban_reject_proposal",
        json!({ "proposalId": transpose_id, "reason": "done" }),
    );

    // Control: an audible change on an unmuted track must report false.
    let _ = fx.data(
        "yeban_edit_notes",
        json!({
            "trackId": fx.track_id,
            "clipId": fx.clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "setTrackMute", "trackId": fx.track_id, "value": false }],
        }),
    );
    let audible_id = fx.propose_ops(json!([
        { "kind": "transposeClip", "deltaPitch": 12 }
    ]));
    let audition = fx.audition(&audible_id, json!({}));
    assert_eq!(audition["status"], json!("success"));
    let data = &audition["data"];
    assert_eq!(
        data["identicalToMain"],
        json!(false),
        "audible transpose must report identicalToMain=false, got {}",
        data["identicalToMain"]
    );
    assert_ne!(
        data["mainlineSha256"], data["sha256"],
        "identicalToMain={} sha={} mainlineSha={}",
        data["identicalToMain"], data["sha256"], data["mainlineSha256"]
    );
    assert!(data.get("noDifferenceReason").is_none());
}
