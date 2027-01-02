//! T-FIX-2020850 / ISS-MYAVZ9PY-818740:
//! marker-derived `SectionV3` start/end ticks must obey `MAX_TIMELINE_TICK`
//! (100_000_000) just like notes and tempo points. Before the fix, importing
//! an SMF with `Intro@0` and `End@100_000_000` at PPQ 480 doubled the ticks
//! to 200_000_000 and persisted an out-of-cap section with no warning.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_tool(dispatcher: &mut Dispatcher, tool: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    let value = serde_json::to_value(resp).expect("serialize response");
    value["result"].clone()
}

fn ok(dispatcher: &mut Dispatcher, tool: &str, args: Value) -> Value {
    let result = call_tool(dispatcher, tool, args);
    assert_eq!(result["status"], "success", "{tool} failed: {result}");
    result["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2020850-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn vlq(mut value: u32) -> Vec<u8> {
    let mut bytes = vec![(value & 0x7F) as u8];
    value >>= 7;
    while value > 0 {
        bytes.push(((value & 0x7F) as u8) | 0x80);
        value >>= 7;
    }
    bytes.reverse();
    bytes
}

fn marker_event(name: &str) -> Vec<u8> {
    let mut out = vec![0xFF, 0x06];
    out.extend(vlq(name.len() as u32));
    out.extend_from_slice(name.as_bytes());
    out
}

/// Format-1 SMF with a conductor track carrying `markers` at absolute ticks
/// and one note track with a single C4 quarter note.
fn marker_smf(ppq: u16, markers: &[(u32, &str)]) -> Vec<u8> {
    let mut conductor = Vec::new();
    let mut prev = 0u32;
    for &(tick, name) in markers {
        conductor.extend(vlq(tick - prev));
        conductor.extend(marker_event(name));
        prev = tick;
    }
    conductor.extend([0x00, 0xFF, 0x2F, 0x00]);

    let mut notes = Vec::new();
    notes.extend([0x00, 0x90, 0x3C, 0x64]);
    notes.extend(vlq(u32::from(ppq)));
    notes.extend([0x80, 0x3C, 0x00, 0x00, 0xFF, 0x2F, 0x00]);

    let mut out = b"MThd".to_vec();
    out.extend(6u32.to_be_bytes());
    out.extend(1u16.to_be_bytes()); // format 1
    out.extend(2u16.to_be_bytes()); // two tracks
    out.extend(ppq.to_be_bytes());
    for payload in [&conductor, &notes] {
        out.extend(b"MTrk");
        out.extend((payload.len() as u32).to_be_bytes());
        out.extend(payload);
    }
    out
}

/// Format-1 PPQ 960 SMF whose single note ends exactly at
/// `MAX_TIMELINE_TICK`, with an `Intro` marker at tick 0. This yields one
/// section `[0, 100_000_000]` — exactly at the cap, not over it.
fn at_cap_section_smf() -> Vec<u8> {
    let mut conductor = vec![0x00, 0xFF, 0x06, 5];
    conductor.extend_from_slice(b"Intro");
    conductor.extend([0x00, 0xFF, 0x2F, 0x00]);

    let mut notes = vec![0x00, 0x90, 0x3C, 0x64];
    notes.extend(vlq(100_000_000));
    notes.extend([0x80, 0x3C, 0x00, 0x00, 0xFF, 0x2F, 0x00]);

    let mut out = b"MThd".to_vec();
    out.extend(6u32.to_be_bytes());
    out.extend(1u16.to_be_bytes());
    out.extend(2u16.to_be_bytes());
    out.extend(960u16.to_be_bytes());
    for payload in [&conductor, &notes] {
        out.extend(b"MTrk");
        out.extend((payload.len() as u32).to_be_bytes());
        out.extend(payload);
    }
    out
}

fn sections(dispatcher: &mut Dispatcher) -> Vec<Value> {
    let queried = ok(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["sections"] }),
    );
    queried["project"]["sections"]
        .as_object()
        .expect("sections object")
        .values()
        .cloned()
        .collect()
}

fn open_scratch(dispatcher: &mut Dispatcher, path: &Path) {
    let _opened = ok(
        dispatcher,
        "yeban_open_project",
        json!({
            "path": path.to_string_lossy(),
            "create": true,
            "seed": { "trackCount": 1 }
        }),
    );
}

fn save_close_reopen(dispatcher: &mut Dispatcher, path: &Path) {
    let _ = ok(dispatcher, "yeban_save_project", json!({}));
    let _ = ok(
        dispatcher,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let _ = ok(
        dispatcher,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
}

fn assert_over_cap_rejected(dispatcher: &mut Dispatcher, smf: &[u8], expected_value: u64) {
    let dir = scratch_dir("over");
    let mid = dir.join("over.mid");
    std::fs::write(&mid, smf).expect("write midi");
    let proj = dir.join("proj.yeban");
    open_scratch(dispatcher, &proj);

    let before = ok(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "sections", "clip_pool"] }),
    );
    let result = call_tool(
        dispatcher,
        "yeban_import_midi",
        json!({ "path": mid.to_string_lossy() }),
    );
    assert_eq!(result["status"], json!("error"), "{result}");
    assert_eq!(result["error"]["code"], json!("OUT_OF_RANGE"), "{result}");
    let data = &result["error"]["data"];
    assert_eq!(data["reason"], json!("sectionTickOutOfRange"), "{result}");
    assert_eq!(data["field"], json!("section.end_tick"), "{result}");
    assert_eq!(data["value"], json!(expected_value), "{result}");
    assert_eq!(data["max"], json!(100_000_000), "{result}");

    let after = ok(
        dispatcher,
        "yeban_query_project",
        json!({ "fields": ["tracks", "sections", "clip_pool"] }),
    );
    assert_eq!(before, after, "rejected import must not mutate project");
    assert!(sections(dispatcher).is_empty());

    save_close_reopen(dispatcher, &proj);
    assert!(
        sections(dispatcher).is_empty(),
        "save+reopen must not retain an out-of-cap section"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn import_midi_rejects_raw_and_scaled_over_cap_marker_sections() {
    // Raw over-cap at 960 PPQ: 100_000_001 stays 100_000_001.
    let mut d = new_dispatcher();
    let raw = marker_smf(960, &[(0, "Intro"), (100_000_001, "End")]);
    assert_over_cap_rejected(&mut d, &raw, 100_000_001);

    // Scaled over-cap: PPQ 480 doubles 100_000_000 to 200_000_000.
    let mut d = new_dispatcher();
    let scaled = marker_smf(480, &[(0, "Intro"), (100_000_000, "End")]);
    assert_over_cap_rejected(&mut d, &scaled, 200_000_000);

    // Scaled just over the cap: 50_000_001 * 2 = 100_000_002.
    let mut d = new_dispatcher();
    let scaled_edge = marker_smf(480, &[(0, "Intro"), (50_000_001, "End")]);
    assert_over_cap_rejected(&mut d, &scaled_edge, 100_000_002);
}

#[test]
fn import_midi_accepts_section_end_at_cap_and_persists_it() {
    let mut d = new_dispatcher();
    let dir = scratch_dir("atcap");
    let mid = dir.join("atcap.mid");
    // 960 PPQ: no scaling; Intro spans [0, 100_000_000) exactly at the cap.
    std::fs::write(&mid, at_cap_section_smf()).expect("write midi");
    let proj = dir.join("proj.yeban");
    open_scratch(&mut d, &proj);

    let imported = ok(
        &mut d,
        "yeban_import_midi",
        json!({ "path": mid.to_string_lossy() }),
    );
    assert_eq!(imported["applied"], json!(true), "{imported}");
    let found = sections(&mut d);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["name"], json!("Intro"));
    assert_eq!(found[0]["start_tick"], json!(0));
    assert_eq!(found[0]["end_tick"], json!(100_000_000));

    save_close_reopen(&mut d, &proj);
    let reopened = sections(&mut d);
    assert_eq!(reopened.len(), 1, "{reopened:?}");
    assert_eq!(reopened[0]["name"], json!("Intro"));
    assert_eq!(reopened[0]["start_tick"], json!(0));
    assert_eq!(reopened[0]["end_tick"], json!(100_000_000));
    let _ = std::fs::remove_dir_all(&dir);
}
