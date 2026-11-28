//! T-FIX-1425: seed.trackCount=N must seed every created track; counts exclude Master.
//! Red-first: before the fix only Track 1 has a seed placement.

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
        "jsonrpc": "2.0", "id": "t1425", "method": "tools/call",
        "params": {"name": name, "arguments": args}
    })
    .to_string();
    let out = d.handle_line(Channel::Http, Some(auth), &line);
    let r = out.response.expect("response");
    assert!(r.error.is_none(), "{name} JSON-RPC error: {:?}", r.error);
    r.result.expect("result")
}

fn create(d: &mut Dispatcher, auth: &str, path: &str, seed: Value) -> Value {
    let r = call(
        d,
        auth,
        "yeban_open_project",
        json!({
            "path": path, "create": true, "title": "T-FIX-1425",
            "bpm": 96.0, "timeSignature": "4/4", "seed": seed,
        }),
    );
    assert_eq!(r["status"], "success", "create: {r}");
    r
}

fn query(d: &mut Dispatcher, auth: &str) -> Value {
    let r = call(d, auth, "yeban_query_project", json!({}));
    assert_eq!(r["status"], "success");
    r
}

#[test]
fn t1425_track_count_three_seeds_every_track_and_counts_exclude_master() {
    let dir = std::env::temp_dir().join(format!("t1425-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("three.yeban").display().to_string();
    let (mut d, auth) = dispatcher();
    let created = create(
        &mut d,
        &auth,
        &path,
        json!({
            "trackCount": 3, "clipName": "Seed", "notes": [],
        }),
    );

    // create response counts only non-Master tracks.
    assert_eq!(
        created["data"]["project"]["trackCount"], 3,
        "create 响应 project.trackCount 只数非 Master 轨: {}",
        created["data"]
    );
    assert_eq!(
        created["data"]["seed"]["trackCount"], 3,
        "create 响应 seed.trackCount 只数非 Master 轨: {}",
        created["data"]["seed"]
    );

    let q = query(&mut d, &auth);
    let p = &q["data"]["project"];
    let tracks = p["tracks"].as_object().expect("tracks");
    let midi: Vec<_> = tracks.values().filter(|t| t["kind"] == "Midi").collect();
    assert_eq!(midi.len(), 3, "3 条 MIDI 轨: {p}");
    for (i, t) in midi.iter().enumerate() {
        let clips = t["clips"].as_object().expect("clips object");
        assert_eq!(clips.len(), 1, "Track {} 必须有种子摆放: {t}", i + 1);
        let pl = clips.values().next().expect("placement");
        assert!(pl["clip_id"].as_str().is_some(), "摆放必须引用片段");
    }
    // Master still queryable, and a non-Master count is exposed.
    let master = &p["master_bus_track_id"];
    assert!(master.as_str().is_some(), "Master 仍可查");
    assert_eq!(
        p["nonMasterTrackCount"], 3,
        "query 必须给不含 Master 的计数: {p}"
    );
    println!("[t1425] 3 MIDI tracks each seeded; create/query counts=3; master queryable PASS");
}

#[test]
fn t1425_default_project_keeps_track_one_and_motif() {
    let dir = std::env::temp_dir().join(format!("t1425-default-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("default.yeban").display().to_string();
    let (mut d, auth) = dispatcher();
    let created = create(&mut d, &auth, &path, json!({}));
    assert_eq!(
        created["data"]["project"]["trackCount"], 1,
        "缺省 1 条非 Master 轨"
    );
    let q = query(&mut d, &auth);
    let p = &q["data"]["project"];
    let midi: Vec<_> = p["tracks"]
        .as_object()
        .expect("tracks")
        .values()
        .filter(|t| t["kind"] == "Midi")
        .collect();
    assert_eq!(midi.len(), 1);
    assert_eq!(midi[0]["name"], "Track 1");
    let clips = midi[0]["clips"].as_object().expect("clips");
    let pl = clips.values().next().expect("placement");
    let cid = pl["clip_id"].as_str().unwrap();
    let pool = &p["clip_pool"][cid];
    assert_eq!(pool["name"], "Motif", "缺省种子片段名不变");
    println!("[t1425] default Track 1 + Motif unchanged PASS");
}
