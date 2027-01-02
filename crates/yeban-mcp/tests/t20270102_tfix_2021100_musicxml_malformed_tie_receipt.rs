//! T-FIX-2021100 / ISS-MYC0TP5H-6BBBE5: MCP `yeban_import_musicxml` must
//! not report a clean `lossTotal:0` when a malformed/dangling tie is
//! dropped; a legal tie pair still merges and stays clean.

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

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2021100-{tag}-{}-{}",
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

fn import(tag: &str, notes: &str) -> Value {
    let dir = scratch_dir(tag);
    let mut domain = Domain::new();
    domain.set_now_ms(0);
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": dir.join("proj.yeban").to_string_lossy(), "create": true }),
    );
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<score-partwise version="4.0">
  <part-list><score-part id="P1"><part-name>Piano</part-name></score-part></part-list>
  <part id="P1">
    <measure number="1">
      <attributes><divisions>1</divisions></attributes>
      {notes}
    </measure>
  </part>
</score-partwise>"#
    );
    let path = dir.join("tie.musicxml");
    std::fs::write(&path, xml).expect("write musicxml");
    let data = run_tool(
        &mut domain,
        "yeban_import_musicxml",
        json!({ "path": path.to_string_lossy() }),
    );
    let _ = std::fs::remove_dir_all(&dir);
    data
}

fn note(step: &str, tie: &str) -> String {
    format!(
        "<note><pitch><step>{step}</step><octave>4</octave></pitch>\
         <duration>2</duration>{tie}</note>"
    )
}

#[test]
fn malformed_tie_import_discloses_loss_on_receipt() {
    // Pitch-mismatched pair: C4 tie-start, D4 tie-stop.
    let data = import(
        "mismatch",
        &format!(
            "{}{}",
            note("C", r#"<tie type="start"/>"#),
            note("D", r#"<tie type="stop"/>"#)
        ),
    );
    assert_eq!(data["noteCount"], json!(2), "{data}");
    let loss_total = data["lossTotal"].as_u64().expect("lossTotal");
    assert!(loss_total > 0, "malformed tie must count as loss: {data}");
    assert_eq!(
        data["unsupportedElements"]["malformed-tie"],
        json!(2),
        "both unhonored markers must be named: {data}"
    );
    let warnings = data["warnings"].as_array().expect("warnings array");
    assert!(
        warnings.iter().any(|warning| {
            warning["code"] == json!("musicxmlImportLosses")
                && warning["lossTotal"] == json!(loss_total)
        }),
        "loss must be warned on the receipt: {data}"
    );
}

#[test]
fn legal_tie_import_stays_clean() {
    let data = import(
        "legal",
        &format!(
            "{}{}",
            note("C", r#"<tie type="start"/>"#),
            note("C", r#"<tie type="stop"/>"#)
        ),
    );
    assert_eq!(data["noteCount"], json!(1), "{data}");
    assert_eq!(data["lossTotal"], json!(0), "{data}");
    assert!(
        data["unsupportedElements"].get("malformed-tie").is_none(),
        "{data}"
    );
}
