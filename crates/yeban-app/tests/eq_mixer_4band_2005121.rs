//! T-FIX-2005121（EQ-B）：混音台通道 EQ 的**四段可编辑 / 落盘 / 真实投影**判据。
//!
//! 判据不是“界面上有四个框”这种外观检查，而是同一条链上的三件事：
//!
//! 1. **入口真的装得上设备**：没有 EQ 设备时 `mixer-eq-enable` 提交 `Op::InsertDevice`，
//!    设备参数里出现契约的 10 个规范名（含 T-FIX-2005119 的 `eq_mid2_*`）。
//! 2. **四段都写进权威工程**：逐段调 `mixer-eq-band-apply`，每段写增益 / 频率 / Q，
//!    再读回 `Project`，确认不是只改界面草稿。
//! 3. **读数来自真实投影**：`ViewState` 的四段数组与设备参数逐字同值；序列化往返
//!    （落盘）后仍然同值。
//!
//! 另加两条“响亮”判据：缺 `eq_mid2_*` 的设备第 4 段必须 `connected=false`，且
//! `channel_eq_band_ops` 返回逐字错误；越界读数同样被拒，⛔ 不静默 clamp。

use std::rc::Rc;

use slint::{ComponentHandle, Model, ModelRc, SharedString};
use yeban_app::bridge::{
    BuiltinEffect, CHANNEL_EQ_BAND_PARAMS, ChannelEqView, ViewState, builtin_effect_device,
    channel_eq_band_ops, channel_eq_view,
};
#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use live::{LiveWiringOptions, build_live_ui_with};
use yeban_app::ui::{EqTrackData, MainWindow};
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::DeviceDefinition;
use yeban_model::{EntityId, samples::filled_project};
use yeban_ui_test_port::port::Permission;

const NOW_MS: u64 = 1_700_000_000_000;

fn track_index_for(view: &ViewState, name: &str) -> usize {
    view.track_names()
        .iter()
        .position(|candidate| candidate == name)
        .unwrap_or_else(|| panic!("样本工程里找不到轨道 {name}"))
}

fn device_param(track: &yeban_model::project::TrackV3, name: &str) -> f32 {
    track
        .devices
        .iter()
        .flat_map(|device| device.params.iter())
        .find(|param| param.name == name)
        .unwrap_or_else(|| panic!("设备参数表里找不到 {name}"))
        .value
}

fn strings(model: ModelRc<SharedString>) -> Vec<String> {
    (0..model.row_count())
        .filter_map(|row| model.row_data(row))
        .map(|text| text.to_string())
        .collect()
}

fn eq_row(window: &MainWindow, index: usize) -> EqTrackData {
    window
        .get_track_eq_rows()
        .row_data(index)
        .expect("EQ 投影行必须存在")
}

fn booleans(model: ModelRc<bool>) -> Vec<bool> {
    (0..model.row_count())
        .filter_map(|row| model.row_data(row))
        .collect()
}

/// 从内置 EQ 设备里删掉 `eq_mid2_*`，模拟“第 4 段未接入”的旧设备。
fn without_second_mid(mut device: DeviceDefinition) -> DeviceDefinition {
    device
        .params
        .retain(|param| !param.name.starts_with("eq_mid2_") && !param.name.starts_with("mid2_"));
    device
}

#[test]
fn four_bands_are_editable_persisted_and_projected_from_device_params() {
    let project = filled_project();
    let view = ViewState::from_project(&project).expect("样本工程必须能投影");
    let index = track_index_for(&view, "Lead");
    let track_id = view.track_ids()[index].parse::<EntityId>().expect("ULID");
    assert!(
        project.tracks[&track_id].devices.is_empty()
            || project.tracks[&track_id].devices.iter().all(|device| device
                .params
                .iter()
                .all(|param| !param.name.starts_with("eq_"))),
        "前提：Lead 轨装配前没有 EQ 设备"
    );

    let port = Rc::new(UndoPort::new(
        UndoSession::open("eq-mixer-2005121", "yeban-app", project.clone(), NOW_MS)
            .expect("打开会话"),
    ));
    let live = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            engine_quanta: 0,
            undo: Some(Rc::clone(&port)),
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面");
    let window: MainWindow = live.ui().clone_strong();

    assert!(
        !eq_row(&window, index).present,
        "前提：装配时 Lead 没有通道 EQ（入口必须如实显示未接入）"
    );

    // ① 入口装设备：不是本地草稿，是权威工程的 Op::InsertDevice。
    assert!(
        window.invoke_mixer_eq_enable(index as i32),
        "装 EQ 必须成功"
    );
    let project = port.try_project().expect("权威工程");
    let eq_device = project.tracks[&track_id]
        .devices
        .iter()
        .find(|device| {
            device
                .params
                .iter()
                .any(|param| param.name == "eq_low_gain")
        })
        .expect("装 EQ 后设备链里必须有 EQ 设备");
    for (gain, freq, q) in CHANNEL_EQ_BAND_PARAMS {
        assert!(
            eq_device.params.iter().any(|param| param.name == *gain),
            "缺 {gain}"
        );
        assert!(
            eq_device.params.iter().any(|param| param.name == *freq),
            "缺 {freq}"
        );
        if let Some(q_name) = q {
            assert!(
                eq_device.params.iter().any(|param| param.name == *q_name),
                "第 4 段必须接 T-FIX-2005119 的 {q_name}"
            );
        }
    }

    // ② 四段逐段写：值走 `.slint` 的文本回调 → host 解析 → Op::SetParam。
    let edits = [
        (0, "4.0", "120", None),
        (1, "-3.0", "800", Some("1.40")),
        (2, "2.0", "3500", Some("0.80")),
        (3, "-2.0", "6000", None),
    ];
    for (band, gain, freq, q) in edits {
        assert!(
            window.invoke_mixer_eq_band_apply(
                index as i32,
                band,
                SharedString::from(gain),
                SharedString::from(freq),
                SharedString::from(q.unwrap_or("")),
            ),
            "第 {} 段必须可编辑并提交",
            band + 1
        );
    }

    let project = port.try_project().expect("权威工程");
    let track = &project.tracks[&track_id];
    assert_eq!(device_param(track, "eq_low_gain"), 4.0);
    assert_eq!(device_param(track, "eq_low_freq"), 120.0);
    assert_eq!(device_param(track, "eq_mid_gain"), -3.0);
    assert_eq!(device_param(track, "eq_mid_freq"), 800.0);
    assert_eq!(device_param(track, "eq_mid_q"), 1.4);
    assert_eq!(device_param(track, "eq_mid2_gain"), 2.0);
    assert_eq!(device_param(track, "eq_mid2_freq"), 3500.0);
    assert_eq!(device_param(track, "eq_mid2_q"), 0.8);
    assert_eq!(device_param(track, "eq_high_gain"), -2.0);
    assert_eq!(device_param(track, "eq_high_freq"), 6000.0);

    // ③ 投影读数 = 权威参数（不是 `.slint` 自己留的草稿）。
    let row = eq_row(&window, index);
    assert!(row.present);
    let gains = strings(row.gains.clone());
    let freqs = strings(row.freqs.clone());
    let qs = strings(row.qs.clone());
    assert_eq!(gains[0], "4.0");
    assert_eq!(gains[1], "-3.0");
    assert_eq!(gains[2], "2.0");
    assert_eq!(gains[3], "-2.0");
    assert_eq!(freqs[0], "120");
    assert_eq!(freqs[1], "800");
    assert_eq!(freqs[2], "3500");
    assert_eq!(freqs[3], "6000");
    assert_eq!(qs[0], "");
    assert_eq!(qs[1], "1.40");
    assert_eq!(qs[2], "0.80");
    assert_eq!(qs[3], "");
    let connected = booleans(row.connected.clone());
    assert_eq!(connected.len(), 4);
    for (band, on) in connected.iter().enumerate() {
        assert!(on, "第 {} 段应显示已接入", band + 1);
    }

    // ④ 落盘：序列化往返后四段仍是同值（设备参数是唯一持久化载体）。
    let text = serde_json::to_string(&project).expect("工程可序列化");
    let round: yeban_model::YebanProjectV1 =
        serde_json::from_str(&text).expect("序列化往返必须可读回");
    let round_track = &round.tracks[&track_id];
    assert_eq!(device_param(round_track, "eq_low_gain"), 4.0);
    assert_eq!(device_param(round_track, "eq_mid_gain"), -3.0);
    assert_eq!(device_param(round_track, "eq_mid2_gain"), 2.0);
    assert_eq!(device_param(round_track, "eq_mid2_freq"), 3500.0);
    assert_eq!(device_param(round_track, "eq_mid2_q"), 0.8);
    assert_eq!(device_param(round_track, "eq_high_freq"), 6000.0);
}

#[test]
fn missing_second_mid_is_marked_not_connected_and_writes_are_refused_loudly() {
    let mut project = filled_project();
    let view = ViewState::from_project(&project).expect("投影");
    let index = track_index_for(&view, "Lead");
    let track_id = view.track_ids()[index].parse::<EntityId>().expect("ULID");
    project
        .tracks
        .get_mut(&track_id)
        .expect("Lead")
        .devices
        .push(builtin_effect_device(BuiltinEffect::Eq).expect("内置 EQ 设备必须存在"));

    let full: ChannelEqView = channel_eq_view(&project.tracks[&track_id]).expect("EQ 投影");
    assert!(
        full.bands[2].connected,
        "完整内置 EQ 的第 4 段应已接入（含 eq_mid2_*）"
    );

    let stripped_view = {
        let track = project.tracks.get_mut(&track_id).expect("Lead");
        track.devices.clear();
        track.devices.push(without_second_mid(
            builtin_effect_device(BuiltinEffect::Eq).expect("内置 EQ 设备必须存在"),
        ));
        channel_eq_view(&project.tracks[&track_id]).expect("重投影")
    };
    assert!(
        !stripped_view.bands[2].connected,
        "删掉 eq_mid2_* 后第 4 段必须如实显示未接入"
    );
    assert!(stripped_view.bands[0].connected);
    assert!(stripped_view.bands[1].connected);
    assert!(stripped_view.bands[3].connected);

    let error = channel_eq_band_ops(&project, track_id, 2, 2.0, 3500.0, Some(0.8))
        .expect_err("缺 eq_mid2_* 时第 4 段写入必须被拒");
    assert!(
        error.contains("eq_mid2_gain"),
        "拒绝理由必须逐字点出缺的参数名，实际：{error}"
    );

    let error = channel_eq_band_ops(&project, track_id, 0, 99.0, 120.0, None)
        .expect_err("越界增益必须被拒");
    assert!(
        error.contains("越界"),
        "越界必须响亮说明值域，实际：{error}"
    );
}
