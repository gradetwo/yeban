//! T-FIX-2021004 / ISS-MYBNL5KT-0E35CB: MCP `yeban_import_midi` must expose the
//! same skipped-empty/control-track and unmapped-program-change loss stats that
//! the GUI receipt uses, and warn instead of reporting a bare success.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args)).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    let value = resp.to_value();
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn vlq(mut n: u32) -> Vec<u8> {
    let mut out = vec![(n & 0x7f) as u8];
    n >>= 7;
    while n > 0 {
        out.insert(0, 0x80 | (n & 0x7f) as u8);
        n >>= 7;
    }
    out
}

fn track(events: &[(u32, &[u8])]) -> Vec<u8> {
    let mut data = Vec::new();
    for (delta, event) in events {
        data.extend(vlq(*delta));
        data.extend_from_slice(event);
    }
    let mut out = b"MTrk".to_vec();
    out.extend((data.len() as u32).to_be_bytes());
    out.extend(data);
    out
}

fn smf(tracks: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"MThd".to_vec();
    out.extend(6u32.to_be_bytes());
    out.extend(1u16.to_be_bytes());
    out.extend((tracks.len() as u16).to_be_bytes());
    out.extend(480u16.to_be_bytes());
    for t in tracks {
        out.extend(t);
    }
    out
}

#[test]
fn mcp_import_midi_receipt_discloses_skipped_track_and_unmapped_program() {
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "yeban-t2021004-mcp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let notes_a = track(&[
        (0, &[0x90, 0x3C, 0x64]),
        (480, &[0x80, 0x3C, 0x40]),
        (0, b"\xff\x2f\x00"),
    ]);
    let notes_b = track(&[
        (0, &[0xC1, 0x28]), // Program Change 40
        (0, &[0x91, 0x40, 0x64]),
        (480, &[0x81, 0x40, 0x40]),
        (0, b"\xff\x2f\x00"),
    ]);
    let empty = track(&[(0, b"\xff\x2f\x00")]);
    let mid = dir.join("empty-plus-program.mid");
    std::fs::write(&mid, smf(&[notes_a, notes_b, empty])).expect("write midi");

    let mut domain = Domain::new();
    domain.set_now_ms(0);
    let proj = dir.join("proj.yeban");
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": proj.to_string_lossy(), "create": true }),
    );
    let data = run_tool(
        &mut domain,
        "yeban_import_midi",
        json!({ "path": mid.to_string_lossy() }),
    );
    assert_eq!(data["noteCount"], json!(2), "{data}");
    assert_eq!(data["skippedEmptyTracks"], json!(1), "{data}");
    assert_eq!(data["skippedControlTracks"], json!(0), "{data}");
    assert_eq!(data["unmappedProgramChanges"], json!(1), "{data}");
    assert_eq!(data["losses"]["empty_tracks_skipped"], json!(1), "{data}");
    assert_eq!(data["losses"]["control_tracks_skipped"], json!(0), "{data}");
    assert_eq!(
        data["losses"]["unmapped_program_changes"],
        json!(1),
        "{data}"
    );
    assert!(data["lossTotal"].as_u64().unwrap_or(0) >= 2, "{data}");
    assert!(
        data["createdTrackCount"].as_u64().unwrap_or(0) >= 1,
        "createdTrackCount must be reported: {data}"
    );
    assert!(
        data["createdClipCount"].as_u64().unwrap_or(0) >= 1,
        "createdClipCount must be reported: {data}"
    );
    let warnings = data["warnings"].as_array().expect("warnings disclosed");
    let warning = warnings
        .iter()
        .find(|w| w["code"] == json!("midiImportLosses"))
        .expect("midiImportLosses warning required");
    assert_eq!(warning["skippedEmptyTracks"], json!(1), "{warning}");
    assert_eq!(warning["unmappedProgramChanges"], json!(1), "{warning}");
}
