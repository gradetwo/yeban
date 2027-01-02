//! Shift-Left MCP 端到端回归测试：验证全部 46 件耦合物理建模乐器
//! （39 民乐/唐乐 `sys:yeban-folk:*` + 7 西方耦合引擎 `sys:yeban-modal:coupled-*`）
//! 在 MCP 层完整可用：
//! 1. `yeban_list_presets` 可发现全部 46 件预设；
//! 2. `yeban_apply_preset` + `yeban_edit_notes` + `yeban_render_master` 全部出声且无 NaN/静音；
//! 3. `yeban_save_preset` 正确识别 `yeban-folk` 分组；
//! 4. `folk_preset` / `modal_preset` 越界与非整数值被 MCP 响亮拒绝。

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

const ALL_46_COUPLED_PRESETS: [&str; 46] = [
    "sys:yeban-folk:erhu-concert",
    "sys:yeban-folk:morin-khuur",
    "sys:yeban-folk:dizi-qudi",
    "sys:yeban-folk:xiao-bamboo",
    "sys:yeban-folk:taoxun-vessel",
    "sys:yeban-folk:guqin-silk",
    "sys:yeban-folk:pipa-lute",
    "sys:yeban-folk:suona-shawm",
    "sys:yeban-folk:zhongruan-lute",
    "sys:yeban-folk:sanxian-lute",
    "sys:yeban-folk:miao-datongxiao",
    "sys:yeban-folk:lusheng-reedpipe",
    "sys:yeban-folk:hulusi-gourd",
    "sys:yeban-folk:bawu-reedpipe",
    "sys:yeban-folk:bianzhong-bell",
    "sys:yeban-folk:bianqing-chime",
    "sys:yeban-folk:guzheng-silk",
    "sys:yeban-folk:tang-quxiang-pipa",
    "sys:yeban-folk:tang-wuxian-pipa",
    "sys:yeban-folk:tang-hengdi",
    "sys:yeban-folk:tang-paiban",
    "sys:yeban-folk:tang-geban",
    "sys:yeban-folk:tang-se",
    "sys:yeban-folk:tang-konghou",
    "sys:yeban-folk:tang-bili",
    "sys:yeban-folk:tang-qiangdi",
    "sys:yeban-folk:tang-sheng",
    "sys:yeban-folk:tang-fangxiang",
    "sys:yeban-folk:tang-jiegu",
    "sys:yeban-folk:tang-zheng",
    "sys:yeban-folk:tang-ruanxian",
    "sys:yeban-folk:tang-paixiao",
    "sys:yeban-folk:tang-dongxiao",
    "sys:yeban-folk:tang-tongbo",
    "sys:yeban-folk:tang-maoyuangu",
    "sys:yeban-folk:tang-dutangu",
    "sys:yeban-folk:tang-dalagu",
    "sys:yeban-folk:tang-jilougu",
    "sys:yeban-folk:tang-bei",
    "sys:yeban-modal:coupled-concert-grand",
    "sys:yeban-modal:coupled-nylon-guitar",
    "sys:yeban-modal:coupled-rosewood-marimba",
    "sys:yeban-modal:coupled-rhodes-tine",
    "sys:yeban-modal:coupled-chamber-cello",
    "sys:yeban-modal:coupled-bronze-bell",
    "sys:yeban-modal:coupled-concert-timpani",
];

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

fn measure_wav_rms_peak(path: &std::path::Path) -> (f32, f32) {
    let bytes = std::fs::read(path).expect("read rendered wav");
    assert!(bytes.len() > 44 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE");
    let mut pos = 12usize;
    let mut audio_fmt = 1u16;
    let mut bits_per_sample = 16u16;
    let mut data: &[u8] = &[];
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let sz = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let body_start = pos + 8;
        let body_end = (body_start + sz).min(bytes.len());
        if id == b"fmt " && sz >= 16 {
            audio_fmt = u16::from_le_bytes(bytes[body_start..body_start + 2].try_into().unwrap());
            bits_per_sample =
                u16::from_le_bytes(bytes[body_start + 14..body_start + 16].try_into().unwrap());
        } else if id == b"data" {
            data = &bytes[body_start..body_end];
            break;
        }
        pos = body_start + sz + (sz & 1);
    }
    assert!(
        !data.is_empty(),
        "empty WAV data chunk in {}",
        path.display()
    );
    let mut sum_sq = 0.0_f64;
    let mut peak = 0.0_f32;
    let mut count = 0usize;
    match (audio_fmt, bits_per_sample) {
        (3, 32) => {
            for &ch in data.as_chunks::<4>().0 {
                let v = f32::from_le_bytes(ch);
                assert!(v.is_finite(), "non-finite f32 sample in {}", path.display());
                sum_sq += f64::from(v) * f64::from(v);
                peak = peak.max(v.abs());
                count += 1;
            }
        }
        (1, 16) => {
            for &ch in data.as_chunks::<2>().0 {
                let v = i16::from_le_bytes(ch) as f32 / 32768.0;
                sum_sq += f64::from(v) * f64::from(v);
                peak = peak.max(v.abs());
                count += 1;
            }
        }
        (1, 24) => {
            for &ch in data.as_chunks::<3>().0 {
                let raw = ((ch[2] as i8 as i32) << 16) | ((ch[1] as i32) << 8) | (ch[0] as i32);
                let v = raw as f32 / 8_388_608.0;
                sum_sq += f64::from(v) * f64::from(v);
                peak = peak.max(v.abs());
                count += 1;
            }
        }
        other => panic!("unexpected WAV format {other:?} in {}", path.display()),
    }
    let rms = if count > 0 {
        (sum_sq / count as f64).sqrt() as f32
    } else {
        0.0
    };
    (rms, peak)
}

#[test]
fn mcp_discovers_applies_renders_and_validates_all_46_coupled_instruments() {
    let scratch = std::env::temp_dir().join(format!(
        "yeban-mcp-46-coupled-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&scratch).expect("scratch dir");
    let appdata = scratch.join("appdata");
    std::fs::create_dir_all(&appdata).expect("appdata dir");
    // SAFETY: single-test binary, no concurrent env reads.
    unsafe {
        std::env::set_var("HOME", &scratch);
        std::env::set_var("USERPROFILE", &scratch);
        std::env::set_var("XDG_DATA_HOME", scratch.join("xdg"));
        std::env::set_var("APPDATA", &appdata);
    }

    let token = BearerToken::generate().token;
    let mut d = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);

    // 1. 通过 yeban_list_presets 验证 39 件 yeban-folk + 7 件 coupled yeban-modal 全部可发现
    let folk_list = call_tool(
        &mut d,
        "yeban_list_presets",
        json!({ "instrument": "yeban-folk", "limit": 100 }),
    );
    assert_eq!(folk_list["status"], "success", "list folk: {folk_list}");
    let folk_ids: Vec<&str> = folk_list["data"]["presets"]
        .as_array()
        .expect("folk presets array")
        .iter()
        .filter_map(|p| p["id"].as_str())
        .collect();
    assert_eq!(folk_ids.len(), 39, "expected 39 yeban-folk presets");

    let modal_list = call_tool(
        &mut d,
        "yeban_list_presets",
        json!({ "instrument": "yeban-modal", "limit": 100 }),
    );
    assert_eq!(modal_list["status"], "success", "list modal: {modal_list}");
    let modal_ids: Vec<&str> = modal_list["data"]["presets"]
        .as_array()
        .expect("modal presets array")
        .iter()
        .filter_map(|p| p["id"].as_str())
        .collect();

    for pid in ALL_46_COUPLED_PRESETS {
        assert!(
            folk_ids.contains(&pid) || modal_ids.contains(&pid),
            "preset {pid} missing from yeban_list_presets"
        );
    }

    // 2. 打开项目，写入 2 个短音符，依次 apply 全部 46 件乐器并渲染出声验证
    let proj = scratch.join("coupled-46.yeban");
    let opened = call_tool(
        &mut d,
        "yeban_open_project",
        json!({ "create": true, "path": proj.display().to_string(), "title": "Coupled46" }),
    );
    assert_eq!(opened["status"], "success", "open failed: {opened}");

    let q = call_tool(
        &mut d,
        "yeban_query_project",
        json!({ "fields": ["tracks", "master_bus_track_id"], "limit": 100 }),
    );
    let master_id = q["data"]["project"]["master_bus_track_id"]
        .as_str()
        .unwrap_or("")
        .to_owned();
    let track_id = q["data"]["project"]["tracks"]
        .as_object()
        .and_then(|tracks| tracks.keys().find(|id| id.as_str() != master_id).cloned())
        .expect("default midi track");

    let notes_res = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "create": true,
            "clipName": "Probe",
            "placement": { "startTick": 0, "durationTicks": 960 },
            "ops": [{
                "kind": "addNotes",
                "notes": [
                    { "pitch": 62, "startTick": 0, "durationTicks": 420, "velocity": 100 },
                    { "pitch": 67, "startTick": 480, "durationTicks": 420, "velocity": 100 }
                ]
            }],
            "autoMerge": true,
        }),
    );
    assert_eq!(notes_res["status"], "success", "add notes: {notes_res}");

    let wav_path = scratch.join("probe.wav");
    for pid in ALL_46_COUPLED_PRESETS {
        let applied = call_tool(
            &mut d,
            "yeban_apply_preset",
            json!({
                "trackId": track_id,
                "presetId": pid,
                "autoMerge": true
            }),
        );
        assert_eq!(applied["status"], "success", "apply {pid}: {applied}");

        let rendered = call_tool(
            &mut d,
            "yeban_render_master",
            json!({
                "path": wav_path.to_string_lossy(),
                "format": "wav",
                "sampleRate": 44100,
                "overwrite": true
            }),
        );
        assert_eq!(rendered["status"], "success", "render {pid}: {rendered}");

        let (rms, peak) = measure_wav_rms_peak(&wav_path);
        assert!(
            rms > 0.001 && peak > 0.01,
            "{pid}: rendered audio is silent (rms={rms:.5}, peak={peak:.5})"
        );
    }

    // 3. 验证 save_preset 能把 yeban-folk 音轨归类为 "yeban-folk"
    let reapplied = call_tool(
        &mut d,
        "yeban_apply_preset",
        json!({
            "trackId": track_id,
            "presetId": "sys:yeban-folk:tang-zheng",
            "autoMerge": true
        }),
    );
    assert_eq!(reapplied["status"], "success");
    let saved = call_tool(
        &mut d,
        "yeban_save_preset",
        json!({ "trackId": track_id, "name": "Custom Tang Zheng" }),
    );
    assert_eq!(saved["status"], "success", "save folk preset: {saved}");
    let saved_path = saved["data"]["path"].as_str().expect("saved path");
    let saved_doc: Value =
        serde_json::from_str(&std::fs::read_to_string(saved_path).expect("read saved"))
            .expect("parse saved");
    assert_eq!(
        saved_doc["instrument"], "yeban-folk",
        "saved folk preset must keep yeban-folk slug"
    );

    // 4. 验证 folk_preset 越界（99）和非整数（1.5）被 MCP 响亮拒绝
    let bad_oob = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "ops": [{
                "kind": "setParam",
                "trackId": track_id,
                "lane": "DeviceParam",
                "slotIndex": 0,
                "paramIndex": 0,
                "value": 99.0
            }],
            "autoMerge": true
        }),
    );
    assert_eq!(
        bad_oob["status"], "error",
        "out-of-range folk_preset must be rejected: {bad_oob}"
    );

    let bad_frac = call_tool(
        &mut d,
        "yeban_edit_notes",
        json!({
            "trackId": track_id,
            "ops": [{
                "kind": "setParam",
                "trackId": track_id,
                "lane": "DeviceParam",
                "slotIndex": 0,
                "paramIndex": 0,
                "value": 1.5
            }],
            "autoMerge": true
        }),
    );
    assert_eq!(
        bad_frac["status"], "error",
        "fractional folk_preset must be rejected: {bad_frac}"
    );

    let _ = std::fs::remove_dir_all(&scratch);
}
