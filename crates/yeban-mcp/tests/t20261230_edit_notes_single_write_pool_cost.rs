//! ISS-MY88NOJA-AE5998：edit_notes 单写（placement add / 音轨元数据）自动合并
//! 走增量校验与提交，不按 clip pool 大小付费；非法载荷仍响亮拒绝。

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Instant;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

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

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(|a, b| a.partial_cmp(b).expect("finite timing"));
    values[values.len() / 2]
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yeban-single-write-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn open_seed_with_clip(
    domain: &mut Domain,
    path: &Path,
    track_count: u64,
) -> (String, String, String) {
    run(
        domain,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "seed": { "trackCount": track_count, "notes": [] }
        }),
    );
    let query = run(
        domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["project"]["master_bus_track_id"]
        .as_str()
        .expect("master id")
        .to_owned();
    let track_ids: Vec<String> = query["project"]["tracks"]
        .as_object()
        .expect("tracks map")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    let track_id = track_ids.first().expect("seed track").clone();
    let created = run(
        domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "Seed",
            "autoMerge": true,
            "ops": [{ "kind": "add", "note": { "pitch": 60, "startTick": 0, "durationTicks": 120, "velocity": 96 } }],
            "placement": { "kind": "add", "startTick": 0, "durationTicks": 480 }
        }),
    );
    let clip_id = created["clip"]["clipId"]
        .as_str()
        .expect("clip id")
        .to_owned();
    let placement_id = created["placement"]["placementId"]
        .as_str()
        .expect("placement id")
        .to_owned();
    (track_id, clip_id, placement_id)
}

#[test]
fn single_write_auto_merge_keeps_receipts_and_rejects_invalid_edits() {
    let dir = scratch_dir("correctness");
    let path = dir.join("single.yeban");
    let mut domain = Domain::new();
    let (track_id, clip_id, placement_id) = open_seed_with_clip(&mut domain, &path, 3);

    let added = run(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [],
            "placement": { "kind": "add", "startTick": 960, "durationTicks": 480 }
        }),
    );
    assert_eq!(added["autoMerged"], true);
    assert_eq!(added["persisted"], false);
    assert_eq!(added["projectDigestOmitted"], true);
    assert!(added.get("projectDigest").is_none(), "{added}");
    assert_eq!(added["proposal"]["status"], "merged");
    let new_placement_id = added["createdPlacementId"]
        .as_str()
        .expect("createdPlacementId")
        .to_owned();
    assert_eq!(added["clip"]["clipId"], clip_id.as_str());
    assert!(
        domain
            .active_project()
            .expect("active")
            .tracks
            .get(&yeban_model::EntityId::from_str(&track_id).unwrap())
            .unwrap()
            .clips
            .contains_key(&yeban_model::EntityId::from_str(&new_placement_id).unwrap())
    );

    let renamed = run(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [{ "kind": "setTrackName", "trackId": track_id, "name": "Renamed One" }]
        }),
    );
    assert_eq!(renamed["autoMerged"], true);
    assert_eq!(renamed["persisted"], false);
    assert_eq!(renamed["projectDigestOmitted"], true);
    assert!(renamed.get("projectDigest").is_none(), "{renamed}");
    assert_eq!(renamed["proposal"]["status"], "merged");
    let track_entity = yeban_model::EntityId::from_str(&track_id).unwrap();
    assert_eq!(
        domain
            .active_project()
            .expect("active")
            .tracks
            .get(&track_entity)
            .unwrap()
            .name,
        "Renamed One"
    );

    // 1) MIDI 摆放带音频 fade：规划期仍响亮拒绝，工程不动。
    let before_placements = domain
        .active_project()
        .unwrap()
        .tracks
        .get(&track_entity)
        .unwrap()
        .clips
        .len();
    let fade_error = try_run(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [],
            "placement": { "kind": "add", "startTick": 3840, "durationTicks": 480, "fadeInTicks": 10 }
        }),
    )
    .expect_err("MIDI fade must be rejected");
    assert!(
        fade_error.contains("fade") || fade_error.contains("Fade"),
        "{fade_error}"
    );
    assert_eq!(
        domain
            .active_project()
            .unwrap()
            .tracks
            .get(&track_entity)
            .unwrap()
            .clips
            .len(),
        before_placements
    );

    // 2) 显式复用别的摆放身份：跨命名空间查重仍拒绝（缓存索引命中）。
    let duplicate_error = try_run(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [],
            "placement": {
                "kind": "add",
                "startTick": 3840,
                "durationTicks": 480,
                "placementId": placement_id
            }
        }),
    )
    .expect_err("duplicate placementId must be rejected");
    assert!(
        duplicate_error.contains("placementIdConflict")
            || duplicate_error.contains("entityIdCollision"),
        "{duplicate_error}"
    );

    // 3) 批量改名后的重名：编译期终态查重仍拒绝。
    let query = run(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["project"]["master_bus_track_id"].as_str().unwrap();
    let other_track = query["project"]["tracks"]
        .as_object()
        .unwrap()
        .keys()
        .find(|id| id.as_str() != track_id && id.as_str() != master)
        .unwrap()
        .clone();
    let duplicate_name_error = try_run(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [
                { "kind": "setTrackName", "trackId": track_id, "name": "Same Name" },
                { "kind": "setTrackName", "trackId": other_track, "name": "Same Name" }
            ]
        }),
    )
    .expect_err("duplicate final track name must be rejected");
    assert!(
        duplicate_name_error.contains("duplicateTrackName")
            || duplicate_name_error.contains("duplicate"),
        "{duplicate_name_error}"
    );

    // 4) 冻结轨上的新增摆放：Op::precheck 的冻结守卫仍响亮拒绝。
    run(
        &mut domain,
        "yeban_freeze_track",
        json!({ "trackId": track_id, "autoMerge": true }),
    );
    let frozen_error = try_run(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [],
            "placement": { "kind": "add", "startTick": 4320, "durationTicks": 480 }
        }),
    )
    .expect_err("frozen track placement must be rejected");
    assert!(
        frozen_error.contains("FrozenTrack") || frozen_error.contains("冻结"),
        "{frozen_error}"
    );
}

#[test]
fn single_write_cost_stays_flat_as_clip_pool_grows() {
    let dir = scratch_dir("perf");
    let path = dir.join("perf.yeban");
    let mut domain = Domain::new();
    let (track_id, clip_id, _) = open_seed_with_clip(&mut domain, &path, 8);
    assert_eq!(domain.active_project().unwrap().clip_pool.len(), 1);

    let mut seq = 0u64;
    let mut pool = 1usize;
    let mut medians = Vec::new();
    for target in [257usize, 1025] {
        while pool < target {
            let chunk = (target - pool).min(256);
            let ops: Vec<Value> = (0..chunk)
                .map(|i| json!({ "kind": "duplicateClip", "name": format!("dup-{target}-{pool}-{i}") }))
                .collect();
            run(
                &mut domain,
                "yeban_edit_notes",
                json!({ "trackId": track_id, "clipId": clip_id, "autoMerge": true, "ops": ops }),
            );
            pool = domain.active_project().unwrap().clip_pool.len();
        }
        let measure = |domain: &mut Domain, seq: &mut u64| {
            for _ in 0..3 {
                *seq += 1;
                let start_tick = 100_000 + *seq * 960;
                run(
                    domain,
                    "yeban_edit_notes",
                    json!({
                        "clipId": clip_id,
                        "autoMerge": true,
                        "ops": [],
                        "placement": { "kind": "add", "startTick": start_tick, "durationTicks": 480 }
                    }),
                );
            }
            let mut times = Vec::with_capacity(9);
            for _ in 0..9 {
                *seq += 1;
                let start_tick = 100_000 + *seq * 960;
                let t = Instant::now();
                run(
                    domain,
                    "yeban_edit_notes",
                    json!({
                        "clipId": clip_id,
                        "autoMerge": true,
                        "ops": [],
                        "placement": { "kind": "add", "startTick": start_tick, "durationTicks": 480 }
                    }),
                );
                times.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            median(times)
        };
        let ms = measure(&mut domain, &mut seq);
        eprintln!("single_write pool={pool} placement_add_median_ms={ms:.3}");
        medians.push(ms);
    }
    let last = *medians.last().expect("measured");
    assert!(
        last < 10.0,
        "single write should not pay clip-pool-size tax: pool=1025 median {last:.3}ms"
    );
}
