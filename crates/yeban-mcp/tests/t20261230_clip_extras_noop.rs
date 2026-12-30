//! T-FIX-2020380: same-value setClipAudioExtras batches are loud no-ops and do not
//! create revisions/commits or invalidate the UI asset pool.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::{
    AssetHash, AssetMetadata, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, MediaKind,
    RoutingGraph, TrackKind, YebanProjectV1,
};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({"name": name, "arguments": args}))).expect("ToolCall")
}

fn run(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args))
        .unwrap_or_else(|error| panic!("{name} plan: {error:?}"));
    let response =
        domain::apply(domain, plan).unwrap_or_else(|error| panic!("{name} apply: {error:?}"));
    let value = response.to_value();
    assert_eq!(value["status"], "success", "{name}: {value}");
    value["data"].clone()
}

fn id(value: usize) -> EntityId {
    format!("{value:026}").parse().expect("ulid fixture")
}

/// Build 82 audio clips across 8 audio tracks sharing one asset (issue fixture scale).
fn seeded_project() -> (YebanProjectV1, BTreeMap<AssetHash, Vec<u8>>) {
    let mut project = yeban_model::samples::demo_project();
    let master = project.master_bus_track_id;
    let template_track = project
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

    let asset_bytes = vec![0x5Au8; 2 * 1024 * 1024];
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

    let mut track_ids = Vec::with_capacity(8);
    for index in 0..8usize {
        let mut track = template_track.clone();
        track.id = id(300 + index);
        track.name = format!("Audio {index}");
        track.clips.clear();
        track.devices.clear();
        track.automation_lanes.clear();
        project.tracks.insert(track.id, track.clone());
        track_ids.push(track.id);
    }

    for index in 0..82usize {
        let clip_id = id(10_000 + index);
        let placement_id = id(20_000 + index);
        let track_id = track_ids[index % track_ids.len()];
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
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
        project.tracks.get_mut(&track_id).unwrap().clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: (index / track_ids.len()) as u64 * 480,
                duration_ticks: 480,
                ..ClipPlacement::default()
            },
        );
    }
    let assets = BTreeMap::from([(asset, asset_bytes)]);
    (project, assets)
}

fn same_value_ops() -> Vec<Value> {
    (0..82usize)
        .map(|index| {
            json!({
                "kind": "setClipAudioExtras",
                "clipId": id(10_000 + index).to_canonical_string(),
                "stretchRatio": 1.0,
                "pitchShiftCents": 0.0,
                "pan": 0.0,
                "sendDb": -60.0,
                "reverse": false
            })
        })
        .collect()
}

fn changed_ops() -> Vec<Value> {
    let pitches = [0.0, 25.0, 50.0, 75.0, 100.0];
    (0..82usize)
        .map(|index| {
            json!({
                "kind": "setClipAudioExtras",
                "clipId": id(10_000 + index).to_canonical_string(),
                "stretchRatio": 1.02 + 0.18 * (index % 5) as f64 / 4.0,
                "pitchShiftCents": pitches[index % pitches.len()]
            })
        })
        .collect()
}

#[test]
fn same_value_extras_batch_is_loud_noop_and_changed_batch_applies() {
    let (project, assets) = seeded_project();
    let mut domain = Domain::new();
    let path = std::env::temp_dir().join(format!(
        "t20261230-clip-extras-noop-{}.yeban",
        std::process::id()
    ));
    domain
        .open_in_memory_with_assets(path, project, false, assets)
        .expect("open in-memory fixture");

    let revision_before = domain.state_revision();
    let commits_before = domain.commit_count();
    let generation_before = domain.asset_generation();

    let same = run(
        &mut domain,
        "yeban_edit_notes",
        json!({"ops": same_value_ops(), "autoMerge": true}),
    );
    assert_eq!(
        same["applied"], false,
        "same-value batch must not apply: {same}"
    );
    assert_eq!(
        same["unchanged"], true,
        "same-value batch must be unchanged: {same}"
    );
    assert_eq!(
        same["opCount"], 0,
        "same-value batch must compile zero ops: {same}"
    );
    assert_eq!(same["noOpCount"], 82, "no-op count must be loud: {same}");
    assert_eq!(same["warnings"][0]["code"], "noOp", "{same}");
    assert_eq!(same["warnings"][0]["count"], 82, "{same}");
    assert_eq!(domain.state_revision(), revision_before);
    assert_eq!(domain.commit_count(), commits_before);
    assert_eq!(domain.asset_generation(), generation_before);

    for _ in 0..10 {
        let rewritten = run(
            &mut domain,
            "yeban_edit_notes",
            json!({"ops": same_value_ops(), "autoMerge": true}),
        );
        assert_eq!(rewritten["applied"], false);
        assert_eq!(rewritten["noOpCount"], 82);
    }
    assert_eq!(domain.state_revision(), revision_before);
    assert_eq!(domain.commit_count(), commits_before);
    assert_eq!(domain.asset_generation(), generation_before);

    let changed = run(
        &mut domain,
        "yeban_edit_notes",
        json!({"ops": changed_ops(), "autoMerge": true}),
    );
    assert!(
        changed["applied"].as_bool() != Some(false),
        "changed batch must apply: {changed}"
    );
    assert!(domain.state_revision() > revision_before);
    assert!(domain.commit_count() > commits_before);
    assert_eq!(
        domain.asset_generation(),
        generation_before,
        "clip transform edits must not force an asset-pool resync"
    );
    let revision_after_change = domain.state_revision();
    let commits_after_change = domain.commit_count();
    let project = domain.active_project().expect("active project");
    for index in 0..82usize {
        let entry = project.clip_pool.get(&id(10_000 + index)).expect("clip");
        let ClipContent::Audio {
            stretch_ratio,
            pitch_shift_cents,
            ..
        } = &entry.content
        else {
            panic!("expected audio clip");
        };
        let expected_stretch = 1.02 + 0.18 * (index % 5) as f32 / 4.0;
        assert!((*stretch_ratio - expected_stretch).abs() < 1e-5);
        assert_eq!(
            *pitch_shift_cents,
            [0.0, 25.0, 50.0, 75.0, 100.0][index % 5]
        );
    }

    // Repeating the exact changed batch is now a loud 82-op no-op.
    let repeat = run(
        &mut domain,
        "yeban_edit_notes",
        json!({"ops": changed_ops(), "autoMerge": true}),
    );
    assert_eq!(repeat["applied"], false, "{repeat}");
    assert_eq!(repeat["unchanged"], true, "{repeat}");
    assert_eq!(repeat["noOpCount"], 82, "{repeat}");
    assert_eq!(domain.state_revision(), revision_after_change);
    assert_eq!(domain.commit_count(), commits_after_change);

    // Mixed batch: 80 same-value ops filtered loudly + 2 changed ops applied.
    let mut full_mixed = changed_ops();
    full_mixed[0]["stretchRatio"] = json!(1.2);
    full_mixed[1]["pitchShiftCents"] = json!(125.0);
    let result = run(
        &mut domain,
        "yeban_edit_notes",
        json!({"ops": full_mixed, "autoMerge": true}),
    );
    let text = result.to_string();
    assert!(
        text.contains("\"noOp\"") && text.contains("\"count\":80"),
        "mixed batch must loudly report 80 filtered no-ops: {result}"
    );
    assert!(domain.state_revision() > revision_after_change);
    assert_eq!(domain.asset_generation(), generation_before);

    // Partially same Batch: only pan changes; same transform sub-op is dropped
    // without misreporting the whole user op as a no-op.
    let partial = run(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "ops": [{
                "kind": "setClipAudioExtras",
                "clipId": id(10_000).to_canonical_string(),
                "stretchRatio": 1.2,
                "pitchShiftCents": 0.0,
                "pan": 0.25
            }],
            "autoMerge": true
        }),
    );
    assert!(
        !partial.to_string().contains("\"noOp\""),
        "partial same-value sub-op filtering must not report the applied op as no-op: {partial}"
    );
    let project = domain.active_project().expect("active project");
    let ClipContent::Audio { pan, .. } = &project.clip_pool[&id(10_000)].content else {
        panic!("expected audio clip");
    };
    assert!((*pan - 0.25).abs() < 1e-6, "pan change must apply: {pan}");

    let generation_before_put = domain.asset_generation();
    domain.put_asset(vec![7, 8, 9]).expect("put asset");
    assert!(
        domain.asset_generation() > generation_before_put,
        "real asset-pool byte change must advance asset_generation"
    );
}
