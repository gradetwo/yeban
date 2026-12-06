//! T-FIX-2005458 / T-FIX-2005993：预制保存作用域与名称输入鼠标聚焦的行为判据。
//!
//! 1. 纯函数判据：`preset_scope_for_track` 对无采样器 / 纯采样器 / 带效果器链三条路径给出正确作用域；
//! 2. 活窗口保存行为：`wire_preset_library` 的 `preset_save` 对带效果器链的轨写入 `Track` 作用域并保留 `devices`；
//! 3. 活窗口鼠标聚焦行为：打开预制库后鼠标点击 `preset-save-name-input` 所在区域，键盘键入的字符落入 `preset-save-name`。

use std::path::Path;
use std::rc::Rc;
use std::sync::Mutex;

use slint::LogicalPosition;
use slint::platform::PointerEventButton;
use yeban_app::bridge::ViewState;
use yeban_app::host::{self, preset_scope_for_track};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::EntityId;
use yeban_model::preset::{Preset, PresetScope, user_preset_library_dir};
use yeban_model::project::{DeviceDefinition, DeviceKind, SamplerBinding, TrackV3};
use yeban_model::samples::filled_project;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::{Permission, UiTestPort as _};
use yeban_ui_test_port::render::LivePort;

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct PresetEnvGuard {
    prev_home: Option<std::ffi::OsString>,
    prev_xdg: Option<std::ffi::OsString>,
    prev_appdata: Option<std::ffi::OsString>,
}

impl PresetEnvGuard {
    fn set(root: &Path) -> Self {
        let prev_home = std::env::var_os("HOME");
        let prev_xdg = std::env::var_os("XDG_DATA_HOME");
        let prev_appdata = std::env::var_os("APPDATA");
        // SAFETY: caller holds ENV_LOCK; no other thread in this test binary mutates env vars.
        unsafe {
            std::env::set_var("HOME", root);
            std::env::set_var("XDG_DATA_HOME", root.join("xdg"));
            std::env::set_var("APPDATA", root.join("appdata"));
        }
        Self {
            prev_home,
            prev_xdg,
            prev_appdata,
        }
    }
}

impl Drop for PresetEnvGuard {
    fn drop(&mut self) {
        // SAFETY: dropped before ENV_LOCK is released.
        unsafe {
            match &self.prev_home {
                Some(v) => std::env::set_var("HOME", v),
                None => std::env::remove_var("HOME"),
            }
            match &self.prev_xdg {
                Some(v) => std::env::set_var("XDG_DATA_HOME", v),
                None => std::env::remove_var("XDG_DATA_HOME"),
            }
            match &self.prev_appdata {
                Some(v) => std::env::set_var("APPDATA", v),
                None => std::env::remove_var("APPDATA"),
            }
        }
    }
}

#[test]
fn no_sampler_means_track_scope() {
    assert_eq!(
        preset_scope_for_track(&TrackV3::default()),
        PresetScope::Track
    );
}

#[test]
fn portable_sampler_without_devices_keeps_instrument_scope() {
    let track = TrackV3 {
        sampler: Some(SamplerBinding {
            path: "factory/piano.sfz".to_owned(),
            note_octave_override: None,
        }),
        ..TrackV3::default()
    };
    assert_eq!(preset_scope_for_track(&track), PresetScope::Instrument);
}

#[test]
fn sampler_with_devices_uses_track_scope() {
    let track = TrackV3 {
        sampler: Some(SamplerBinding {
            path: "factory/piano.sfz".to_owned(),
            note_octave_override: None,
        }),
        devices: vec![DeviceDefinition {
            id: EntityId::new(),
            name: "Bright EQ".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: Vec::new(),
            latency_samples: 0,
            plugin: None,
        }],
        ..TrackV3::default()
    };
    assert_eq!(preset_scope_for_track(&track), PresetScope::Track);
}

#[test]
fn preset_save_persists_track_scope_with_devices_in_user_library() {
    let _lock = ENV_LOCK.lock().expect("env 锁");
    let root = std::env::temp_dir().join(format!("yeban-preset-scope-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("创建临时主目录");
    let _env = PresetEnvGuard::set(&root);

    let mut project = filled_project();
    let first_track_id = *project.tracks.keys().next().expect("样例工程至少有一条轨");
    let track = project.tracks.get_mut(&first_track_id).expect("首轨存在");
    track.sampler = Some(SamplerBinding {
        path: "factory/piano.sfz".to_owned(),
        note_octave_override: None,
    });
    track.devices.push(DeviceDefinition {
        id: EntityId::new(),
        name: "Test Chain EQ".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: Vec::new(),
        latency_samples: 0,
        plugin: None,
    });

    let view = ViewState::from_project(&project).expect("工程投影");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1280, 720), Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 1)
    })
    .expect("Tier-1 窗口");
    let undo = Rc::new(UndoPort::new(
        UndoSession::open(
            "<preset-scope-save>",
            "yeban-app",
            project,
            1_700_000_000_000,
        )
        .expect("打开会话"),
    ));

    host::wire_preset_library(port.ui(), Some(Rc::clone(&undo)));
    port.ui().set_selected_track_index(0);
    // 即使调用侧传入 "instrument"，宿主仍必须按轨的实际内容（含 devices）落成 Track 作用域。
    port.ui()
        .invoke_preset_save("Fx Track Snapshot".into(), "instrument".into());

    let preset_dir = user_preset_library_dir().expect("用户预制库路径可解析");
    let saved_files: Vec<_> = std::fs::read_dir(&preset_dir)
        .expect("用户预制库目录必须存在")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|s| s.to_str()) == Some("json"))
        .collect();
    assert_eq!(
        saved_files.len(),
        1,
        "另存后用户预制库必须恰好写入 1 个 JSON 文件，实得 {:?}",
        saved_files
    );

    let raw = std::fs::read_to_string(&saved_files[0]).expect("读取已保存的预制 JSON");
    let saved: Preset = serde_json::from_str(&raw).expect("预制 JSON 必须可反序列化");
    assert_eq!(saved.name, "Fx Track Snapshot");
    assert_eq!(
        saved.scope,
        PresetScope::Track,
        "含效果器链的轨保存后必须落 Track 作用域，不得硬编码 Instrument"
    );
    assert!(
        !saved.devices.is_empty(),
        "Track 作用域预制必须保留轨上的效果器链"
    );
    assert!(
        port.ui().get_preset_save_name().is_empty(),
        "保存成功后名称栏应清空"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn preset_name_field_takes_mouse_focus_and_accepts_typing() {
    let project = filled_project();
    let view = ViewState::from_project(&project).expect("工程投影");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1280, 720), Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 1)
    })
    .expect("Tier-1 窗口");

    port.ui().set_preset_library_open(true);
    port.ui().set_preset_save_name("".into());
    port.window().capture().expect("打开预制库后渲染一帧");
    port.refresh_tree(None).expect("抓取预制库控件树");

    let input_bounds = port
        .tree()
        .find_by_id("preset-save-name-input")
        .and_then(|node| node.bounds)
        .expect("预制库打开后必须能在活树里找到 preset-save-name-input");
    let center = LogicalPosition::new(
        input_bounds.x as f32 + input_bounds.width as f32 * 0.5,
        input_bounds.y as f32 + input_bounds.height as f32 * 0.5,
    );

    port.window().pointer_move(center);
    port.window().pointer_down(center, PointerEventButton::Left);
    port.window().pointer_up(center, PointerEventButton::Left);
    for ch in ['A', 'B', 'C'] {
        port.window().type_char(ch);
    }

    assert_eq!(
        port.ui().get_preset_save_name().as_str(),
        "ABC",
        "鼠标点击名称栏后必须拿到输入焦点并接收键盘输入"
    );
}
