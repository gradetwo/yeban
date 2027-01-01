//! ISS-MYC9CIX1-E9D758 / ISS-MYBOIT3Q-1CA133: absolute-write ops
//! (`setClipGain`, `setClipName`, `setTrackName`, `setTrackMute`,
//! `setClipPlacementMuted`, ...) rewritten with the same value are loud
//! no-ops through the shared same-value path: no empty undo step, no
//! history commits, no proposals, no dirty flip. Real changes still
//! commit and one undo reaches the real change.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::{
    AssetHash, AssetMetadata, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, MediaKind,
    RoutingGraph, TrackKind,
};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args }))).expect("ToolCall")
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

const TRACK_ID: usize = 300;
const CLIP_ID: usize = 10_000;
const PLACEMENT_ID: usize = 20_000;

struct Fixture {
    domain: Domain,
    track: String,
    clip: String,
    placement: String,
}

fn fixture() -> Fixture {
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

    let track_id = id(TRACK_ID);
    let mut track = template_track;
    track.id = track_id;
    track.name = "Audio 0".into();
    track.clips.clear();
    track.devices.clear();
    track.automation_lanes.clear();
    project.tracks.insert(track_id, track);

    let clip_id = id(CLIP_ID);
    project.clip_pool.insert(
        clip_id,
        ClipPoolEntry {
            id: clip_id,
            name: "Clip 0".into(),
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
    let placement_id = id(PLACEMENT_ID);
    project.tracks.get_mut(&track_id).unwrap().clips.insert(
        placement_id,
        ClipPlacement {
            id: placement_id,
            clip_id,
            start_tick: 0,
            duration_ticks: 480,
            ..ClipPlacement::default()
        },
    );

    let assets = BTreeMap::from([(asset, asset_bytes)]);
    let mut domain = Domain::new();
    let path = std::env::temp_dir().join(format!(
        "t20270101-absolute-write-noop-{}.yeban",
        std::process::id()
    ));
    domain
        .open_in_memory_with_assets(path, project, false, assets)
        .expect("open in-memory fixture");
    Fixture {
        domain,
        track: track_id.to_canonical_string(),
        clip: clip_id.to_canonical_string(),
        placement: placement_id.to_canonical_string(),
    }
}

impl Fixture {
    fn edit(&mut self, auto_merge: bool, ops: Value) -> Value {
        run(
            &mut self.domain,
            "yeban_edit_notes",
            json!({ "trackId": self.track, "autoMerge": auto_merge, "ops": ops }),
        )
    }

    fn assert_noop(&mut self, auto_merge: bool, ops: Value, label: &str) {
        let commits = self.domain.commit_count();
        let proposals = self.domain.proposal_count();
        let dirty = self.domain.is_dirty();
        let revision = self.domain.state_revision();
        let data = self.edit(auto_merge, ops);
        assert_eq!(data["applied"], json!(false), "{label}: {data}");
        assert_eq!(data["unchanged"], json!(true), "{label}: {data}");
        assert_eq!(data["projectUnchanged"], json!(true), "{label}: {data}");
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
        assert_eq!(
            self.domain.state_revision(),
            revision,
            "{label} bumped revision"
        );
    }
}

#[test]
fn absolute_write_same_value_ops_are_noops_and_real_changes_undo_cleanly() {
    let mut fx = fixture();
    let track = fx.track.clone();
    let clip = fx.clip.clone();
    let placement = fx.placement.clone();

    for auto_merge in [true, false] {
        let mode = if auto_merge { "merge" } else { "proposal" };
        fx.assert_noop(
            auto_merge,
            json!([{ "kind": "setClipGain", "clipId": clip, "gainDb": 0.0 }]),
            &format!("setClipGain {mode}"),
        );
        fx.assert_noop(
            auto_merge,
            json!([{ "kind": "setClipName", "clipId": clip, "name": "Clip 0" }]),
            &format!("setClipName {mode}"),
        );
        fx.assert_noop(
            auto_merge,
            json!([{ "kind": "setTrackName", "trackId": track, "name": "Audio 0" }]),
            &format!("setTrackName {mode}"),
        );
        fx.assert_noop(
            auto_merge,
            json!([{ "kind": "setTrackMute", "trackId": track, "value": false }]),
            &format!("setTrackMute {mode}"),
        );
        fx.assert_noop(
            auto_merge,
            json!([{ "kind": "setClipPlacementMuted", "trackId": track,
                     "placementId": placement, "muted": false }]),
            &format!("setClipPlacementMuted {mode}"),
        );
    }

    // Real change commits; repeating it does not add a phantom undo step.
    let commits = fx.domain.commit_count();
    let changed = fx.edit(
        true,
        json!([{ "kind": "setClipGain", "clipId": clip, "gainDb": -6 }]),
    );
    assert_eq!(changed["warnings"], json!([]), "{changed}");
    assert!(
        fx.domain.commit_count() > commits,
        "real change must commit"
    );
    let project = fx.domain.active_project().expect("active project");
    let ClipContent::Audio { gain_db, .. } = &project.clip_pool[&id(CLIP_ID)].content else {
        panic!("audio clip");
    };
    assert_eq!(*gain_db, -6.0);

    fx.assert_noop(
        true,
        json!([{ "kind": "setClipGain", "clipId": clip, "gainDb": -6 }]),
        "setClipGain same value after change",
    );

    let _ = run(&mut fx.domain, "yeban_undo", json!({ "steps": 1 }));
    let project = fx.domain.active_project().expect("active project");
    let ClipContent::Audio { gain_db, .. } = &project.clip_pool[&id(CLIP_ID)].content else {
        panic!("audio clip");
    };
    assert_eq!(
        *gain_db, 0.0,
        "one undo must reach the real change (no phantom empty step on top)"
    );
    let _ = run(&mut fx.domain, "yeban_redo", json!({ "steps": 1 }));
    let project = fx.domain.active_project().expect("active project");
    let ClipContent::Audio { gain_db, .. } = &project.clip_pool[&id(CLIP_ID)].content else {
        panic!("audio clip");
    };
    assert_eq!(*gain_db, -6.0, "redo must replay the real change");
}

#[test]
fn mixed_batch_skips_same_value_ops_and_lands_real_ones() {
    let mut fx = fixture();
    let commits = fx.domain.commit_count();
    let data = fx.edit(
        true,
        json!([
            { "kind": "setClipGain", "clipId": fx.clip, "gainDb": 0.0 },
            { "kind": "setTrackName", "trackId": fx.track, "name": "Lead" }
        ]),
    );
    assert!(
        data["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .any(|w| w["code"] == json!("noOp") && w["count"] == json!(1)),
        "mixed batch must disclose skipped same-value op: {data}"
    );
    assert!(fx.domain.commit_count() > commits, "real op must commit");
    assert_eq!(
        fx.domain.active_project().unwrap().tracks[&id(TRACK_ID)].name,
        "Lead"
    );
}
