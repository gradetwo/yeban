//! **T-FIX-1455**：Amapiano 出厂风格的 4 小节 loop 渲染判据。
//!
//! 钉住任务原文的三条硬要求：
//! 1. 新风格能生成一条 4 小节 loop，并渲染成 **48 kHz / 立体声** WAV；
//! 2. 渲染失败或**空声必须响亮失败**——不信任工具自报，独立解码磁盘产物核对；
//! 3. 产物可复现落盘：设置 `YEBAN_AMAPIANO_LOOP_OUT` 时把 WAV 复制到指定交付路径。

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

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

#[test]
fn amapiano_four_bar_loop_renders_48k_stereo_non_silent_wav() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |delta| delta.as_nanos());
    let scratch = std::env::temp_dir().join(format!(
        "yeban-amapiano-loop-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&scratch).expect("建临时目录");

    let (mut dispatcher, auth) = dispatcher();
    let project = scratch.join("amapiano.yeban");
    let opened = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({"path": project.display().to_string(), "create": true, "bpm": 112}),
    );
    assert_eq!(opened["status"], "success", "建工程: {opened}");

    let generated = call(
        &mut dispatcher,
        &auth,
        "yeban_generate_drum_pattern",
        json!({
            "style": "amapiano",
            "autoMerge": true,
            "bars": 4,
            "complexity": 50,
            "intensity": 80,
            "seed": 0,
            "fill": true
        }),
    );
    assert_eq!(generated["status"], "success", "生成 amapiano: {generated}");

    let wav = scratch.join("amapiano-loop-48k.wav");
    let rendered = call(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({
            "path": wav.display().to_string(),
            "format": "wav",
            "sampleRate": 48000
        }),
    );
    assert_eq!(
        rendered["status"], "success",
        "渲染失败必须响亮报错: {rendered}"
    );

    // 磁盘产物存在且非空：工具报成功但没落盘就是空声，响亮失败。
    let bytes = fs::read(&wav).unwrap_or_else(|e| panic!("WAV 未落盘: {e}"));
    assert!(
        bytes.len() > 4096,
        "WAV 只有 {} 字节，疑似空声",
        bytes.len()
    );

    // 独立解析容器：48 kHz / 立体声（不信任工具自报）。
    let parsed = yeban_render::rf64::parse_container(&bytes).expect("WAV 必须是合法容器");
    assert_eq!(parsed.format.sample_rate, 48_000u32, "采样率必须是 48 kHz");
    assert_eq!(parsed.format.channels, 2u16, "必须是立体声");

    // 4 小节 @ 112 BPM ≈ 8.571 s；允许渲染尾迹（混响/淡出）在 6..30 s。
    let seconds = rendered["data"]["durationSeconds"]
        .as_f64()
        .unwrap_or_else(|| panic!("响应缺 durationSeconds: {rendered}"));
    assert!(
        (6.0..=30.0).contains(&seconds),
        "4 小节 loop 时长 {seconds}s 不在 6..30s"
    );
    let frames = rendered["data"]["frames"]
        .as_u64()
        .unwrap_or_else(|| panic!("响应缺 frames: {rendered}"));
    assert!(frames > 0, "帧数必须为正");

    // 非静音 + 未削波：工具自报先过一遍。
    let true_peak = rendered["data"]["truePeakDbfs"]
        .as_f64()
        .unwrap_or_else(|| panic!("响应缺 truePeakDbfs: {rendered}"));
    let clipped = rendered["data"]["clippedSamples"]
        .as_u64()
        .unwrap_or_else(|| panic!("响应缺 clippedSamples: {rendered}"));
    assert!(true_peak <= -1.0, "真峰值 {true_peak} dBFS 高于 -1 dBFS");
    assert!(true_peak > -60.0, "真峰值 {true_peak} dBFS 疑似空声");
    assert_eq!(clipped, 0, "有 {clipped} 个削波样本");

    // 独立解码 24-bit PCM，确认文件里真的有声音（防工具读数与产物脱节）。
    let mut decoded_peak = 0.0f32;
    for chunk in bytes[parsed.data.clone()].as_chunks::<3>().0 {
        let raw = i32::from(chunk[0]) | (i32::from(chunk[1]) << 8) | (i32::from(chunk[2]) << 16);
        let signed = (raw << 8) >> 8;
        #[allow(clippy::cast_precision_loss)]
        let value = signed as f32 / 8_388_608.0;
        decoded_peak = decoded_peak.max(value.abs());
    }
    assert!(decoded_peak > 0.001, "解码峰值 {decoded_peak} 疑似空声");

    // 交付附档：设置环境变量时把 WAV 复制到指定路径。
    if let Some(out) = std::env::var_os("YEBAN_AMAPIANO_LOOP_OUT") {
        let out = PathBuf::from(out);
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).expect("建交付目录");
        }
        fs::copy(&wav, &out).expect("复制 loop WAV 到交付目录");
        println!("AMAPIANO_LOOP_OUT={}", out.display());
    }

    println!("AMAPIANO_LOOP_SECONDS={seconds}");
    println!("AMAPIANO_LOOP_FRAMES={frames}");
    println!("AMAPIANO_LOOP_TRUE_PEAK_DBFS={true_peak}");
    println!("AMAPIANO_LOOP_CLIPPED={clipped}");
    println!("AMAPIANO_LOOP_DECODED_PEAK={decoded_peak}");

    let _ = fs::remove_dir_all(&scratch);
}
