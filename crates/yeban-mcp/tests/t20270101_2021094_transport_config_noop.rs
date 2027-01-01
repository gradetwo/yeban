//! T-FIX-2021094 (ISS-MYC0VJ4B-2DB3AD): same-value `setTransportConfig`
//! is a loud no-op through the shared same-value path: no history
//! commits, no proposal, no dirty flip, no phantom undo step, and the
//! dryRun preview agrees. Real changes, mixed batches and out-of-range
//! rejection still behave.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_result(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = run_result(domain, name, args);
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir() -> PathBuf {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "yeban-transport-config-noop-{}-{}-{seq}",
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
    track: String,
}

fn fixture() -> Fixture {
    let dir = scratch_dir();
    let path = dir.join("transport-config-noop.yeban");
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 2 } }),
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
    let mut tracks: Vec<String> = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    tracks.sort();
    assert_eq!(tracks.len(), 2, "seeded tracks: {query}");
    Fixture {
        domain,
        dir,
        track: tracks.remove(0),
    }
}

impl Fixture {
    fn edit(&mut self, auto_merge: bool, ops: Value) -> Value {
        run_tool(
            &mut self.domain,
            "yeban_edit_notes",
            json!({ "trackId": self.track, "autoMerge": auto_merge, "ops": ops }),
        )
    }

    fn transport(&mut self) -> Value {
        let query = run_tool(
            &mut self.domain,
            "yeban_query_project",
            json!({ "fields": ["transport"], "limit": 100 }),
        );
        query["project"]["transport"].clone()
    }

    fn assert_noop(&mut self, auto_merge: bool, ops: Value, label: &str) {
        let commits = self.domain.commit_count();
        let proposals = self.domain.proposal_count();
        let dirty = self.domain.is_dirty();
        let data = self.edit(auto_merge, ops);
        assert_eq!(data["applied"], json!(false), "{label}: {data}");
        assert_eq!(data["unchanged"], json!(true), "{label}: {data}");
        assert_eq!(data["projectUnchanged"], json!(true), "{label}: {data}");
        assert_eq!(data["created"], json!(false), "{label}: {data}");
        assert_eq!(data["proposalCreated"], json!(false), "{label}: {data}");
        assert_eq!(data["noOpCount"], json!(1), "{label}: {data}");
        assert_eq!(
            data["warnings"][0]["code"],
            json!("noOp"),
            "{label}: {data}"
        );
        assert!(data.get("proposalId").is_none(), "{label}: {data}");
        assert_eq!(self.domain.commit_count(), commits, "{label} grew history");
        assert_eq!(
            self.domain.proposal_count(),
            proposals,
            "{label} grew proposals"
        );
        assert_eq!(self.domain.is_dirty(), dirty, "{label} flipped dirty");
    }
}

fn config_a() -> Value {
    json!([{
        "kind": "setTransportConfig",
        "metronomeEnabled": true,
        "countInBars": 1,
        "launchQuantization": "Bar",
        "metronomeVolume": 50
    }])
}

#[test]
fn set_transport_config_same_value_repeat_is_noop() {
    let mut fx = fixture();
    let baseline = fx.transport();

    // Real change lands.
    let commits = fx.domain.commit_count();
    let first = fx.edit(true, config_a());
    assert_eq!(first["warnings"], json!([]), "{first}");
    assert!(
        fx.domain.commit_count() > commits,
        "real change must commit"
    );
    let applied = fx.transport();
    assert_eq!(applied["metronome_enabled"], json!(true), "{applied}");
    assert_eq!(applied["metronome_volume"], json!(50), "{applied}");
    assert_eq!(applied["count_in_bars"], json!(1), "{applied}");
    assert_eq!(applied["launch_quantization"], json!("Bar"), "{applied}");
    assert_ne!(applied, baseline, "config A must differ from baseline");

    // Exact same-value repeat: no-op in both modes, no phantom history.
    fx.assert_noop(true, config_a(), "same value autoMerge");
    fx.assert_noop(false, config_a(), "same value proposal mode");
    // Omitting metronomeVolume inherits the current 50, so this is the
    // same effective config and must also no-op.
    fx.assert_noop(
        true,
        json!([{
            "kind": "setTransportConfig",
            "metronomeEnabled": true,
            "countInBars": 1,
            "launchQuantization": "Bar"
        }]),
        "same value omitted volume",
    );
    assert_eq!(fx.transport(), applied);

    // dryRun preview agrees with reality: read-only, no commit growth,
    // no project change (dispatch derives wouldChangeState from this).
    let dry = domain::preview(
        &fx.domain,
        &call(
            "yeban_edit_notes",
            json!({
                "trackId": fx.track,
                "autoMerge": true,
                "dryRun": true,
                "ops": config_a()
            }),
        ),
    )
    .expect("dryRun preview must not error");
    assert_eq!(dry["readOnly"], json!(true), "{dry}");
    assert_eq!(dry["commitCountBefore"], dry["commitCountAfter"], "{dry}");
    assert_eq!(dry["projectChanges"], json!(false), "{dry}");
    assert_eq!(
        dry["projectDigestBefore"], dry["projectDigestAfter"],
        "{dry}"
    );

    // One undo reverts the real change (no phantom step on top).
    let _ = run_tool(&mut fx.domain, "yeban_undo", json!({ "steps": 1 }));
    assert_eq!(fx.transport(), baseline, "undo must reach the real change");
    let _ = run_tool(&mut fx.domain, "yeban_redo", json!({ "steps": 1 }));
    assert_eq!(fx.transport(), applied);

    // Mixed batch: same-value op skipped with disclosure, real op lands.
    let commits = fx.domain.commit_count();
    let mixed = fx.edit(
        true,
        json!([
            { "kind": "setTransportConfig", "metronomeEnabled": true, "countInBars": 1,
              "launchQuantization": "Bar", "metronomeVolume": 50 },
            { "kind": "setTrackName", "trackId": fx.track, "name": "Renamed" }
        ]),
    );
    assert!(
        mixed["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .any(|w| w["code"] == json!("noOp") && w["count"] == json!(1)),
        "mixed batch must disclose skipped no-op: {mixed}"
    );
    assert!(fx.domain.commit_count() > commits, "real op must commit");
    assert_eq!(fx.transport(), applied);

    // Out-of-range still fails loudly and changes nothing.
    let commits = fx.domain.commit_count();
    let rejected = run_result(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "trackId": fx.track,
            "autoMerge": true,
            "ops": [{
                "kind": "setTransportConfig",
                "metronomeEnabled": true,
                "countInBars": 3,
                "launchQuantization": "Bar",
                "metronomeVolume": 50
            }]
        }),
    );
    assert_ne!(rejected["status"], json!("success"), "{rejected}");
    assert_eq!(
        fx.domain.commit_count(),
        commits,
        "rejected op grew history"
    );
    assert_eq!(fx.transport(), applied);

    let _ = run_tool(&mut fx.domain, "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(&fx.dir);
}
