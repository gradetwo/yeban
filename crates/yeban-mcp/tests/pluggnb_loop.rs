//! T-FIX-2005220：pluggnb 的四小节 loop 专项判据（对齐 melodic-techno 同族）。
//!
//! 走**真实 MCP 工具链**：`yeban_open_project` → `yeban_generate_drum_pattern`
//! (4 bars, pluggnb) → `yeban_render_master`(48 kHz)。同时从权威工程里核对：
//!
//! - 4 小节 loop 真的落成一条 15360-tick 的 MIDI 摆放，片段带音符；
//! - 风格签名成立：BPM 136 / swing 560‰ / 电子合成鼓组 / 808（GM 35）+ kick（GM 36）；
//! - 渲染成 48 kHz 立体声 24-bit WAV，长度落在 4 小节 @136 BPM 的窗口内。
//!
//! 红对照：把 `drum_styles/pluggnb.json` 的 `bpm.default` 从 136 改坏（128），
//! 本判据在风格签名断言处变红；恢复后转绿。

use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::{ClipContent, YebanProjectV1};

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

fn project(dispatcher: &Dispatcher) -> &YebanProjectV1 {
    dispatcher.domain().active_project().expect("活跃工程")
}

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
fn pluggnb_generates_and_renders_a_four_bar_stereo_loop() {
    let dir = std::env::temp_dir().join(format!(
        "yeban-pluggnb-{}-{}",
        std::process::id(),
        yeban_model::ids::EntityId::new().to_canonical_string()
    ));
    fs::create_dir_all(&dir).expect("建临时目录");
    let project_path = dir.join("pluggnb.yeban");
    let wav_path = dir.join("pluggnb.wav");
    let (mut dispatcher, auth) = dispatcher();

    let opened = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({"path": project_path.display().to_string(), "create": true, "bpm": 136}),
    );
    assert_eq!(opened["status"], "success", "建工程失败: {opened}");

    let generated = call(
        &mut dispatcher,
        &auth,
        "yeban_generate_drum_pattern",
        json!({
            "style": "pluggnb",
            "autoMerge": true,
            "bars": 4,
            "complexity": 50,
            "intensity": 80,
            "seed": 0,
            "fill": true
        }),
    );
    assert_eq!(generated["status"], "success", "生成失败: {generated}");
    let data = &generated["data"];
    assert_eq!(data["trackCreated"], true, "{data}");
    let placements = data["willCreate"]["placements"]
        .as_array()
        .expect("placements 数组");
    assert_eq!(
        placements.len(),
        1,
        "pluggnb 四小节必须只落一条 loop: {data}"
    );
    assert_eq!(
        placements[0]["durationTicks"], 15_360,
        "四小节 = 15 360 tick: {data}"
    );

    // —— 风格签名：与 pluggnb 的出厂定义逐值对齐（改坏任一格 ⇒ 红）。——
    let preset = yeban_theory::factory_drum_style("pluggnb")
        .expect("factory presets parse")
        .expect("pluggnb must be a registered factory style");
    assert_eq!(preset.bpm_default, 136, "pluggnb 的 BPM 签名");
    assert_eq!(preset.swing_permille, 560, "pluggnb 的 swing 签名");
    assert_eq!(
        preset.kit_family,
        yeban_theory::KitFamily::Electronic,
        "pluggnb 必须是电子合成鼓组"
    );

    // —— 权威工程：loop 真的落轨，片段有音符，808 / kick 键位都在。——
    let track = project(&dispatcher)
        .tracks
        .values()
        .find(|track| track.name == "Pluggnb Drums")
        .expect("pluggnb 鼓轨必须存在");
    assert_eq!(track.volume_db, -6.0, "电子族鼓轨留 -6 dB 余量");
    let placement = track.clips.values().next().expect("摆放必须落轨");
    let clip = project(&dispatcher)
        .clip_pool
        .get(&placement.clip_id)
        .expect("pluggnb 片段必须存在");
    let ClipContent::Midi { notes } = &clip.content else {
        panic!("pluggnb 片段必须是 MIDI");
    };
    assert!(!notes.is_empty(), "pluggnb 四小节 loop 必须带音符");
    let keys: std::collections::BTreeSet<u8> = notes.values().map(|note| note.pitch).collect();
    assert!(keys.contains(&35), "pluggnb 必须打 808 lane (GM 35)");
    assert!(keys.contains(&36), "pluggnb 必须打 kick (GM 36)");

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
    // 4 小节 × 4 拍 @136 BPM = 7.0588 s ≈ 338824 帧（允许不超过 0.5 s 的混响尾）。
    let expected = (4.0_f64 * 4.0 * 60.0 / 136.0 * 48_000.0) as u64;
    assert!(
        frames >= expected && frames <= expected + 24_000,
        "loop 主体必须是 4 小节 @136 BPM（实得 {frames} 帧，主体约 {expected}）"
    );
    let true_peak = rendered["data"]["truePeakDbtp"]
        .as_f64()
        .expect("回执必须有 truePeakDbtp");
    let clipped = rendered["data"]["clippedSamples"]
        .as_u64()
        .expect("回执必须有 clippedSamples");
    assert!(true_peak <= -1.0, "真峰值 {true_peak} dBTP 过高");
    assert_eq!(clipped, 0, "不许有削波样本");

    eprintln!(
        "[pluggnb] frames={frames} seconds={:.6} truePeak={true_peak:.2}dBTP clipped={clipped}",
        frames as f64 / rate as f64
    );
    let _ = fs::remove_dir_all(&dir);
}
