//! T-FIX-2021195 (ISS-MYC9CIX1-E9D758): same-value `setClipGain` is a loud
//! no-op through the shared same-value path: no history commit, no
//! proposal, no phantom undo step (undo then only undoes the prior real
//! edit and redo replays it normally instead of CONFLICT rolledBack).

use std::collections::BTreeMap;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::{
    AssetHash, AssetMetadata, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, MediaKind,
    RoutingGraph, TrackKind,
};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({"name": name, "arguments": args}))).expect("ToolCall")
}

fn run(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = domain::execute(domain, &call(name, args)).expect("execute tool");
    assert_eq!(value["status"], "success", "{name}: {value}");
    value["data"].clone()
}

fn id(value: usize) -> EntityId {
    format!("{value:026}").parse().expect("ulid fixture")
}

fn gain_of(domain: &Domain, clip_id: EntityId) -> f32 {
    let project = domain.active_project().expect("active project");
    let ClipContent::Audio { gain_db, .. } = &project.clip_pool[&clip_id].content else {
        panic!("expected audio clip");
    };
    *gain_db
}

fn fixture() -> (Domain, EntityId, EntityId) {
    let mut project = yeban_model::samples::demo_project();
    let master = project.master_bus_track_id;
    let mut track = project
        .tracks
        .values()
        .find(|track| track.kind == TrackKind::Audio && track.id != master)
        .expect("demo audio track")
        .clone();
    project.tracks.retain(|track_id, _| *track_id == master);
    project.routing_graph = RoutingGraph {
        nodes: vec![master],
        edges: Default::default(),
    };
    project.clip_pool.clear();
    project.assets.clear();

    let asset_bytes = vec![0x5Au8; 4096];
    let asset = AssetHash::of_bytes(&asset_bytes);
    project.assets.insert(
        asset.clone(),
        AssetMetadata {
            hash: asset.clone(),
            original_path: "fixture.wav".into(),
            byte_len: asset_bytes.len() as u64,
            media_kind: MediaKind::Audio,
            license: "CC0-1.0".into(),
            frames: Some(4800),
            sample_rate: Some(48_000),
        },
    );
    track.id = id(300);
    track.clips.clear();
    track.devices.clear();
    track.automation_lanes.clear();
    let clips = [id(10_000), id(10_001)];
    for (index, clip_id) in clips.iter().enumerate() {
        project.clip_pool.insert(
            *clip_id,
            ClipPoolEntry {
                id: *clip_id,
                name: format!("Clip {index}"),
                content: ClipContent::Audio {
                    asset: asset.clone(),
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                    reverse: false,
                    pan: 0.0,
                    send_db: -60.0,
                },
            },
        );
        track.clips.insert(
            id(20_000 + index),
            ClipPlacement {
                id: id(20_000 + index),
                clip_id: *clip_id,
                start_tick: index as u64 * 480,
                duration_ticks: 480,
                ..ClipPlacement::default()
            },
        );
    }
    project.tracks.insert(track.id, track);

    let mut domain = Domain::new();
    let path = std::env::temp_dir().join(format!(
        "t20270101-clip-gain-noop-{}.yeban",
        std::process::id()
    ));
    domain
        .open_in_memory_with_assets(path, project, false, BTreeMap::from([(asset, asset_bytes)]))
        .expect("open in-memory fixture");
    (domain, clips[0], clips[1])
}

fn set_gain(domain: &mut Domain, clip_id: EntityId, gain_db: f64, auto_merge: bool) -> Value {
    run(
        domain,
        "yeban_edit_notes",
        json!({
            "ops": [{ "kind": "setClipGain", "clipId": clip_id.to_canonical_string(), "gainDb": gain_db }],
            "autoMerge": auto_merge
        }),
    )
}

#[test]
fn same_value_set_clip_gain_is_loud_noop_and_undo_redo_stay_real() {
    let (mut domain, clip, other) = fixture();

    // Same value as the seeded 0.0 dB: loud no-op, no proposal either.
    let commits = domain.commit_count();
    let same = set_gain(&mut domain, clip, 0.0, true);
    assert_eq!(same["applied"], false, "{same}");
    assert_eq!(same["unchanged"], true, "{same}");
    assert_eq!(same["proposalCreated"], false, "{same}");
    assert_eq!(same["noOpCount"], 1, "{same}");
    assert_eq!(same["warnings"][0]["code"], "noOp", "{same}");
    assert_eq!(domain.commit_count(), commits);
    let same_proposal = set_gain(&mut domain, clip, 0.0, false);
    assert_eq!(same_proposal["applied"], false, "{same_proposal}");
    assert_eq!(same_proposal["proposalCreated"], false, "{same_proposal}");
    assert_eq!(domain.commit_count(), commits);

    // Real edit lands, then rewriting the same value is a no-op again.
    let changed = set_gain(&mut domain, clip, -6.0, true);
    assert_ne!(changed["applied"], false, "{changed}");
    assert_eq!(gain_of(&domain, clip), -6.0);
    let commits = domain.commit_count();
    let rewritten = set_gain(&mut domain, clip, -6.0, true);
    assert_eq!(rewritten["applied"], false, "{rewritten}");
    assert_eq!(rewritten["noOpCount"], 1, "{rewritten}");
    assert_eq!(domain.commit_count(), commits);

    // Undo must undo the real -6 dB edit (not a phantom same-value step),
    // and redo must replay it instead of CONFLICT rolledBack.
    let _ = run(&mut domain, "yeban_undo", json!({ "steps": 1 }));
    assert_eq!(gain_of(&domain, clip), 0.0, "undo skipped the real edit");
    let _ = run(&mut domain, "yeban_redo", json!({ "steps": 1 }));
    assert_eq!(gain_of(&domain, clip), -6.0, "redo did not replay");

    // Mixed batch: same-value op filtered loudly, changed op applies.
    let mixed = run(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [
                { "kind": "setClipGain", "clipId": clip.to_canonical_string(), "gainDb": -6.0 },
                { "kind": "setClipGain", "clipId": other.to_canonical_string(), "gainDb": 3.0 }
            ],
            "autoMerge": true
        }),
    );
    assert_ne!(mixed["applied"], false, "{mixed}");
    let text = mixed.to_string();
    assert!(
        text.contains("\"noOp\"") && text.contains("\"count\":1"),
        "mixed batch must loudly report 1 filtered no-op: {mixed}"
    );
    assert_eq!(gain_of(&domain, other), 3.0);
}
