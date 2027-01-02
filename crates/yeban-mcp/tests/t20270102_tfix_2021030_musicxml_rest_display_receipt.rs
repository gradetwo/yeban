//! T-FIX-2021030 / ISS-MYBQ4BAG-40F636 (MCP repro): importing a MusicXML
//! `<rest>` positioned with `<display-step>` + `<display-octave>` must stay a
//! rest — no phantom note, truthful noteCount/lossTotal — for a normal rest
//! and a measure rest. `<unpitched>` display-pitch control still imports.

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
        "yeban-t2021030-{tag}-{}-{}",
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

fn import_case(tag: &str, second_measure: bool) -> (Value, Vec<(u64, u64, u64)>) {
    let dir = scratch_dir(tag);
    let mut domain = Domain::new();
    domain.set_now_ms(0);
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": dir.join("proj.yeban").to_string_lossy(), "create": true }),
    );
    let (rest, next) = if second_measure {
        (
            r#"<note><rest measure="yes"><display-step>D</display-step><display-octave>4</display-octave></rest><duration>16</duration></note>"#,
            3840u64,
        )
    } else {
        (
            r#"<note><rest><display-step>B</display-step><display-octave>3</display-octave></rest><duration>4</duration></note>"#,
            960u64,
        )
    };
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<score-partwise version="4.0">
  <part-list><score-part id="P1"><part-name>Piano</part-name></score-part></part-list>
  <part id="P1">
    <measure number="1">
      <attributes><divisions>4</divisions></attributes>
      {rest}
      <note><pitch><step>C</step><octave>4</octave></pitch><duration>4</duration></note>
    </measure>
  </part>
</score-partwise>"#
    );
    let path = dir.join(format!("{tag}.musicxml"));
    std::fs::write(&path, xml).expect("write musicxml");

    let data = run_tool(
        &mut domain,
        "yeban_import_musicxml",
        json!({ "path": path.to_string_lossy() }),
    );
    assert_eq!(data["noteCount"], json!(1), "{tag}: {data}");
    assert_eq!(data["lossTotal"], json!(0), "{tag}: {data}");
    assert_eq!(data["ignoredElements"], json!({}), "{tag}: {data}");
    assert_eq!(data["unsupportedElements"], json!({}), "{tag}: {data}");

    let clip_id = data["clipId"].as_str().expect("clipId").to_owned();
    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["clip_pool.full"], "clipId": clip_id }),
    );
    let notes = query["project"]["clip_pool"][&clip_id]["content"]["Midi"]["notes"]
        .as_object()
        .expect("midi notes object");
    let mut tuples: Vec<(u64, u64, u64)> = notes
        .values()
        .map(|note| {
            (
                note["pitch"].as_u64().expect("pitch"),
                note["start_tick"].as_u64().expect("start_tick"),
                note["duration_ticks"].as_u64().expect("duration_ticks"),
            )
        })
        .collect();
    tuples.sort_unstable();
    assert_eq!(tuples, vec![(60, next, 960)], "{tag}: {data}");
    let _ = std::fs::remove_dir_all(&dir);
    (data, tuples)
}

#[test]
fn mcp_positioned_quarter_rest_has_no_phantom_note() {
    import_case("quarter", false);
}

#[test]
fn mcp_positioned_measure_rest_has_no_phantom_note() {
    import_case("measure", true);
}

#[test]
fn mcp_unpitched_display_pitch_still_imports() {
    let dir = scratch_dir("unpitched");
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
      <attributes><divisions>4</divisions></attributes>
      <note><unpitched><display-step>B</display-step><display-octave>3</display-octave></unpitched><duration>4</duration></note>
      <note><pitch><step>C</step><octave>4</octave></pitch><duration>4</duration></note>
    </measure>
  </part>
</score-partwise>"#;
    let path = dir.join("unpitched.musicxml");
    std::fs::write(&path, xml).expect("write musicxml");
    let data = run_tool(
        &mut domain,
        "yeban_import_musicxml",
        json!({ "path": path.to_string_lossy() }),
    );
    assert_eq!(data["noteCount"], json!(2), "{data}");
    assert_eq!(data["lossTotal"], json!(0), "{data}");
    let _ = std::fs::remove_dir_all(&dir);
}
