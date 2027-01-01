//! T-FIX-2020753: an unparseable SFZ binding must not make the project
//! unsavable (ISS-MYAFT3JI-836B9A). Binding stays a trace string like the
//! missing-file case; save/close succeed and disclose the broken binding
//! in `missingSamples` with reason `sfz_unparseable`, so unrelated edits
//! are never trapped.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_result(domain: &mut Domain, name: &str, args: Value) -> Value {
    domain::execute(domain, &call(name, args)).expect("execute tool")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let value = run_result(domain, name, args);
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix-2020753-{tag}-{}-{}",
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

fn write_tone_wav(path: &Path, frames: u32) {
    let data_len = frames * 2;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&48_000u32.to_le_bytes());
    bytes.extend_from_slice(&96_000u32.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..frames {
        let sample = if i % 2 == 0 { 8_000i16 } else { -8_000i16 };
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("write wav");
}

fn find_track_id(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => {
            if let Some(id) = map.get("trackId").and_then(Value::as_str) {
                return Some(id.to_owned());
            }
            map.values().find_map(find_track_id)
        }
        Value::Array(items) => items.iter().find_map(find_track_id),
        _ => None,
    }
}

fn create_and_bind(domain: &mut Domain, dir: &Path, binding: &Path) -> (PathBuf, String) {
    let path = dir.join("proj.yeban");
    let created = run_tool(
        domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "title": "BrokenSfz" }),
    );
    let queried = run_tool(domain, "yeban_query_project", json!({}));
    let track_id = find_track_id(&queried)
        .or_else(|| find_track_id(&created))
        .expect("trackId discoverable");
    run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setTrackSampler", "trackId": track_id,
                      "sampler": binding.to_string_lossy() }],
        }),
    );
    (path, track_id)
}

fn set_volume(domain: &mut Domain, track_id: &str, db: f64) {
    run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "autoMerge": true,
            "ops": [{ "kind": "setParam", "lane": "TrackVolume", "value": db }],
        }),
    );
}

fn assert_broken_disclosed(saved: &Value, binding: &Path) {
    let items = saved["missingSamples"]["items"]
        .as_array()
        .unwrap_or_else(|| panic!("save must carry missingSamples items: {saved}"));
    assert!(
        items.iter().any(|item| {
            item["reason"] == json!("sfz_unparseable")
                && item["binding"]
                    .as_str()
                    .is_some_and(|b| b.contains(&binding.to_string_lossy().into_owned()))
        }),
        "save must disclose the broken binding as sfz_unparseable: {saved}"
    );
}

fn assert_volume_saved(domain: &mut Domain) {
    let queried = run_tool(domain, "yeban_query_project", json!({}));
    let text = serde_json::to_string(&queried).unwrap();
    assert!(
        text.contains("-7.0") || text.contains("\"faderDb\":-7"),
        "unrelated volume edit must survive save/reopen: {queried}"
    );
}

#[test]
fn unparseable_sfz_binding_saves_with_broken_disclosure() {
    let dir = scratch_dir("bad");
    let bad = dir.join("bad.sfz");
    std::fs::write(&bad, "<region> sample=x.wav lokey=999\n").expect("write bad sfz");

    let mut domain = Domain::new();
    let (path, track_id) = create_and_bind(&mut domain, &dir, &bad);
    set_volume(&mut domain, &track_id, -7.0);

    let saved = run_tool(&mut domain, "yeban_save_project", json!({ "force": true }));
    assert_broken_disclosed(&saved, &bad);

    // Close (save-first) must not be trapped either.
    run_tool(&mut domain, "yeban_close_project", json!({}));
    let reopened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    assert_eq!(
        reopened["preflight"]["ok"],
        json!(false),
        "reopen preflight must flag the broken binding: {reopened}"
    );
    assert_volume_saved(&mut domain);
}

#[test]
fn non_sfz_file_binding_saves_with_broken_disclosure() {
    let dir = scratch_dir("nonsfz");
    let notes = dir.join("hostname.txt");
    std::fs::write(&notes, "myhost\n").expect("write non-sfz file");

    let mut domain = Domain::new();
    let (_path, track_id) = create_and_bind(&mut domain, &dir, &notes);
    set_volume(&mut domain, &track_id, -7.0);

    let saved = run_tool(&mut domain, "yeban_save_project", json!({ "force": true }));
    assert_broken_disclosed(&saved, &notes);
    run_tool(&mut domain, "yeban_close_project", json!({}));
}

#[test]
fn externally_corrupted_sfz_still_saves_after_reopen() {
    let dir = scratch_dir("corrupt");
    write_tone_wav(&dir.join("sample.wav"), 12_000);
    let sfz = dir.join("good.sfz");
    std::fs::write(
        &sfz,
        "<region> sample=sample.wav lokey=60 hikey=60 pitch_keycenter=60\n",
    )
    .expect("write good sfz");

    let mut domain = Domain::new();
    let (path, track_id) = create_and_bind(&mut domain, &dir, &sfz);
    run_tool(&mut domain, "yeban_save_project", json!({}));
    run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );

    // External corruption after a clean save: no in-app action caused this.
    std::fs::write(&sfz, "<region> sample=sample.wav lokey=999\n").expect("corrupt sfz");
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    set_volume(&mut domain, &track_id, -7.0);

    let saved = run_tool(&mut domain, "yeban_save_project", json!({ "force": true }));
    assert_broken_disclosed(&saved, &sfz);
    run_tool(&mut domain, "yeban_close_project", json!({}));
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    assert_volume_saved(&mut domain);
}
