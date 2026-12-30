//! Regression tests (T-FIX-2020344): yeban_move_track dryRun preview,
//! unknown-id classification, sequential moves semantics, bounded errors.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::EntityId;

fn call_tool(dispatcher: &mut Dispatcher, name: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(resp).expect("serialize response")["result"].clone()
}

struct Fixture {
    dispatcher: Dispatcher,
    path: std::path::PathBuf,
}

fn fixture(tag: &str, tracks: usize) -> Fixture {
    let token = BearerToken::generate().token;
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    let path = std::env::temp_dir().join(format!(
        "yeban-move-track-four-{tag}-{}-{}.yeban",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let opened = call_tool(
        &mut dispatcher,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                "seed": { "trackCount": 0 } }),
    );
    assert_eq!(opened["status"], json!("success"), "{opened}");
    let mut fx = Fixture { dispatcher, path };
    // Add tracks in batches through the public edit surface.
    let mut remaining = tracks;
    let mut serial = 0usize;
    while remaining > 0 {
        let batch = remaining.min(64);
        let ops: Vec<Value> = (0..batch)
            .map(|_| {
                serial += 1;
                json!({ "kind": "addTrack",
                        "trackId": EntityId::new().to_canonical_string(),
                        "name": format!("T{serial}"), "trackKind": "Midi" })
            })
            .collect();
        let resp = call_tool(
            &mut fx.dispatcher,
            "yeban_edit_notes",
            json!({ "autoMerge": true, "ops": ops }),
        );
        assert_eq!(resp["status"], json!("success"), "add tracks: {resp}");
        remaining -= batch;
    }
    fx
}

impl Fixture {
    fn order(&mut self) -> Vec<String> {
        let q = call_tool(
            &mut self.dispatcher,
            "yeban_query_project",
            json!({ "fields": ["track_order", "tracks", "master_bus_track_id"],
                    "limit": 1000 }),
        );
        assert_eq!(q["status"], json!("success"), "{q}");
        let project = &q["data"]["project"];
        if let Some(order) = project["track_order"].as_array()
            && !order.is_empty()
        {
            return order
                .iter()
                .filter_map(|id| id.as_str().map(str::to_owned))
                .collect();
        }
        // Empty track_order = default identity-ascending display order.
        let master = project["master_bus_track_id"].as_str().unwrap_or_default();
        let mut ids: Vec<String> = project["tracks"]
            .as_object()
            .expect("tracks")
            .keys()
            .filter(|id| id.as_str() != master)
            .cloned()
            .collect();
        ids.sort();
        ids
    }
    fn master(&mut self) -> String {
        let q = call_tool(
            &mut self.dispatcher,
            "yeban_query_project",
            json!({ "fields": ["master_bus_track_id"], "limit": 10 }),
        );
        q["data"]["project"]["master_bus_track_id"]
            .as_str()
            .expect("master")
            .to_owned()
    }
    fn commit_count(&mut self) -> u64 {
        let q = call_tool(
            &mut self.dispatcher,
            "yeban_query_project",
            json!({ "fields": ["title"], "limit": 10 }),
        );
        q["data"]["historyCommits"]
            .as_u64()
            .or_else(|| q["data"]["commitCount"].as_u64())
            .unwrap_or_else(|| panic!("commit count missing: {q}"))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

const UNKNOWN_ID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

#[test]
fn dry_run_preview_matches_real_run_all_forms() {
    for form in ["single", "moves", "trackOrder"] {
        let mut fx = fixture(form, 8);
        let order = fx.order();
        assert_eq!(order.len(), 8, "{form} order: {order:?}");
        let mut args = match form {
            "single" => json!({ "trackId": order[0], "newIndex": 7 }),
            "moves" => json!({ "moves": [{ "trackId": order[0], "newIndex": 7 }] }),
            _ => {
                let mut rotated = order.clone();
                rotated.rotate_left(1);
                json!({ "trackOrder": rotated })
            }
        };
        args["autoMerge"] = json!(true);
        let mut dry = args.clone();
        dry["dryRun"] = json!(true);
        let preview = call_tool(&mut fx.dispatcher, "yeban_move_track", dry);
        assert_eq!(preview["status"], json!("success"), "{form}: {preview}");
        let data = &preview["data"];
        let block = if data.get("preview").is_some() {
            &data["preview"]
        } else {
            data
        };
        assert_eq!(
            block["projectChanges"],
            json!(true),
            "{form} preview: {preview}"
        );
        assert_ne!(
            block["projectDigestBefore"], block["projectDigestAfter"],
            "{form} preview digest: {preview}"
        );
        let before = fx.commit_count();
        assert_eq!(
            block["commitCountBefore"],
            json!(before),
            "{form}: {preview}"
        );
        let real = call_tool(&mut fx.dispatcher, "yeban_move_track", args);
        assert_eq!(real["status"], json!("success"), "{form}: {real}");
        assert_eq!(
            block["commitCountAfter"],
            json!(fx.commit_count()),
            "{form} preview commitCount vs real {before} -> {}: {preview}",
            fx.commit_count()
        );
    }
    // Without autoMerge the preview still simulates the proposal effect:
    // projectChanges=true with a changed digest, commitCount +1 (the
    // proposal commit), matching the real proposal-creating run.
    let mut fx = fixture("proposal-preview", 8);
    let order = fx.order();
    let preview = call_tool(
        &mut fx.dispatcher,
        "yeban_move_track",
        json!({ "trackId": order[0], "newIndex": 7, "dryRun": true }),
    );
    assert_eq!(preview["status"], json!("success"), "{preview}");
    let data = &preview["data"];
    let block = if data.get("preview").is_some() {
        &data["preview"]
    } else {
        data
    };
    assert_eq!(block["projectChanges"], json!(true), "{preview}");
    assert_ne!(
        block["projectDigestBefore"], block["projectDigestAfter"],
        "{preview}"
    );
    let before = fx.commit_count();
    let real = call_tool(
        &mut fx.dispatcher,
        "yeban_move_track",
        json!({ "trackId": order[0], "newIndex": 7 }),
    );
    assert_eq!(real["status"], json!("success"), "{real}");
    assert_eq!(
        block["commitCountAfter"],
        json!(fx.commit_count()),
        "preview vs real {before} -> {}: {preview}",
        fx.commit_count()
    );
}

#[test]
fn unknown_id_in_moves_and_track_order_is_track_not_found() {
    let mut fx = fixture("unknown", 8);
    let order = fx.order();
    let before = fx.order();
    let commits = fx.commit_count();

    let resp = call_tool(
        &mut fx.dispatcher,
        "yeban_move_track",
        json!({ "moves": [{ "trackId": UNKNOWN_ID, "newIndex": 0 }], "autoMerge": true }),
    );
    assert_eq!(resp["isError"], json!(true), "{resp}");
    assert_eq!(
        resp["error"]["data"]["reason"],
        json!("trackNotFound"),
        "{resp}"
    );

    let mut bad_order = order.clone();
    bad_order[3] = UNKNOWN_ID.to_owned();
    let resp = call_tool(
        &mut fx.dispatcher,
        "yeban_move_track",
        json!({ "trackOrder": bad_order, "autoMerge": true }),
    );
    assert_eq!(resp["isError"], json!(true), "{resp}");
    assert_eq!(
        resp["error"]["data"]["reason"],
        json!("trackNotFound"),
        "{resp}"
    );

    let master = fx.master();
    let resp = call_tool(
        &mut fx.dispatcher,
        "yeban_move_track",
        json!({ "moves": [{ "trackId": master, "newIndex": 0 }], "autoMerge": true }),
    );
    assert_eq!(resp["isError"], json!(true), "{resp}");
    assert_eq!(
        resp["error"]["data"]["reason"],
        json!("masterBusTrackCannotBeMoved"),
        "{resp}"
    );

    assert_eq!(fx.order(), before, "rejects must be atomic");
    assert_eq!(fx.commit_count(), commits);
}

#[test]
fn moves_track_index_resolves_sequentially_without_collapse() {
    let mut fx = fixture("sequential", 8);
    let before = fx.order();
    let moves: Vec<Value> = (0..8)
        .map(|_| json!({ "trackIndex": 0, "newIndex": 7 }))
        .collect();
    let resp = call_tool(
        &mut fx.dispatcher,
        "yeban_move_track",
        json!({ "moves": moves, "autoMerge": true }),
    );
    assert_eq!(resp["status"], json!("success"), "{resp}");
    assert_eq!(
        fx.order(),
        before,
        "sequential composition must be identity"
    );
    let applied = resp["data"]["merge"]["appliedOps"]
        .as_u64()
        .or_else(|| resp["data"]["proposal"]["opCount"].as_u64())
        .unwrap_or_else(|| panic!("appliedOps/opCount missing: {resp}"));
    assert_eq!(applied, 8, "appliedOps must match request: {resp}");
}

#[test]
fn track_order_error_does_not_echo_whole_table() {
    let mut fx = fixture("echo", 200);
    let order = fx.order();
    assert_eq!(order.len(), 200);
    let mut bad_order = order.clone();
    bad_order[100] = UNKNOWN_ID.to_owned();
    let resp = call_tool(
        &mut fx.dispatcher,
        "yeban_move_track",
        json!({ "trackOrder": bad_order, "autoMerge": true }),
    );
    assert_eq!(resp["isError"], json!(true), "{resp}");
    let serialized = resp.to_string();
    assert!(
        serialized.len() < 4096,
        "error response echoes the table: {} bytes",
        serialized.len()
    );

    let mut dup_order = order.clone();
    dup_order[100] = dup_order[0].clone();
    let resp = call_tool(
        &mut fx.dispatcher,
        "yeban_move_track",
        json!({ "trackOrder": dup_order, "autoMerge": true }),
    );
    assert_eq!(resp["isError"], json!(true), "{resp}");
    let serialized = resp.to_string();
    assert!(
        serialized.len() < 4096,
        "duplicate error echoes the table: {} bytes",
        serialized.len()
    );
}

#[test]
#[ignore = "perf measurement, run with --ignored --nocapture"]
fn perf_track_order_512() {
    let mut fx = fixture("perf", 512);
    let order = fx.order();
    assert_eq!(order.len(), 512);
    let median = |mut samples: Vec<f64>| {
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
        samples[samples.len() / 2]
    };
    // rotate-one trackOrder, alternating direction to keep it a real move
    let mut samples = Vec::new();
    for i in 0..7 {
        let mut target = fx.order();
        if i % 2 == 0 {
            target.rotate_left(1);
        } else {
            target.rotate_right(1);
        }
        let start = std::time::Instant::now();
        let resp = call_tool(
            &mut fx.dispatcher,
            "yeban_move_track",
            json!({ "trackOrder": target, "autoMerge": true }),
        );
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(resp["status"], json!("success"), "{resp}");
    }
    eprintln!(
        "PERF rotate-one trackOrder 512 median ms: {:.3}",
        median(samples)
    );
    // full reverse, alternating
    let mut samples = Vec::new();
    for _ in 0..7 {
        let mut target = fx.order();
        target.reverse();
        let start = std::time::Instant::now();
        let resp = call_tool(
            &mut fx.dispatcher,
            "yeban_move_track",
            json!({ "trackOrder": target, "autoMerge": true }),
        );
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(resp["status"], json!("success"), "{resp}");
    }
    eprintln!(
        "PERF reverse trackOrder 512 median ms: {:.3}",
        median(samples)
    );
    // moves 512 by-id sequential rotate
    let mut samples = Vec::new();
    for _ in 0..5 {
        let current = fx.order();
        let moves: Vec<Value> = (0..512)
            .map(|_| json!({ "trackIndex": 0, "newIndex": 511 }))
            .collect();
        let start = std::time::Instant::now();
        let resp = call_tool(
            &mut fx.dispatcher,
            "yeban_move_track",
            json!({ "moves": moves, "autoMerge": true }),
        );
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(resp["status"], json!("success"), "{resp}");
        assert_eq!(fx.order(), current, "512 sequential rotates = identity");
    }
    eprintln!("PERF moves512 sequential median ms: {:.3}", median(samples));
}

#[test]
#[ignore = "perf breakdown"]
fn perf_breakdown_512() {
    let mut fx = fixture("perfbd", 512);
    for (label, extra) in [
        ("dryRun", json!({ "dryRun": true })),
        ("proposal", json!({})),
        ("autoMerge", json!({ "autoMerge": true })),
    ] {
        let mut samples = Vec::new();
        for i in 0..5 {
            let mut target = fx.order();
            if i % 2 == 0 {
                target.rotate_left(1);
            } else {
                target.rotate_right(1);
            }
            let mut args = json!({ "trackOrder": target });
            for (k, v) in extra.as_object().unwrap() {
                args[k] = v.clone();
            }
            let start = std::time::Instant::now();
            let resp = call_tool(&mut fx.dispatcher, "yeban_move_track", args);
            samples.push(start.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(resp["status"], json!("success"), "{label}: {resp}");
            if label != "autoMerge" {
                // undo rotation effect none: proposal/dryRun do not change order,
                // so alternate target each time still differs from current.
            }
        }
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
        eprintln!(
            "PERFBD {label} median ms: {:.3}",
            samples[samples.len() / 2]
        );
    }
}

#[test]
#[ignore = "perf breakdown reverse"]
fn perf_breakdown_reverse_512() {
    let mut fx = fixture("perfrev", 512);
    for (label, extra) in [
        ("dryRun", json!({ "dryRun": true })),
        ("proposal", json!({})),
        ("autoMerge", json!({ "autoMerge": true })),
    ] {
        let mut samples = Vec::new();
        for _ in 0..5 {
            let mut target = fx.order();
            target.reverse();
            let mut args = json!({ "trackOrder": target });
            for (k, v) in extra.as_object().unwrap() {
                args[k] = v.clone();
            }
            let start = std::time::Instant::now();
            let resp = call_tool(&mut fx.dispatcher, "yeban_move_track", args);
            samples.push(start.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(resp["status"], json!("success"), "{label}");
        }
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
        eprintln!(
            "PERFREV {label} median ms: {:.3}",
            samples[samples.len() / 2]
        );
    }
}
