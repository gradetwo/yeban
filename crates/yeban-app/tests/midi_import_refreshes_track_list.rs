//! T-FIX-2005120：MIDI 导入后轨道列表必须**当即**刷新。
//!
//! ## 本文件要证的一句话
//!
//! 格式 1 双轨 SMF（第 2 轨 FF 03 命名 "Second Track"，`split_tracks` 缺省 `true`）
//! 导入成功后，**模型里有新轨的同时，界面轨道列表（`tracks`）当即就有新轨** ——
//! 不必保存重开。
//!
//! ## 红控
//!
//! 修前：回执 `outcome=ok`、模型里有 "Second Track"，但 `ui.get_tracks()` 里没有
//! （`on_import_midi` 成功后从不调 `refresh_undo_window`／`apply_view`，
//! 与 `import_audio_path` 和其它所有改工程回调不同）；修后三项全绿。
//!
//! ## 平台约束
//!
//! `slint::platform::set_platform` 是**线程局部**的，`Tier1Window::install` 每线程
//! 只能成功一次 ⇒ 本二进制只有一个 GUI `#[test]`（与
//! `tests/import_midi_picker.rs` 同款）。

use std::path::{Path, PathBuf};
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::file_picker::NoPicker;
use yeban_app::host;
use yeban_app::host::ModulePaths;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::YebanProjectV1;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

const NOW_MS: u64 = 1_700_000_000_000;

/// 分轨新建轨的期望名（第 2 轨 FF 03 轨名，ADR-0013 回退链首选）。
const NEW_TRACK_NAME: &str = "Second Track";

/// 测试产物落在这个临时目录里（`Drop` 时清理，**绝不污染仓库**）。
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-2005120-{}-{}-{}",
            std::process::id(),
            tag,
            yeban_model::ids::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 格式 1 双轨 SMF：轨 0 一颗 C4；轨 1 命名 "Second Track" + 一颗 E4。
///
/// 手写字节而不是借用导出器：本判据要独立于“导出”那条路。
fn two_track_smf() -> Vec<u8> {
    let mut bytes: Vec<u8> = Vec::new();
    bytes.extend_from_slice(b"MThd");
    bytes.extend_from_slice(&6u32.to_be_bytes());
    bytes.extend_from_slice(&1u16.to_be_bytes()); // 格式 1
    bytes.extend_from_slice(&2u16.to_be_bytes()); // 2 条轨
    bytes.extend_from_slice(&960u16.to_be_bytes()); // 960 PPQ
    // 轨 0：tempo + 一颗 C4。
    let mut track0: Vec<u8> = Vec::new();
    track0.extend_from_slice(&[0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20]);
    track0.extend_from_slice(&[0x00, 0x90, 0x3C, 0x64]);
    track0.extend_from_slice(&[0x87, 0x40, 0x80, 0x3C, 0x40]);
    track0.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
    bytes.extend_from_slice(b"MTrk");
    bytes.extend_from_slice(&u32::try_from(track0.len()).unwrap().to_be_bytes());
    bytes.extend_from_slice(&track0);
    // 轨 1：FF 03 轨名 + 一颗 E4。
    let mut track1: Vec<u8> = Vec::new();
    let name = NEW_TRACK_NAME.as_bytes();
    track1.extend_from_slice(&[0x00, 0xFF, 0x03, u8::try_from(name.len()).unwrap()]);
    track1.extend_from_slice(name);
    track1.extend_from_slice(&[0x00, 0x90, 0x40, 0x64]);
    track1.extend_from_slice(&[0x87, 0x40, 0x80, 0x40, 0x40]);
    track1.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
    bytes.extend_from_slice(b"MTrk");
    bytes.extend_from_slice(&u32::try_from(track1.len()).unwrap().to_be_bytes());
    bytes.extend_from_slice(&track1);
    bytes
}

fn write_fixture(dir: &Path, name: &str) -> PathBuf {
    let bytes = two_track_smf();
    let path = dir.join(name);
    std::fs::write(&path, &bytes).expect("写 SMF 夹具");
    path
}

/// 起一个活窗口 + 只接模块入口（`invoke_import_midi` 直接触发 `on_import_midi`
/// 回调，与 `tests/import_midi_picker.rs` 同款）。
fn build_window(
    project: &YebanProjectV1,
    port: Rc<UndoPort>,
    paths: ModulePaths,
) -> LivePort<yeban_app::ui::MainWindow> {
    let view = ViewState::from_project(project).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let live = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口");
    host::wire_module_actions_with(live.ui(), Some(Rc::clone(&port)), paths, Rc::new(NoPicker));
    live
}

fn open_port(project: &YebanProjectV1, tag: &str) -> Rc<UndoPort> {
    Rc::new(UndoPort::new(
        UndoSession::open(tag, "yeban-app", project.clone(), NOW_MS).expect("撤销会话必须能打开"),
    ))
}

/// 当前界面片段泳道里的片段身份数量（`clip-ulids`，由 `apply_view` 一次写入）。
fn clip_count(window: &yeban_app::ui::MainWindow) -> usize {
    use slint::Model as _;
    window.get_clip_ulids().row_count()
}

/// 当前界面轨道列表里的轨名（按 `tracks` 模型顺序）。
fn track_names(window: &yeban_app::ui::MainWindow) -> Vec<String> {
    use slint::Model as _;
    let model = window.get_tracks();
    (0..model.row_count())
        .filter_map(|index| model.row_data(index).map(|row| row.name.to_string()))
        .collect()
}

#[test]
fn midi_import_shows_the_new_track_in_the_track_list_immediately() {
    let scratch = Scratch::new("two-track");
    let fixture = write_fixture(&scratch.dir, "two-track.mid");

    let project: YebanProjectV1 = yeban_model::samples::filled_project();
    let port = open_port(&project, "<判据:2005120 导入即刷新>");
    let paths = ModulePaths {
        import_midi: fixture,
        ..ModulePaths::default()
    };
    let live = build_window(&project, Rc::clone(&port), paths);
    let window = live.ui();

    let names_before = track_names(window);
    assert!(
        !names_before.iter().any(|name| name == NEW_TRACK_NAME),
        "导入前列表里不该有新轨: {names_before:?}"
    );
    let clips_before = clip_count(window);

    window.invoke_import_midi();

    // ① 导入本身成功（回执）。
    let receipt = window.get_module_status().to_string();
    assert!(
        window.get_module_status_succeeded(),
        "GUI 导入必须成功: {receipt}"
    );
    assert!(receipt.contains("outcome=ok"), "回执必须是 ok: {receipt}");

    // ② 模型里有新轨（证“模型正确”——这半边修前也对）。
    let project_after = port.try_project().expect("导入后工程必须还在");
    assert!(
        project_after
            .tracks
            .values()
            .any(|track| track.name == NEW_TRACK_NAME),
        "模型里必须有新轨 {NEW_TRACK_NAME}"
    );

    // ③ 界面轨道列表当即有新轨（本单的断言 —— 修前红：须保存重开才出现）。
    let names_after = track_names(window);
    assert!(
        names_after.iter().any(|name| name == NEW_TRACK_NAME),
        "导入后轨道列表必须当即出现新轨 {NEW_TRACK_NAME}，实测: {names_after:?}"
    );

    // ④ 片段泳道也当即刷新（本单补的 D-185-02：只刷轨道列表、不刷 `clip-ulids`
    //    时，用户仍要保存重开才看得见导入的片段）。`apply_view` 是唯一写者，
    //    `on_import_midi` 成功后必须经 `refresh_undo_window` 走到它。
    let clips_after = clip_count(window);
    assert!(
        clips_after > clips_before,
        "导入后片段泳道必须当即多出片段: before={clips_before}, after={clips_after}"
    );
}
