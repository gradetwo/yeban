//! Regression tests (T-FIX-2020899, ISS-MYB2JRBN-336B6F): importing a
//! MIDI or MusicXML file whose only tempo point sits after tick 0 must
//! keep the project's prevailing base BPM before that point. Previously
//! the shared tempo-adoption kernel fabricated the SMF default 120 BPM
//! as a `SetTempo` op, silently resetting e.g. base_bpm 90 -> 120 and
//! reporting `adoptedTempoBpm: 120.0` with no warning or loss.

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
        "yeban-t2020899-{tag}-{}-{}",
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

fn vlq(mut n: u32) -> Vec<u8> {
    let mut bytes = vec![(n & 0x7f) as u8];
    n >>= 7;
    while n > 0 {
        bytes.insert(0, 0x80 | (n & 0x7f) as u8);
        n >>= 7;
    }
    bytes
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

fn smf(format: u16, ppq: u16, tracks: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"MThd".to_vec();
    out.extend(6u32.to_be_bytes());
    out.extend(format.to_be_bytes());
    out.extend((tracks.len() as u16).to_be_bytes());
    out.extend(ppq.to_be_bytes());
    for t in tracks {
        out.extend(t);
    }
    out
}

fn domain_at_90(tag: &str) -> (Domain, PathBuf) {
    let dir = scratch_dir(tag);
    let mut domain = Domain::new();
    domain.set_now_ms(0);
    let proj = dir.join("proj.yeban");
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": proj.to_string_lossy(), "create": true, "bpm": 90 }),
    );
    (domain, dir)
}

fn assert_base_bpm_kept(domain: &mut Domain, data: &Value) {
    assert_ne!(
        data["adoptedTempoBpm"],
        json!(120.0),
        "late tempo must not report fabricated 120 as adopted: {data}"
    );
    assert!(
        data["adoptedTempoBpm"].is_null() || data["adoptedTempoBpm"] == json!(90.0),
        "adoptedTempoBpm must be null or the prevailing 90: {data}"
    );
    assert_eq!(
        data["adoptedTempoMap"],
        json!({ "3840": 240.0 }),
        "the late 240 BPM point itself must still be adopted: {data}"
    );
    let query = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["bpm", "tempo_map"] }),
    );
    assert_eq!(
        query["project"]["bpm"],
        json!(90.0),
        "base bpm before the first tempo point stays 90: {query}"
    );
}

#[test]
fn midi_late_only_tempo_keeps_prevailing_base_bpm_2020899() {
    let (mut domain, dir) = domain_at_90("midi");
    // Only tempo event: 240 BPM (250000 mpqn) at tick 3840 (ppq 960).
    let meta = track(&[(3840, b"\xff\x51\x03\x03\xd0\x90"), (0, b"\xff\x2f\x00")]);
    let notes = track(&[
        (0, b"\x90\x3c\x64"),
        (960, b"\x80\x3c\x40"),
        (0, b"\xff\x2f\x00"),
    ]);
    let mid = dir.join("late-tempo.mid");
    std::fs::write(&mid, smf(1, 960, &[meta, notes])).expect("write midi");
    let data = run_tool(
        &mut domain,
        "yeban_import_midi",
        json!({ "path": mid.to_string_lossy() }),
    );
    assert_base_bpm_kept(&mut domain, &data);
}

#[test]
fn musicxml_bar2_sound_tempo_keeps_prevailing_base_bpm_2020899() {
    let (mut domain, dir) = domain_at_90("musicxml");
    // Bar 1 has no tempo; bar 2 carries <sound tempo="240"/> at tick 3840.
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<score-partwise version="4.0">
  <part-list><score-part id="P1"><part-name>Piano</part-name></score-part></part-list>
  <part id="P1">
    <measure number="1">
      <attributes><divisions>1</divisions><time><beats>4</beats><beat-type>4</beat-type></time></attributes>
      <note><pitch><step>C</step><octave>4</octave></pitch><duration>4</duration><voice>1</voice></note>
    </measure>
    <measure number="2">
      <direction><direction-type><words>tempo</words></direction-type><sound tempo="240"/></direction>
      <note><pitch><step>D</step><octave>4</octave></pitch><duration>4</duration><voice>1</voice></note>
    </measure>
  </part>
</score-partwise>"#;
    let score = dir.join("late-tempo.musicxml");
    std::fs::write(&score, xml).expect("write musicxml");
    let data = run_tool(
        &mut domain,
        "yeban_import_musicxml",
        json!({ "path": score.to_string_lossy() }),
    );
    assert_base_bpm_kept(&mut domain, &data);
}
