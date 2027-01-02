//! T-FIX-2020995 / ISS-MYBJQYK2-F01B01: MCP `yeban_import_musicxml` must not
//! report a clean `lossTotal:0` when note/sound performance attributes are
//! silently dropped; adopted `note@dynamics` must reach imported velocities.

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
        "yeban-t2020995-{tag}-{}-{}",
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

#[test]
fn musicxml_attribute_semantics_receipt_discloses_loss_and_note_dynamics() {
    let dir = scratch_dir("attrs");
    let mut domain = Domain::new();
    domain.set_now_ms(0);
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": dir.join("proj.yeban").to_string_lossy(), "create": true }),
    );
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<score-partwise version="4.0">
  <part-list><score-part id="P1"><part-name>Piano</part-name></score-part></part-list>
  <part id="P1">
    <measure number="1">
      <attributes><divisions>1</divisions></attributes>
      <direction><direction-type><words>pedal</words></direction-type>
        <sound damper-pedal="yes" soft-pedal="yes" pizzicato="yes"/>
      </direction>
      <note dynamics="10"><pitch><step>C</step><octave>4</octave></pitch><duration>1</duration></note>
      <note dynamics="200" attack="0.5" release="0.3"><pitch><step>D</step><octave>4</octave></pitch><duration>1</duration></note>
    </measure>
  </part>
</score-partwise>"#;
    let path = dir.join("attrs.musicxml");
    std::fs::write(&path, xml).expect("write musicxml");

    let data = run_tool(
        &mut domain,
        "yeban_import_musicxml",
        json!({ "path": path.to_string_lossy() }),
    );
    let loss_total = data["lossTotal"].as_u64().expect("lossTotal");
    assert!(
        loss_total >= 5,
        "attribute semantics must count as loss: {data}"
    );
    for name in [
        "sound-damper-pedal",
        "sound-soft-pedal",
        "sound-pizzicato",
        "note-attack",
        "note-release",
    ] {
        assert_eq!(
            data["unsupportedElements"][name],
            json!(1),
            "missing unsupportedElements {name}: {data}"
        );
    }
    let warnings = data["warnings"].as_array().expect("warnings array");
    assert!(
        warnings.iter().any(|warning| {
            warning["code"] == json!("musicxmlImportLosses")
                && warning["lossTotal"] == json!(loss_total)
        }),
        "loss must be warned on the receipt: {data}"
    );

    let clip_id = data["clipId"].as_str().expect("clipId").to_owned();
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["clip_pool.full"], "clipId": clip_id }),
    );
    let notes = query["project"]["clip_pool"][&clip_id]["content"]["Midi"]["notes"]
        .as_object()
        .expect("midi notes object");
    let mut pitches_velocities: Vec<(u64, u64)> = notes
        .values()
        .map(|note| {
            (
                note["pitch"].as_u64().expect("pitch"),
                note["velocity"].as_u64().expect("velocity"),
            )
        })
        .collect();
    pitches_velocities.sort_unstable();
    assert_eq!(
        pitches_velocities,
        vec![(60, 13), (62, 127)],
        "note@dynamics=10/200 must import distinct velocities"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
