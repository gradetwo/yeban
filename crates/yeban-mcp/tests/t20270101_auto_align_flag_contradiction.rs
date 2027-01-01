//! Regression tests (T-FIX-2021137, ISS-MYC7AWG9-FEE558):
//! `yeban_auto_align_tracks` must loudly reject contradictory flags
//! instead of silently dropping them. `apply: false` (measure only)
//! combined with `autoMerge: true` (merge immediately) used to return
//! a plain measure-only success with no warnings, and a
//! `mergeCommitMessage` without `autoMerge` was likewise discarded
//! whenever no proposal was built. Both now reject, matching the
//! existing `mergeCommitMessageRequiresAutoMerge` guard on the shared
//! proposal path; normal apply and autoMerge paths keep working.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};
use yeban_mcp::domain::phase_align_auto::{
    MeasurementConfidence, PhaseDelayMeasurement, StubPhaseAlignAutoProvider,
};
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

/// Find `key` anywhere in a nested JSON value (fault payloads nest).
fn find_key<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => map
            .get(key)
            .or_else(|| map.values().find_map(|child| find_key(child, key))),
        Value::Array(items) => items.iter().find_map(|child| find_key(child, key)),
        _ => None,
    }
}

fn assert_rejected(value: &Value, reason: &str, field: &str) {
    assert_ne!(value["status"], json!("success"), "must reject: {value}");
    assert_eq!(
        find_key(value, "reason"),
        Some(&json!(reason)),
        "reason must name the contradiction: {value}"
    );
    assert_eq!(
        find_key(value, "field"),
        Some(&json!(field)),
        "field must name the dropped parameter: {value}"
    );
}

struct Fixture {
    domain: Domain,
    dir: PathBuf,
    reference_id: String,
    target_id: String,
}

fn fixture(tag: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!(
        "yeban-2021137-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    // Fixed 100-sample lag at high correlation: apply paths have a real
    // compensation op to propose and merge.
    domain.set_phase_align_auto_provider(Arc::new(StubPhaseAlignAutoProvider::new(
        PhaseDelayMeasurement {
            lag_samples: 100.0,
            lag_samples_rounded: 100,
            correlation: 0.95,
            polarity_inverted: false,
            confidence: MeasurementConfidence::High,
            window_start_frame: 0,
            window_frames: 0,
            sample_rate_hz: 48_000,
        },
    )));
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
        .expect("master")
        .to_owned();
    let mut track_ids: Vec<String> = query["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    track_ids.sort();
    Fixture {
        domain,
        dir,
        reference_id: track_ids[0].clone(),
        target_id: track_ids[1].clone(),
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn auto_align_contradictory_flags_reject_loudly() {
    let mut fx = fixture("flags");
    let base = json!({
        "referenceTrackId": fx.reference_id,
        "targetTrackId": fx.target_id,
    });
    let with = |extra: Value| {
        let mut args = base.clone();
        args.as_object_mut()
            .expect("object")
            .extend(extra.as_object().expect("object").clone());
        args
    };

    // Control: measure only succeeds and reports the lag unapplied.
    let data = run_tool(
        &mut fx.domain,
        "yeban_auto_align_tracks",
        with(json!({ "apply": false })),
    );
    assert_eq!(data["applied"], json!(false), "{data}");
    assert_eq!(data["lagSamples"], json!(100), "{data}");

    // Contradiction: measure only plus merge immediately must reject
    // naming autoMerge, and must not write history.
    let before = fx.domain.commit_count();
    let value = run_result(
        &mut fx.domain,
        "yeban_auto_align_tracks",
        with(json!({ "apply": false, "autoMerge": true })),
    );
    assert_rejected(&value, "autoMergeRequiresApply", "autoMerge");
    assert_eq!(fx.domain.commit_count(), before);

    // mergeCommitMessage without autoMerge must reject with the same
    // reason the shared proposal path already uses, in both the
    // measure-only and the apply form.
    for extra in [
        json!({ "apply": false, "mergeCommitMessage": "align" }),
        json!({ "apply": true, "mergeCommitMessage": "align" }),
    ] {
        let value = run_result(&mut fx.domain, "yeban_auto_align_tracks", with(extra));
        assert_rejected(
            &value,
            "mergeCommitMessageRequiresAutoMerge",
            "mergeCommitMessage",
        );
        assert_eq!(fx.domain.commit_count(), before);
    }

    // Normal path: apply with autoMerge and a merge message merges in
    // the same call and reports the compensation as applied.
    let data = run_tool(
        &mut fx.domain,
        "yeban_auto_align_tracks",
        with(json!({
            "apply": true,
            "autoMerge": true,
            "mergeCommitMessage": "align tracks",
        })),
    );
    assert_eq!(data["applied"], json!(true), "{data}");
    assert!(
        fx.domain.commit_count() > before,
        "autoMerge must land the compensation on main"
    );
}
