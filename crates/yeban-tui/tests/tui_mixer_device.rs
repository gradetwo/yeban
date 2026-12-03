//! T-FIX-1472：TUI 混音与器件对齐——混音复位、宏写、设备链旁通、预制管理的判据。
//!
//! | 判据 | 钉住的事实 |
//! | :--- | :--- |
//! | `mixer_reset_volume_returns_to_neutral_and_is_undoable` | `:mix reset volume` 把选中轨音量一次提交回 0.0 dB，可撤销 |
//! | `mixer_reset_pan_returns_to_neutral` | `:mix reset pan` 把声相一次提交回 0.0，可撤销 |
//! | `mixer_reset_is_a_noop_when_already_neutral` | 已是 0.0 时复位不提交（撤销一次回到复位前的值，证明第二次复位没留记录） |
//! | `mixer_reset_usage_is_loud` | `:mix` 形态错误 ⇒ 报用法，工程不动 |
//! | `macro_set_writes_position_through_the_shared_op` | `:macro <号> <值>` 走 `Op::SetMacro` 写位置，可撤销 |
//! | `macro_set_out_of_range_is_refused_loudly` | 宏号越界 / 值越界 ⇒ 响亮拒绝，工程不动 |
//! | `inspector_projects_macros_and_device_chain` | 检查器宏行与设备链行与工程同一份读数；旁通后链行标出 |
//! | `rack_bypass_toggles_the_named_slot_and_is_undoable` | `:rack bypass <槽>` 翻转该格旁通，走 `Op::SetDeviceBypassed`，可撤销 |
//! | `rack_bypass_out_of_range_is_refused_loudly` | 槽号越界 ⇒ 响亮拒绝，工程不动；`:rack` 列出整条链 |
//! | `preset_list_shows_factory_presets` | `:preset list` 列出工厂预制（含 Piano Warm Room） |
//! | `preset_apply_lands_the_preset_binding_and_is_undoable` | `:preset apply` 记下预制绑定，可撤销 |
//! | `preset_save_writes_a_user_preset_file` | `:preset save` 写用户库文件（用后删掉，不留垃圾） |
//! | `preset_bypass_toggles_the_applied_preset` | `:preset bypass on\|off` 翻转已应用预制的旁通位 |
//! | `preset_apply_unknown_id_is_refused_loudly` | 未知预制 id ⇒ 响亮拒绝，不记绑定 |

use std::path::PathBuf;

use yeban_app::input::MixerParam;
use yeban_model::ids::EntityId;
use yeban_model::project::{
    ClipContent, DeviceDefinition, DeviceKind, MacroParameter, ParameterValue,
};
use yeban_tui::app::App;

/// 夹具：演示工程 + 一条带两个参数的设备 + 一个宏（照 `tui_p8::fixture` 的配方）。
fn fixture() -> (App, EntityId) {
    let mut project = yeban_model::samples::demo_project();
    // 演示工程的音频片段引用没有对应资产字节 ⇒ 保存会被资产门拒绝；本套件不测
    // 保存，先摘掉音频片段与它的摆放，避免无关的资产门把套件染红。
    let audio_ids: Vec<EntityId> = project
        .clip_pool
        .iter()
        .filter(|(_, clip)| matches!(clip.content, ClipContent::Audio { .. }))
        .map(|(id, _)| *id)
        .collect();
    for id in &audio_ids {
        project.clip_pool.remove(id);
    }
    for track in project.tracks.values_mut() {
        track
            .clips
            .retain(|_, placement| !audio_ids.contains(&placement.clip_id));
    }
    // ⛔ 不取 `tracks.keys().next()`：`BTreeMap` 身份序的首条是 Master 轨（音量
    // 0.0、不能应用 instrument 类预制）。按名取首条 MIDI 轨「鼓」（音量 -3.2 dB）。
    let track_id = project
        .tracks
        .values()
        .find(|track| track.name == "鼓")
        .map(|track| track.id)
        .expect("演示工程有「鼓」轨");
    {
        let track = project.tracks.get_mut(&track_id).expect("轨存在");
        track.devices.push(DeviceDefinition {
            id: EntityId::new(),
            name: "Pro-Q 4".to_owned(),
            kind: DeviceKind::default(),
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "Cutoff".to_owned(),
                    value: 0.5,
                    unit: Some("Hz".to_owned()),
                },
                ParameterValue {
                    name: "Resonance".to_owned(),
                    value: 0.2,
                    unit: None,
                },
            ],
            latency_samples: 0,
            plugin: None,
        });
        track.macros.push(MacroParameter {
            name: "亮度".to_owned(),
            value: 0.4,
            mappings: Vec::new(),
        });
    }
    project.validate().expect("夹具工程必须自己就是合法的");

    let mut app = App::with_project(project).expect("装配 TUI 会话");
    let index = app
        .track_ids
        .iter()
        .position(|id| *id == track_id)
        .expect("夹具轨必须在轨道条里");
    app.selected = index;
    assert_eq!(app.selected_track_id(), Some(track_id));
    (app, track_id)
}

fn track_volume(app: &App, track_id: EntityId) -> f32 {
    app.project.tracks[&track_id].volume_db
}

fn track_pan(app: &App, track_id: EntityId) -> f32 {
    app.project.tracks[&track_id].pan
}

fn last_log(app: &App) -> String {
    app.log.last().cloned().unwrap_or_default()
}

#[test]
fn mixer_reset_volume_returns_to_neutral_and_is_undoable() {
    let (mut app, track_id) = fixture();
    // 演示工程首轨音量 -3.2 dB（`scene::FADER_DB_LABELS` 同源），不是中性值。
    assert_eq!(track_volume(&app, track_id), -3.2);
    app.execute_command("mix reset volume");
    assert_eq!(track_volume(&app, track_id), 0.0, "复位必须回到 0.0 dB");
    assert!(
        last_log(&app).contains("已复位到中性"),
        "复位应有可见回执：{}",
        last_log(&app)
    );
    app.undo(1);
    assert_eq!(
        track_volume(&app, track_id),
        -3.2,
        "复位必须是一次可撤销提交"
    );
}

#[test]
fn mixer_reset_pan_returns_to_neutral() {
    let (mut app, track_id) = fixture();
    app.nudge_mixer(MixerParam::Pan, 1);
    assert_eq!(track_pan(&app, track_id), 0.1);
    app.execute_command("mix reset pan");
    assert_eq!(track_pan(&app, track_id), 0.0, "复位必须回到 0.0");
    app.undo(1);
    assert_eq!(track_pan(&app, track_id), 0.1, "复位必须是一次可撤销提交");
}

#[test]
fn mixer_reset_is_a_noop_when_already_neutral() {
    let (mut app, track_id) = fixture();
    app.execute_command("mix reset volume");
    assert_eq!(track_volume(&app, track_id), 0.0);
    // 第二次复位：已是中性值 ⇒ 不提交。证明法：撤销一次必须回到 -3.2（即第二
    // 次复位没留任何提交记录；若它留了记录，撤销只会回到 0.0）。
    app.execute_command("mix reset volume");
    assert!(
        last_log(&app).contains("已是中性值"),
        "已是中性值应明说：{}",
        last_log(&app)
    );
    app.undo(1);
    assert_eq!(
        track_volume(&app, track_id),
        -3.2,
        "第二次复位不得留下提交记录"
    );
}

#[test]
fn mixer_reset_usage_is_loud() {
    let (mut app, track_id) = fixture();
    app.execute_command("mix reset loudness");
    assert!(
        last_log(&app).contains("用法：:mix reset volume|pan"),
        "形态错误应报用法：{}",
        last_log(&app)
    );
    assert_eq!(track_volume(&app, track_id), -3.2, "报错时工程不动");
    assert!(!app.dirty, "报错不得置脏");
}

#[test]
fn macro_set_writes_position_through_the_shared_op() {
    let (mut app, track_id) = fixture();
    app.execute_command("macro 0 0.9");
    assert_eq!(
        app.project.tracks[&track_id].macros[0].value, 0.9,
        "宏位置必须写到 0.9"
    );
    assert!(
        last_log(&app).contains("0.40 → 0.90"),
        "写宏应有旧→新回执：{}",
        last_log(&app)
    );
    app.undo(1);
    assert_eq!(
        app.project.tracks[&track_id].macros[0].value, 0.4,
        "写宏必须是一次可撤销提交"
    );
}

#[test]
fn macro_set_out_of_range_is_refused_loudly() {
    let (mut app, track_id) = fixture();
    app.execute_command("macro 0 1.5");
    assert!(
        last_log(&app).contains("越界"),
        "值越界应响亮拒绝：{}",
        last_log(&app)
    );
    assert_eq!(
        app.project.tracks[&track_id].macros[0].value, 0.4,
        "拒绝时工程不动"
    );
    app.execute_command("macro 7 0.5");
    assert!(
        last_log(&app).contains("越界"),
        "宏号越界应响亮拒绝：{}",
        last_log(&app)
    );
    assert!(!app.dirty, "拒绝不得置脏");
}

#[test]
fn inspector_projects_macros_and_device_chain() {
    let (mut app, track_id) = fixture();
    let macros = app.macro_summary().expect("夹具有一个宏");
    assert!(
        macros.contains("1 亮度:0.40"),
        "宏行应含宏名与位置：{macros}"
    );
    let chain = app.device_chain_summary().expect("夹具有设备");
    // 演示工程「鼓」轨自带一件内置乐器（Yeban PolySynth），夹具的 Pro-Q 4 是第 2 格。
    assert!(
        chain.contains("2. Pro-Q 4"),
        "链行应含槽号与设备名：{chain}"
    );
    assert!(!chain.contains("旁通"), "未旁通时链行不得标旁通");
    app.execute_command("rack bypass 2");
    assert!(app.project.tracks[&track_id].devices[1].bypassed);
    let chain = app.device_chain_summary().expect("链仍在");
    assert!(
        chain.contains("2. Pro-Q 4（旁通）"),
        "旁通后链行必须标出：{chain}"
    );
}

#[test]
fn rack_bypass_toggles_the_named_slot_and_is_undoable() {
    let (mut app, track_id) = fixture();
    // 第 2 格是夹具加的 Pro-Q 4（第 1 格是演示工程自带的 Yeban PolySynth）。
    app.execute_command("rack bypass 2");
    assert!(
        app.project.tracks[&track_id].devices[1].bypassed,
        "旁通必须翻转"
    );
    app.undo(1);
    assert!(
        !app.project.tracks[&track_id].devices[1].bypassed,
        "旁通必须是一次可撤销提交"
    );
    app.execute_command("rack bypass 2");
    assert!(app.project.tracks[&track_id].devices[1].bypassed);
}

#[test]
fn rack_bypass_out_of_range_is_refused_loudly() {
    let (mut app, track_id) = fixture();
    app.execute_command("rack bypass 9");
    assert!(
        last_log(&app).contains("越界"),
        "槽号越界应响亮拒绝：{}",
        last_log(&app)
    );
    assert!(
        !app.project.tracks[&track_id].devices[0].bypassed,
        "拒绝时工程不动"
    );
    assert!(!app.dirty, "拒绝不得置脏");
    app.execute_command("rack");
    assert!(
        last_log(&app).contains("2. Pro-Q 4"),
        "`:rack` 应列出整条链：{}",
        last_log(&app)
    );
}

#[test]
fn preset_list_shows_factory_presets() {
    let (mut app, _) = fixture();
    app.execute_command("preset list");
    let joined = app.log.join("\n");
    assert!(
        joined.contains("sys:salamander-grand:piano-warm-room"),
        "列表应含工厂预制 id：{joined}"
    );
    assert!(
        joined.contains("Piano Warm Room"),
        "列表应含工厂预制名：{joined}"
    );
}

#[test]
fn preset_apply_lands_the_preset_binding_and_is_undoable() {
    let (mut app, track_id) = fixture();
    app.execute_command("preset apply sys:salamander-grand:piano-warm-room");
    assert!(
        last_log(&app).contains("已应用「Piano Warm Room」"),
        "应用应有可见回执：{}",
        last_log(&app)
    );
    let preset_id = app.project.tracks[&track_id]
        .preset
        .as_ref()
        .and_then(|state| state.preset_id.clone());
    assert_eq!(
        preset_id.as_deref(),
        Some("sys:salamander-grand:piano-warm-room"),
        "应用必须记下预制绑定"
    );
    app.undo(1);
    let preset_id = app.project.tracks[&track_id]
        .preset
        .as_ref()
        .and_then(|state| state.preset_id.clone());
    assert_eq!(preset_id, None, "应用必须是一次可撤销提交");
}

#[test]
fn preset_save_writes_a_user_preset_file() {
    let (mut app, _) = fixture();
    let name = format!("tui-criterion-{}", std::process::id());
    app.execute_command(&format!("preset save {name}"));
    let line = last_log(&app);
    assert!(line.contains("已另存预制"), "另存应有可见回执：{line}");
    let path = line
        .split_once('到')
        .map(|(_, path)| path.trim().to_owned())
        .expect("回执应含写盘路径");
    let path = PathBuf::from(path);
    assert!(path.is_file(), "用户库文件必须真的写盘：{}", path.display());
    // 用后删掉，不给用户的预制库留垃圾。
    std::fs::remove_file(&path).expect("删掉刚写的判据文件");
    assert!(!path.exists(), "判据文件必须删干净");
}

#[test]
fn preset_bypass_toggles_the_applied_preset() {
    let (mut app, track_id) = fixture();
    app.execute_command("preset apply sys:salamander-grand:piano-warm-room");
    assert_eq!(
        app.project.tracks[&track_id]
            .preset
            .as_ref()
            .map(|state| state.bypassed),
        Some(false),
        "应用后旁通位应为 false"
    );
    app.execute_command("preset bypass on");
    assert!(
        last_log(&app).contains("已旁通"),
        "旁通应有可见回执：{}",
        last_log(&app)
    );
    assert_eq!(
        app.project.tracks[&track_id]
            .preset
            .as_ref()
            .map(|state| state.bypassed),
        Some(true),
        "旁通必须翻转旁通位"
    );
    app.execute_command("preset bypass off");
    assert_eq!(
        app.project.tracks[&track_id]
            .preset
            .as_ref()
            .map(|state| state.bypassed),
        Some(false),
        "取消旁通必须恢复旁通位"
    );
}

#[test]
fn preset_apply_unknown_id_is_refused_loudly() {
    let (mut app, track_id) = fixture();
    app.execute_command("preset apply no-such-preset");
    assert!(
        !last_log(&app).contains("已应用"),
        "未知预制不得假装应用成功：{}",
        last_log(&app)
    );
    let preset_id = app.project.tracks[&track_id]
        .preset
        .as_ref()
        .and_then(|state| state.preset_id.clone());
    assert_eq!(preset_id, None, "拒绝时不得记绑定");
    assert!(!app.dirty, "拒绝不得置脏");
}
