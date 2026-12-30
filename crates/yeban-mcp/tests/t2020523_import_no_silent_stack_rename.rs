//! Regression tests (T-FIX-2020523):
//! - ISS-MY9ZE7EV-865F64: repeat import onto an explicit trackId that
//!   already carries notes must be a loud CONFLICT, not a silent
//!   overlapping placement/clip stack at tick 0.
//! - ISS-MY9ZE9RF-018D65: a track created by the import itself may adopt
//!   the source FF 03 name (adoptedTrackName disclosed); existing tracks
//!   are never renamed (unit-covered in yeban-midi).

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::error::Fault;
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

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2020523-{tag}-{}-{}",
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

/// Format-0 SMF, PPQ 480, FF 03 name "F0", one C4 note.
fn smf_with_name() -> Vec<u8> {
    let mut track: Vec<u8> = Vec::new();
    track.extend_from_slice(&[0x00, 0xFF, 0x03, 0x02, b'F', b'0']);
    track.extend_from_slice(&[0x00, 0x90, 0x3C, 0x64]);
    track.extend_from_slice(&[0x83, 0x60, 0x80, 0x3C, 0x00]);
    track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
    let mut smf = Vec::new();
    smf.extend_from_slice(b"MThd");
    smf.extend_from_slice(&6u32.to_be_bytes());
    smf.extend_from_slice(&0u16.to_be_bytes());
    smf.extend_from_slice(&1u16.to_be_bytes());
    smf.extend_from_slice(&480u16.to_be_bytes());
    smf.extend_from_slice(b"MTrk");
    smf.extend_from_slice(&(track.len() as u32).to_be_bytes());
    smf.extend_from_slice(&track);
    smf
}

#[test]
fn repeat_import_onto_explicit_track_conflicts_instead_of_stacking() {
    let dir = scratch_dir("stack");
    let path = dir.join("proj.yeban");
    let mut domain = Domain::new();
    domain.set_now_ms(0);
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "seed": { "trackCount": 1 } }),
    );
    let mid = dir.join("format0.mid");
    std::fs::write(&mid, smf_with_name()).expect("write midi");

    // First import without trackId: fresh track, adopts the FF 03 name.
    let first = run_tool(
        &mut domain,
        "yeban_import_midi",
        json!({ "path": mid.to_string_lossy(), "splitTracks": false }),
    );
    let track_id = first["trackId"].as_str().expect("trackId").to_owned();
    assert_eq!(first["adoptedTrackName"], json!("F0"), "{first}");

    // Second import onto the same explicit track: loud CONFLICT.
    let err = domain::plan(
        &domain,
        &call(
            "yeban_import_midi",
            json!({ "path": mid.to_string_lossy(), "trackId": track_id, "splitTracks": false }),
        ),
    )
    .expect_err("repeat import onto non-empty explicit track must conflict");
    match err {
        Fault::Domain { data, .. } => {
            let data = data.expect("conflict data");
            assert_eq!(data["reason"], json!("destinationTrackNotEmpty"), "{data}");
            assert_eq!(data["existingNotes"], json!(1), "{data}");
        }
        Fault::Impl { error } => panic!("expected domain conflict, got {}", error.message),
    }

    let _ = std::fs::remove_dir_all(&dir);
}
