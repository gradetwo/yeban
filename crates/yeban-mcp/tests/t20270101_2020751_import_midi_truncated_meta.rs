//! Regression test (T-FIX-2020751): `yeban_import_midi` must not accept a
//! truncated meta event as a clean success (`applied:true`, `lossTotal:0`,
//! adopted track name) and must not create an empty track/clip for it.
//! The issue fixture is an SMF format-0 / PPQ 480 file whose track-name meta
//! declares VLQ length `0x0FFFFFFF` but has only `"abc"` left in the track.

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
        "yeban-t2020751-{tag}-{}-{}",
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

fn truncated_meta_smf() -> Vec<u8> {
    let mut out = b"MThd".to_vec();
    out.extend(6u32.to_be_bytes());
    out.extend(0u16.to_be_bytes()); // format 0
    out.extend(1u16.to_be_bytes()); // one track
    out.extend(480u16.to_be_bytes());
    let payload: &[u8] = &[
        0x00, // delta 0
        0xFF, 0x03, // track-name meta
        0xFF, 0xFF, 0xFF, 0x7F, // VLQ 0x0FFFFFFF, far past track end
        b'a', b'b', b'c', // only 3 payload bytes actually present
    ];
    out.extend(b"MTrk");
    out.extend((payload.len() as u32).to_be_bytes());
    out.extend(payload);
    out
}

#[test]
fn truncated_meta_import_is_loud_error_and_does_not_create_track() {
    let dir = scratch_dir("meta");
    let mid = dir.join("truncated-meta.mid");
    std::fs::write(&mid, truncated_meta_smf()).expect("write midi");

    let mut domain = Domain::new();
    domain.set_now_ms(0);
    let proj = dir.join("proj.yeban");
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": proj.to_string_lossy(), "create": true }),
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
            json!({ "path": mid.to_string_lossy() }),
        ),
    )
    .expect_err("truncated meta must fail import loudly");
    match err {
        Fault::Domain { message, .. } => {
            assert!(
                message.contains("failed to parse MIDI file"),
                "error should name the failed MIDI parse: {message}"
            );
            assert!(
                message.contains("truncated meta event") && message.contains("0x03"),
                "error should loudly identify the truncated track-name meta: {message}"
            );
        }
        Fault::Impl { error } => panic!(
            "expected domain invalid-parameter error, got {}",
            error.message
        ),
    }

    // The failed import was rejected during planning: project tracks/clips are
    // untouched and no empty track/clip was added.
    let after = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "clip_pool"] }),
    );
    assert_eq!(before, after, "failed import must not mutate the project");

    let _ = std::fs::remove_dir_all(&dir);
}
