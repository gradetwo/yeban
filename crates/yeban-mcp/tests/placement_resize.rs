//! T-FIX-1424: `placement.kind:"resize"` end-to-end criteria via tools/call.
//! Red-first: before the fix the dispatcher rejects the unknown kind.

#![allow(unused)]

use serde_json::{Value, json};
use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn dispatcher() -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut d = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    d.domain_mut().set_now_ms(1_760_000_000_000);
    (d, auth)
}

fn call(d: &mut Dispatcher, auth: &str, name: &str, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0", "id": "t1424", "method": "tools/call",
        "params": {"name": name, "arguments": args}
    })
    .to_string();
    let out = d.handle_line(Channel::Http, Some(auth), &line);
    let r = out.response.expect("response");
    assert!(r.error.is_none(), "{name} JSON-RPC error: {:?}", r.error);
    r.result.expect("result")
}

fn project(d: &mut Dispatcher, auth: &str) -> Value {
    let r = call(d, auth, "yeban_query_project", json!({}));
    assert_eq!(r["status"], "success");
    r["data"]["project"].clone()
}

fn midi_track_id(p: &Value) -> String {
    p["tracks"]
        .as_object()
        .unwrap()
        .values()
        .find(|t| t["kind"] == "Midi")
        .expect("MIDI track")["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn placement(p: &Value) -> (String, String, u64, u64) {
    let track = p["tracks"]
        .as_object()
        .unwrap()
        .values()
        .find(|t| t["kind"] == "Midi")
        .expect("MIDI track");
    let pl = track["clips"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .expect("placement");
    (
        pl["clip_id"].as_str().unwrap().to_owned(),
        pl["id"].as_str().unwrap().to_owned(),
        pl["duration_ticks"].as_u64().unwrap(),
        pl["start_tick"].as_u64().unwrap(),
    )
}

#[test]
fn t1424_resize_changes_duration_in_one_call_keeping_identity() {
    let dir = std::env::temp_dir().join(format!("t1424-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("resize.yeban");
    let (mut d, auth) = dispatcher();
    // NOTE: seed.notes must be non-empty — T-FIX-827 made an explicit empty
    // `notes: []` create no clip and no placement, so `placement()` below
    // would panic before ever reaching resize. One note is enough: the seed
    // placement is always one bar (3840 ticks at 4/4) regardless of note count.
    let created = call(
        &mut d,
        &auth,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(), "create": true,
            "title": "T-FIX-1424", "bpm": 96.0, "timeSignature": "4/4",
            "seed": {"trackCount": 1, "clipName": "Seed", "notes": [{"pitch": 60, "durationTicks": 960}]},
        }),
    );
    assert_eq!(created["status"], "success", "{created}");

    let p = project(&mut d, &auth);
    let (cid, pid, old_dur, old_start) = placement(&p);
    let tid = midi_track_id(&p);
    assert_eq!(old_dur, 3840, "种子摆放 1 小节");
    println!("[t1424] before id={pid} dur={old_dur} start={old_start}");

    let resized = call(
        &mut d,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": tid,
            "clipId": cid.clone(),
            "ops": [],
            "placement": {
                "kind": "resize",
                "placementId": pid,
                "durationTicks": 61440,
            },
            "autoMerge": true,
        }),
    );
    assert_eq!(resized["status"], "success", "resize 必须成功: {resized}");

    let after = project(&mut d, &auth);
    let (_cid2, pid2, dur2, start2) = placement(&after);
    assert_eq!(pid2, pid, "placementId 不变");
    assert_eq!(start2, old_start, "startTick 不变");
    assert_eq!(dur2, 61440, "query 读回新时长");
    println!("[t1424] after id={pid2} dur={dur2} start={start2} PASS");
}

#[test]
fn t1424_resize_rejects_invalid_duration_and_unknown_placement() {
    let dir = std::env::temp_dir().join(format!("t1424-reject-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("reject.yeban");
    let (mut d, auth) = dispatcher();
    // NOTE: seed.notes must be non-empty — see the comment in
    // `t1424_resize_changes_duration_in_one_call_keeping_identity` (T-FIX-827:
    // explicit `notes: []` creates no clip/placement).
    let created = call(
        &mut d,
        &auth,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(), "create": true,
            "title": "T-FIX-1424 reject", "bpm": 96.0, "timeSignature": "4/4",
            "seed": {"trackCount": 1, "clipName": "Seed", "notes": [{"pitch": 60, "durationTicks": 960}]},
        }),
    );
    assert_eq!(created["status"], "success");
    let p = project(&mut d, &auth);
    let (cid, pid, old_dur, _start) = placement(&p);
    let tid = midi_track_id(&p);

    // 0 tick → 响亮拒绝，摆放不变。
    let bad = call(
        &mut d,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": tid.clone(),
            "clipId": cid.clone(),
            "ops": [],
            "placement": {"kind": "resize", "placementId": pid, "durationTicks": 0},
            "autoMerge": true,
        }),
    );
    assert_eq!(bad["status"], "error", "0 tick 必须拒绝: {bad}");
    let after = project(&mut d, &auth);
    assert_eq!(placement(&after).2, old_dur, "拒绝后摆放不变");

    // 不存在的 placementId → 响亮拒绝。
    let missing = call(
        &mut d,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": tid,
            "clipId": cid.clone(),
            "ops": [],
            "placement": {
                "kind": "resize",
                "placementId": "01J8ZQ000000000000000000MI",
                "durationTicks": 9600,
            },
            "autoMerge": true,
        }),
    );
    assert_eq!(
        missing["status"], "error",
        "不存在的摆放必须拒绝: {missing}"
    );
    println!("[t1424] invalid duration + unknown placement rejected PASS");
}
