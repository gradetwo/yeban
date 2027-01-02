//! T-FIX-2020926: missing #include warnings from SFZ load must propagate as
//! loud warnings to bind, render_master, export_stems and save/reopen
//! preflight (partial instrument must not look like a complete clean load).
//! Complete SFZ must stay warning-free.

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
        "yeban-tfix-2020926-{tag}-{}-{}",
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

fn warnings_text(value: &Value) -> String {
    value
        .get("warnings")
        .cloned()
        .unwrap_or(Value::Null)
        .to_string()
}

fn assert_include_warning(value: &Value, surface: &str) {
    let warnings = warnings_text(value);
    assert!(
        warnings.contains("sfzParserWarning"),
        "{surface}: missing sfzParserWarning in warnings={warnings}; full={value}"
    );
    assert!(
        warnings.contains("nope.sfz"),
        "{surface}: warning must name the skipped include nope.sfz, warnings={warnings}"
    );
}

fn assert_no_include_warning(value: &Value, surface: &str) {
    let warnings = warnings_text(value);
    assert!(
        !warnings.contains("sfzParserWarning") && !warnings.contains("nope.sfz"),
        "{surface}: complete SFZ must not emit an include warning: {warnings}"
    );
}

fn run_case(tag: &str, include_body: &str) -> (Domain, PathBuf, String) {
    let dir = scratch_dir(tag);
    write_tone_wav(&dir.join("sample.wav"), 12_000);
    let sfz = dir.join("instrument.sfz");
    std::fs::write(&sfz, include_body).expect("write sfz");
    let mut domain = Domain::new();
    let path = dir.join("proj.yeban");
    let created = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy(), "create": true, "title": tag }),
    );
    let queried = run_tool(&mut domain, "yeban_query_project", json!({}));
    let track_id = find_track_id(&queried)
        .or_else(|| find_track_id(&created))
        .expect("trackId discoverable");
    (domain, path, track_id)
}

fn setup_note_and_placement(domain: &mut Domain, track_id: &str, pitch: u8) {
    let added = run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "create": true, "autoMerge": true, "clipName": "C",
            "ops": [{ "kind": "add", "note": { "startTick": 0, "pitch": pitch, "durationTicks": 480 } }],
        }),
    );
    let clip_id = added["clip"]["clipId"].as_str().expect("clipId").to_owned();
    run_tool(
        domain,
        "yeban_edit_notes",
        json!({
            "clipId": clip_id, "autoMerge": true, "ops": [],
            "placement": { "kind": "add", "startTick": 0, "trackId": track_id },
        }),
    );
}

fn assert_all_surfaces(
    tag: &str,
    sfz_body: &str,
    expect_include: bool,
    expect_load_success: bool,
    pitch: u8,
) {
    let (mut domain, path, track_id) = run_case(tag, sfz_body);
    let dir = path.parent().expect("parent").to_path_buf();
    let sfz = dir.join("instrument.sfz");

    let load_result = run_result(
        &mut domain,
        "yeban_load_sfz",
        json!({ "path": sfz.to_string_lossy() }),
    );
    if expect_include && !expect_load_success {
        assert_eq!(
            load_result["status"],
            json!("error"),
            "only-include SFZ must not be a silent success: {load_result}"
        );
        let text = load_result.to_string();
        assert!(
            text.contains("sfzNoRegions") && text.contains("nope.sfz"),
            "zero-region load refusal must still name skipped include nope.sfz: {load_result}"
        );
    } else {
        let loaded = run_tool(
            &mut domain,
            "yeban_load_sfz",
            json!({ "path": sfz.to_string_lossy() }),
        );
        if expect_include {
            assert_include_warning(&loaded, "load_sfz");
            assert!(
                loaded["includeIssueCount"].as_u64().unwrap_or(0) >= 1,
                "load_sfz must disclose includeIssueCount: {loaded}"
            );
        } else {
            assert_no_include_warning(&loaded, "load_sfz");
        }
    }

    let bound = run_tool(
        &mut domain,
        "yeban_edit_notes",
        json!({
            "autoMerge": true,
            "ops": [{ "kind": "setTrackSampler", "trackId": track_id,
                      "sampler": sfz.to_string_lossy() }],
        }),
    );
    if expect_include {
        assert_include_warning(&bound, "setTrackSampler/bind");
    } else {
        assert_no_include_warning(&bound, "setTrackSampler/bind");
    }

    setup_note_and_placement(&mut domain, &track_id, pitch);

    let rendered = run_result(
        &mut domain,
        "yeban_render_master",
        json!({
            "format": "wav", "frames": 9600, "sampleRate": 48000,
            "path": dir.join("master.wav").to_string_lossy(), "overwrite": true,
        }),
    );
    if expect_include && !expect_load_success {
        if rendered["status"] == json!("success") {
            assert_include_warning(&rendered["data"], "render_master");
        } else {
            let text = rendered.to_string();
            assert!(
                text.contains("nope.sfz") && text.contains("sfzNoRegions"),
                "zero-region render must refuse loudly naming nope.sfz: {rendered}"
            );
        }
    } else {
        assert_eq!(
            rendered["status"],
            json!("success"),
            "render failed: {rendered}"
        );
        let render_data = &rendered["data"];
        if expect_include {
            assert_include_warning(render_data, "render_master");
            assert_eq!(
                render_data["diagnostics"]["ok"],
                json!(false),
                "render diagnostics must not be ok: {render_data}"
            );
            assert_include_warning(&render_data["diagnostics"], "render_master.diagnostics");
        } else {
            assert_no_include_warning(render_data, "render_master");
        }
    }

    let stems_out = dir.join("stems");
    std::fs::create_dir_all(&stems_out).expect("stems dir");
    let stems_result = run_result(
        &mut domain,
        "yeban_export_stems",
        json!({ "outDir": stems_out.to_string_lossy() }),
    );
    if expect_include && !expect_load_success {
        if stems_result["status"] == json!("success") {
            assert_include_warning(&stems_result["data"], "export_stems");
        } else {
            let text = stems_result.to_string();
            assert!(
                text.contains("nope.sfz") && text.contains("sfzNoRegions"),
                "zero-region export_stems must refuse loudly naming nope.sfz: {stems_result}"
            );
        }
    } else {
        assert_eq!(
            stems_result["status"],
            json!("success"),
            "export_stems failed: {stems_result}"
        );
        let stems = &stems_result["data"];
        if expect_include {
            assert_include_warning(stems, "export_stems");
            let manifest_path = stems["manifestPath"].as_str().expect("manifestPath");
            let manifest: Value = serde_json::from_str(
                &std::fs::read_to_string(manifest_path).expect("read manifest"),
            )
            .expect("manifest json");
            assert!(
                warnings_text(&manifest).contains("nope.sfz"),
                "export_stems manifest must carry include warning: {manifest}"
            );
        } else {
            assert_no_include_warning(stems, "export_stems");
        }
    }

    let saved = run_tool(&mut domain, "yeban_save_project", json!({}));
    if expect_include {
        assert_include_warning(&saved, "save_project");
    } else {
        assert_no_include_warning(&saved, "save_project");
    }

    run_tool(
        &mut domain,
        "yeban_close_project",
        json!({ "saveFirst": false }),
    );
    let reopened = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
    if expect_include {
        let preflight_warnings = &reopened["preflight"]["warnings"];
        assert!(
            preflight_warnings.to_string().contains("sfzParserWarning")
                && preflight_warnings.to_string().contains("nope.sfz"),
            "reopen preflight warnings must carry include warning: {preflight_warnings}"
        );
        assert_include_warning(&reopened, "reopen_project.warnings");
    } else {
        assert_no_include_warning(&reopened["preflight"], "reopen_project.preflight");
        assert_no_include_warning(&reopened, "reopen_project.warnings");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_include_with_own_region_propagates_to_all_surfaces() {
    assert_all_surfaces(
        "partial",
        "#include \"nope.sfz\"\n\
         <region> sample=sample.wav lokey=60 hikey=60 pitch_keycenter=60\n",
        true,
        true,
        60,
    );
}

#[test]
fn missing_include_only_sfz_also_warns_never_silent_empty_success() {
    assert_all_surfaces("only-include", "#include \"nope.sfz\"\n", true, false, 60);
}

#[test]
fn complete_sfz_without_missing_include_has_no_include_warning() {
    assert_all_surfaces(
        "complete",
        "<region> sample=sample.wav lokey=60 hikey=60 pitch_keycenter=60\n",
        false,
        true,
        60,
    );
}
