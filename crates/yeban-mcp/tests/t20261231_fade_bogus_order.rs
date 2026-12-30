//! T-FIX-2020679 regression (ISS-MYA8IRL7-C31220): a multi-select
//! `setClipPlacementFade` batch `[valid MIDI placement, bogus id]` used to
//! report only the MIDI-fade error and never name the bogus id, while the
//! reversed order named the missing placement. Validation must name every
//! nonexistent placement regardless of order, atomically, like the
//! mute/solo multi-select forms.

use std::path::PathBuf;
use std::str::FromStr;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::EntityId;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args }))).expect("ToolCall")
}

fn try_run(domain: &mut Domain, name: &str, args: Value) -> Result<Value, String> {
    let plan = domain::plan(domain, &call(name, args)).map_err(|fault| format!("{fault:?}"))?;
    let response = domain::apply(domain, plan).map_err(|fault| format!("{fault:?}"))?;
    Ok(response.to_value()["data"].clone())
}

fn run(domain: &mut Domain, name: &str, args: Value) -> Value {
    try_run(domain, name, args).unwrap_or_else(|fault| panic!("{name} failed: {fault}"))
}

fn bogus(n: usize) -> String {
    format!("{n:026}")
        .parse::<EntityId>()
        .expect("bogus ulid")
        .to_canonical_string()
}

struct Fixture {
    domain: Domain,
    track_id: String,
    placement_id: String,
}

fn fixture(tag: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!(
        "yeban-fade-bogus-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let path: PathBuf = dir.join("fixture.yeban");
    let mut domain = Domain::new();
    run(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "seed": { "trackCount": 3, "notes": [] }
        }),
    );
    let query = run(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["project"]["master_bus_track_id"]
        .as_str()
        .expect("master id")
        .to_owned();
    let track_id = query["project"]["tracks"]
        .as_object()
        .expect("tracks map")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("seed track")
        .clone();
    let created = run(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "MidiSeed",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": 60, "startTick": 0, "durationTicks": 120, "velocity": 96 } }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 480 }
        }),
    );
    let placement_id = created["placement"]["placementId"]
        .as_str()
        .expect("placement id")
        .to_owned();
    Fixture {
        domain,
        track_id,
        placement_id,
    }
}

fn fade_batch(fx: &mut Fixture, placement_ids: Vec<String>) -> String {
    try_run(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "trackId": fx.track_id,
            "autoMerge": true,
            "ops": [{
                "kind": "setClipPlacementFade",
                "trackId": fx.track_id,
                "placementIds": placement_ids,
                "fadeInTicks": 10,
                "fadeOutTicks": 10
            }]
        }),
    )
    .expect_err("fade batch must be rejected")
}

#[test]
fn midi_first_still_names_bogus_placement() {
    let mut fx = fixture("midi-first");
    let pid = fx.placement_id.clone();
    let error = fade_batch(&mut fx, vec![pid, bogus(901)]);
    assert!(error.contains(&bogus(901)), "bogus id named: {error}");
    assert!(
        error.contains("clipPlacementNotFound"),
        "missing placement reason: {error}"
    );
    assert!(
        error.contains("placementFieldNotApplicable"),
        "MIDI fade reason also reported: {error}"
    );
}

#[test]
fn bogus_first_names_bogus_and_midi() {
    let mut fx = fixture("bogus-first");
    let pid = fx.placement_id.clone();
    let error = fade_batch(&mut fx, vec![bogus(902), pid]);
    assert!(error.contains(&bogus(902)), "bogus id named: {error}");
    assert!(
        error.contains("clipPlacementNotFound"),
        "missing placement reason: {error}"
    );
    assert!(
        error.contains("placementFieldNotApplicable"),
        "MIDI fade reason also reported: {error}"
    );
}

#[test]
fn midi_plus_two_bogus_names_both() {
    let mut fx = fixture("two-bogus");
    let pid = fx.placement_id.clone();
    let error = fade_batch(&mut fx, vec![pid, bogus(903), bogus(904)]);
    assert!(error.contains(&bogus(903)), "first bogus named: {error}");
    assert!(error.contains(&bogus(904)), "second bogus named: {error}");
}

#[test]
fn separate_ops_form_also_names_bogus() {
    let mut fx = fixture("separate-ops");
    let error = try_run(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "trackId": fx.track_id,
            "autoMerge": true,
            "ops": [
                {
                    "kind": "setClipPlacementFade",
                    "trackId": fx.track_id,
                    "placementId": fx.placement_id,
                    "fadeInTicks": 10
                },
                {
                    "kind": "setClipPlacementFade",
                    "trackId": fx.track_id,
                    "placementId": bogus(905),
                    "fadeInTicks": 10
                }
            ]
        }),
    )
    .expect_err("fade ops must be rejected");
    assert!(error.contains(&bogus(905)), "bogus id named: {error}");
    assert!(
        error.contains("clipPlacementNotFound"),
        "missing placement reason: {error}"
    );
}

#[test]
fn single_midi_and_single_bogus_controls() {
    let mut fx = fixture("controls");
    let pid = fx.placement_id.clone();
    let midi_error = fade_batch(&mut fx, vec![pid]);
    assert!(
        midi_error.contains("placementFieldNotApplicable"),
        "single MIDI fade rejected as before: {midi_error}"
    );
    let bogus_error = fade_batch(&mut fx, vec![bogus(906)]);
    assert!(
        bogus_error.contains(&bogus(906)),
        "bogus named: {bogus_error}"
    );
    assert!(
        bogus_error.contains("clipPlacementNotFound"),
        "missing placement reason: {bogus_error}"
    );
}

#[test]
fn mute_batch_control_names_bogus_and_stays_atomic() {
    let mut fx = fixture("mute-control");
    let error = try_run(
        &mut fx.domain,
        "yeban_edit_notes",
        json!({
            "trackId": fx.track_id,
            "autoMerge": true,
            "ops": [{
                "kind": "setClipPlacementMuted",
                "trackId": fx.track_id,
                "placementIds": [fx.placement_id.clone(), bogus(907)],
                "muted": true
            }]
        }),
    )
    .expect_err("mute batch with bogus id must be rejected");
    assert!(error.contains(&bogus(907)), "bogus id named: {error}");
    let track = EntityId::from_str(&fx.track_id).expect("track id");
    let placement = EntityId::from_str(&fx.placement_id).expect("placement id");
    let muted = fx.domain.active_project().expect("active").tracks[&track].clips[&placement].muted;
    assert!(!muted, "atomic reject leaves placement unmuted");
}
