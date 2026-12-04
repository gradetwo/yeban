//! ⭐ `T-FIX-2005108`：`yeban_render_master` 的有损编码出口（`mp3` / `ogg`）。
//!
//! 判据（每条都读回真实字节，⛔ 不只查字符串）：
//! 1. `format=mp3` + `.mp3` 落盘一个**帧同步**正确的 MP3，回执 `container=MP3`、
//!    `bitDepth=32`（编码器输入精度）；
//! 2. `format=ogg` + `.ogg` 落盘一个以 `OggS` 开头、带 EOS 末页的 Ogg，回执 `container=OGG`；
//! 3. 红对照：`format=wav` + `.wav` 仍是 RIFF（有损分支没有劫持无损路径）；
//! 4. 格式与后缀不一致（`format=mp3` + `.wav`）在 plan 期被拒绝，且不落字节；
//! 5. `format=mp3` + 96 kHz 在**渲染之前**被拒绝（MP3 只有 MPEG 九种采样率）。
use std::fs;
use std::path::PathBuf;

use serde_json::{Value, json};

use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_mcp::tools::ErrorCode;
use yeban_model::EntityId;
use yeban_model::samples::filled_project;

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-lossy-{tag}-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn dispatcher_with_project(scratch: &Scratch) -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    dispatcher
        .domain_mut()
        .open_in_memory(scratch.join("active.yeban"), filled_project(), false)
        .expect("注入工程");
    (dispatcher, auth)
}

fn call(dispatcher: &mut Dispatcher, auth: &str, name: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(auth), &line);
    let response = outcome.response.expect("必须有响应");
    response
        .result
        .unwrap_or_else(|| panic!("工具 {name} 走到了 JSON-RPC 层错误: {:?}", response.error))
}

fn tool_data(result: &Value) -> &Value {
    &result["data"]
}

fn assert_tool_error(result: &Value, expected: ErrorCode) {
    assert_eq!(result["status"], "error", "必须是领域失败: {result}");
    assert_eq!(
        result["error"]["code"],
        expected.as_str(),
        "错误码必须是 {expected:?}: {result}"
    );
    assert!(
        result["error"]["data"]["reason"].as_str().is_some()
            || result["error"]["data"]["field"].as_str().is_some(),
        "拒绝必须给出结构化 field/reason: {result}"
    );
}

#[test]
fn mp3_format_writes_a_real_mp3_and_reports_mp3() {
    let scratch = Scratch::new("mp3");
    let (mut dispatcher, auth) = dispatcher_with_project(&scratch);
    let output = scratch.join("mix.mp3");
    let result = call(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({
            "path": output.display().to_string(),
            "format": "mp3",
            "durationSeconds": 0.5,
        }),
    );
    let data = tool_data(&result);
    assert_eq!(data["container"], "MP3", "回执容器名必须是 MP3: {result}");
    assert_eq!(data["format"], "mp3");
    assert_eq!(data["bitDepth"], 32, "有损编码报编码器输入精度 32");
    let raw = fs::read(&output).expect("必须落盘");
    assert_eq!(raw[0], 0xFF, "MP3 必须以帧同步 0xFF 开始");
    assert_eq!(raw[1] & 0xE0, 0xE0, "MP3 第二字节必须是 0xE?/0xF?");
    assert_ne!(&raw[..4], b"RIFF", "⛔ 不许是改了后缀的 WAV");
}

#[test]
fn ogg_format_writes_a_real_ogg_and_reports_ogg() {
    let scratch = Scratch::new("ogg");
    let (mut dispatcher, auth) = dispatcher_with_project(&scratch);
    let output = scratch.join("mix.ogg");
    let result = call(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({
            "path": output.display().to_string(),
            "format": "ogg",
            "durationSeconds": 0.5,
        }),
    );
    let data = tool_data(&result);
    assert_eq!(data["container"], "OGG", "回执容器名必须是 OGG: {result}");
    let raw = fs::read(&output).expect("必须落盘");
    assert_eq!(&raw[..4], b"OggS", "Ogg 必须以捕获模式开始");
    // 末页必须带 EOS（0x04）。
    let last = raw
        .windows(4)
        .rposition(|window| window == b"OggS")
        .expect("至少一页");
    assert_eq!(raw[last + 5] & 0x04, 0x04, "最后一页必须带 EOS 标志");
}

#[test]
fn a_wav_format_still_renders_riff() {
    // 红对照：同一份工程、同一套参数，只有 format 换成 wav —— 结果必须是 RIFF。
    let scratch = Scratch::new("wav");
    let (mut dispatcher, auth) = dispatcher_with_project(&scratch);
    let output = scratch.join("mix.wav");
    let result = call(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({
            "path": output.display().to_string(),
            "format": "wav",
            "durationSeconds": 0.5,
        }),
    );
    let data = tool_data(&result);
    assert_eq!(data["container"], "RIFF", "WAV 必须仍是 RIFF: {result}");
    let raw = fs::read(&output).expect("必须落盘");
    assert_eq!(&raw[..4], b"RIFF");
}

#[test]
fn a_lossy_format_with_a_wav_suffix_is_refused_without_bytes() {
    let scratch = Scratch::new("mismatch");
    let (mut dispatcher, auth) = dispatcher_with_project(&scratch);
    let output = scratch.join("mix.wav");
    let result = call(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({
            "path": output.display().to_string(),
            "format": "mp3",
            "durationSeconds": 0.5,
        }),
    );
    assert_tool_error(&result, ErrorCode::InvalidParameterRange);
    assert!(!output.exists(), "拒绝阶段不许留下任何字节");
}

#[test]
fn an_mp3_at_96k_is_refused_before_any_rendering() {
    let scratch = Scratch::new("rate");
    let (mut dispatcher, auth) = dispatcher_with_project(&scratch);
    let output = scratch.join("mix.mp3");
    let result = call(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({
            "path": output.display().to_string(),
            "format": "mp3",
            "sampleRate": 96_000,
            "durationSeconds": 0.5,
        }),
    );
    assert_tool_error(&result, ErrorCode::InvalidParameterRange);
    assert!(!output.exists(), "拒绝阶段不许留下任何字节");
}
