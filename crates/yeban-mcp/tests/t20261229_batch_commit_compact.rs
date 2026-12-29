//! T-FIX-2020351 regression (ISS-MY8M81GI-623245): batch `setClipGain` /
//! `setClipPlacementFade` commits must store shared/delta columns instead of
//! repeating every placement's full op JSON, and undo/redo `opKinds` must be
//! aggregated + loudly truncated instead of returning 7680 entries.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::{
    AssetHash, AssetMetadata, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, MediaKind,
    YebanProjectV1,
};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args))
        .unwrap_or_else(|error| panic!("{name} plan failed: {error:?}"));
    let resp = domain::apply(domain, plan)
        .unwrap_or_else(|error| panic!("{name} apply failed: {error:?}"));
    let value = resp.to_value();
    assert_eq!(value["status"].as_str(), Some("success"), "{name}: {value}");
    value["data"].clone()
}

fn id(n: usize) -> EntityId {
    format!("{n:026}").parse().expect("entity id")
}

fn scratch_path() -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let dir = std::env::temp_dir().join(format!(
        "yeban-batch-commit-compact-{}-{stamp}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir.join("fixture.yeban")
}

struct Fixture {
    domain: Domain,
    path: PathBuf,
    track_ids: Vec<EntityId>,
    clip_ids: Vec<EntityId>,
    placement_ids: Vec<EntityId>,
}

/// 512 audio clips / 512 placements across 8 tracks (64 per track), matching
/// the issue's pool surface without spending 512 history commits on setup.
fn fixture() -> Fixture {
    let path = scratch_path();
    let mut seed_domain = Domain::new();
    let _ = run_tool(
        &mut seed_domain,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "seed": { "trackCount": 8 }
        }),
    );
    let mut project: YebanProjectV1 = seed_domain.active_project().expect("seed project").clone();
    let _ = run_tool(
        &mut seed_domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    drop(seed_domain);

    let master = project.master_bus_track_id;
    let mut track_ids: Vec<EntityId> = project
        .tracks
        .keys()
        .copied()
        .filter(|track_id| *track_id != master)
        .collect();
    track_ids.sort_by_key(|track_id| project.tracks[track_id].name.clone());
    assert_eq!(track_ids.len(), 8);

    let asset = AssetHash::of_bytes(b"T-FIX-2020351 dummy audio asset");
    let asset_bytes = b"T-FIX-2020351 dummy audio asset".to_vec();
    project.clip_pool.clear();
    project.assets.clear();
    project.assets.insert(
        asset.clone(),
        AssetMetadata {
            hash: asset.clone(),
            original_path: "dummy.wav".to_owned(),
            byte_len: asset_bytes.len() as u64,
            media_kind: MediaKind::Audio,
            license: "CC0-1.0".to_owned(),
            frames: Some(4800),
            sample_rate: Some(48_000),
        },
    );
    let mut clip_ids = Vec::with_capacity(512);
    let mut placement_ids = Vec::with_capacity(512);
    for track_id in &track_ids {
        project
            .tracks
            .get_mut(track_id)
            .expect("track")
            .clips
            .clear();
    }
    for index in 0..512usize {
        let track_id = track_ids[index % 8];
        let clip_id = id(10_000 + index);
        let placement_id = id(20_000 + index);
        clip_ids.push(clip_id);
        placement_ids.push(placement_id);
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: format!("AudioClip{index}"),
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
        project
            .tracks
            .get_mut(&track_id)
            .expect("track")
            .clips
            .insert(
                placement_id,
                ClipPlacement {
                    id: placement_id,
                    clip_id,
                    start_tick: (index / 8) as u64 * 480,
                    duration_ticks: 480,
                    ..ClipPlacement::default()
                },
            );
    }

    let mut domain = Domain::new();
    domain
        .open_in_memory_with_assets(path.clone(), project, false, [(asset, asset_bytes)])
        .expect("open fixture");
    Fixture {
        domain,
        path,
        track_ids,
        clip_ids,
        placement_ids,
    }
}

fn saved_len(path: &PathBuf) -> u64 {
    std::fs::metadata(path).expect("saved metadata").len()
}

fn gain_ops(clip_ids: &[EntityId], step: usize) -> Vec<Value> {
    clip_ids
        .iter()
        .enumerate()
        .map(|(i, clip_id)| {
            json!({
                "kind": "setClipGain",
                "clipId": clip_id.to_canonical_string(),
                "gainDb": -1.0 - (step % 7) as f64 - (i % 5) as f64 * 0.25,
            })
        })
        .collect()
}

fn fade_ops(
    track_ids: &[EntityId],
    placement_ids: &[EntityId],
    start: usize,
    count: usize,
    step: usize,
) -> Vec<Value> {
    (start..start + count)
        .map(|i| {
            let fade_in = 20 + (step % 20) as u64 * 5;
            let fade_out = 20 + ((step + 3) % 20) as u64 * 5;
            json!({
                "kind": "setClipPlacementFade",
                "trackId": track_ids[i % 8].to_canonical_string(),
                "placementId": placement_ids[i].to_canonical_string(),
                "fadeInTicks": fade_in,
                "fadeOutTicks": fade_out,
            })
        })
        .collect()
}

fn avg_delta(deltas: &[i64]) -> f64 {
    deltas.iter().sum::<i64>() as f64 / deltas.len() as f64
}

fn median_duration(mut values: Vec<Duration>) -> Duration {
    values.sort();
    values[values.len() / 2]
}

#[test]
fn batch_gain_fade_commit_compaction_and_bounded_undo_response() {
    let mut fx = fixture();
    let initial_save = run_tool(
        &mut fx.domain,
        "yeban_save_project",
        json!({ "force": true }),
    );
    eprintln!("T-FIX-2020351 initial save receipt={initial_save}");
    let initial = saved_len(&fx.path);
    eprintln!("T-FIX-2020351 fixture save initial={initial} bytes");

    let mut gain_deltas = Vec::new();
    let mut gain_save_times = Vec::new();
    let mut previous = initial;
    for step in 0..10 {
        let ops = gain_ops(&fx.clip_ids, step);
        let data = run_tool(
            &mut fx.domain,
            "yeban_edit_notes",
            json!({
                "trackId": fx.track_ids[0].to_canonical_string(),
                "autoMerge": true,
                "ops": ops,
            }),
        );
        assert_eq!(
            data["opCount"]
                .as_u64()
                .or_else(|| data["proposal"]["opCount"].as_u64()),
            Some(512),
            "gain step {step}: {data}"
        );
        let started = Instant::now();
        let _ = run_tool(&mut fx.domain, "yeban_save_project", json!({}));
        gain_save_times.push(started.elapsed());
        let now = saved_len(&fx.path);
        gain_deltas.push(now as i64 - previous as i64);
        previous = now;
    }
    eprintln!(
        "T-FIX-2020351 gain batch512 x10 save={} deltas={gain_deltas:?} avg_delta={:.1} bytes save_median={:?}",
        previous,
        avg_delta(&gain_deltas),
        median_duration(gain_save_times)
    );
    assert!(
        avg_delta(&gain_deltas) <= 60_000.0,
        "gain batch commit bloat not fixed: deltas={gain_deltas:?}"
    );

    let mut fade_deltas = Vec::new();
    let mut fade_save_times = Vec::new();
    for step in 0..10 {
        let ops = fade_ops(&fx.track_ids, &fx.placement_ids, 0, 512, step);
        let _ = run_tool(
            &mut fx.domain,
            "yeban_edit_notes",
            json!({
                "trackId": fx.track_ids[0].to_canonical_string(),
                "autoMerge": true,
                "ops": ops,
            }),
        );
        let started = Instant::now();
        let _ = run_tool(&mut fx.domain, "yeban_save_project", json!({}));
        fade_save_times.push(started.elapsed());
        let now = saved_len(&fx.path);
        fade_deltas.push(now as i64 - previous as i64);
        previous = now;
    }
    eprintln!(
        "T-FIX-2020351 fade batch512 x10 save={} deltas={fade_deltas:?} avg_delta={:.1} bytes save_median={:?}",
        previous,
        avg_delta(&fade_deltas),
        median_duration(fade_save_times)
    );
    assert!(
        avg_delta(&fade_deltas) <= 60_000.0,
        "fade batch commit bloat not fixed: deltas={fade_deltas:?}"
    );

    // 60-step drag: 128 placements per step, alternating windows.
    let before_drag_fades: Vec<(Option<u64>, Option<u64>)> = fx
        .placement_ids
        .iter()
        .map(|placement_id| {
            let track = fx.domain.active_project().unwrap();
            let placement = track
                .tracks
                .values()
                .flat_map(|track| track.clips.values())
                .find(|placement| placement.id == *placement_id)
                .expect("placement");
            (placement.fade_in_ticks, placement.fade_out_ticks)
        })
        .collect();
    for step in 0..60 {
        let start = (step % 4) * 128;
        let ops = fade_ops(&fx.track_ids, &fx.placement_ids, start, 128, step);
        let _ = run_tool(
            &mut fx.domain,
            "yeban_edit_notes",
            json!({
                "trackId": fx.track_ids[0].to_canonical_string(),
                "autoMerge": true,
                "ops": ops,
            }),
        );
    }
    let started = Instant::now();
    let _ = run_tool(&mut fx.domain, "yeban_save_project", json!({}));
    let save_time = started.elapsed();
    let after_drag = saved_len(&fx.path);
    eprintln!(
        "T-FIX-2020351 60-step batch128 fade save={after_drag} bytes save_time={save_time:?}"
    );

    let undo_started = Instant::now();
    let undo = run_tool(&mut fx.domain, "yeban_undo", json!({ "steps": 60 }));
    let undo_time = undo_started.elapsed();
    let undo_chars = serde_json::to_string(&undo).expect("undo json").len();
    eprintln!(
        "T-FIX-2020351 undo steps={} total={} chars={undo_chars} elapsed={undo_time:?} keys={:?}",
        undo["steps"],
        undo["opKindsTotal"],
        undo.as_object()
            .map(|o| o.keys().cloned().collect::<Vec<_>>())
    );
    assert_eq!(undo["steps"], 60, "{undo}");
    assert_eq!(
        undo["opKindsTruncated"], true,
        "truncation must be loud: {undo}"
    );
    assert_eq!(undo["opKindsTotal"], 7680, "{undo}");
    assert_eq!(undo["opKinds"].as_array().unwrap().len(), 8, "{undo}");
    assert_eq!(undo["opKindCounts"]["SetClipPlacementFade"], 7680, "{undo}");
    assert!(
        undo_chars <= 8_000,
        "undo response must stay bounded, got {undo_chars} chars"
    );
    let restored: Vec<(Option<u64>, Option<u64>)> = fx
        .placement_ids
        .iter()
        .map(|placement_id| {
            let project = fx.domain.active_project().unwrap();
            let placement = project
                .tracks
                .values()
                .flat_map(|track| track.clips.values())
                .find(|placement| placement.id == *placement_id)
                .expect("placement");
            (placement.fade_in_ticks, placement.fade_out_ticks)
        })
        .collect();
    assert_eq!(
        restored, before_drag_fades,
        "undo must restore pre-drag fades"
    );

    let redo = run_tool(&mut fx.domain, "yeban_redo", json!({ "steps": 60 }));
    let redo_chars = serde_json::to_string(&redo).expect("redo json").len();
    eprintln!("T-FIX-2020351 redo chars={redo_chars}");
    assert_eq!(redo["opKindsTotal"], 7680, "{redo}");
    assert!(redo_chars <= 8_000, "redo response bounded: {redo_chars}");
    let redone_after_drag: Vec<(Option<u64>, Option<u64>)> = fx
        .placement_ids
        .iter()
        .map(|placement_id| {
            let project = fx.domain.active_project().unwrap();
            let placement = project
                .tracks
                .values()
                .flat_map(|track| track.clips.values())
                .find(|placement| placement.id == *placement_id)
                .expect("placement");
            (placement.fade_in_ticks, placement.fade_out_ticks)
        })
        .collect();
    // Each 128-placement window was last touched at step 56 + window (steps 0..60).
    let expected_last: Vec<(Option<u64>, Option<u64>)> = (0..512)
        .map(|i| {
            let step = 56 + i / 128;
            let fade_in = 20 + (step % 20) as u64 * 5;
            let fade_out = 20 + ((step + 3) % 20) as u64 * 5;
            (Some(fade_in), Some(fade_out))
        })
        .collect();
    assert_eq!(
        redone_after_drag, expected_last,
        "redo must restore post-drag fades"
    );

    // Reopen the compact history file in a fresh domain: final project state
    // must match, and undo must decode compact commits back to pre-drag fades.
    let _ = run_tool(
        &mut fx.domain,
        "yeban_save_project",
        json!({ "force": true }),
    );
    let mut reopened = Domain::new();
    let opened = run_tool(
        &mut reopened,
        "yeban_open_project",
        json!({ "path": fx.path.display().to_string() }),
    );
    eprintln!("T-FIX-2020351 reopened receipt={opened}");
    let reopened_gains: Vec<f32> = fx
        .clip_ids
        .iter()
        .map(|clip_id| {
            let project = reopened.active_project().unwrap();
            match &project.clip_pool.get(clip_id).expect("clip").content {
                ClipContent::Audio { gain_db, .. } => *gain_db,
                other => panic!("unexpected clip content: {other:?}"),
            }
        })
        .collect();
    let expected_gains: Vec<f32> = (0..512)
        .map(|i| -1.0 - 2.0 - (i % 5) as f32 * 0.25)
        .collect();
    for (i, (actual, expected)) in reopened_gains.iter().zip(&expected_gains).enumerate() {
        assert!(
            (*actual - *expected).abs() < 1e-4,
            "gain mismatch at clip {i}: actual={actual} expected={expected}"
        );
    }
    let opened_undo = run_tool(&mut reopened, "yeban_undo", json!({ "steps": 60 }));
    assert_eq!(opened_undo["steps"], 60);
    assert_eq!(opened_undo["opKindsTruncated"], true);
    let reopened_restored: Vec<(Option<u64>, Option<u64>)> = fx
        .placement_ids
        .iter()
        .map(|placement_id| {
            let project = reopened.active_project().unwrap();
            let placement = project
                .tracks
                .values()
                .flat_map(|track| track.clips.values())
                .find(|placement| placement.id == *placement_id)
                .expect("placement");
            (placement.fade_in_ticks, placement.fade_out_ticks)
        })
        .collect();
    assert_eq!(
        reopened_restored, before_drag_fades,
        "undo after reopen must decode compact fade history"
    );
}
