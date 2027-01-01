//! Regression (ISS-MY7EHMLB-F976DF / ISS-MY7DC9BO-8246EE): sample edit
//! tools and `yeban_correct_pitch` must cap unbounded input arrays
//! (`polish_vocal` breathGaps/notes/noteEqBands, `slice_audio` cuts,
//! `audio_to_midi` onsets, `correct_pitch` noteOps) with a loud
//! `parameterTooManyItems` rejection, and dry-run / error echoes must stay
//! bounded instead of echoing the whole request back.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn new_dispatcher() -> Dispatcher {
    let token = BearerToken::generate().token;
    Dispatcher::new(token, ScopeSet::all(), RunMode::Production)
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "1",
        "method": "tools/call",
        "params": { "name": name, "arguments": args },
    })
    .to_string();
    let resp = dispatcher
        .handle_line(Channel::Stdio, None, &line)
        .response
        .expect("rpc response");
    serde_json::to_value(resp).expect("serialize response")["result"].clone()
}

fn fixture(tag: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let dir =
        std::env::temp_dir().join(format!("yeban-sample-bounds-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("fixture dir");
    let sr = 48_000usize;
    let samples: Vec<f32> = (0..sr / 10)
        .map(|index| {
            let t = index as f64 / sr as f64;
            (2.0 * std::f64::consts::PI * 150.0 * t).sin() as f32 * 0.3
        })
        .collect();
    let wav = dir.join("tone.wav");
    yeban_sample_edit::write_wav_mono(&wav, &samples, 48_000).expect("write fixture wav");
    (dir, wav)
}

fn note() -> Value {
    json!({
        "preS": 0.0,
        "vopS": 0.01,
        "offS": 0.08,
        "anchored": true,
        "confidence": 0.9,
        "f0MedianHz": 150.0,
        "hnrDb": 20.0
    })
}

fn assert_too_many(resp: &Value, parameter: &str, max_items: u64, received: usize) {
    assert_eq!(resp["status"], "error", "{resp}");
    assert_eq!(resp["error"]["code"], "INVALID_PARAMETER_RANGE", "{resp}");
    let data = &resp["error"]["data"];
    assert_eq!(data["reason"], "parameterTooManyItems", "{resp}");
    assert_eq!(data["parameter"], parameter, "{resp}");
    assert_eq!(data["maxItems"], max_items, "{resp}");
    assert_eq!(data["received"], received as u64, "{resp}");
    assert!(
        resp.to_string().len() < 20_000,
        "rejection must stay bounded, got {} bytes",
        resp.to_string().len()
    );
}

#[test]
fn schema_advertises_input_array_limits() {
    let schema: Value =
        serde_json::from_str(include_str!("../../../schemas/mcp-tools.schema.json"))
            .expect("mcp schema json");
    let defs = &schema["definitions"]["ExtensionToolArguments"]["$defs"];
    let cases = [
        ("polish_vocal", "breathGaps", 4096u64),
        ("polish_vocal", "notes", 4096),
        ("polish_vocal", "noteEqBands", 1024),
        ("slice_audio", "cuts", 1024),
        ("audio_to_midi", "onsets", 1024),
        ("yeban_correct_pitch", "noteOps", 1024),
    ];
    for (tool, param, max_items) in cases {
        let descriptor = yeban_mcp::tools::tool(tool)
            .expect("registered tool")
            .descriptor();
        assert_eq!(
            descriptor["inputSchema"]["properties"][param]["maxItems"],
            json!(max_items),
            "{tool}.{param} descriptor maxItems"
        );
        assert_eq!(
            defs[tool]["properties"][param]["maxItems"],
            json!(max_items),
            "{tool}.{param} schema maxItems"
        );
    }
}

#[test]
fn polish_vocal_rejects_oversized_arrays_before_processing() {
    let (dir, wav) = fixture("oversized");
    let out = dir.join("out.wav");
    let mut dispatcher = new_dispatcher();

    let bands: Vec<Value> = (0..1025)
        .map(|_| json!({"noteIndex": 0, "centerHz": 1000.0, "gainDb": 1.0, "q": 1.0}))
        .collect();
    let resp = call_tool(
        &mut dispatcher,
        "polish_vocal",
        json!({
            "path": wav.to_string_lossy(),
            "outPath": out.to_string_lossy(),
            "notes": [note()],
            "noteEqBands": bands,
        }),
    );
    assert_too_many(&resp, "noteEqBands", 1024, 1025);
    assert!(!out.exists(), "rejected call must not write output");

    let notes: Vec<Value> = (0..4097).map(|_| json!({})).collect();
    let resp = call_tool(
        &mut dispatcher,
        "polish_vocal",
        json!({
            "path": wav.to_string_lossy(),
            "outPath": out.to_string_lossy(),
            "notes": notes,
        }),
    );
    assert_too_many(&resp, "notes", 4096, 4097);

    let gaps: Vec<Value> = (0..4097).map(|_| json!([0.0, 0.01])).collect();
    let resp = call_tool(
        &mut dispatcher,
        "polish_vocal",
        json!({
            "path": wav.to_string_lossy(),
            "outPath": out.to_string_lossy(),
            "breathGaps": gaps,
        }),
    );
    assert_too_many(&resp, "breathGaps", 4096, 4097);
}

#[test]
fn other_sample_edit_and_correct_pitch_arrays_are_capped() {
    let mut dispatcher = new_dispatcher();

    let cuts: Vec<Value> = (0..1025).map(|i| json!(0.001 * i as f64)).collect();
    let resp = call_tool(
        &mut dispatcher,
        "slice_audio",
        json!({
            "path": "/nonexistent/input.wav",
            "outDir": "/nonexistent/out",
            "cuts": cuts,
        }),
    );
    assert_too_many(&resp, "cuts", 1024, 1025);

    let onsets: Vec<Value> = (0..1025).map(|i| json!(0.001 * i as f64)).collect();
    let resp = call_tool(
        &mut dispatcher,
        "audio_to_midi",
        json!({
            "path": "/nonexistent/input.wav",
            "onsets": onsets,
        }),
    );
    assert_too_many(&resp, "onsets", 1024, 1025);

    // Large per-op payloads must not be echoed back wholesale in nextStep.
    let ops: Vec<Value> = (0..1025)
        .map(|_| json!({"kind": "moveNote", "pad": "x".repeat(100)}))
        .collect();
    let resp = call_tool(
        &mut dispatcher,
        "yeban_correct_pitch",
        json!({
            "trackId": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "clipId": "01ARZ3NDEKTSV4RRFFQ69G5FAW",
            "keyRoot": 0,
            "scale": "major",
            "noteOps": ops,
        }),
    );
    assert_too_many(&resp, "noteOps", 1024, 1025);
}

#[test]
fn polish_vocal_dry_run_echo_is_bounded() {
    let (dir, wav) = fixture("dry-echo");
    let out = dir.join("out.wav");
    let mut dispatcher = new_dispatcher();
    let notes: Vec<Value> = (0..200).map(|_| note()).collect();
    let resp = call_tool(
        &mut dispatcher,
        "polish_vocal",
        json!({
            "path": wav.to_string_lossy(),
            "outPath": out.to_string_lossy(),
            "dryRun": true,
            "notes": notes,
        }),
    );
    assert_eq!(resp["status"], "success", "{resp}");
    assert!(
        resp.to_string().len() < 20_000,
        "dryRun response must stay bounded, got {} bytes",
        resp.to_string().len()
    );
    assert_eq!(resp["data"]["argumentsTruncated"], true, "{resp}");
    assert_eq!(
        resp["data"]["argumentsTruncatedKeys"],
        json!(["notes"]),
        "{resp}"
    );
    assert_eq!(
        resp["data"]["arguments"]["notes"]["truncated"], true,
        "{resp}"
    );
    assert_eq!(
        resp["data"]["arguments"]["notes"]["itemCount"], 200,
        "{resp}"
    );
    assert!(
        resp["data"]["arguments"]["notes"]["receivedChars"]
            .as_u64()
            .is_some_and(|chars| chars > 4096),
        "{resp}"
    );
    assert!(resp["data"]["preview"].is_object(), "{resp}");

    // Small arguments stay untouched (no truncation marker).
    let small = call_tool(
        &mut dispatcher,
        "polish_vocal",
        json!({
            "path": wav.to_string_lossy(),
            "outPath": out.to_string_lossy(),
            "dryRun": true,
        }),
    );
    assert_eq!(small["status"], "success", "{small}");
    assert!(small["data"].get("argumentsTruncated").is_none(), "{small}");
}

#[test]
fn polish_vocal_invalid_item_error_echo_is_bounded() {
    let (dir, wav) = fixture("error-echo");
    let out = dir.join("out.wav");
    let mut dispatcher = new_dispatcher();
    let huge = "x".repeat(100_000);
    let resp = call_tool(
        &mut dispatcher,
        "polish_vocal",
        json!({
            "path": wav.to_string_lossy(),
            "outPath": out.to_string_lossy(),
            "breathGaps": [[huge, 1.0]],
        }),
    );
    assert_eq!(resp["status"], "error", "{resp}");
    let serialized = resp.to_string();
    assert!(
        serialized.len() < 20_000,
        "error response must stay bounded, got {} bytes",
        serialized.len()
    );
    assert!(
        !serialized.contains(&"x".repeat(1_000)),
        "oversized caller string must not be echoed verbatim"
    );
    assert_eq!(resp["error"]["code"], "INVALID_PARAMETER_RANGE", "{resp}");
    assert_eq!(
        resp["error"]["data"]["reason"], "parameterItemsMustBeFiniteNumbers",
        "{resp}"
    );
}
