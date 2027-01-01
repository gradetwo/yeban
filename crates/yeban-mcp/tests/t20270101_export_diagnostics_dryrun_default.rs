//! T-FIX-2021315 / ISS-MYCCL4PA-2E574D: explicit `dryRun:false` in the
//! analyze/preflight/setProjectConfig/zip faces of `yeban_export_diagnostics`
//! must behave as absent (generic MCP clients always send defaults), while
//! `dryRun:true` there still rejects loudly (those faces cannot simulate,
//! so honouring it silently would execute for real).

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let plan = domain::plan(domain, &call).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn run_tool_err_debug(domain: &mut Domain, name: &str, args: Value) -> String {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let err = domain::plan(domain, &call).expect_err("expected plan to fail");
    format!("{err:?}")
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/t2021315-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn write_stereo_wav(path: &Path, frames: usize) {
    let data_bytes = (frames * 4) as u32;
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    buf.extend_from_slice(b"WAVEfmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&44_100u32.to_le_bytes());
    buf.extend_from_slice(&176_400u32.to_le_bytes());
    buf.extend_from_slice(&4u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for i in 0..frames {
        let s = 0.25 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 44_100.0).sin();
        let q = (s * 32767.0) as i16;
        buf.extend_from_slice(&q.to_le_bytes());
        buf.extend_from_slice(&q.to_le_bytes());
    }
    std::fs::write(path, buf).expect("write wav");
}

#[test]
fn explicit_dry_run_false_behaves_as_absent_in_non_match_faces() {
    let dir = scratch_dir("faces");
    let wav = dir.join("tone.wav");
    write_stereo_wav(&wav, 44_100);
    let mut domain = Domain::new();
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": dir.join("proj.yeban").to_string_lossy(), "create": true }),
    );

    // analyze face
    let data = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "analyzeAudioPath": wav.to_string_lossy(), "dryRun": false }),
    );
    assert!(data["durationSec"].as_f64().unwrap() > 0.9, "{data}");

    // preflight face
    let data = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "preflight": true, "dryRun": false }),
    );
    assert!(data.get("ok").is_some(), "{data}");

    // setProjectConfig face
    let data = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "setProjectConfig": { "masterInputTrimDb": -1.0 }, "dryRun": false }),
    );
    assert!(data.get("changed").is_some(), "{data}");

    // zip face: dryRun:false alone (plus outDir) exports the bundle
    let out = dir.join("bundle");
    let data = run_tool(
        &mut domain,
        "yeban_export_diagnostics",
        json!({ "outDir": out.to_string_lossy(), "dryRun": false }),
    );
    assert!(
        data.get("path").is_some() || data.get("zipPath").is_some(),
        "{data}"
    );
}

#[test]
fn dry_run_true_or_non_bool_still_rejects_in_non_match_faces() {
    let dir = scratch_dir("reject");
    let wav = dir.join("tone.wav");
    write_stereo_wav(&wav, 4_410);
    let mut domain = Domain::new();

    for args in [
        json!({ "analyzeAudioPath": wav.to_string_lossy(), "dryRun": true }),
        json!({ "dryRun": true }),
    ] {
        let err = run_tool_err_debug(&mut domain, "yeban_export_diagnostics", args);
        assert!(err.contains("exportDiagnosticsOrphanParameter"), "{err}");
        assert!(err.contains("dryRun"), "{err}");
    }
    // Non-bool dryRun is rejected at ToolCall parse, never silently ignored.
    let err = ToolCall::from_params(Some(&json!({
        "name": "yeban_export_diagnostics",
        "arguments": { "analyzeAudioPath": wav.to_string_lossy(), "dryRun": "false" }
    })))
    .expect_err("non-bool dryRun must reject");
    assert!(format!("{err:?}").contains("dryRun"), "{err:?}");
}

#[test]
fn schema_default_matches_handler_default_true() {
    // Handler defaults dryRun to true in match/wetDry faces; the broadcast
    // schema default must not tell generic clients to send false (which
    // would write calibration for real).
    let catalog = yeban_mcp::tools::catalog();
    let entry = catalog["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .find(|entry| entry["name"] == "yeban_export_diagnostics")
        .expect("tool present");
    assert_eq!(
        entry["inputSchema"]["properties"]["dryRun"]["default"],
        json!(true)
    );
}
