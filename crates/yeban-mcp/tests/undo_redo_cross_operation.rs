//! T-FIX-997：撤销/重做跨操作一致性核查（只核查，不改产品代码）。
//!
//! 四类操作各做 3 个可区分的提交，然后连续撤销 3 步，工程必须逐字节回到
//! 开始时；再连续重做 3 步，工程必须逐字节回到撤销前。任何一步不成立，
//! 本判据立即指出类别与步号，供回执的逐项核查表取证。

use serde_json::{Value, json};
use yeban_mcp::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_mcp::undo_session::wiring_fixture;

const NOW: u64 = 1_760_000_000_000;

fn new_dispatcher() -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(NOW);
    let path = std::env::temp_dir()
        .join(format!(
            "yeban-997-{}",
            yeban_model::EntityId::new().to_canonical_string()
        ))
        .join("demo.yeban");
    dispatcher
        .domain_mut()
        .open_in_memory(path, yeban_model::samples::filled_project(), false)
        .expect("注入规范工程");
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
    let value = response
        .result
        .unwrap_or_else(|| panic!("{name} 不该有 JSON-RPC 层错误: {:?}", response.error));
    assert_eq!(value["status"], "success", "{name}: {value}");
    value
}

fn project_bytes(dispatcher: &Dispatcher) -> String {
    let project = dispatcher.domain().active_project().expect("活跃工程");
    let mut text = serde_json::to_string_pretty(project).expect("序列化");
    text.push('\n');
    text
}

fn edit(dispatcher: &mut Dispatcher, auth: &str, track: &str, clip: &str, op: Value) -> Value {
    let response = call(
        dispatcher,
        auth,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "clipId": clip,
            "ops": [op],
        }),
    );
    let proposal = response["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("提案身份")
        .to_owned();
    call(
        dispatcher,
        auth,
        "yeban_merge_proposal",
        json!({"proposalId": proposal, "commitMessage": "T-FIX-997 跨操作核查"}),
    )
}

/// 核心核查：before --3 ops--> after --undo 3--> before --redo 3--> after。
fn cycle(tag: &str, ops: Vec<Value>, use_device_track: bool) {
    let (mut dispatcher, auth) = new_dispatcher();
    let project = dispatcher.domain().active_project().expect("工程").clone();
    let fixture = wiring_fixture(&project).expect("样本必须有可编辑音符");
    let track = fixture.track_id.to_canonical_string();
    let clip = fixture.clip_id.to_canonical_string();

    let (op_track, op_clip) = if use_device_track {
        let device_track = project
            .tracks
            .values()
            .find(|candidate| !candidate.devices.is_empty())
            .expect("样本必须有带设备链的音轨");
        let device_track_text = device_track.id.to_canonical_string();
        let device_clip = project
            .clip_pool
            .values()
            .next()
            .expect("样本必须有片段")
            .id
            .to_canonical_string();
        (device_track_text, device_clip)
    } else {
        (track.clone(), clip.clone())
    };

    let before = project_bytes(&dispatcher);
    let mut seen = vec![before.clone()];
    for (index, op) in ops.iter().cloned().enumerate() {
        let response = edit(&mut dispatcher, &auth, &op_track, &op_clip, op);
        assert_eq!(
            response["status"],
            "success",
            "{tag} 第{}个操作: {response}",
            index + 1
        );
        let current = project_bytes(&dispatcher);
        assert_ne!(
            current,
            *seen.last().expect("上一态"),
            "{tag} 第{}个操作必须真的改变工程，否则本判据测的是空气",
            index + 1
        );
        seen.push(current);
    }
    let after = project_bytes(&dispatcher);

    for step in (0..ops.len()).rev() {
        let undone = call(&mut dispatcher, &auth, "yeban_undo", json!({}));
        assert_eq!(
            undone["data"]["steps"],
            1,
            "{tag} 撤销第{}步: {undone}",
            ops.len() - step
        );
        assert_eq!(
            project_bytes(&dispatcher),
            seen[step],
            "{tag} 撤销到第 {step} 步后必须逐字节一致"
        );
    }
    assert_eq!(
        project_bytes(&dispatcher),
        before,
        "{tag} 撤销到底必须回到起点"
    );

    for (step, expected) in seen.iter().enumerate().skip(1) {
        let redone = call(&mut dispatcher, &auth, "yeban_redo", json!({}));
        assert_eq!(redone["data"]["steps"], 1, "{tag} 重做第{step}步: {redone}");
        assert_eq!(
            &project_bytes(&dispatcher),
            expected,
            "{tag} 重做到第 {step} 步后必须逐字节一致"
        );
    }
    assert_eq!(
        project_bytes(&dispatcher),
        after,
        "{tag} 重做到底必须回到撤销前"
    );
}

#[test]
fn note_edits_undo_and_redo_across_three_commits() {
    let (dispatcher, _auth) = new_dispatcher();
    let project = dispatcher.domain().active_project().expect("工程").clone();
    let fixture = wiring_fixture(&project).expect("音符夹具");
    let note = fixture.note_id.to_canonical_string();
    let ops = [30_u8, 31, 32]
        .into_iter()
        .map(|velocity| json!({"kind": "velocity", "noteId": note, "velocity": velocity}))
        .collect();
    cycle("音符编辑", ops, false);
}

#[test]
fn clip_operations_undo_and_redo_across_three_commits() {
    let (dispatcher, _auth) = new_dispatcher();
    let project = dispatcher.domain().active_project().expect("工程").clone();
    let fixture = wiring_fixture(&project).expect("音符夹具");
    let track = fixture.track_id;
    let placement = project
        .tracks
        .get(&track)
        .expect("音轨")
        .clips
        .values()
        .find(|placement| placement.clip_id == fixture.clip_id)
        .expect("夹具片段必须有摆放");
    let placement_id = placement.id.to_canonical_string();
    let duration = placement.duration_ticks;
    let ops = vec![
        json!({"kind": "setClipPlacementMuted", "trackId": track.to_canonical_string(),
               "placementId": placement_id, "muted": true}),
        json!({"kind": "setClipPlacementOffset", "trackId": track.to_canonical_string(),
               "placementId": placement_id, "offsetSamples": 48}),
        json!({"kind": "setClipPlacementDuration", "trackId": track.to_canonical_string(),
               "placementId": placement_id, "durationTicks": duration + 96}),
    ];
    cycle("片段操作", ops, false);
}

#[test]
fn track_operations_undo_and_redo_across_three_commits() {
    let (dispatcher, _auth) = new_dispatcher();
    let project = dispatcher.domain().active_project().expect("工程").clone();
    let fixture = wiring_fixture(&project).expect("音符夹具");
    let track = fixture.track_id.to_canonical_string();
    let ops = vec![
        json!({"kind": "setTrackName", "trackId": track, "name": "T997 改名轨"}),
        json!({"kind": "setTrackMute", "trackId": track, "value": true}),
        json!({"kind": "setTrackColor", "trackId": track, "color": "#22AA88"}),
    ];
    cycle("轨道操作", ops, false);
}

#[test]
fn device_chain_operations_undo_and_redo_across_three_commits() {
    let (dispatcher, _auth) = new_dispatcher();
    let project = dispatcher.domain().active_project().expect("工程").clone();
    let track = project
        .tracks
        .values()
        .find(|candidate| !candidate.devices.is_empty())
        .expect("样本必须有带设备链的音轨");
    let track_id = track.id.to_canonical_string();
    let device = track
        .devices
        .first()
        .expect("设备")
        .id
        .to_canonical_string();
    let ops = vec![
        json!({"kind": "setDeviceBypassed", "trackId": track_id, "deviceId": device, "bypassed": true}),
        json!({"kind": "setDeviceName", "trackId": track_id, "deviceId": device, "name": "T997 Probe"}),
        json!({"kind": "setDeviceBypassed", "trackId": track_id, "deviceId": device, "bypassed": false}),
    ];
    cycle("设备链操作", ops, true);
}
