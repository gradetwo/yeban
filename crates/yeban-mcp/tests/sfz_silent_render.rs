//! ⭐ T-FIX-1086：`yeban_render_sfz_wav` 的全静音回执必须带显式 `silentRender` 标记。
//!
//! ## 量什么（对象 ＋ 单位，先说再跑）
//!
//! | 量 | 来源 | 单位 |
//! | :--- | :--- | :--- |
//! | `silentRender` | `data.silentRender`（`yeban_render_sfz_wav` 成功回执） | **条件出现**的对象：只在"有排程音符、窗口内有音符、且没有一个音符用文件样本或正弦回退发声"时出现；其余路径一个键都不加（与 `notesEmpty` 同一条纪律） |
//! | `reason` | `data.silentRender.reason` | `allNotesBuiltinSilence`（全部排程音符都落在 `sample=*silence` 区域上）或 `allNotesSilent`（其余全静音：全无区域命中，或内建静音与无命中混合） |
//! | `notesSilenced` | `data.notesSilenced`（顶层既有键） | 被概率门静音的音符数 —— 标记出现时它**必须保留**（⛔ 不许为加标记而挪走既有读数） |
//!
//! ## 它**不**证什么
//!
//! ⛔ 没人耳听过；⛔ 不证静音是"错的" —— 纯 `sample=*silence` 乐器**可以合法地静音**
//! （用户明确要静音），标记只陈述"本次渲染没有声音"这一事实，不拒绝、不报错；
//! ⛔ 不证静音轨道（`track.mute` / 音量 0）的静音 —— 标记只看**样本来源**，
//! 静音轨上的文件样本音符仍计 `notesUsingFileSample`（见判据 ⑤ 的边界说明）。
//!
//! ## 标记条件（逐条可判据化，与 `6611c454` 的拒绝判据同一组计数）
//!
//! ```text
//! notesScheduled > 0
//!   && notesInWindow > 0
//!   && notesUsingFileSample == 0
//!   && notesUsingSineFallback == 0
//! ```
//!
//! * `notesScheduled == 0` ⇒ `notesEmpty` 管（判据 ⑦ 的负对照：
//!   `note: 1`，排程 0，⛔ 不是静音区域）；
//! * `notesInWindow == 0` ⇒ `notesEmpty` 的 `allScheduledNotesOutsideWindow` 管，
//!   标记⛔ 不重复出现（判据 ⑦）；
//! * 任一音符用文件样本或正弦回退发声 ⇒ 不标记（判据 ④⑤：正弦**会响**，⛔ 不许标静音）；
//! * `6611c454` 的拒绝（样本一条也没读到 **且** 确有样本失败）保持原样 ——
//!   拒绝是 `Fault`，标记只出现在**成功**回执里（判据 ⑥ 回归覆盖）。
//!
//! ## 装配
//!
//! 判据走**生产形状**的 `Dispatcher`（`RunMode::Production` + `Channel::Http` 的
//! `tools/call`），与 `sfz_silence_sample.rs` / `sfz_empty_schedule.rs` 同一套
//! 夹具与调用口径（`mixed.sfz` 同一形状；`filled_project()` 同一份工程）。

use std::path::{Path, PathBuf};

use serde_json::Value;

use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::samples::filled_project;
use yeban_model::{ClipContent, EntityId, YebanProjectV1};

// ---------------------------------------------------------------------------
// 夹具
// ---------------------------------------------------------------------------

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-sfzsilentrndr-{}-{tag}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn write_sfz(&self, name: &str, body: &str) -> PathBuf {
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
fn write_constant_wav(path: &Path, value: f64, frames: usize, sample_rate: u32) {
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
/// （与 `sfz_silence_sample.rs` 的 `project_without_note_probability` 同一构造。）
fn project_without_note_probability() -> YebanProjectV1 {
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

/// 全部音符都排在输出窗口之后：把片段起点推到 tick 7680（@48 kHz、128 BPM、
/// 960 PPQ ⇒ 180,000 帧），`frames` 只给 4,800 帧时一个音符都落不进窗口。
/// （与 `sfz_empty_schedule.rs` 的 `project_notes_delayed` 同一构造。）
fn project_notes_delayed() -> YebanProjectV1 {
    let mut project = project_without_note_probability();
    for track in project.tracks.values_mut() {
        for placement in track.clips.values_mut() {
            placement.start_tick = 7680;
        }
    }
    project
}

fn dispatcher_with_project(project: YebanProjectV1) -> Dispatcher {
    let token = BearerToken::generate().token;
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    dispatcher
        .domain_mut()
        .open_in_memory(
            std::env::temp_dir().join(format!(
                "yeban-mcp-sfzsilentrndr-{}.yeban",
                std::process::id()
            )),
            project,
            false,
        )
        .expect("注入规范工程");
    dispatcher
}

fn bearer(dispatcher: &Dispatcher) -> String {
    format!("Bearer {}", dispatcher.expected_token().expose())
}

fn call_tool(dispatcher: &mut Dispatcher, name: &str, arguments: Value) -> Value {
    let auth = bearer(dispatcher);
    let line = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(&auth), &line);
    assert_eq!(
        outcome.error_code(),
        None,
        "`{name}` 不得产出 JSON-RPC 层错误（领域失败走 ToolResponse）: {outcome:?}"
    );
    outcome.response.expect("响应").result.expect("result")
}

/// **独立**的极小 RIFF 解析器（i24 交错样本；与 `sfz_tools.rs` 同一口径）。
fn wav_read(bytes: &[u8]) -> (u16, u32, Vec<i32>) {
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(&bytes[8..12], b"WAVE");
    let mut cursor = 12usize;
    let mut channels = 0u16;
    let mut rate = 0u32;
    let mut samples: Vec<i32> = Vec::new();
    while cursor + 8 <= bytes.len() {
        let fourcc = &bytes[cursor..cursor + 4];
        let size =
            u32::from_le_bytes(bytes[cursor + 4..cursor + 8].try_into().expect("4")) as usize;
        let body = cursor + 8;
        match fourcc {
            b"fmt " => {
                channels = u16::from_le_bytes(bytes[body + 2..body + 4].try_into().expect("2"));
                rate = u32::from_le_bytes(bytes[body + 4..body + 8].try_into().expect("4"));
            }
            b"data" => {
                let end = (body + size).min(bytes.len());
                let mut at = body;
                while at + 3 <= end {
                    samples.push(i32::from_le_bytes([
                        bytes[at],
                        bytes[at + 1],
                        bytes[at + 2],
                        if bytes[at + 2] & 0x80 != 0 {
                            0xff
                        } else {
                            0x00
                        },
                    ]));
                    at += 3;
                }
                break;
            }
            _ => {}
        }
        cursor = body + size + (size % 2);
    }
    (channels, rate, samples)
}

fn peak(samples: &[i32]) -> i32 {
    samples
        .iter()
        .map(|sample| sample.unsigned_abs())
        .max()
        .unwrap_or(0) as i32
}

/// 24-bit 的 1 LSB（解码腿按 `Int24 / 8_388_607` 归一 ⇒ 抖动底是 1 个 i24 单位）。
const ONE_LSB_I24: i32 = 1;

/// 夹具 SFZ 文本 —— 与 `sfz_silence_sample.rs` 的 `mixed.sfz` **同一形状**
/// （`key=60 sample=*silence` ＋ `key=72 sample=tone.wav`）。
const MIXED_SFZ: &str = "<region> key=60 sample=*silence\n<region> key=72 sample=tone.wav\n";

/// 夹具 SFZ 文本 —— 两个音高都指向**不存在**的样本文件（读不到 ⇒ 渲染走内存正弦回退）。
/// （与 `sfz_silence_sample.rs` 的 `dead.sfz` 同一形状。）
const DEAD_SFZ: &str = "<region> key=60 sample=gone-a.wav\n<region> key=61 sample=gone-b.wav\n";

/// 夹具 SFZ 文本 —— `6611c454` 拒绝的形状：`key=60` 命中内建静音；同一音高另有一条
/// `trigger=release` 的 `sample=missing.wav` 区域 —— 它在**装载**时读失败
/// （与排程音符的键范围重叠 ⇒ `loadedSampleFilesFailedCount` 为 1），
/// 但 `trigger=release` 区域⛔ 不匹配 note-on 渲染 ⇒ 不回退正弦
/// （`notesUsingSineFallback` 仍为 0）⇒ 拒绝判据的五条全成立。
///
/// ⚠ 为什么不能直接写两条同音高的 attack 区域：`note_wave` 会把**每一条**命中区域
/// 都叠成层，缺失样本那层一回退正弦，整条音符就被记成 `SineFallback` ——
/// 拒绝要求 `notesUsingSineFallback == 0`，于是永远触发不了（实测红过一次）。
const REFUSAL_SFZ: &str =
    "<region> key=60 sample=*silence\n<region> key=60 trigger=release sample=missing.wav\n";

/// 装载夹具 SFZ，返回 `instrumentId`。
fn load_sfz(dispatcher: &mut Dispatcher, path: &Path) -> u64 {
    let loaded = call_tool(
        dispatcher,
        "yeban_load_sfz",
        serde_json::json!({ "path": path.display().to_string() }),
    );
    assert_eq!(loaded["status"], "success", "{loaded}");
    loaded["data"]["instrumentId"]
        .as_u64()
        .expect("instrumentId")
}

/// 渲染一次，返回完整 `ToolResponse`（成功时 `status == "success"`；拒绝时 `"error"`）。
fn render_response(
    dispatcher: &mut Dispatcher,
    instrument_id: u64,
    frames: u64,
    path: &Path,
    note: Option<u8>,
) -> Value {
    let mut args = serde_json::json!({
        "instrumentId": instrument_id,
        "frames": frames,
        "path": path.display().to_string(),
    });
    if let Some(pitch) = note {
        args["note"] = serde_json::json!(pitch);
    }
    call_tool(dispatcher, "yeban_render_sfz_wav", args)
}

/// 渲染一次并要求成功，返回回执 `data`。
fn render(
    dispatcher: &mut Dispatcher,
    instrument_id: u64,
    frames: u64,
    path: &Path,
    note: Option<u8>,
) -> Value {
    let receipt = render_response(dispatcher, instrument_id, frames, path, note);
    assert_eq!(receipt["status"], "success", "{receipt}");
    receipt["data"].clone()
}

/// `silentRender` 的期望值（打包成结构，避免断言辅助函数参数超 `clippy::too_many_arguments`）。
struct ExpectedSilentRender {
    reason: &'static str,
    notes_scheduled: u64,
    notes_in_window: u64,
    notes_using_builtin_silence: u64,
    notes_unmatched: u64,
    notes_silenced: u64,
    note_filter: Option<u8>,
}

/// `silentRender` 的结构断言：reason、计数、hint 一处都不少。
fn assert_silent_render(data: &Value, expected: ExpectedSilentRender) {
    let marker = data
        .get("silentRender")
        .expect("全静音渲染必须带 silentRender: {data}");
    assert_eq!(
        marker["reason"], expected.reason,
        "reason 必须是指定的那一值: {data}"
    );
    assert_eq!(
        marker["notesScheduled"], expected.notes_scheduled,
        "排程数必须与顶层同一值: {data}"
    );
    assert_eq!(
        marker["notesInWindow"], expected.notes_in_window,
        "窗口内音符数: {data}"
    );
    assert_eq!(
        marker["notesUsingBuiltinSilence"], expected.notes_using_builtin_silence,
        "落在内建静音区域上的音符数: {data}"
    );
    assert_eq!(
        marker["notesUnmatched"], expected.notes_unmatched,
        "没有区域命中的音符数: {data}"
    );
    assert_eq!(
        marker["notesSilenced"], expected.notes_silenced,
        "被概率门静音的音符数（与顶层 notesSilenced 同一值）: {data}"
    );
    match expected.note_filter {
        Some(pitch) => assert_eq!(
            marker["noteFilter"], pitch,
            "过滤器音高必须原样回报: {data}"
        ),
        None => assert!(
            marker["noteFilter"].is_null(),
            "没传 `note` ⇒ noteFilter 必须是 null: {data}"
        ),
    }
    let hint = marker["hint"].as_str().expect("hint 必须是字符串");
    assert!(!hint.is_empty(), "hint 不得为空: {data}");
    assert!(
        hint.contains("全静音"),
        "hint 必须点名这是一次全静音渲染: {hint}"
    );
    // 顶层既有读数必须保留（⛔ 不许为加标记而挪走它们）。
    assert_eq!(
        data["notesSilenced"], expected.notes_silenced,
        "顶层 notesSilenced 必须保留: {data}"
    );
    assert_eq!(
        data["notesScheduled"], expected.notes_scheduled,
        "顶层 notesScheduled 必须与标记一致: {data}"
    );
}

/// 落盘 WAV 必须是合法的全静音：帧数 × 声道数都对，峰值只有抖动底。
fn assert_wav_is_silent(path: &Path, frames: u64) {
    let bytes = std::fs::read(path).expect("读回导出 WAV");
    let (channels, rate, samples) = wav_read(&bytes);
    assert_eq!((channels, rate), (2, 48_000), "恒 48 kHz 立体声");
    assert_eq!(
        samples.len(),
        (frames * 2) as usize,
        "帧数 × 声道数必须与请求一致"
    );
    assert!(
        peak(&samples) <= ONE_LSB_I24,
        "全静音只应有抖动底 (≤ 1 LSB), 实得 {}",
        peak(&samples)
    );
}

// ---------------------------------------------------------------------------
// 判据 ①：全部音符落在内建静音区域上 ⇒ 标记 + notesSilenced 保留
// ---------------------------------------------------------------------------

#[test]
fn all_notes_builtin_silence_reports_silent_render() {
    let scratch = Scratch::new("builtin");
    write_constant_wav(&scratch.join("tone.wav"), 0.25, 480, 48_000);
    let mixed = scratch.write_sfz("mixed.sfz", MIXED_SFZ);
    // 默认工程：`pitch=72` 带 `probability=Some(0.75)`，在固定 `rng_seed` 下恰好不触发
    // ⇒ `notesSilenced == 1`，正好验证"标记出现时 notesSilenced 保留且非零"。
    let mut dispatcher = dispatcher_with_project(filled_project());
    let instrument_id = load_sfz(&mut dispatcher, &mixed);
    let out = scratch.join("builtin.wav");
    let data = render(&mut dispatcher, instrument_id, 4_800, &out, Some(60));
    assert_eq!(data["notesScheduled"], 1, "工程里恰好一个 60: {data}");
    assert_eq!(
        data["notesUsingBuiltinSilence"], 1,
        "落在内建静音区域上的音符数: {data}"
    );
    assert_eq!(
        data["notesUsingFileSample"], 0,
        "⛔ 没有文件样本可播: {data}"
    );
    assert_eq!(
        data["notesUsingSineFallback"], 0,
        "⛔ 不许回退内存正弦: {data}"
    );
    assert!(
        data["sampleFailures"]
            .as_array()
            .expect("sampleFailures")
            .is_empty(),
        "⛔ 不许把 `*silence` 记成失败: {data}"
    );
    assert_eq!(data["rendered"], true, "成功回执仍报 rendered:true: {data}");
    assert_silent_render(
        &data,
        ExpectedSilentRender {
            reason: "allNotesBuiltinSilence",
            notes_scheduled: 1,
            notes_in_window: 1,
            notes_using_builtin_silence: 1,
            notes_unmatched: 0,
            notes_silenced: 1,
            note_filter: Some(60),
        },
    );
    assert!(
        data.get("notesEmpty").is_none(),
        "有音符在窗口内 ⇒ ⛔ 不许顺带贴 notesEmpty: {data}"
    );
    assert_wav_is_silent(&out, 4_800);
}

// ---------------------------------------------------------------------------
// 判据 ②：全部音符都没有区域命中 ⇒ 同样标记（reason 区分）
// ---------------------------------------------------------------------------

#[test]
fn all_notes_unmatched_reports_silent_render() {
    let scratch = Scratch::new("unmatched");
    write_constant_wav(&scratch.join("tone.wav"), 0.25, 480, 48_000);
    let mixed = scratch.write_sfz("mixed.sfz", MIXED_SFZ);
    let mut dispatcher = dispatcher_with_project(project_without_note_probability());
    let instrument_id = load_sfz(&mut dispatcher, &mixed);
    let out = scratch.join("unmatched.wav");
    // `note: 64` 带 ratchet=2 ⇒ 2 个排程音符，都没有区域（`key=64` 不在夹具里）。
    // ⚠ 窗口必须给 96,000 帧：64 的两个脉冲起点都在 4,800 帧之后（与 72 的 67,500 帧同理），
    // 帧数给少了会落进 `notesEmpty` 的窗口外分支，而不是本判据。
    let data = render(&mut dispatcher, instrument_id, 96_000, &out, Some(64));
    assert_eq!(data["notesScheduled"], 2, "64 的两个脉冲: {data}");
    assert_eq!(data["notesUnmatched"], 2, "都没有区域命中: {data}");
    assert_eq!(data["notesUsingBuiltinSilence"], 0, "{data}");
    assert_eq!(data["notesUsingFileSample"], 0, "{data}");
    assert_eq!(data["notesUsingSineFallback"], 0, "{data}");
    assert_eq!(data["rendered"], true, "成功回执仍报 rendered:true: {data}");
    assert_silent_render(
        &data,
        ExpectedSilentRender {
            reason: "allNotesSilent",
            notes_scheduled: 2,
            notes_in_window: 2,
            notes_using_builtin_silence: 0,
            notes_unmatched: 2,
            notes_silenced: 0,
            note_filter: Some(64),
        },
    );
    assert_wav_is_silent(&out, 96_000);
}

// ---------------------------------------------------------------------------
// 判据 ③：内建静音与无命中混合 ⇒ 同样标记（reason 是混合值）
// ---------------------------------------------------------------------------

#[test]
fn mixed_builtin_silence_and_unmatched_reports_silent_render() {
    let scratch = Scratch::new("mixed");
    write_constant_wav(&scratch.join("tone.wav"), 0.25, 480, 48_000);
    let mixed = scratch.write_sfz("mixed.sfz", MIXED_SFZ);
    // 默认工程整曲：`pitch=72` 被概率门静音（`notesSilenced == 1`），
    // 剩下 4 个排程音符 —— 60 落内建静音、64 的两个脉冲 ＋ 67 无区域命中。
    let mut dispatcher = dispatcher_with_project(filled_project());
    let instrument_id = load_sfz(&mut dispatcher, &mixed);
    let out = scratch.join("mixed.wav");
    let data = render(&mut dispatcher, instrument_id, 96_000, &out, None);
    assert_eq!(
        data["notesScheduled"], 4,
        "72 被概率门静音后剩 4 个: {data}"
    );
    assert_eq!(
        data["notesUsingBuiltinSilence"], 1,
        "60 落在内建静音上: {data}"
    );
    assert_eq!(data["notesUnmatched"], 3, "64 的两个脉冲 ＋ 67: {data}");
    assert_eq!(data["notesUsingFileSample"], 0, "{data}");
    assert_eq!(data["notesUsingSineFallback"], 0, "{data}");
    assert_silent_render(
        &data,
        ExpectedSilentRender {
            reason: "allNotesSilent",
            notes_scheduled: 4,
            notes_in_window: 4,
            notes_using_builtin_silence: 1,
            notes_unmatched: 3,
            notes_silenced: 1,
            note_filter: None,
        },
    );
    assert_wav_is_silent(&out, 96_000);
}

// ---------------------------------------------------------------------------
// 判据 ④：有音符用文件样本发声 ⇒ ⛔ 不许标记（正对照）
// ---------------------------------------------------------------------------

#[test]
fn audible_render_has_no_silent_render() {
    let scratch = Scratch::new("audible");
    write_constant_wav(&scratch.join("tone.wav"), 0.25, 480, 48_000);
    let mixed = scratch.write_sfz("mixed.sfz", MIXED_SFZ);
    let mut dispatcher = dispatcher_with_project(project_without_note_probability());
    let instrument_id = load_sfz(&mut dispatcher, &mixed);

    // ① `note: 72` ⇒ 真样本区域必须出声。
    let tone_wav = scratch.join("tone-only.wav");
    let tone = render(&mut dispatcher, instrument_id, 96_000, &tone_wav, Some(72));
    assert_eq!(tone["notesUsingFileSample"], 1, "真样本必须被用上: {tone}");
    assert!(
        tone.get("silentRender").is_none(),
        "有音符出声 ⇒ ⛔ 不许贴 silentRender: {tone}"
    );
    let tone_bytes = std::fs::read(&tone_wav).expect("读回正对照 WAV");
    let (_, _, tone_samples) = wav_read(&tone_bytes);
    assert!(
        peak(&tone_samples) > 1_000,
        "正对照：真样本区域必须出声（峰值实得 {}）",
        peak(&tone_samples)
    );

    // ② 整工程一次：72 用真样本 ⇒ 哪怕 60 落在内建静音上，也不许标记。
    let mixed_wav = scratch.join("mixed.wav");
    let both = render(&mut dispatcher, instrument_id, 96_000, &mixed_wav, None);
    assert_eq!(both["notesScheduled"], 5, "{both}");
    assert_eq!(both["notesUsingFileSample"], 1, "{both}");
    assert_eq!(both["notesUsingBuiltinSilence"], 1, "{both}");
    assert!(
        both.get("silentRender").is_none(),
        "整工程有音符出声 ⇒ ⛔ 不许贴 silentRender: {both}"
    );
}

// ---------------------------------------------------------------------------
// 判据 ⑤：正弦回退的音符会响 ⇒ ⛔ 不许标记
// ---------------------------------------------------------------------------

#[test]
fn sine_fallback_render_has_no_silent_render() {
    let scratch = Scratch::new("sine");
    let dead = scratch.write_sfz("dead.sfz", DEAD_SFZ);
    let mut dispatcher = dispatcher_with_project(project_without_note_probability());
    let instrument_id = load_sfz(&mut dispatcher, &dead);
    let out = scratch.join("sine.wav");
    // `note: 60` 的区域指向不存在的 `gone-a.wav` ⇒ 读不到 ⇒ 回退内存正弦（会响）。
    let data = render(&mut dispatcher, instrument_id, 4_800, &out, Some(60));
    assert_eq!(data["notesScheduled"], 1, "{data}");
    assert_eq!(
        data["notesUsingSineFallback"], 1,
        "读不到文件 ⇒ 必须回退内存正弦: {data}"
    );
    assert_eq!(data["notesUsingFileSample"], 0, "{data}");
    assert_eq!(data["notesUsingBuiltinSilence"], 0, "{data}");
    assert!(
        !data["sampleFailures"]
            .as_array()
            .expect("sampleFailures")
            .is_empty(),
        "失败必须登记: {data}"
    );
    assert!(
        data.get("silentRender").is_none(),
        "正弦回退会响 ⇒ ⛔ 不许贴 silentRender: {data}"
    );
    let bytes = std::fs::read(&out).expect("读回正弦回退 WAV");
    let (_, _, samples) = wav_read(&bytes);
    assert!(
        peak(&samples) > 1_000,
        "正弦回退必须真的出声（峰值实得 {}）",
        peak(&samples)
    );
}

// ---------------------------------------------------------------------------
// 判据 ⑥：`6611c454` 的拒绝仍在 —— 样本一条也没读到且确有失败 ⇒ Fault，不写 WAV
// ---------------------------------------------------------------------------

#[test]
fn refusal_still_fires_when_no_sample_is_readable() {
    let scratch = Scratch::new("refusal");
    let refusal = scratch.write_sfz("refusal.sfz", REFUSAL_SFZ);
    let mut dispatcher = dispatcher_with_project(project_without_note_probability());
    let instrument_id = load_sfz(&mut dispatcher, &refusal);
    let out = scratch.join("refused.wav");
    // `note: 60` 只命中内建静音（`trigger=release` 的 `missing.wav` 区域不参与
    // note-on 渲染）；但它在装载时读失败、且与排程音符的键范围重叠
    // ⇒ 必须响亮拒绝，⛔ 不是成功回执。
    let receipt = render_response(&mut dispatcher, instrument_id, 4_800, &out, Some(60));
    assert_eq!(receipt["status"], "error", "{receipt}");
    assert_eq!(receipt["error"]["code"], "RENDER_FAILED", "{receipt}");
    let message = receipt["error"]["message"].as_str().expect("message");
    assert!(
        message.contains("没有可用声源"),
        "拒绝文案必须点名没有可用声源: {message}"
    );
    assert_eq!(
        receipt["error"]["data"]["notesUsingBuiltinSilence"], 1,
        "拒绝的 data 必须点名内建静音数: {receipt}"
    );
    assert_eq!(
        receipt["error"]["data"]["notesUsingFileSample"], 0,
        "{receipt}"
    );
    assert_eq!(
        receipt["error"]["data"]["sampleFilesFailedCount"], 1,
        "渲染腿的样本失败必须计入（`trigger=release` 区域的样本在渲染的第二遍里被读到并失败；\
         装载腿不读 release 区域的样本 ⇒ `loadedSampleFilesFailedCount` 为 0，两条腿只要一条抓住就够）: {receipt}"
    );
    assert!(
        !out.exists(),
        "拒绝 ⇒ ⛔ 不许写出全零 WAV（{out:?} 不应存在）",
        out = out.display()
    );
}

// ---------------------------------------------------------------------------
// 判据 ⑦：音符全在窗口之外 ⇒ notesEmpty 管，标记 ⛔ 不许重复出现
// ---------------------------------------------------------------------------

#[test]
fn notes_outside_window_report_notes_empty_not_silent_render() {
    let scratch = Scratch::new("window");
    write_constant_wav(&scratch.join("tone.wav"), 0.25, 480, 48_000);
    let mixed = scratch.write_sfz("mixed.sfz", MIXED_SFZ);
    let mut dispatcher = dispatcher_with_project(project_notes_delayed());
    let instrument_id = load_sfz(&mut dispatcher, &mixed);
    let out = scratch.join("window.wav");
    // 片段起点 tick 7680 ⇒ 首音符在 180,000 帧；窗口只给 4,800 帧。
    let data = render(&mut dispatcher, instrument_id, 4_800, &out, None);
    assert_eq!(
        data["notesEmpty"]["reason"], "allScheduledNotesOutsideWindow",
        "窗口外由 notesEmpty 管: {data}"
    );
    assert!(
        data.get("silentRender").is_none(),
        "窗口内一个音符都没有 ⇒ ⛔ 不许贴 silentRender（那是 notesEmpty 的事）: {data}"
    );
    assert_wav_is_silent(&out, 4_800);
}
