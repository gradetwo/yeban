// @ui-declaration-guard: 本文件含声明面契约判据（设备卡绑定与 Play 分支接线的静态注册钉），行为判据在同文件活窗口测试中；声明判据以 declares_ 命名。
//! ISS-MX4ODDR1-B73574：实时播放/录音不执行 VST3，但界面**不得**把它呈现成可用设备。
//!
//! 本单选方案 ②（本阶段明确只支持离线）：三处可见标记必须齐全 ——
//! ① 首台乐器与全部效果器卡「仅离线渲染」；② 起播时浮动提示；
//! ③ 第二台乐器 / 未绑定 / 旁通的插件卡「不执行（…）」。
//! T-FIX-2005373 起离线执行效果器全链，第二台绑定效果器不再标“首台胜出”。
//!
//! 红（修前）：`ViewState` 没有 `device_live_notes`、`MainWindow` 没有
//! `device-live-notes`、`on_toggle_play` 不产生插件提示 —— 本判据三处全红。

use std::cell::RefCell;
use std::rc::Rc;

use slint::Model;

use yeban_app::bridge::{self, ViewState};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_model::{DeviceDefinition, DeviceKind, EntityId, PluginBinding, YebanProjectV1};

fn bound(kind: DeviceKind, name: &str, bypassed: bool) -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::new(),
        name: name.to_owned(),
        kind,
        bypassed,
        params: Vec::new(),
        latency_samples: 0,
        plugin: Some(PluginBinding {
            path: "stub:sine".to_owned(),
            class: Some("stub:sine".to_owned()),
            state: Vec::new(),
        }),
    }
}

fn project_with_plugin_chain() -> YebanProjectV1 {
    let mut project = yeban_model::samples::filled_project();
    let track_id = bridge::display_track(&project, None)
        .expect("样例工程必须有展示轨")
        .id;
    let track = project.tracks.get_mut(&track_id).expect("展示轨");
    track
        .devices
        .push(bound(DeviceKind::ExternalInstrument, "VST3 乐器 A", false));
    track.devices.push(bound(
        DeviceKind::ExternalInstrument,
        "VST3 乐器 B（不执行）",
        false,
    ));
    track
        .devices
        .push(bound(DeviceKind::ExternalEffect, "VST3 效果器 A", false));
    track
        .devices
        .push(bound(DeviceKind::ExternalEffect, "VST3 效果器 B", false));
    track
        .devices
        .push(bound(DeviceKind::ExternalEffect, "VST3 旁通效果器", true));
    project
}

/// ① + ③：投影逐台给出可见口径，且乐器首台／效果器全链判定与离线装配同源。
#[test]
fn device_projection_marks_first_instrument_and_all_effects_offline() {
    let project = project_with_plugin_chain();
    let view = ViewState::from_project(&project).expect("投影");
    let notes = view.device_live_notes();
    assert_eq!(
        notes.len(),
        view.device_names().len(),
        "两个数组必须同索引集"
    );
    let tail = &notes[notes.len() - 5..];
    assert_eq!(
        tail,
        [
            "仅离线渲染",
            "不执行（首台胜出）",
            "仅离线渲染",
            "仅离线渲染",
            "不执行（已旁通）",
        ],
        "首台外置乐器与全部效果器只离线执行；第二台乐器与旁通必须标不执行"
    );
    // 内建设备不背“不执行”的锅。
    for (name, note) in view.device_names().iter().zip(&notes) {
        if !name.starts_with("VST3") {
            assert_eq!(note, "", "内建设备 {name} 不应被标成离线/不执行");
        }
    }
}

/// 三处可见标记中的两处（设备卡属性 + Slint 徽标）＋ 起播提示函数，在同一个活窗口上验证。
///
/// ① Tier-1 无头平台（与 `file_picker_dialogs` 同款）：设备卡数组被 `apply_view` 写；
/// ② 提示函数把“实时播放不执行”推到可见浮动条。`on_toggle_play` 的 Play 分支调用它的
///    接线由同文件的 `declares_live_plugin_marks_are_wired_in_source` 钉住
///    （无头引擎没有音频设备，不能靠真起播断言）。
#[test]
fn live_window_marks_plugins_and_warns_at_playback() {
    let _tier1 =
        yeban_ui_test_port::render::Tier1Window::install(yeban_ui_test_port::Size::new(1440, 900))
            .expect("Tier-1 无头平台");

    let project = project_with_plugin_chain();
    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window(&view, &scene).expect("主窗口");
    host::apply_language(&ui, yeban_app::cli::Language::ZhCn);
    host::apply_view(&ui, &view, 1440.0, 0.0);

    // ① 设备卡：首台乐器与全部效果器仅离线渲染；第二台乐器 / 旁通不执行。Slint 徽标读同一数组。
    let notes = ui.get_device_live_notes();
    assert!(
        notes.iter().any(|note| note == "仅离线渲染"),
        "首台乐器与全部效果器卡必须标仅离线渲染"
    );
    assert!(
        notes.iter().any(|note| note.starts_with("不执行")),
        "第二台乐器 / 旁通卡必须标不执行"
    );

    // ② 起播提示：提示函数当场说明实时不执行、离线才生效。
    let project_rc = Rc::new(RefCell::new(project));
    host::announce_offline_only_plugins(&ui, Some(&project_rc));
    assert!(ui.get_show_floating_toast(), "起播必须弹可见提示");
    assert!(!ui.get_toast_is_error(), "这是使用说明，不是错误");
    let toast = ui.get_toast_message().to_string();
    assert!(
        toast.contains("实时播放不执行") && toast.contains("离线导出"),
        "提示必须当场说明实时不执行、离线才生效，实得：{toast}"
    );
}

/// 声明面：设备卡画投影口径、Play 分支调起播提示，这两处接线是静态注册
/// （无头引擎没有音频设备，起播分支不能靠真起播断言；见上）。本判据只钉
/// 源码接线，不冒充行为证据；行为面由上面的活窗口测试覆盖。
#[test]
fn declares_live_plugin_marks_are_wired_in_source() {
    // 设备卡必须把投影里的执行口径画出来（活控件树里的设备卡住在
    // lower_dock；ConsoleTabs 是 `if false` 的死组件）。
    let slint = include_str!("../ui/lower_dock.slint");
    assert!(
        slint.contains("root.device-live-notes[idx]"),
        "设备卡必须把投影里的执行口径画出来"
    );

    // 接线守卫：只有 Play 分支真的调它，用户才会在按播放那一刻看到。
    let host_rs = include_str!("../src/host.rs");
    assert!(
        host_rs.contains("announce_offline_only_plugins(&ui, live_plugin_project.as_ref())"),
        "on_toggle_play 的 Play 分支必须调用起播提示"
    );
}
