//! Regression: polish_vocal accepts real long-chapter WAVs (45 min 48 kHz stereo
//! float32 ~= 1.04 GB) via a bounded 1280 MiB gate, rejects beyond the limit
//! loudly without truncating, and advertises the limit + chapter-split guidance.

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_sample_edit::{
    AudioSlicerError, MAX_AUDIO_FILE_BYTES, MAX_VOCAL_POLISH_FILE_BYTES,
    validate_vocal_polish_input, write_wav_mono,
};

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

fn temp_dir(label: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-polish-long-limit-{label}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn sparse_file(path: &std::path::Path, bytes: u64) {
    let file = std::fs::File::create(path).expect("create sparse file");
    file.set_len(bytes).expect("set sparse length");
}

#[test]
fn polish_vocal_schema_discloses_limit_and_split_guidance() {
    let spec = yeban_mcp::tools::tool("polish_vocal").expect("polish_vocal registered");
    let descriptor = spec.descriptor();
    let summary = descriptor["description"].as_str().expect("description");
    let path_desc = descriptor["inputSchema"]["properties"]["path"]["description"]
        .as_str()
        .expect("path description");
    for text in [summary, path_desc] {
        assert!(text.contains("1280 MiB"), "missing 1280 MiB limit: {text}");
        assert!(text.contains("45 分钟"), "missing 45 min coverage: {text}");
        assert!(
            text.contains("inputTooLarge"),
            "missing loud error name: {text}"
        );
    }
    for text in [summary, path_desc] {
        assert!(
            text.contains("按章切分"),
            "missing chapter-split guidance: {text}"
        );
    }
    assert!(
        path_desc.contains("1,342,177,280"),
        "missing exact limit bytes: {path_desc}"
    );
    assert!(
        path_desc.contains("不静默截断"),
        "missing no-truncation wording: {path_desc}"
    );
    assert_eq!(MAX_AUDIO_FILE_BYTES, 256 * 1024 * 1024);
    assert_eq!(MAX_VOCAL_POLISH_FILE_BYTES, 1280 * 1024 * 1024);
}

#[test]
fn vocal_polish_gate_covers_real_chapter_sizes_and_rejects_over_limit() {
    let dir = temp_dir("gate");
    // 30 min 48 kHz stereo float32 (issue repro): 691,200,044 bytes.
    let thirty = dir.join("chapter30.wav");
    sparse_file(&thirty, 691_200_044);
    assert_eq!(
        validate_vocal_polish_input(&thirty).expect("30 min accepted"),
        691_200_044
    );

    // 45 min 48 kHz stereo float32: 1,036,800,044 bytes (acceptance target).
    let forty_five = dir.join("chapter45.wav");
    sparse_file(&forty_five, 1_036_800_044);
    assert_eq!(
        validate_vocal_polish_input(&forty_five).expect("45 min accepted"),
        1_036_800_044
    );

    // Exact boundary 1280 MiB accepted; one byte over rejected.
    let boundary = dir.join("boundary.wav");
    sparse_file(&boundary, MAX_VOCAL_POLISH_FILE_BYTES);
    assert_eq!(
        validate_vocal_polish_input(&boundary).expect("exact limit accepted"),
        MAX_VOCAL_POLISH_FILE_BYTES
    );
    let over = dir.join("over.wav");
    sparse_file(&over, MAX_VOCAL_POLISH_FILE_BYTES + 1);
    let error = validate_vocal_polish_input(&over).expect_err("over limit rejected");
    match error {
        AudioSlicerError::TooLarge {
            bytes, max_bytes, ..
        } => {
            assert_eq!(bytes, MAX_VOCAL_POLISH_FILE_BYTES + 1);
            assert_eq!(max_bytes, MAX_VOCAL_POLISH_FILE_BYTES);
        }
        other => panic!("expected TooLarge, got {other:?}"),
    }
    let error = validate_vocal_polish_input(&over).expect_err("over limit rejected again");
    let message = error.to_string();
    assert!(message.contains("1280 MiB"), "{message}");
    assert!(message.contains("1342177280"), "{message}");
    assert!(message.contains("拒绝不截断"), "{message}");
    assert!(message.contains("按章切分"), "{message}");

    // 60 min 48 kHz stereo float32 (~1.382 GB) is over the bounded limit.
    let sixty = dir.join("chapter60.wav");
    sparse_file(&sixty, 1_382_400_044);
    assert!(validate_vocal_polish_input(&sixty).is_err());

    for path in [thirty, forty_five, boundary, over, sixty] {
        let _ = std::fs::remove_file(path);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn polish_vocal_mcp_rejects_over_limit_without_output_and_accepts_small_wav() {
    let dir = temp_dir("mcp");
    let mut dispatcher = new_dispatcher();

    let over = dir.join("over.wav");
    sparse_file(&over, MAX_VOCAL_POLISH_FILE_BYTES + 1);
    let out_over = dir.join("out-over.wav");
    let response = call_tool(
        &mut dispatcher,
        "polish_vocal",
        json!({ "path": over.to_string_lossy(), "outPath": out_over.to_string_lossy() }),
    );
    assert_eq!(response["status"], "error", "{response}");
    assert_eq!(
        response["error"]["code"], "INVALID_PARAMETER_RANGE",
        "{response}"
    );
    assert_eq!(
        response["error"]["data"]["reason"], "inputTooLarge",
        "{response}"
    );
    let detail = response["error"]["data"]["detail"].as_str().unwrap_or("");
    assert!(detail.contains("1280 MiB"), "{response}");
    assert!(detail.contains("1342177280"), "{response}");
    assert!(detail.contains("拒绝不截断"), "{response}");
    assert!(detail.contains("按章切分"), "{response}");
    assert!(!out_over.exists(), "rejected call must not create output");

    // Small valid WAV follows the new polish loader path end-to-end.
    let small = dir.join("small.wav");
    let sr = 48_000usize;
    let samples: Vec<f32> = (0..sr / 5)
        .map(|i| (2.0 * std::f32::consts::PI * 150.0 * i as f32 / sr as f32).sin() * 0.2)
        .collect();
    write_wav_mono(&small, &samples, 48_000).expect("write small wav");
    let out_small = dir.join("out-small.wav");
    let ok = call_tool(
        &mut dispatcher,
        "polish_vocal",
        json!({ "path": small.to_string_lossy(), "outPath": out_small.to_string_lossy() }),
    );
    assert_eq!(ok["status"], "success", "{ok}");
    assert_eq!(ok["data"]["sampleRate"], 48_000, "{ok}");
    assert_eq!(ok["data"]["outputChannels"], 1, "{ok}");
    assert_eq!(ok["data"]["samples"], sr / 5, "{ok}");
    assert!(out_small.is_file(), "small polish output written");

    let _ = std::fs::remove_file(&over);
    let _ = std::fs::remove_file(&small);
    let _ = std::fs::remove_file(&out_small);
    let _ = std::fs::remove_dir_all(&dir);
}
