//! T-FIX-2021089: freeze 含 Saturation（过采样延迟 31 帧）轨道后，
//! 渲染不得整体提前 31 帧。烘焙 PCM 已在隔离渲染里做过输出延迟
//! 补偿（trim），主渲染若仍把冻结轨器件延迟计入 PDC，冻结轨会被
//! 再 trim 一次而提前；引擎快照对冻结轨延迟清零，离线渲染须同口径。

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

fn call(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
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

/// 读 WAV 左声道（PCM16/24/32 与 float32）。
fn read_wav_left(path: &std::path::Path) -> Vec<f64> {
    let bytes = std::fs::read(path).expect("read wav");
    assert_eq!(&bytes[0..4], b"RIFF");
    let mut pos = 12usize;
    let (mut format, mut channels, mut bits) = (1u16, 2u16, 16u16);
    let mut data: &[u8] = &[];
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let body = &bytes[pos + 8..(pos + 8 + size).min(bytes.len())];
        match id {
            b"fmt " => {
                format = u16::from_le_bytes(body[0..2].try_into().unwrap());
                channels = u16::from_le_bytes(body[2..4].try_into().unwrap());
                bits = u16::from_le_bytes(body[14..16].try_into().unwrap());
            }
            b"data" => data = body,
            _ => {}
        }
        pos += 8 + size + (size % 2);
    }
    let bytes_per_sample = (bits / 8) as usize;
    let frame_bytes = bytes_per_sample * channels as usize;
    data.chunks_exact(frame_bytes)
        .map(|frame| {
            let s = &frame[..bytes_per_sample];
            match (format, bits) {
                (3, 32) => f64::from(f32::from_le_bytes(s.try_into().unwrap())),
                (1, 16) => f64::from(i16::from_le_bytes(s.try_into().unwrap())) / 32768.0,
                (1, 24) => {
                    let v = i32::from_le_bytes([
                        s[0],
                        s[1],
                        s[2],
                        if s[2] & 0x80 != 0 { 0xff } else { 0 },
                    ]);
                    f64::from(v) / 8_388_608.0
                }
                (1, 32) => f64::from(i32::from_le_bytes(s.try_into().unwrap())) / 2_147_483_648.0,
                other => panic!("unsupported wav format {other:?}"),
            }
        })
        .collect()
}

/// b 相对 a 的最佳对齐 lag：b[i] ≈ a[i + lag] 时相关最高。
fn best_lag(a: &[f64], b: &[f64]) -> i32 {
    let n = a.len().min(b.len()).min(24_000);
    let mut best = (i32::MIN, f64::NEG_INFINITY);
    for lag in -64i32..=64 {
        let (mut dot, mut ea, mut eb) = (0.0f64, 0.0f64, 0.0f64);
        for i in 128..n - 128 {
            let x = a[(i as i32 + lag) as usize];
            let y = b[i];
            dot += x * y;
            ea += x * x;
            eb += y * y;
        }
        let corr = dot / (ea.sqrt() * eb.sqrt() + f64::EPSILON);
        if corr > best.1 {
            best = (lag, corr);
        }
    }
    best.0
}

#[test]
fn freeze_saturation_track_render_stays_aligned() {
    let token = BearerToken::generate().token;
    let mut d = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    let opened = call(&mut d, "yeban_open_project", json!({ "sample": "demo" }));
    assert_eq!(opened["status"], "success", "{opened}");
    let query = call(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master = query["data"]["project"]["master_bus_track_id"]
        .as_str()
        .expect("master")
        .to_owned();
    let track_id = query["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks")
        .keys()
        .find(|id| id.as_str() != master)
        .expect("non-master track")
        .clone();

    // 只听目标轨，并给它挂 Saturation（过采样延迟 31 帧）。
    let solo = call(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "autoMerge": true,
            "ops": [{ "kind": "setTrackSolo", "value": true }]
        }),
    );
    assert_eq!(solo["status"], "success", "{solo}");
    let inserted = call(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id, "autoMerge": true,
            "ops": [{
                "kind": "insertDevice", "trackId": track_id,
                "device": {
                    "deviceId": "01J8ZQ000000000000000000SA",
                    "name": "Saturation", "kind": "InternalEffect",
                    "bypassed": false, "latencySamples": 0,
                    "params": [
                        { "name": "saturation_drive", "value": 0.5 },
                        { "name": "saturation_mix", "value": 1.0 }
                    ]
                }
            }]
        }),
    );
    assert_eq!(inserted["status"], "success", "{inserted}");

    let dir = std::env::temp_dir().join(format!("yeban-t2021089-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let render = |d: &mut Dispatcher, name: &str| {
        let out = dir.join(name);
        let rendered = call(
            d,
            "yeban_render_master",
            json!({
                "path": out.display().to_string(),
                "format": "wav",
                "durationSeconds": 1.0,
            }),
        );
        assert_eq!(rendered["status"], "success", "{rendered}");
        read_wav_left(&out)
    };
    let live = render(&mut d, "live.wav");

    let frozen = call(
        &mut d,
        "yeban_freeze_track",
        json!({ "trackId": track_id, "autoMerge": true }),
    );
    assert_eq!(frozen["status"], "success", "{frozen}");
    let baked = render(&mut d, "frozen.wav");

    assert_eq!(
        best_lag(&live, &baked),
        0,
        "freeze 后渲染不得相对 live 提前/滞后（Saturation 延迟 31 帧不得双重补偿）"
    );
}
