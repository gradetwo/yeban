//! T-FIX-2020277: loud rejection for silent batch last-wins / duplicate ops,
//! selection noteIds validation, server-side scale snap/mode transform,
//! and automation warnings/pagination/schema.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_raw(dispatcher: &mut Dispatcher, method: &str, params: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": method,
        "params": params,
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(resp).expect("serialize response")
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let resp = call_raw(
        dispatcher,
        "tools/call",
        json!({ "name": name, "arguments": args }),
    );
    resp["result"].clone()
}

fn open_demo(dispatcher: &mut Dispatcher) -> Value {
    let resp = call_tool(
        dispatcher,
        "yeban_open_project",
        json!({ "sample": "demo" }),
    );
    assert_eq!(resp["status"], "success", "open demo failed: {resp}");
    resp
}

fn first_track_and_clip(dispatcher: &mut Dispatcher) -> (String, String) {
    let q = call_tool(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master_id = q["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("");
    let tracks = q["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks object");
    for (id, track) in tracks {
        if id.as_str() == master_id {
            continue;
        }
        if let Some(clips) = track["clips"].as_object()
            && let Some((_, placement)) = clips.iter().next()
            && let Some(clip_id) = placement["clip_id"].as_str()
        {
            return (id.clone(), clip_id.to_owned());
        }
    }
    panic!("no track with clip in demo");
}

fn add_notes(
    dispatcher: &mut Dispatcher,
    track_id: &str,
    clip_id: &str,
    notes: Vec<Value>,
) -> Vec<String> {
    let resp = call_tool(
        dispatcher,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "addNotes", "notes": notes }]
        }),
    );
    assert_eq!(resp["status"], "success", "addNotes failed: {resp}");
    let mut ids: Vec<String> = resp["data"]["addedNotes"]
        .as_array()
        .expect("addedNotes array")
        .iter()
        .filter_map(|note| note["noteId"].as_str().map(str::to_owned))
        .collect();
    // addedNotes is capped at 50; for larger batches read ids back from query.
    if ids.is_empty() {
        let q = call_tool(
            dispatcher,
            "yeban_query_project",
            json!({
                "fields": ["clip_pool.full"],
                "compact": true,
                "clipLimit": 50,
                "noteLimit": 10000
            }),
        );
        ids = collect_note_ids(&q, clip_id);
    }
    ids
}

fn collect_note_ids(resp: &Value, clip_id: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Some(clips) = resp["data"]["project"]["clip_pool"].as_array() else {
        return out;
    };
    for clip in clips {
        if clip["id"].as_str() == Some(clip_id)
            && let Some(notes) = clip["notes"].as_array()
        {
            for note in notes {
                if let Some(id) = note["id"].as_str() {
                    out.push(id.to_owned());
                }
            }
        }
    }
    out
}

fn error_text(resp: &Value) -> String {
    serde_json::to_string(resp).unwrap_or_default()
}

#[test]
fn duplicate_routing_gain_and_pitch_shape_conflicts_rejected() {
    let mut d = new_dispatcher();
    open_demo(&mut d);
    let (track_id, clip_id) = first_track_and_clip(&mut d);

    // Find an existing routing edge from query response.
    let routing = call_tool(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["routing_graph"], "limit": 100 }),
    );
    let routing_text = serde_json::to_string(&routing).unwrap();
    let mut edge_id = routing["data"]["project"]["routing_graph"]["edges"]
        .as_object()
        .and_then(|m| m.keys().next().cloned());
    if edge_id.is_none() {
        // graph edges may be serialized as array
        edge_id = routing["data"]["project"]["routing_graph"]["edges"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|e| e["id"].as_str().map(str::to_owned));
    }
    let edge_id = edge_id.unwrap_or_else(|| panic!("no routing edge in demo: {routing_text}"));

    let dup_routing = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "autoMerge": true,
            "ops": [
                { "kind": "setRoutingGain", "edgeId": edge_id, "value": -5.0 },
                { "kind": "setRoutingGain", "edgeId": edge_id, "value": -8.0 }
            ]
        }),
    );
    let text = error_text(&dup_routing);
    assert!(
        text.contains("duplicateRoutingGainTarget") && text.contains("opIndex"),
        "duplicate setRoutingGain must be loudly rejected with opIndex: {dup_routing}"
    );

    let ids = add_notes(
        &mut d,
        &track_id,
        &clip_id,
        vec![json!({"pitch": 60, "startTick": 20000, "durationTicks": 240, "velocity": 80})],
    );
    let note_id = ids[0].clone();
    let shape_a = json!([[0, 0], [120, 100], [240, -50], [420, 0]]);
    let shape_b = json!([[0, 0], [120, -100], [240, 50], [420, 0]]);
    let dup_shape = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [
                { "kind": "setNotePitchShape", "noteId": note_id, "newPitchBendCurve": shape_a, "newSlide": null },
                { "kind": "setNotePitchShape", "noteId": note_id, "newPitchBendCurve": shape_b, "newSlide": null }
            ]
        }),
    );
    let text = error_text(&dup_shape);
    assert!(
        text.contains("duplicateNotePitchShapeTarget") && text.contains("opIndex"),
        "duplicate setNotePitchShape must be loudly rejected: {dup_shape}"
    );

    let mixed = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [
                { "kind": "setNotePitchShape", "noteId": note_id, "newPitchBendCurve": shape_b, "newSlide": null },
                { "kind": "setPitchBendPoint", "noteId": note_id, "tick": 60, "cents": 75 }
            ]
        }),
    );
    let text = error_text(&mixed);
    assert!(
        text.contains("pitchShapeBendPointConflict") && text.contains("opIndex"),
        "mixed pitch shape/bend point must be loudly rejected: {mixed}"
    );
}

#[test]
fn humanize_and_quantize_selection_reject_bogus_and_duplicate_note_ids() {
    let mut d = new_dispatcher();
    open_demo(&mut d);
    let (track_id, clip_id) = first_track_and_clip(&mut d);
    let notes: Vec<Value> = (0..32u64)
        .map(|i| {
            json!({
                "pitch": 60 + (i % 12) as u8,
                "startTick": 30000 + i * 120,
                "durationTicks": 90,
                "velocity": 64
            })
        })
        .collect();
    let ids = add_notes(&mut d, &track_id, &clip_id, notes);
    assert!(ids.len() >= 32, "expected 32 note ids, got {}", ids.len());
    let good: Vec<String> = ids.iter().take(32).cloned().collect();
    let bogus = "01J00000000000000000999999";
    let mut mixed_ids: Vec<String> = good[..16].to_vec();
    mixed_ids.push(bogus.to_owned());
    mixed_ids.extend_from_slice(&good[16..32]);

    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{
                "kind": "humanizeClip",
                "seed": 1,
                "timeJitterTicks": 0,
                "velocityJitter": 20,
                "noteIds": mixed_ids
            }]
        }),
    );
    let text = error_text(&resp);
    assert!(
        text.contains("selectionNoteIdsNotFound")
            && text.contains(bogus)
            && text.contains("opIndex"),
        "bogus selection noteId must be loudly rejected with id/opIndex: {resp}"
    );

    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{
                "kind": "humanizeClip",
                "seed": 1,
                "timeJitterTicks": 0,
                "velocityJitter": 20,
                "noteIds": [good[0], good[1], good[0]]
            }]
        }),
    );
    let text = error_text(&resp);
    assert!(
        text.contains("duplicateSelectionNoteIds") && text.contains(&good[0]),
        "duplicate selection noteIds must be loudly rejected: {resp}"
    );

    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{
                "kind": "quantizeClip",
                "gridTicks": 240,
                "noteIds": [good[0], bogus]
            }]
        }),
    );
    let text = error_text(&resp);
    assert!(
        text.contains("selectionNoteIdsNotFound") && text.contains(bogus),
        "quantizeClip bogus noteId must be loudly rejected: {resp}"
    );
}

#[test]
fn scale_snap_and_mode_transform_server_side() {
    let mut d = new_dispatcher();
    open_demo(&mut d);
    let (track_id, clip_id) = first_track_and_clip(&mut d);

    // Chromatic notes 60..=71 at distinct ticks, plus duplicate-pitch collision test notes.
    let notes: Vec<Value> = (0..12u8)
        .map(|i| {
            json!({
                "pitch": 60 + i,
                "startTick": 40000 + u64::from(i) * 120,
                "durationTicks": 90,
                "velocity": 64 + u8::from(i == 3) * 20
            })
        })
        .collect();
    let ids = add_notes(&mut d, &track_id, &clip_id, notes);
    assert!(ids.len() >= 12);

    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{
                "kind": "scaleSnapClip",
                "root": "C",
                "scale": "major",
                "tiePolicy": "down",
                "duplicatePolicy": "keep"
            }]
        }),
    );
    assert_eq!(resp["status"], "success", "scaleSnapClip failed: {resp}");
    let warnings = resp["data"]["warnings"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let summary = warnings
        .iter()
        .find(|w| w["code"] == "pitchTransformSummary")
        .unwrap_or_else(|| panic!("missing pitchTransformSummary in {resp}"));
    assert_eq!(summary["transform"], "scaleSnapClip");
    assert_eq!(summary["scale"], "major");
    assert_eq!(summary["tiePolicy"], "down");
    assert_eq!(summary["duplicatePolicy"], "keep");
    assert!(summary["selectedNoteCount"].as_u64().unwrap_or(0) >= 12);
    assert!(summary["pitchChangedCount"].as_u64().unwrap_or(0) >= 5);

    // Mode transform C major -> C dorian on the same clip.
    let resp2 = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{
                "kind": "modeTransformClip",
                "root": "C",
                "fromMode": "major",
                "toMode": "dorian",
                "tiePolicy": "up",
                "duplicatePolicy": "keep"
            }]
        }),
    );
    assert_eq!(
        resp2["status"], "success",
        "modeTransformClip failed: {resp2}"
    );
    let warnings2 = resp2["data"]["warnings"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let summary2 = warnings2
        .iter()
        .find(|w| w["code"] == "pitchTransformSummary")
        .unwrap_or_else(|| panic!("missing mode summary in {resp2}"));
    assert_eq!(summary2["transform"], "modeTransformClip");
    assert_eq!(summary2["fromMode"], "major");
    assert_eq!(summary2["toMode"], "dorian");

    // dropQuietest: C# (61, higher velocity on i=1? velocity 64) snaps to C or D;
    // Create two notes that both snap to same (tick,pitch) via scaleSnap down: 60(+60) and 61 both snap to 60? 61 down ->60 tie.
    let notes2: Vec<Value> = vec![
        json!({"pitch": 60, "startTick": 45000, "durationTicks": 90, "velocity": 50}),
        json!({"pitch": 61, "startTick": 45000, "durationTicks": 90, "velocity": 90}),
    ];
    let dup_ids = add_notes(&mut d, &track_id, &clip_id, notes2);
    let resp3 = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{
                "kind": "scaleSnapClip",
                "root": "C",
                "scale": "major",
                "tiePolicy": "down",
                "duplicatePolicy": "dropQuietest",
                "noteIds": [dup_ids[0], dup_ids[1]]
            }]
        }),
    );
    assert_eq!(
        resp3["status"], "success",
        "dropQuietest snap failed: {resp3}"
    );
    let w3 = resp3["data"]["warnings"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let s3 = w3
        .iter()
        .find(|w| w["code"] == "pitchTransformSummary")
        .unwrap();
    assert_eq!(s3["duplicatePitchTickCount"], 1);
    assert_eq!(s3["deletedDuplicateCount"], 1);

    // Cross-clip batch via duplicateClip + clipIds (two MIDI clips in one call).
    let dup_clip = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "duplicateClip", "name": "snap-copy" }]
        }),
    );
    assert_eq!(
        dup_clip["status"], "success",
        "duplicateClip failed: {dup_clip}"
    );
    let new_clip_id = dup_clip["data"]
        .get("clipId")
        .and_then(Value::as_str)
        .or_else(|| {
            dup_clip["data"]["resolvedIds"]
                .get("clipId")
                .and_then(Value::as_str)
        })
        .unwrap_or("")
        .to_owned();
    if !new_clip_id.is_empty() {
        let cross = call_tool(
            &mut d,
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "clipId": clip_id,
                "autoMerge": true,
                "ops": [{
                    "kind": "scaleSnapClip",
                    "root": "C",
                    "scale": "major",
                    "clipIds": [clip_id, new_clip_id]
                }]
            }),
        );
        assert_eq!(
            cross["status"], "success",
            "cross-clip scaleSnapClip failed: {cross}"
        );
        let wc = cross["data"]["warnings"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let sc = wc
            .iter()
            .find(|w| w["code"] == "pitchTransformSummary")
            .unwrap();
        assert_eq!(sc["clipCount"], 2);
    }
}

#[test]
fn automation_point_id_warnings_pagination_and_schema() {
    let mut d = new_dispatcher();
    open_demo(&mut d);
    let (track_id, _clip_id) = first_track_and_clip(&mut d);

    // Read-only response must always carry warnings[] and pagination fields.
    let read = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({ "trackId": track_id, "lane": "TrackVolume", "pointsLimit": 8 }),
    );
    assert_eq!(read["status"], "success", "read automation failed: {read}");
    assert!(
        read["data"].get("warnings").is_some(),
        "warnings must always exist: {read}"
    );
    assert!(read["data"]["lane"].get("pointsTotal").is_some());
    assert!(read["data"]["lane"].get("pointsOffset").is_some());
    assert!(read["data"]["lane"].get("pointsLimit").is_some());
    assert!(read["data"]["lane"].get("pointsTruncated").is_some());

    // Explicit pointId inside single point must be honored (not silently replaced by old id).
    let custom_pid = "01JZZZZZZZZZZZZZZZZZZZZZZ0";
    let single = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "point": { "tick": 77777, "value": -6.0, "pointId": custom_pid }
        }),
    );
    assert_eq!(single["status"], "success", "single point failed: {single}");
    assert_eq!(
        single["data"]["writtenPoints"][0]["pointId"], custom_pid,
        "explicit point.pointId must be honored: {single}"
    );
    assert!(single["data"].get("warnings").is_some());

    // Same-batch duplicate explicit pointId must be rejected loudly with both indices.
    let dup_pid = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "points": [
                { "tick": 88880, "value": -6.0, "pointId": "01JZZZZZZZZZZZZZZZZZZZZZZ1" },
                { "tick": 88881, "value": -3.0, "pointId": "01JZZZZZZZZZZZZZZZZZZZZZZ1" }
            ]
        }),
    );
    let text = error_text(&dup_pid);
    assert!(
        text.contains("duplicatePointIdInBatch")
            && text.contains("pointIndex")
            && text.contains("firstPointIndex"),
        "duplicate explicit pointId must be rejected: {dup_pid}"
    );

    // Same-batch duplicate tick must be rejected loudly (no last-wins overwrite).
    let dup_tick = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "points": [
                { "tick": 89500, "value": -6.123456789 },
                { "tick": 89500, "value": -9.0 }
            ]
        }),
    );
    let text = error_text(&dup_tick);
    assert!(
        text.contains("duplicatePointTicksInBatch")
            && text.contains("duplicatedTicks")
            && text.contains("firstPointIndex")
            && text.contains("occurrences"),
        "duplicate tick batch must be rejected: {dup_tick}"
    );

    // Unordered batch must be rejected loudly as a whole (T-FIX-2021217):
    // no non-blocking pointsReordered warning with applied=true.
    let unordered = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "points": [
                { "tick": 90000, "value": -3.0 },
                { "tick": 89000, "value": -6.0 },
                { "tick": 89500, "value": -6.123456789 }
            ]
        }),
    );
    let text = error_text(&unordered);
    assert!(
        text.contains("pointsNotSortedInBatch")
            && text.contains("firstOutOfOrderIndex")
            && text.contains("previousTick")
            && text.contains("90000")
            && text.contains("89000")
            && !text.contains("\"applied\":true"),
        "unordered batch must be rejected, not reordered: {unordered}"
    );

    // The same points in ascending tick order apply, with the f32 rounding
    // warning still disclosed (always-present warnings array).
    let warn = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "points": [
                { "tick": 89000, "value": -6.0 },
                { "tick": 89500, "value": -6.123456789 },
                { "tick": 90000, "value": -3.0 }
            ]
        }),
    );
    assert_eq!(warn["status"], "success", "ordered batch failed: {warn}");
    let codes: Vec<String> = warn["data"]["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|w| w["code"].as_str().map(str::to_owned))
        .collect();
    assert!(
        codes.iter().any(|c| c == "pointValueRoundedToF32"),
        "missing warning pointValueRoundedToF32, got {codes:?} in {warn}"
    );
    assert!(
        !codes.iter().any(|c| c == "pointsReordered"),
        "ordered batch must not warn pointsReordered, got {codes:?} in {warn}"
    );
    let lane_points = warn["data"]["lane"]["points"].as_array().unwrap();
    let ticks: Vec<u64> = lane_points
        .iter()
        .filter_map(|p| p["tick"].as_u64())
        .collect();
    assert!(
        ticks.windows(2).all(|w| w[0] <= w[1]),
        "lane.points must be tick sorted: {warn}"
    );

    // Pagination: write 100 points then read back in pages / with a larger limit.
    let before = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({ "trackId": track_id, "lane": "TrackVolume", "pointsLimit": 10 }),
    );
    let initial_points = before["data"]["lane"]["pointCount"].as_u64().unwrap_or(0);
    let points: Vec<Value> = (0..100u64)
        .map(|i| json!({ "tick": 100000 + i * 8, "value": -20.0 + (i as f64) * 0.1 }))
        .collect();
    let write = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "points": points,
            "pointsLimit": 10
        }),
    );
    assert_eq!(
        write["status"], "success",
        "100-point write failed: {write}"
    );
    let expected_total = initial_points + 100;
    assert_eq!(
        write["data"]["lane"]["points"].as_array().unwrap().len(),
        10
    );
    assert_eq!(
        write["data"]["lane"]["pointsTotal"].as_u64(),
        Some(expected_total)
    );
    assert_eq!(write["data"]["lane"]["pointsTruncated"], true);
    assert_eq!(write["data"]["writtenPoints"].as_array().unwrap().len(), 10);
    assert_eq!(write["data"]["writtenPointsTotal"].as_u64(), Some(100));
    assert_eq!(write["data"]["writtenPointsTruncated"], true);
    let codes: Vec<String> = write["data"]["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|w| w["code"].as_str().map(str::to_owned))
        .collect();
    assert!(
        codes.iter().any(|c| c == "automationPointsTruncated"),
        "missing lane truncation warning: {codes:?}"
    );
    assert!(
        codes
            .iter()
            .any(|c| c == "automationWrittenPointsTruncated"),
        "missing written truncation warning: {codes:?}"
    );

    // Repeat identical write: nothing applied, but the receipt still echoes
    // the requested points (unchanged) so truncated pages stay recoverable
    // via pointsOffset replay (T-FIX-2020894).
    let repeat = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "points": points,
            "pointsLimit": 10
        }),
    );
    assert_eq!(repeat["status"], "success", "repeat write failed: {repeat}");
    assert_eq!(repeat["data"]["writtenCount"].as_u64(), Some(0));
    assert_eq!(repeat["data"]["writtenPointsTotal"].as_u64(), Some(100));
    assert_eq!(
        repeat["data"]["writtenPoints"].as_array().unwrap().len(),
        10
    );
    assert_eq!(repeat["data"]["writtenPointsTruncated"], true);
    assert!(
        repeat["data"]["writtenPoints"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["unchanged"] == true && p["existed"] == true),
        "repeat receipt entries must be marked unchanged: {repeat}"
    );
    let repeat_codes: Vec<String> = repeat["data"]["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|w| w["code"].as_str().map(str::to_owned))
        .collect();
    assert!(
        repeat_codes.iter().any(|c| c == "noEffectiveWrites"),
        "repeat write must explain no effective writes: {repeat_codes:?} in {repeat}"
    );

    let last_offset = expected_total - 10;
    let page2 = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "pointsOffset": last_offset,
            "pointsLimit": 10
        }),
    );
    assert_eq!(page2["status"], "success");
    assert_eq!(
        page2["data"]["lane"]["points"].as_array().unwrap().len(),
        10
    );
    assert_eq!(
        page2["data"]["lane"]["pointsOffset"].as_u64(),
        Some(last_offset)
    );
    assert_eq!(page2["data"]["lane"]["pointsTruncated"], false);
    let full = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({ "trackId": track_id, "lane": "TrackVolume", "pointsLimit": 1000 }),
    );
    assert_eq!(full["status"], "success");
    assert_eq!(
        full["data"]["lane"]["points"].as_array().unwrap().len() as u64,
        expected_total
    );
    assert_eq!(full["data"]["lane"]["pointsTruncated"], false);

    // tools/list outputSchema declares truncation/warnings + pagination args.
    let listed = call_raw(&mut d, "tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().unwrap();
    let tool = tools
        .iter()
        .find(|t| t["name"] == "yeban_edit_automation")
        .unwrap();
    let input_props = &tool["inputSchema"]["properties"];
    assert!(
        input_props.get("pointsOffset").is_some(),
        "missing pointsOffset input schema"
    );
    assert!(
        input_props.get("pointsLimit").is_some(),
        "missing pointsLimit input schema"
    );
    let out_props = &tool["outputSchema"]["properties"];
    assert!(
        out_props.get("warnings").is_some(),
        "missing warnings in outputSchema schema={}",
        tool["outputSchema"]
    );
    assert!(
        out_props.get("pointsTruncated").is_some(),
        "missing pointsTruncated in outputSchema schema={}",
        tool["outputSchema"]
    );
    assert!(out_props.get("writtenPointsTruncated").is_some());
    assert!(out_props.get("writtenPointsTotal").is_some());
}

/// T-FIX-2020894 (ISS-MYB1EWIL-7EE5C0): a 100-point bulk write truncates
/// writtenPoints to the default 64-entry window and the truncation warning
/// promises recovery via pointsOffset=64. Replaying the identical write must
/// actually return page 2 of the receipt (points 64..100) even though every
/// point is now unchanged and nothing is applied again.
#[test]
fn written_points_receipt_paging_recovery() {
    let mut d = new_dispatcher();
    open_demo(&mut d);
    let (track_id, _clip_id) = first_track_and_clip(&mut d);
    let points: Vec<Value> = (0..100u64)
        .map(|i| json!({ "tick": 200000 + i * 8, "value": -20.0 + (i as f64) * 0.1 }))
        .collect();
    let write = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({ "trackId": track_id, "lane": "TrackVolume", "points": points }),
    );
    assert_eq!(
        write["status"], "success",
        "100-point write failed: {write}"
    );
    assert_eq!(write["data"]["writtenCount"].as_u64(), Some(100));
    assert_eq!(write["data"]["writtenPointsTotal"].as_u64(), Some(100));
    assert_eq!(write["data"]["writtenPoints"].as_array().unwrap().len(), 64);
    assert_eq!(write["data"]["writtenPointsTruncated"], true);
    let warning = write["data"]["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["code"] == "automationWrittenPointsTruncated")
        .expect("truncation warning")
        .clone();
    assert_eq!(warning["nextPointsOffset"].as_u64(), Some(64));
    assert_eq!(warning["recovery"]["nextOffset"].as_u64(), Some(64));
    let first_page_ids: Vec<String> = write["data"]["writtenPoints"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["pointId"].as_str().unwrap().to_owned())
        .collect();

    // Follow the warning's recovery guidance exactly: replay the same write
    // with pointsOffset=64. Nothing changes, but page 2 must come back.
    let page2 = call_tool(
        &mut d,
        "yeban_edit_automation",
        json!({
            "trackId": track_id,
            "lane": "TrackVolume",
            "points": points,
            "pointsOffset": 64
        }),
    );
    assert_eq!(page2["status"], "success", "replay failed: {page2}");
    assert_eq!(page2["data"]["writtenCount"].as_u64(), Some(0));
    assert_eq!(page2["data"]["writtenPointsTotal"].as_u64(), Some(100));
    assert_eq!(page2["data"]["writtenPointsOffset"].as_u64(), Some(64));
    assert_eq!(page2["data"]["writtenPointsTruncated"], false);
    let page2_points = page2["data"]["writtenPoints"].as_array().unwrap();
    assert_eq!(page2_points.len(), 36, "page 2 receipt missing: {page2}");
    for (offset, entry) in page2_points.iter().enumerate() {
        let i = 64 + offset as u64;
        assert_eq!(entry["tick"].as_u64(), Some(200000 + i * 8));
        assert_eq!(entry["existed"], true);
        assert_eq!(entry["unchanged"], true);
        let expected = -20.0 + (i as f64) * 0.1;
        assert!((entry["value"].as_f64().unwrap() - expected).abs() < 0.01);
        assert!((entry["oldValue"].as_f64().unwrap() - expected).abs() < 0.01);
        assert!(!entry["pointId"].as_str().unwrap().is_empty());
        assert!(!first_page_ids.contains(&entry["pointId"].as_str().unwrap().to_owned()));
    }
}

/// ISS-MY84R2CX-E201FB / ISS-MXSN2N7R-084670 / ISS-MXSY3IGQ-92B828:
/// out-of-duration pitch-bend points and slides stay legal per ADR-0012 D6
/// but must be disclosed with a warning on every write surface.
#[test]
fn pitch_shape_beyond_note_duration_warns_on_add_and_edit() {
    let mut d = new_dispatcher();
    open_demo(&mut d);
    let (track_id, clip_id) = first_track_and_clip(&mut d);
    let resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{
                "kind": "addNotes",
                "notes": [{
                    "pitch": 60,
                    "startTick": 40000,
                    "durationTicks": 480,
                    "velocity": 80,
                    "pitchBendCurve": [[120, 50], [99999, 100]],
                    "slide": { "durationTicks": 99999, "targetPitch": 72 }
                }]
            }]
        }),
    );
    assert_eq!(
        resp["status"], "success",
        "addNotes must stay legal: {resp}"
    );
    let add_warning = resp["data"]["warnings"]
        .as_array()
        .and_then(|warnings| {
            warnings
                .iter()
                .find(|w| w["code"] == "pitchShapeBeyondNoteDuration")
        })
        .unwrap_or_else(|| panic!("missing pitchShapeBeyondNoteDuration on add: {resp}"));
    assert_eq!(add_warning["durationTicks"], json!(480), "{add_warning}");
    assert_eq!(
        add_warning["maxPitchBendTick"],
        json!(99999),
        "{add_warning}"
    );
    assert_eq!(
        add_warning["slideDurationTicks"],
        json!(99999),
        "{add_warning}"
    );
    let note_id = resp["data"]["addedNotes"][0]["noteId"]
        .as_str()
        .expect("noteId")
        .to_owned();

    let point_resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "setPitchBendPoint", "noteId": note_id, "tick": 10000000, "cents": 100 }]
        }),
    );
    assert_eq!(point_resp["status"], "success", "{point_resp}");
    assert!(
        point_resp["data"]["warnings"]
            .as_array()
            .is_some_and(|warnings| warnings
                .iter()
                .any(|w| w["code"] == "pitchShapeBeyondNoteDuration")),
        "out-of-duration setPitchBendPoint must warn: {point_resp}"
    );

    let shape_resp = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "setNotePitchShape", "noteId": note_id, "newPitchBendCurve": [[0, 0], [960, 50]], "newSlide": { "durationTicks": 960, "targetPitch": 72 } }]
        }),
    );
    assert_eq!(shape_resp["status"], "success", "{shape_resp}");
    assert!(
        shape_resp["data"]["warnings"]
            .as_array()
            .is_some_and(|warnings| warnings
                .iter()
                .any(|w| w["code"] == "pitchShapeBeyondNoteDuration")),
        "out-of-duration setNotePitchShape must warn: {shape_resp}"
    );

    let in_range = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{ "kind": "setNotePitchShape", "noteId": note_id, "newPitchBendCurve": [[0, 0], [480, 50]], "newSlide": null }]
        }),
    );
    assert_eq!(in_range["status"], "success", "{in_range}");
    assert!(
        !in_range["data"]["warnings"]
            .as_array()
            .is_some_and(|warnings| warnings
                .iter()
                .any(|w| w["code"] == "pitchShapeBeyondNoteDuration")),
        "in-range curve must not warn: {in_range}"
    );
}
