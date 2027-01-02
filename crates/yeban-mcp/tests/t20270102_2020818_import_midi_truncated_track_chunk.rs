//! Regression test (T-FIX-2020818 / ISS-MYAQJ7WA-921EBB):
//! an `MTrk` chunk whose declared length runs past EOF (complete note payload,
//! missing End-of-Track) must not import as a clean success with `lossTotal:0`.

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
        "yeban-t2020818-{tag}-{}-{}",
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

/// Exact issue fixture (31 bytes): MTrk declares 100 payload bytes but only 9
/// remain (`00 90 3c 64 83 60 80 3c 00`, note 60 on/off, no EOT).
fn truncated_track_chunk_smf() -> Vec<u8> {
    let mut out = b"MThd".to_vec();
    out.extend(6u32.to_be_bytes());
    out.extend(1u16.to_be_bytes());
    out.extend(1u16.to_be_bytes());
    out.extend(480u16.to_be_bytes());
    out.extend(b"MTrk");
    out.extend(100u32.to_be_bytes());
    out.extend_from_slice(&[0x00, 0x90, 0x3C, 0x64, 0x83, 0x60, 0x80, 0x3C, 0x00]);
    out
}

/// Control: same note bytes plus End-of-Track and a truthful track length.
fn complete_track_chunk_smf() -> Vec<u8> {
    let payload = [
        0x00, 0x90, 0x3C, 0x64, 0x83, 0x60, 0x80, 0x3C, 0x00, 0x00, 0xFF, 0x2F, 0x00,
    ];
    let mut out = b"MThd".to_vec();
    out.extend(6u32.to_be_bytes());
    out.extend(1u16.to_be_bytes());
    out.extend(1u16.to_be_bytes());
    out.extend(480u16.to_be_bytes());
    out.extend(b"MTrk");
    out.extend((payload.len() as u32).to_be_bytes());
    out.extend_from_slice(&payload);
    out
}

#[test]
fn truncated_track_chunk_import_is_loud_error_and_does_not_create_track() {
    let dir = scratch_dir("trunc");
    let mid = dir.join("trunc_chunk_complete_note.mid");
    std::fs::write(&mid, truncated_track_chunk_smf()).expect("write midi");

    let mut domain = Domain::new();
    domain.set_now_ms(0);
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": dir.join("proj.yeban").to_string_lossy(), "create": true }),
    );
    let before = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "clip_pool"] }),
    );

    let err = domain::plan(
        &domain,
        &call(
            "yeban_import_midi",
            json!({ "path": mid.to_string_lossy(), "splitTracks": true }),
        ),
    )
    .expect_err("MTrk length beyond EOF must fail import loudly");
    match err {
        Fault::Domain { message, .. } => {
            assert!(message.contains("failed to parse MIDI file"), "{message}");
            assert!(message.contains("chunk MTrk 声明 100 字节"), "{message}");
            assert!(message.contains("只剩 9 字节"), "{message}");
        }
        Fault::Impl { error } => panic!(
            "expected domain invalid-parameter error, got {}",
            error.message
        ),
    }

    let after = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "clip_pool"] }),
    );
    assert_eq!(before, after, "rejected import must not mutate project");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn complete_track_chunk_control_import_succeeds() {
    let dir = scratch_dir("control");
    let mid = dir.join("complete_note.mid");
    std::fs::write(&mid, complete_track_chunk_smf()).expect("write midi");

    let mut domain = Domain::new();
    domain.set_now_ms(0);
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": dir.join("proj.yeban").to_string_lossy(), "create": true }),
    );
    let imported = run_tool(
        &mut domain,
        "yeban_import_midi",
        json!({ "path": mid.to_string_lossy(), "splitTracks": true }),
    );
    assert_eq!(imported["noteCount"], json!(1), "{imported}");
    assert_eq!(imported["lossTotal"], json!(0), "{imported}");
    let _ = std::fs::remove_dir_all(&dir);
}
