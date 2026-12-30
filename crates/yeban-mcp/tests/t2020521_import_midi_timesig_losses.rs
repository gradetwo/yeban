//! Regression tests (T-FIX-2020521, ISS-MY9ZE6K9-1A379B /
//! ISS-MY9ZE91Z-32ED45): importing a MIDI file into a freshly created
//! project must adopt its time signature (and title/key/copyright), and
//! the receipt must disclose losses instead of silently dropping meta
//! events. Previously the default seed Motif clip made the fresh project
//! count as "already has content", gating adoption off, and the receipt
//! carried no warning even though data.losses recorded the drops.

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
        "yeban-t2020521-{tag}-{}-{}",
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

#[test]
fn fresh_project_import_adopts_meter_title_key_and_discloses_losses_2020521() {
    let dir = scratch_dir("rich");
    let meta = track(&[
        (0, b"\xff\x01\x0dMy MIDI Title"),
        (0, b"\xff\x02\x09Copyright"),
        (0, b"\xff\x03\x06Melody"),
        (0, b"\xff\x07\x04Cue1"),
        (0, b"\xff\x59\x02\x02\x00"),
        (0, b"\xff\x58\x04\x03\x02\x18\x08"),
        (0, b"\xff\x51\x03\x07\xa1\x20"),
        (0, b"\xff\x2f\x00"),
    ]);
    let notes = track(&[
        (0, b"\xf0\x03\x7e\x7f\xf7"),
        (0, b"\x90\x3c\x64"),
        (480, b"\x80\x3c\x40"),
        (0, b"\xff\x2f\x00"),
    ]);
    let mid = dir.join("rich.mid");
    std::fs::write(&mid, smf(1, 480, &[meta, notes])).expect("write midi");

    let mut domain = Domain::new();
    domain.set_now_ms(0);
    let proj = dir.join("proj.yeban");
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": proj.to_string_lossy(), "create": true }),
    );
    let data = run_tool(
        &mut domain,
        "yeban_import_midi",
        json!({ "path": mid.to_string_lossy() }),
    );
    assert_eq!(
        data["adoptedTimeSignature"],
        json!({ "numerator": 3, "denominator": 4 }),
        "3/4 must be adopted into a fresh project: {data}"
    );
    assert_eq!(data["adoptedTitle"], json!("My MIDI Title"), "{data}");
    assert_eq!(data["adoptedCopyright"], json!("Copyright"), "{data}");
    assert_eq!(
        data["adoptedKeySignature"],
        json!({ "sharpsFlats": 2, "isMinor": false }),
        "{data}"
    );
    // Cue point / sysex have no carrier: the receipt must warn, not just
    // bury the count in data.losses.
    let warnings = data["warnings"].as_array().expect("warnings disclosed");
    assert!(
        warnings
            .iter()
            .any(|w| w["code"] == json!("midiImportLosses")),
        "losses warning required: {data}"
    );
    assert!(data["lossTotal"].as_u64().unwrap_or(0) > 0, "{data}");

    let query = run_tool(
        &mut domain,
        "yeban_query_project",
        json!({ "fields": ["time_signature", "title", "key_signature"] }),
    );
    let project = &query["project"];
    assert_eq!(
        project["time_signature"],
        json!({ "numerator": 3, "denominator": 4 }),
        "{query}"
    );
    assert_eq!(project["title"], json!("My MIDI Title"), "{query}");
}
