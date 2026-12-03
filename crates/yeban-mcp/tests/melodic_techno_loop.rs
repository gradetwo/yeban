//! T-FIX-1450：melodic-techno 风格能生成 4 小节 loop 并渲染成 48 kHz 立体声 WAV。
//!
//! 走**真实 MCP 工具链**（与 `drum_factory_levels` 同款）：
//! `yeban_open_project` → `yeban_generate_drum_pattern`(4 bars) →
//! `yeban_render_master`(48 kHz)。样本缺失 / 渲染失败一律响红，⛔ 不接受空声。
//!
//! `YEBAN_MELODIC_TECHNO_WAV_OUT=<path>` 置了就把这次渲染的 WAV 复制到该路径
//! （交付附件用）；不置时全部落在临时目录，`Drop` 清理。

use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn dispatcher() -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    (dispatcher, auth)
}

fn call(dispatcher: &mut Dispatcher, auth: &str, name: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "t",
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments}
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(auth), &line);
    let response = outcome.response.expect("必须有响应");
    assert_eq!(outcome.http_status, 200, "{name} 必须是带内结果");
    response
        .result
        .unwrap_or_else(|| panic!("{name} 不该有 JSON-RPC 层错误: {:?}", response.error))
}

/// 最小 RIFF/WAVE 头读数（不依赖解码库）：返回 (采样率, 声道, 位深, 数据帧数)。
fn wav_header(path: &Path) -> (u32, u16, u16, u64) {
    let bytes = fs::read(path).expect("WAV 必须可读");
    assert!(bytes.len() >= 44, "WAV 头至少要 44 字节");
    assert_eq!(&bytes[0..4], b"RIFF", "必须是 RIFF 容器");
    assert_eq!(&bytes[8..12], b"WAVE", "必须是 WAVE 格式");
    let channels = u16::from_le_bytes([bytes[22], bytes[23]]);
    let rate = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]);
    let bits = u16::from_le_bytes([bytes[34], bytes[35]]);
    let data = bytes
        .windows(4)
        .position(|w| w == b"data")
        .expect("必须有 data 块");
    let size = u32::from_le_bytes([
        bytes[data + 4],
        bytes[data + 5],
        bytes[data + 6],
        bytes[data + 7],
    ]) as u64;
    let frame_bytes = (channels as u64) * (bits as u64 / 8);
    assert!(frame_bytes > 0, "非法 WAV 帧宽");
    (rate, channels, bits, size / frame_bytes)
}

#[test]
fn melodic_techno_generates_and_renders_a_four_bar_stereo_loop() {
    let dir = std::env::temp_dir().join(format!(
        "yeban-melodic-techno-{}-{}",
        std::process::id(),
        yeban_model::ids::EntityId::new().to_canonical_string()
    ));
    fs::create_dir_all(&dir).expect("建临时目录");
    let project_path = dir.join("melodic.yeban");
    let wav_path = dir.join("melodic.wav");
    let (mut dispatcher, auth) = dispatcher();

    let opened = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({"path": project_path.display().to_string(), "create": true, "bpm": 122}),
    );
    assert_eq!(opened["status"], "success", "建工程失败: {opened}");

    let generated = call(
        &mut dispatcher,
        &auth,
        "yeban_generate_drum_pattern",
        json!({
            "style": "melodic-techno",
            "autoMerge": true,
            "bars": 4,
            "complexity": 50,
            "intensity": 80,
            "seed": 0,
            "fill": true
        }),
    );
    assert_eq!(generated["status"], "success", "生成失败: {generated}");

    let rendered = call(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({"path": wav_path.display().to_string(), "format": "wav", "sampleRate": 48000}),
    );
    assert_eq!(rendered["status"], "success", "渲染失败: {rendered}");

    let (rate, channels, bits, frames) = wav_header(&wav_path);
    assert_eq!(rate, 48_000, "必须是 48 kHz");
    assert_eq!(channels, 2, "必须是立体声");
    assert_eq!(bits, 24, "默认 24-bit WAV");
    // 4 小节 × 4 拍 @122 BPM = 7.86885 s ≈ 377706 帧（允许小数边界误差）。
    let expected = (4.0_f64 * 4.0 * 60.0 / 122.0 * 48_000.0) as u64;
    assert!(
        frames >= expected && frames <= expected + 24_000,
        "loop 主体必须是 4 小节 @122 BPM（渲染可带不超过 0.5 s 的混响尾），实得 {frames} 帧（主体约 {expected}）"
    );
    let true_peak = rendered["data"]["truePeakDbtp"]
        .as_f64()
        .expect("回执必须有 truePeakDbtp");
    let clipped = rendered["data"]["clippedSamples"]
        .as_u64()
        .expect("回执必须有 clippedSamples");
    assert!(true_peak <= -1.0, "真峰值 {true_peak} dBTP 过高");
    assert_eq!(clipped, 0, "不许有削波样本");

    let seconds = frames as f64 / rate as f64;
    eprintln!(
        "[melodic-techno] frames={frames} seconds={seconds:.6} truePeak={true_peak:.2}dBTP clipped={clipped}"
    );
    if let Ok(out) = std::env::var("YEBAN_MELODIC_TECHNO_WAV_OUT") {
        fs::copy(&wav_path, &out).expect("复制交付 WAV 失败");
        eprintln!("[melodic-techno] WAV 已写盘：{out}");
    }
    let _ = fs::remove_dir_all(&dir);
}
