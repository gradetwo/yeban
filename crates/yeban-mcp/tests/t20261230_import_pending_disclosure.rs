//! Regression tests (T-86, ISS-MY7W30RM-2CCE6F): direct-import receipts
//! (`yeban_import_midi` / `yeban_import_musicxml`, which commit straight to
//! the main branch) must disclose the pending-proposal set, exactly like
//! propose/merge/save/open receipts already do. Previously they disclosed
//! nothing, so an import could silently move tempo/beats under an open
//! proposal and leave it unmergeable/unauditionable with no signal in the
//! receipt. `yeban_import_beats` with `autoMerge:true` goes through the
//! proposal path and already discloses; pin that too.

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
        "yeban-t86-import-{tag}-{}-{}",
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

struct Fixture {
    domain: Domain,
    dir: PathBuf,
    track_id: String,
    clip_id: String,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let dir = scratch_dir(tag);
        let path = dir.join("proj.yeban");
        let mut domain = Domain::new();
        domain.set_now_ms(0);
        run_tool(
            &mut domain,
            "yeban_open_project",
            json!({ "path": path.to_string_lossy(), "create": true, "bpm": 120,
                    "seed": { "trackCount": 2 } }),
        );
        let query = run_tool(
            &mut domain,
            "yeban_query_project",
            json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
        );
        let master = query["project"]["master_bus_track_id"]
            .as_str()
            .expect("master")
            .to_owned();
        let mut tracks: Vec<String> = query["project"]["tracks"]
            .as_object()
            .expect("tracks")
            .keys()
            .filter(|id| id.as_str() != master)
            .cloned()
            .collect();
        tracks.sort();
        let track_id = tracks[0].clone();
        let created = run_tool(
            &mut domain,
            "yeban_edit_notes",
            json!({
                "trackId": track_id,
                "create": true,
                "clipName": "LeadClip",
                "autoMerge": true,
                "ops": [
                    { "kind": "add", "note": { "pitch": 69, "startTick": 0, "durationTicks": 480, "velocity": 100 } }
                ],
                "placement": { "kind": "add", "startTick": 0, "durationTicks": 1920 }
            }),
        );
        let clip_id = created["clip"]["clipId"]
            .as_str()
            .expect("clipId")
            .to_owned();
        Self {
            domain,
            dir,
            track_id,
            clip_id,
        }
    }

    fn propose_color(&mut self, color: &str) -> String {
        let data = run_tool(
            &mut self.domain,
            "yeban_edit_notes",
            json!({
                "trackId": self.track_id,
                "clipId": self.clip_id,
                "autoMerge": false,
                "ops": [{ "kind": "setTrackColor", "trackId": self.track_id, "color": color }],
            }),
        );
        data["proposal"]["proposalId"]
            .as_str()
            .unwrap_or_else(|| panic!("proposalId missing: {data}"))
            .to_owned()
    }

    fn write_midi(&self) -> PathBuf {
        // Minimal valid SMF format-0 file with one C4 quarter note at tick 0.
        let mut smf = Vec::new();
        smf.extend_from_slice(b"MThd");
        smf.extend_from_slice(&6u32.to_be_bytes());
        smf.extend_from_slice(&0u16.to_be_bytes());
        smf.extend_from_slice(&1u16.to_be_bytes());
        smf.extend_from_slice(&480u16.to_be_bytes());
        let track_data: [u8; 13] = [
            0x00, 0x90, 0x3C, 0x64, // delta=0, NoteOn C4 vel 100
            0x83, 0x60, 0x80, 0x3C, 0x00, // delta=480 (VLQ), NoteOff C4
            0x00, 0xFF, 0x2F, 0x00, // End of Track
        ];
        smf.extend_from_slice(b"MTrk");
        smf.extend_from_slice(&(track_data.len() as u32).to_be_bytes());
        smf.extend_from_slice(&track_data);
        let path = self.dir.join("melody.mid");
        std::fs::write(&path, &smf).expect("write midi");
        path
    }

    fn write_musicxml(&self) -> PathBuf {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<score-partwise version="4.0">
  <part-list><score-part id="P1"><part-name>Piano</part-name></score-part></part-list>
  <part id="P1">
    <measure number="1">
      <attributes><divisions>1</divisions><time><beats>4</beats><beat-type>4</beat-type></time></attributes>
      <note><pitch><step>C</step><octave>4</octave></pitch><duration>1</duration><voice>1</voice></note>
    </measure>
  </part>
</score-partwise>"#;
        let path = self.dir.join("score.musicxml");
        std::fs::write(&path, xml).expect("write musicxml");
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn assert_pending(receipt: &Value, expected_ids: &[String]) {
    let pending = &receipt["pendingProposals"];
    assert!(
        pending.is_object(),
        "receipt must disclose pendingProposals: {receipt}"
    );
    assert_eq!(
        pending["count"],
        json!(expected_ids.len()),
        "pending count: {receipt}"
    );
    let ids: Vec<&str> = pending["proposalIds"]
        .as_array()
        .expect("proposalIds array")
        .iter()
        .map(|id| id.as_str().expect("proposal id string"))
        .collect();
    for expected in expected_ids {
        assert!(
            ids.contains(&expected.as_str()),
            "pending ids {ids:?} must contain {expected}: {receipt}"
        );
    }
    assert_eq!(pending["proposalIdsTruncated"], json!(false), "{receipt}");
    assert_eq!(pending["omittedProposalIdCount"], json!(0), "{receipt}");
    assert!(
        pending["note"]
            .as_str()
            .is_some_and(|note| !note.is_empty()),
        "pending note: {receipt}"
    );
}

#[test]
fn direct_import_receipts_disclose_pending_proposals() {
    let mut fx = Fixture::new("direct");

    // Zero pending: still disclose the empty set, no silent absence.
    let mid = fx.write_midi();
    let clean = run_tool(
        &mut fx.domain,
        "yeban_import_midi",
        json!({ "path": mid.to_string_lossy() }),
    );
    assert_pending(&clean, &[]);

    // One open proposal: both direct imports must name it.
    let pending_id = fx.propose_color("#2C3A63");
    let midi = run_tool(
        &mut fx.domain,
        "yeban_import_midi",
        json!({ "path": mid.to_string_lossy() }),
    );
    assert_eq!(midi["applied"], json!(true), "{midi}");
    assert_pending(&midi, std::slice::from_ref(&pending_id));

    let xml = fx.write_musicxml();
    let musicxml = run_tool(
        &mut fx.domain,
        "yeban_import_musicxml",
        json!({ "path": xml.to_string_lossy() }),
    );
    assert_eq!(musicxml["applied"], json!(true), "{musicxml}");
    assert_pending(&musicxml, std::slice::from_ref(&pending_id));
}

#[test]
fn import_beats_auto_merge_receipt_discloses_remaining_pending() {
    let mut fx = Fixture::new("beats");
    let pending_id = fx.propose_color("#7A3B2E");
    let beats = fx.dir.join("beats.csv");
    std::fs::write(&beats, "0.0\n0.5\n1.0\n1.5\n").expect("write beats");
    let receipt = run_tool(
        &mut fx.domain,
        "yeban_import_beats",
        json!({ "path": beats.to_string_lossy(), "autoMerge": true }),
    );
    assert_eq!(receipt["autoMerged"], json!(true), "{receipt}");
    // The beats proposal itself merged; the pre-existing one remains and
    // must be disclosed, not silently stranded under the new tempo map.
    assert_pending(&receipt, std::slice::from_ref(&pending_id));
}

#[test]
fn direct_import_pending_disclosure_is_bounded() {
    let mut fx = Fixture::new("bounded");
    // MAX_DISCLOSED_PROPOSALS is 32; open one more than that.
    for i in 0..33 {
        let color = if i % 2 == 0 { "#2C3A63" } else { "#7A3B2E" };
        fx.propose_color(color);
    }
    let mid = fx.write_midi();
    let receipt = run_tool(
        &mut fx.domain,
        "yeban_import_midi",
        json!({ "path": mid.to_string_lossy() }),
    );
    let pending = &receipt["pendingProposals"];
    assert_eq!(pending["count"], json!(33), "{receipt}");
    assert_eq!(
        pending["proposalIds"].as_array().expect("ids").len(),
        32,
        "disclosed ids must be bounded: {receipt}"
    );
    assert_eq!(pending["proposalIdsTruncated"], json!(true), "{receipt}");
    assert_eq!(pending["omittedProposalIdCount"], json!(1), "{receipt}");
}
