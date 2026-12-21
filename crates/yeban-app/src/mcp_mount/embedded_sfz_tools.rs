//! ⭐ 任务单 `#219`：**内嵌装配**的 `mcp_mount::session_dispatcher` 真的驱动

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, Scope, ScopeSet};
use yeban_model::samples::{filled_project, filled_project_assets};
use yeban_model::{AssetHash, ClipContent, EntityId, YebanProjectV1};

use super::session_dispatcher;

/// 母带 / SFZ 都不写 `bext`，1 LSB 是 24-bit 抖动底（解码腿按 `Int24 / 8_388_607` 归一）。
const ONE_LSB_I24: f64 = 1.0 / 8_388_607.0;

/// stdio 装配注入的时钟（`yeban-mcp` 的 `now_ms()` 是系统时间；判据用固定值）。
const INJECTED_NOW_MS: u64 = 1_760_000_000_000;

/// 夹具 SFZ：一条内建静音 ＋ 一条真样本（与 `#218` / app `#217` 同一形状）。
const MIXED_SFZ: &str = "<region> key=60 sample=*silence\n<region> key=72 sample=tone.wav\n";

/// 临时夹具目录（`Drop` 删掉自己；工作树里不留临时文件）。
pub(super) struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    pub(super) fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-app-embed-sfz-{tag}-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }

    pub(super) fn join(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// 夹具目录本身（CLI 腿把它当 `project_dir` 传进去）。
    pub(super) fn dir(&self) -> &Path {
        &self.dir
    }

    pub(super) fn write_sfz(&self, name: &str, body: &str) -> PathBuf {
        let path = self.join(name);
        std::fs::write(&path, body).expect("写 SFZ 夹具");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// **手写**一份常量值的 24-bit 单声道 WAV（⛔ 不用被测写入器自证）。
pub(super) fn write_constant_wav(path: &Path, value: f64, frames: usize, sample_rate: u32) {
    let scaled = (value * ((1_i32 << 23) - 1) as f64).round() as i32;
    let mut data = Vec::with_capacity(frames * 3);
    for _ in 0..frames {
        let bytes = scaled.to_le_bytes();
        data.extend_from_slice(&bytes[..3]);
    }
    let mut out = Vec::with_capacity(44 + data.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&u32::try_from(36 + data.len()).expect("小").to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1_u16.to_le_bytes()); // 单声道
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 3).to_le_bytes()); // byte rate
    out.extend_from_slice(&3_u16.to_le_bytes()); // block align
    out.extend_from_slice(&24_u16.to_le_bytes()); // bits
    out.extend_from_slice(b"data");
    out.extend_from_slice(&u32::try_from(data.len()).expect("小").to_le_bytes());
    out.extend_from_slice(&data);
    std::fs::write(path, &out).expect("写常量样本夹具");
}

/// 判据夹具的工程：`filled_project()`，但把全部音符的概率触发清掉。
pub(super) fn project_without_note_probability() -> YebanProjectV1 {
    let mut project = filled_project();
    for clip in project.clip_pool.values_mut() {
        if let ClipContent::Midi { notes } = &mut clip.content {
            for note in notes.values_mut() {
                note.probability = None;
            }
        }
    }
    project
}

fn fixture_sfz(scratch: &Scratch) -> PathBuf {
    write_constant_wav(&scratch.join("tone.wav"), 0.25, 480, 48_000);
    scratch.write_sfz("mixed.sfz", MIXED_SFZ)
}

/// ⭐ **内嵌装配本体**：只调 [`session_dispatcher`]（生产路径的同一个符号）。
pub(super) fn embedded(scratch: &Scratch, read_only: bool) -> Dispatcher {
    session_dispatcher(
        &project_without_note_probability(),
        &scratch.join("session.yeban"),
        read_only,
        filled_project_assets(),
    )
    .expect("内嵌会话装配")
}

/// **stdio 装配的镜像**（`crates/yeban-mcp/src/bin/yeban-mcp.rs` 的三行 ＋ 会话注入）。
pub(super) fn stdio_shaped(scratch: &Scratch, now_ms: u64, read_only: bool) -> Dispatcher {
    let mut dispatcher = Dispatcher::new(
        BearerToken::generate().token,
        ScopeSet::from_scopes([Scope::AppAdmin]),
        RunMode::Production,
    );
    dispatcher.domain_mut().set_now_ms(now_ms);
    dispatcher
        .domain_mut()
        .open_in_memory(
            scratch.join("session.yeban"),
            project_without_note_probability(),
            read_only,
        )
        .expect("注入规范工程");
    dispatcher
}

pub(super) fn bearer(dispatcher: &Dispatcher) -> String {
    format!("Bearer {}", dispatcher.expected_token().expose())
}

/// 走**各自通道**的一条 `tools/call`：HTTP 带 Bearer，stdio 不带头（`LocalProcess`）。
pub(super) fn call_tool(
    dispatcher: &mut Dispatcher,
    channel: Channel,
    name: &str,
    arguments: Value,
) -> Value {
    let authorization = (channel == Channel::Http).then(|| bearer(dispatcher));
    let line = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    })
    .to_string();
    let outcome = dispatcher.handle_line(channel, authorization.as_deref(), &line);
    assert_eq!(
        outcome.error_code(),
        None,
        "`{name}` 不得产出 JSON-RPC 层错误: {outcome:?}"
    );
    outcome.response.expect("响应").result.expect("result")
}

/// 判据 ①②：**内嵌装配**真的把两个工具都驱动到（读数 = 区域 / 静音 / 峰值 ＋ 正对照）。
#[test]
fn the_embedded_session_dispatcher_drives_both_sfz_tools() {
    let scratch = Scratch::new("drive");
    let sfz = fixture_sfz(&scratch);
    let mut dispatcher = embedded(&scratch, false);

    assert_eq!(dispatcher.mode(), RunMode::Production);
    assert_eq!(
        dispatcher.domain().now_ms(),
        0,
        "#218 的事实：内嵌装配从不调用 set_now_ms"
    );

    let loaded = call_tool(
        &mut dispatcher,
        Channel::Http,
        "yeban_load_sfz",
        json!({ "path": sfz.display().to_string() }),
    );
    assert_eq!(loaded["status"], "success", "{loaded}");
    let load = &loaded["data"];
    println!(
        "[app/embed/load] regions={} silent={} builtinSilent={} samples={} instrumentId={} reused={} source={:?}",
        load["regions"],
        load["silentRegionCount"],
        load["builtinSilentRegionCount"],
        load["sampleFilesReadCount"],
        load["instrumentId"],
        load["reused"],
        load["sampleSource"],
    );
    assert_eq!(load["regions"], 2, "两条区域: {load}");
    assert_eq!(
        load["silentRegionCount"], 1,
        "引擎摊平口径的静音区域数: {load}"
    );
    assert_eq!(
        load["builtinSilentRegionCount"], 1,
        "其中 `sample=*silence` 的区域数: {load}"
    );
    assert_eq!(
        load["sampleFilesReadCount"], 1,
        "只有 tone.wav 这一份真样本: {load}"
    );
    let instrument_id = load["instrumentId"].as_u64().expect("instrumentId");
    assert_eq!(
        dispatcher.granted().len(),
        ScopeSet::all().len(),
        "内嵌装配给的是全量作用域（与 stdio 的 AppAdmin 不同，但都覆盖 app:admin）"
    );

    let silence_path = scratch.join("silence-only.wav");
    let silent = call_tool(
        &mut dispatcher,
        Channel::Http,
        "yeban_render_sfz_wav",
        json!({
            "instrumentId": instrument_id,
            "frames": 4_800,
            "path": silence_path.display().to_string(),
            "note": 60,
        }),
    );
    assert_eq!(silent["status"], "success", "{silent}");
    let silence = &silent["data"];
    let silence_peak = silence["peak"].as_f64().expect("peak");
    println!(
        "[app/embed/render/silence] scheduled={} builtin_silence={} file={} sine={} peak={silence_peak:e} bytes={} sha256={:?}",
        silence["notesScheduled"],
        silence["notesUsingBuiltinSilence"],
        silence["notesUsingFileSample"],
        silence["notesUsingSineFallback"],
        silence["bytes"],
        silence["sha256"],
    );
    assert_eq!(silence["notesScheduled"], 1, "{silence}");
    assert_eq!(
        silence["notesUsingBuiltinSilence"], 1,
        "落在内建静音上的音符数: {silence}"
    );
    assert_eq!(silence["notesUsingFileSample"], 0, "⛔ 这条没有文件样本");
    assert_eq!(silence["notesUsingSineFallback"], 0, "⛔ 不许回退内存正弦");
    assert!(
        silence_peak <= ONE_LSB_I24,
        "内建静音只应有抖动底 (≤ 1 LSB), 实得 {silence_peak:e}"
    );
    let silence_bytes = std::fs::read(&silence_path).expect("读回静音 WAV");
    assert_eq!(silence["bytes"], silence_bytes.len(), "报文与落盘字节数");
    assert_eq!(
        silence["sha256"],
        AssetHash::of_bytes(&silence_bytes).as_str(),
        "报文摘要必须来自真的落盘字节"
    );

    let tone_path = scratch.join("tone-only.wav");
    let tone = call_tool(
        &mut dispatcher,
        Channel::Http,
        "yeban_render_sfz_wav",
        json!({
            "instrumentId": instrument_id,
            "frames": 96_000,
            "path": tone_path.display().to_string(),
            "note": 72,
        }),
    );
    assert_eq!(tone["status"], "success", "{tone}");
    let tone = &tone["data"];
    let tone_peak = tone["peak"].as_f64().expect("peak");
    println!(
        "[app/embed/render/tone] scheduled={} builtin_silence={} file={} sine={} peak={tone_peak:.6}",
        tone["notesScheduled"],
        tone["notesUsingBuiltinSilence"],
        tone["notesUsingFileSample"],
        tone["notesUsingSineFallback"],
    );
    assert_eq!(tone["notesUsingBuiltinSilence"], 0, "{tone}");
    assert_eq!(tone["notesUsingFileSample"], 1, "真样本必须被用上: {tone}");
    assert_eq!(tone["notesUsingSineFallback"], 0, "{tone}");
    assert!(
        tone_peak > 0.01,
        "正对照：真样本区域必须出声（峰值实得 {tone_peak:e}）"
    );
}

/// 判据 ③：`read_only` **只闸落盘**，⛔ 不闸这两个工具。
#[test]
fn read_only_gates_saving_but_not_the_two_sfz_tools() {
    let scratch = Scratch::new("read-only");
    let sfz = fixture_sfz(&scratch);
    let mut readings: Vec<(Value, Value)> = Vec::new();

    for read_only in [true, false] {
        let wav_name = format!("read-only-{read_only}.wav");
        let wav = scratch.join(&wav_name);
        let mut dispatcher = embedded(&scratch, read_only);
        let loaded = call_tool(
            &mut dispatcher,
            Channel::Http,
            "yeban_load_sfz",
            json!({ "path": sfz.display().to_string() }),
        );
        assert_eq!(
            loaded["status"], "success",
            "read_only={read_only}: {loaded}"
        );
        let instrument_id = loaded["data"]["instrumentId"]
            .as_u64()
            .expect("instrumentId");
        let rendered = call_tool(
            &mut dispatcher,
            Channel::Http,
            "yeban_render_sfz_wav",
            json!({
                "instrumentId": instrument_id,
                "frames": 4_800,
                "path": wav.display().to_string(),
                "note": 60,
            }),
        );
        assert_eq!(
            rendered["status"], "success",
            "read_only={read_only}: {rendered}"
        );
        println!(
            "[app/embed/read-only] read_only={read_only} regions={} silent={} builtinSilent={} \
             notesUsingBuiltinSilence={} notesUsingFileSample={} peak={:?} sha256={:?}",
            loaded["data"]["regions"],
            loaded["data"]["silentRegionCount"],
            loaded["data"]["builtinSilentRegionCount"],
            rendered["data"]["notesUsingBuiltinSilence"],
            rendered["data"]["notesUsingFileSample"],
            rendered["data"]["peak"],
            rendered["data"]["sha256"],
        );
        readings.push((loaded["data"].clone(), rendered["data"].clone()));

        let saved = call_tool(
            &mut dispatcher,
            Channel::Http,
            "yeban_save_project",
            json!({ "force": true }),
        );
        if read_only {
            assert_eq!(saved["status"], "error", "只读会话必须拒绝落盘: {saved}");
            assert_eq!(saved["error"]["code"], "IO_ERROR", "{saved}");
            assert!(
                !scratch.join("session.yeban").exists(),
                "只读会话一个字节都不许写"
            );
            println!(
                "[app/embed/read-only] read_only=true save={}",
                saved["error"]["code"]
            );
        } else {
            assert_eq!(saved["status"], "success", "写会话必须能落盘: {saved}");
            assert!(
                scratch.join("session.yeban").is_file(),
                "写会话必须真的写出工程文件"
            );
            println!("[app/embed/read-only] read_only=false saved=true");
        }
    }

    assert_eq!(
        readings[0].0, readings[1].0,
        "`yeban_load_sfz` 的读数不得随 read_only 变"
    );
    let normalize_paths = |value: &Value| -> Value {
        let mut normalized = value.clone();
        if let Some(object) = normalized.as_object_mut() {
            object.remove("path");
            if let Some(request) = object.get_mut("request").and_then(Value::as_object_mut) {
                request.remove("path");
            }
        }
        normalized
    };
    assert_eq!(
        normalize_paths(&readings[0].1),
        normalize_paths(&readings[1].1),
        "`yeban_render_sfz_wav` 的读数不得随 read_only 变（忽略各自的输出路径）"
    );
}

/// 判据 ④⑤：内嵌装配（**不**注入时钟）与 stdio 装配（注入时钟）**逐项相同**。
#[test]
fn the_embedded_dispatcher_matches_the_stdio_assembly_field_by_field() {
    let scratch = Scratch::new("compare");
    let sfz = fixture_sfz(&scratch);
    let wav_embedded = scratch.join("compare-embedded.wav");
    let wav_stdio = scratch.join("compare-stdio.wav");

    let mut embedded = embedded(&scratch, false);
    let mut stdio = stdio_shaped(&scratch, INJECTED_NOW_MS, false);

    assert_eq!(embedded.domain().now_ms(), 0);
    assert_eq!(stdio.domain().now_ms(), INJECTED_NOW_MS);

    let embedded_load = call_tool(
        &mut embedded,
        Channel::Http,
        "yeban_load_sfz",
        json!({ "path": sfz.display().to_string() }),
    );
    let stdio_load = call_tool(
        &mut stdio,
        Channel::Stdio,
        "yeban_load_sfz",
        json!({ "path": sfz.display().to_string() }),
    );
    assert_eq!(embedded_load["status"], "success", "{embedded_load}");
    assert_eq!(stdio_load["status"], "success", "{stdio_load}");
    assert_eq!(
        embedded_load["data"]["instrumentId"], stdio_load["data"]["instrumentId"],
        "同一份内容 ⇒ 同一个会话内 id"
    );

    let instrument_id = embedded_load["data"]["instrumentId"]
        .as_u64()
        .expect("instrumentId");
    let embedded_render = call_tool(
        &mut embedded,
        Channel::Http,
        "yeban_render_sfz_wav",
        json!({
            "instrumentId": instrument_id,
            "frames": 4_800,
            "path": wav_embedded.display().to_string(),
            "note": 60,
        }),
    );
    let stdio_render = call_tool(
        &mut stdio,
        Channel::Stdio,
        "yeban_render_sfz_wav",
        json!({
            "instrumentId": instrument_id,
            "frames": 4_800,
            "path": wav_stdio.display().to_string(),
            "note": 60,
        }),
    );
    assert_eq!(embedded_render["status"], "success", "{embedded_render}");
    assert_eq!(stdio_render["status"], "success", "{stdio_render}");

    for key in [
        "regions",
        "silentRegionCount",
        "builtinSilentRegionCount",
        "sampleFilesReadCount",
        "instrumentId",
        "reused",
        "sampleSource",
    ] {
        println!(
            "[app/embed/compare/load] {key}: embedded={} stdio={}",
            embedded_load["data"][key], stdio_load["data"][key]
        );
    }
    for key in [
        "notesScheduled",
        "notesUsingBuiltinSilence",
        "notesUsingFileSample",
        "notesUsingSineFallback",
        "frames",
        "bytes",
        "sha256",
        "peak",
        "sampleSource",
    ] {
        println!(
            "[app/embed/compare/render] {key}: embedded={} stdio={}",
            embedded_render["data"][key], stdio_render["data"][key]
        );
    }

    assert_eq!(
        embedded_load["data"], stdio_load["data"],
        "两条装配的 `yeban_load_sfz` 报文必须逐项相同"
    );
    let normalize_paths = |value: &Value| -> Value {
        let mut normalized = value.clone();
        if let Some(object) = normalized.as_object_mut() {
            object.remove("path");
            if let Some(request) = object.get_mut("request").and_then(Value::as_object_mut) {
                request.remove("path");
            }
        }
        normalized
    };
    assert_eq!(
        normalize_paths(&embedded_render["data"]),
        normalize_paths(&stdio_render["data"]),
        "两条装配的 `yeban_render_sfz_wav` 报文必须逐项相同（忽略各自的输出路径）"
    );
    assert!(
        embedded_render["data"].get("renderedAtUnixMs").is_none(),
        "SFZ 导出不写墙钟: {}",
        embedded_render["data"]
    );
}
