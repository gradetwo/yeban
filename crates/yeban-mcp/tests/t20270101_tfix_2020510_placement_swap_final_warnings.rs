//! T-FIX-2020510 / ISS-MY9YG8PU-7D8167:
//! 跨轨 placement swap 的 `placementOverlap` 警告必须按交换后的最终状态计算：
//! 旧位置的幽灵不能产生幻影警告；真实最终重叠恰报真实条数；proposal 与
//! dryRun 同口径；dryRun structuredContent 也要带 warningCount/warningCodes。

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_raw(dispatcher: &mut Dispatcher, id: &str, tool: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    })
    .to_string();
    let response = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(&response).expect("serialize response")
}

fn assert_success(response: &Value) -> Value {
    assert_eq!(
        response["result"]["status"],
        "success",
        "call failed: {}",
        &response.to_string()[..3000.min(response.to_string().len())]
    );
    response["result"].clone()
}

fn scratch_path(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-swap-final-warnings-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir.join("swap-final.yeban")
}

fn content_tracks(dispatcher: &mut Dispatcher) -> Vec<String> {
    let result = assert_success(&call_raw(
        dispatcher,
        "q-tracks",
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    ));
    let project = result["data"]["project"].clone();
    let master = project["master_bus_track_id"]
        .as_str()
        .expect("master_bus_track_id")
        .to_owned();
    let mut tracks: Vec<String> = project["tracks"]
        .as_object()
        .expect("tracks object")
        .keys()
        .filter(|id| id.as_str() != master)
        .cloned()
        .collect();
    tracks.sort();
    tracks
}

fn create_placed_clip(
    dispatcher: &mut Dispatcher,
    id: &str,
    track: &str,
    name: &str,
    pitch: u64,
    start_tick: u64,
    duration_ticks: u64,
) -> (String, String) {
    let result = assert_success(&call_raw(
        dispatcher,
        id,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "create": true,
            "clipName": name,
            "autoMerge": true,
            "ops": [
                { "kind": "add", "note": { "pitch": pitch, "startTick": 0, "durationTicks": 120, "velocity": 96 } }
            ],
            "placement": { "kind": "add", "startTick": start_tick, "durationTicks": duration_ticks }
        }),
    ));
    (
        result["data"]["clip"]["clipId"]
            .as_str()
            .expect("clipId")
            .to_owned(),
        result["data"]["placement"]["placementId"]
            .as_str()
            .expect("placementId")
            .to_owned(),
    )
}

fn swap_args(clip_id: &str, first: &str, second: &str, auto_merge: bool, dry_run: bool) -> Value {
    json!({
        "clipId": clip_id,
        "autoMerge": auto_merge,
        "dryRun": dry_run,
        "ops": [],
        "placement": { "kind": "swap", "placementId": first, "otherPlacementId": second }
    })
}

fn overlap_warnings(value: &Value) -> Vec<Value> {
    value["warnings"]
        .as_array()
        .map(|warnings| {
            warnings
                .iter()
                .filter(|w| w["code"] == "placementOverlap")
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn assert_real_overlap_warning(
    warning: &Value,
    track_b: &str,
    moved_p2: &str,
    stationary_p4: &str,
    clip_p4: &str,
) {
    assert_eq!(warning["blocking"], json!(false), "{warning}");
    assert_eq!(warning["trackId"], json!(track_b), "{warning}");
    assert_eq!(warning["placementId"], json!(moved_p2), "{warning}");
    assert_eq!(
        warning["otherPlacementId"],
        json!(stationary_p4),
        "{warning}"
    );
    assert_eq!(warning["otherClipId"], json!(clip_p4), "{warning}");
    // 最终位置：p2 跨轨后 [0,1920)，p4 留在 B 轨 [960,2880)。
    assert_eq!(warning["startTick"], json!(0), "{warning}");
    assert_eq!(warning["endTick"], json!(1920), "{warning}");
    assert_eq!(warning["otherStartTick"], json!(960), "{warning}");
    assert_eq!(warning["otherEndTick"], json!(2880), "{warning}");
    assert_eq!(warning["overlapStartTick"], json!(960), "{warning}");
    assert_eq!(warning["overlapEndTick"], json!(1920), "{warning}");
    assert_eq!(warning["sameStart"], json!(false), "{warning}");
}

#[test]
fn cross_track_swap_warnings_follow_final_state_on_apply_proposal_and_dry_run() {
    let path = scratch_path("all");
    let mut dispatcher = new_dispatcher();
    assert_success(&call_raw(
        &mut dispatcher,
        "open",
        "yeban_open_project",
        json!({ "path": path.display().to_string(), "create": true, "seed": { "trackCount": 2, "notes": [] } }),
    ));
    let tracks = content_tracks(&mut dispatcher);
    assert_eq!(tracks.len(), 2, "seed must give two content tracks");
    let (track_a, track_b) = (&tracks[0], &tracks[1]);

    // A 轨 p2 [3840,5760)，B 轨 p3 [0,1920)，跨轨 swap 后最终无同轨重叠。
    let (clip_p2, p2) = create_placed_clip(&mut dispatcher, "mk-p2", track_a, "P2", 60, 3840, 1920);
    let (_clip_p3, p3) = create_placed_clip(&mut dispatcher, "mk-p3", track_b, "P3", 64, 0, 1920);

    // 1) 跨轨 swap 后最终零重叠 ⇒ 警告零条（不能按对方交换前旧位置报幻影）。
    let swapped = assert_success(&call_raw(
        &mut dispatcher,
        "swap-zero",
        "yeban_edit_notes",
        swap_args(&clip_p2, &p2, &p3, true, false),
    ));
    assert!(
        overlap_warnings(&swapped["data"]).is_empty(),
        "cross-track swap with no final same-track overlap must not warn: {}",
        swapped["data"]
    );

    // 2) swap 回来同样零警告（旧位置幽灵不得复现）。
    let swapped_back = assert_success(&call_raw(
        &mut dispatcher,
        "swap-back-zero",
        "yeban_edit_notes",
        swap_args(&clip_p2, &p2, &p3, true, false),
    ));
    assert!(
        overlap_warnings(&swapped_back["data"]).is_empty(),
        "swap back with no final overlap must not warn: {}",
        swapped_back["data"]
    );

    // 3) 在 B 轨加 p4 [960,2880)：swap 后最终真实重叠恰一处 p2[0,1920)∩p4[960,2880)。
    let (clip_p4, p4) = create_placed_clip(&mut dispatcher, "mk-p4", track_b, "P4", 67, 960, 1920);

    // 3a) dryRun 预览先看最终口径 + structuredContent 预警事实。
    let dry = assert_success(&call_raw(
        &mut dispatcher,
        "dry-swap-real-overlap",
        "yeban_edit_notes",
        swap_args(&clip_p2, &p2, &p3, false, true),
    ));
    let preview_warnings = overlap_warnings(&dry["data"]["preview"]);
    assert_eq!(
        preview_warnings.len(),
        1,
        "dryRun preview must report only the one real final overlap: {}",
        dry["data"]["preview"]
    );
    assert_real_overlap_warning(&preview_warnings[0], track_b, &p2, &p4, &clip_p4);
    let facts = &dry["structuredContent"];
    assert_eq!(
        facts["warningCount"],
        json!(1),
        "dryRun structuredContent must expose warningCount: {facts}"
    );
    assert_eq!(
        facts["warningCodes"],
        json!("placementOverlap"),
        "dryRun structuredContent must expose warningCodes: {facts}"
    );

    // 3b) 非自动合并提案阶段同口径：恰一条真实最终重叠警告，无幻影。
    let proposed = assert_success(&call_raw(
        &mut dispatcher,
        "propose-swap-real-overlap",
        "yeban_edit_notes",
        swap_args(&clip_p2, &p2, &p3, false, false),
    ));
    let proposal_warnings = overlap_warnings(&proposed["data"]);
    assert_eq!(
        proposal_warnings.len(),
        1,
        "proposal creation must report only the one real final overlap: {}",
        proposed["data"]
    );
    assert_real_overlap_warning(&proposal_warnings[0], track_b, &p2, &p4, &clip_p4);
    let proposal_id = proposed["data"]["proposal"]["proposalId"]
        .as_str()
        .or_else(|| proposed["data"]["proposalId"].as_str())
        .expect("proposalId")
        .to_owned();
    assert_success(&call_raw(
        &mut dispatcher,
        "reject-proposal",
        "yeban_reject_proposal",
        json!({ "proposalId": proposal_id, "reason": "T-FIX-2020510 probe" }),
    ));

    // 3c) 真正落地合并（structural fast path 传入合并前工程）：仍恰报一条，
    //     无两条按旧位置算出的幻影，也无三条叠加。
    let applied = assert_success(&call_raw(
        &mut dispatcher,
        "apply-swap-real-overlap",
        "yeban_edit_notes",
        swap_args(&clip_p2, &p2, &p3, true, false),
    ));
    let applied_warnings = overlap_warnings(&applied["data"]);
    assert_eq!(
        applied_warnings.len(),
        1,
        "autoMerge swap must report only the one real final overlap: {}",
        applied["data"]
    );
    assert_real_overlap_warning(&applied_warnings[0], track_b, &p2, &p4, &clip_p4);

    let _ = call_raw(&mut dispatcher, "close", "yeban_close_project", json!({}));
    let _ = std::fs::remove_dir_all(path.parent().unwrap_or(&path));
}
