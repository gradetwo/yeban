//! T-FIX-2021110 / ISS-MYC3349N-07C743 (MCP repro): importing a MusicXML score
//! whose one part has an empty or short non-implicit measure must keep later
//! measures aligned with complete parts instead of shifting them earlier.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

type NoteTuple = (u64, u64, u64);
type ClipNotes = (String, Vec<NoteTuple>);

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
        "yeban-t2021110-{tag}-{}-{}",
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

fn query_clip_notes(domain: &mut Domain, clip_id: &str) -> Vec<NoteTuple> {
    let query = run_tool(
        domain,
        "yeban_query_project",
        json!({ "fields": ["clip_pool.full"], "clipId": clip_id }),
    );
    let notes = query["project"]["clip_pool"][clip_id]["content"]["Midi"]["notes"]
        .as_object()
        .expect("midi notes object");
    let mut tuples: Vec<NoteTuple> = notes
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
    tuples
}

fn import_once(
    tag: &str,
    bass_measure_two: &str,
    expected_notes: u64,
    split_tracks: bool,
) -> Vec<ClipNotes> {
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
  <part-list>
    <score-part id="P1"><part-name>Lead</part-name></score-part>
    <score-part id="P2"><part-name>Bass</part-name></score-part>
  </part-list>
  <part id="P1">
    <measure number="1">
      <attributes><divisions>1</divisions><time><beats>4</beats><beat-type>4</beat-type></time></attributes>
      <note><pitch><step>C</step><octave>4</octave></pitch><duration>4</duration><voice>1</voice></note>
    </measure>
    <measure number="2">
      <note><pitch><step>D</step><octave>4</octave></pitch><duration>4</duration><voice>1</voice></note>
    </measure>
    <measure number="3">
      <note><pitch><step>E</step><octave>4</octave></pitch><duration>4</duration><voice>1</voice></note>
    </measure>
  </part>
  <part id="P2">
    <measure number="1">
      <attributes><divisions>1</divisions><time><beats>4</beats><beat-type>4</beat-type></time></attributes>
      <note><pitch><step>C</step><octave>2</octave></pitch><duration>4</duration><voice>1</voice></note>
    </measure>
    <measure number="2">{bass_measure_two}</measure>
    <measure number="3">
      <note><pitch><step>G</step><octave>2</octave></pitch><duration>4</duration><voice>1</voice></note>
    </measure>
  </part>
</score-partwise>"#
    );
    let path = dir.join(format!("{tag}.musicxml"));
    std::fs::write(&path, xml).expect("write musicxml");

    let data = run_tool(
        &mut domain,
        "yeban_import_musicxml",
        json!({ "path": path.to_string_lossy(), "splitTracks": split_tracks }),
    );
    assert_eq!(data["noteCount"], json!(expected_notes), "{tag}: {data}");
    assert_eq!(data["ignoredElements"], json!({}), "{tag}: {data}");
    assert_eq!(data["unsupportedElements"], json!({}), "{tag}: {data}");
    let warnings = data["warnings"].as_array().expect("warnings");
    assert!(
        warnings
            .iter()
            .all(|w| w["code"] == json!("musicxmlImportLosses")),
        "{tag}: padding must not add unrelated warnings: {data}"
    );

    let mut clips = Vec::new();
    if split_tracks {
        for track in data["createdTracks"].as_array().expect("createdTracks") {
            let name = track["name"].as_str().expect("track name").to_owned();
            let clip_id = track["clipId"].as_str().expect("track clipId");
            clips.push((name, query_clip_notes(&mut domain, clip_id)));
        }
    } else {
        let clip_id = data["clipId"].as_str().expect("clipId");
        clips.push(("Merged".to_owned(), query_clip_notes(&mut domain, clip_id)));
    }
    clips.sort_by(|a, b| a.0.cmp(&b.0));
    let _ = std::fs::remove_dir_all(&dir);
    clips
}

#[test]
fn empty_bass_measure_keeps_later_measure_aligned_on_import() {
    let merged = import_once("empty-merged", "", 5, false);
    assert_eq!(
        merged,
        vec![(
            "Merged".to_owned(),
            vec![
                (36, 0, 3840),
                (43, 7680, 3840),
                (60, 0, 3840),
                (62, 3840, 3840),
                (64, 7680, 3840),
            ]
        )]
    );
    let split = import_once("empty-split", "", 5, true);
    assert_eq!(
        split,
        vec![
            ("Bass".to_owned(), vec![(36, 0, 3840), (43, 7680, 3840)]),
            (
                "Lead".to_owned(),
                vec![(60, 0, 3840), (62, 3840, 3840), (64, 7680, 3840)]
            ),
        ]
    );
}

#[test]
fn short_bass_measure_pads_to_bar_and_keeps_later_measure_aligned_on_import() {
    let short = "<note><pitch><step>F</step><octave>2</octave></pitch><duration>1</duration><voice>1</voice></note>";
    let merged = import_once("short-merged", short, 6, false);
    assert_eq!(
        merged,
        vec![(
            "Merged".to_owned(),
            vec![
                (36, 0, 3840),
                (41, 3840, 960),
                (43, 7680, 3840),
                (60, 0, 3840),
                (62, 3840, 3840),
                (64, 7680, 3840),
            ]
        )]
    );
    let split = import_once("short-split", short, 6, true);
    assert_eq!(
        split,
        vec![
            (
                "Bass".to_owned(),
                vec![(36, 0, 3840), (41, 3840, 960), (43, 7680, 3840)]
            ),
            (
                "Lead".to_owned(),
                vec![(60, 0, 3840), (62, 3840, 3840), (64, 7680, 3840)]
            ),
        ]
    );
}
