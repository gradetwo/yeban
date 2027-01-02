//! T-FIX-2021065 (ISS-MYBWVJNF-2C4C7A): MCP `yeban_import_midi` rejects an
//! over-cap SMF early with the existing Refused wording and leaves the project
//! untouched.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::error::Fault;
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::{ErrorCode, ToolCall};
use yeban_midi::import::MAX_IMPORT_NOTES;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args)).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    let value = resp.to_value();
    assert_eq!(value["status"], json!("success"), "{name}: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix-2021065-{tag}-{}-{}",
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

fn over_cap_smf() -> Vec<u8> {
    let mut track = Vec::with_capacity((MAX_IMPORT_NOTES + 1) * 8 + 4);
    for i in 0..=MAX_IMPORT_NOTES {
        let key = (60 + (i % 12)) as u8;
        track.extend_from_slice(&[0x00, 0x90, key, 0x64, 0x00, 0x90, key, 0x00]);
    }
    track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
    let mut out = b"MThd".to_vec();
    out.extend(6u32.to_be_bytes());
    out.extend(0u16.to_be_bytes());
    out.extend(1u16.to_be_bytes());
    out.extend(480u16.to_be_bytes());
    out.extend(b"MTrk");
    out.extend((track.len() as u32).to_be_bytes());
    out.extend_from_slice(&track);
    out
}

#[test]
fn over_cap_import_is_refused_loudly_without_project_mutation() {
    let dir = scratch_dir("refuse");
    let mid = dir.join("oversized.mid");
    std::fs::write(&mid, over_cap_smf()).expect("write over-cap midi");
    let mut domain = Domain::new();
    domain.set_now_ms(0);
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": dir.join("proj.yeban").to_string_lossy(),
            "create": true,
            "seed": { "trackCount": 1, "notes": [] }
        }),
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
    .expect_err("over-cap SMF must be refused");
    match err {
        Fault::Domain {
            code,
            message,
            data,
        } => {
            assert_eq!(code, ErrorCode::Conflict, "{message}");
            assert!(message.contains("导入被拒绝"), "{message}");
            assert!(message.contains("250000"), "{message}");
            assert!(message.contains("拒绝物化落盘"), "{message}");
            assert!(message.contains("请拆分文件后分批导入"), "{message}");
            assert!(data.is_some(), "refusal must keep structured next action");
        }
        Fault::Impl { error } => panic!("expected domain refusal, got {}", error.message),
    }

    let after = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["tracks", "clip_pool"] }),
    );
    assert_eq!(before, after, "rejected import must not mutate project");
    let _ = std::fs::remove_dir_all(&dir);
}
