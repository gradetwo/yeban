//! T-FIX-2020851: `yeban_export_diagnostics` 直达音频分析（analyzeAudioPath /
//! compareMasterPath）除输入字节与时长外必须有解码后 PCM 字节预算。
//! 512 MiB 输入 cap 内的 8-bit 单声道 WAV 可放大为 2 GiB 交织 f32，
//! 修复前全量解码驻留数 GiB（compare 两文件并行再翻倍），小内存机器 OOM 杀 MCP。
//! 修复后超 PCM 预算响亮拒绝并披露上限，普通文件照常分析。

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn execute(args: Value) -> Value {
    let mut domain = Domain::new();
    domain::execute(&mut domain, &call("yeban_export_diagnostics", args)).expect("domain execute")
}

fn scratch_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tfix-2020851-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() % 1_000_000)
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

/// 8-bit mono WAV header + sparse zero data: `frames` samples decode to
/// `frames * 4` bytes of interleaved f32 while the file stays `frames` bytes.
fn write_sparse_8bit_wav(path: &Path, frames: u32) {
    let mut header = Vec::with_capacity(44);
    header.extend_from_slice(b"RIFF");
    header.extend_from_slice(&(36 + frames).to_le_bytes());
    header.extend_from_slice(b"WAVEfmt ");
    header.extend_from_slice(&16u32.to_le_bytes());
    header.extend_from_slice(&1u16.to_le_bytes()); // PCM
    header.extend_from_slice(&1u16.to_le_bytes()); // mono
    header.extend_from_slice(&48_000u32.to_le_bytes());
    header.extend_from_slice(&48_000u32.to_le_bytes()); // byte rate
    header.extend_from_slice(&1u16.to_le_bytes()); // block align
    header.extend_from_slice(&8u16.to_le_bytes()); // bits
    header.extend_from_slice(b"data");
    header.extend_from_slice(&frames.to_le_bytes());
    std::fs::write(path, &header).expect("write wav header");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .expect("open wav for sparse extend");
    file.set_len(44 + u64::from(frames))
        .expect("extend sparse wav data");
}

fn write_tone_wav(path: &Path) {
    let frames = 48_000u32;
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
        let phase = 2.0 * std::f64::consts::PI * 440.0 * f64::from(i) / 48_000.0;
        let sample = (phase.sin() * 0.25 * 32_767.0) as i16;
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("write wav");
}

#[test]
fn analyze_rejects_pcm_over_budget_within_input_cap() {
    let dir = scratch_dir("analyze");
    // 70M frames: file ~70 MB (well inside the 512 MiB input cap),
    // duration ~1458 s (inside the 6 h duration gate), but decoded
    // interleaved f32 is 280 MB, over the 256 MiB diagnostic PCM budget.
    let wav = dir.join("huge-8bit.wav");
    write_sparse_8bit_wav(&wav, 70_000_000);

    let value = execute(json!({ "analyzeAudioPath": wav.to_string_lossy() }));
    assert_eq!(value["status"], json!("error"), "{value}");
    let data = &value["error"]["data"];
    assert_eq!(data["reason"], json!("pcmBudgetExceeded"), "{value}");
    assert_eq!(data["maxPcmBytes"], json!(256 * 1024 * 1024), "{value}");
    assert_eq!(data["stateChanged"], json!(false), "{value}");
    assert!(
        value["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("预算")),
        "message must name the budget: {value}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn compare_rejects_pcm_over_budget_and_regular_wav_still_analyzes() {
    let dir = scratch_dir("compare");
    let huge = dir.join("huge-8bit.wav");
    write_sparse_8bit_wav(&huge, 70_000_000);
    let tone = dir.join("tone.wav");
    write_tone_wav(&tone);

    let compared = execute(json!({
        "compareMasterPath": huge.to_string_lossy(),
        "referenceAudioPath": tone.to_string_lossy(),
    }));
    assert_eq!(compared["status"], json!("error"), "{compared}");
    assert_eq!(
        compared["error"]["data"]["reason"],
        json!("pcmBudgetExceeded"),
        "{compared}"
    );

    let analyzed = execute(json!({ "analyzeAudioPath": tone.to_string_lossy() }));
    assert_eq!(analyzed["status"], json!("success"), "{analyzed}");
    assert_eq!(
        analyzed["data"]["bands"].as_array().map(Vec::len),
        Some(6),
        "{analyzed}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
