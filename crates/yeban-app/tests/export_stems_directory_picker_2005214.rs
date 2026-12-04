//! T-FIX-2005214：分轨导出先选目标文件夹。
//!
//! 修前：`host.rs` 的 `export-stems` 臂直接用固定目录 `stems_output_dir()`
//! （Windows `%USERPROFILE%\Documents\Yeban\stems`，其余平台 `TEMP/yeban-stems`），
//! 用户很难取回作品；回执只有 `skipped=N`，不点名主总线。
//!
//! 修法：臂里先问一次 `FilePicker::choose_folder`（标题点名主总线已排除，
//! 起始目录为旧固定目录）；用户取消 ⇒ 静默返回、不写盘；无对话框的装配
//! （`NoPicker`）⇒ 沿用固定目录。成功回执加 `skipped_master=N` 字段，
//! 人话行缀“（主总线已排除）”；回执行出现“打开输出目录”按钮。
//!
//! ## 判据（与任务验收一一对应）
//!
//! - 臂 A（目录选择）：假选择器回一个目录 ⇒ 选择器被问恰一次、标题含
//!   “主总线已排除”、起始目录是旧固定目录；manifest 与 WAV 落在**选定**
//!   目录、固定目录干净；manifest 里有 `reason: "masterBusTrack"` 的跳过
//!   条目；“打开输出目录”按钮可见。
//! - 臂 B（取消不写盘）：假选择器回 `None` ⇒ 选择器被问恰一次，固定目录
//!   无 manifest、无 WAV，在途标志 false，按钮不可见。
//! - 回执字段与人话行：纯函数单测定在 `host.rs`（
//!   `stems_export_receipt_fields_names_the_skipped_master_bus` 与
//!   `humanize_module_receipt_names_the_excluded_master_bus`）—— Tier-1
//!   上工作线程的 UI 回调跑不到（`upgrade_in_event_loop` 恒 `Err`，见 167
//!   文件头），回执原文在 GUI 臂里读不到；落盘文件与 manifest 是证据。
//!
//! ## 红对照
//!
//! 若臂仍用固定目录（修前行为）：臂 A 里选定目录无 manifest、固定目录出现
//! manifest、选择器调用计数为 0 —— 三处皆红（红跑法见 REPORT §验证）。
//! “打开输出目录”按钮的真实 OS 打开动作不进判据（与 `rfd` 真弹窗同款边界，
//! 见 PREMISE.md）。

mod common;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use common::ScriptedPicker;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::host::{ModulePaths, ProductionLoop};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::YebanProjectV1;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

const NOW_MS: u64 = 1_700_000_000_000;

/// 本文件内串行（产品回退目录与 167 同款，`temp_dir()/yeban-stems`）。
static STEMS_DIR_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 把本测试进程的 profile 指到进程唯一根，产品 `host::stems_output_dir`
/// 与实际断言就都落在同一份私有目录（与 167 同款）。
fn isolate_stems_dir() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let root = std::env::temp_dir().join(format!("yeban-stems-2005214-{}", std::process::id()));
        // SAFETY: 只在本进程第一次碰分轨目录前写一次；本文件没有别的 USERPROFILE 读者。
        unsafe { std::env::set_var("USERPROFILE", root) };
    });
}

/// 分轨输出目录：与生产 `host::stems_output_dir` **同一来源**。
fn stems_dir() -> PathBuf {
    isolate_stems_dir();
    host::stems_output_dir()
}

fn clear_stems_dir() {
    let dir = stems_dir();
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("清理分轨输出目录");
    }
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-2005214-{tag}-{}-{}",
        std::process::id(),
        yeban_model::ids::EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

fn list_files(dir: &PathBuf) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
            out.push((name, len));
        }
    }
    out.sort();
    out
}

#[test]
fn stems_directory_picker_2005214() {
    let _guard = STEMS_DIR_LOCK.lock().expect("分轨目录锁必须能拿到");
    folder_arm();
    // ⭐ 臂 B 在另一条线程起第二个活窗口（平台是线程局部的，每线程只能装一次 ——
    // 与 `tests/export_menu_repro_167.rs` 的行为臂/3b 臂同款）。
    let handle = std::thread::spawn(cancel_arm);
    handle.join().expect("取消臂的线程必须正常结束");
}

/// 臂 A：选目录 ⇒ 产物落在选定目录，固定目录干净，manifest 点名主总线跳过。
fn folder_arm() {
    let chosen = scratch("chosen");
    clear_stems_dir();
    let picker = ScriptedPicker::answering_folder(chosen.clone());

    let project: YebanProjectV1 = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<2005214-folder>", "yeban-app", project.clone(), NOW_MS)
            .expect("撤销会话必须能打开"),
    ));
    let production = ProductionLoop::start(&project, 0).expect("引擎重建");
    let engine = production.engine_handle();
    let view_cell = Rc::new(RefCell::new(view.clone()));

    let live = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口");
    let ui = live.ui();

    // 生产同序：模块入口先接，分派层最后覆盖；aether 层接可注入的假选择器。
    let _ = host::wire_module_actions_with(
        ui,
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    let dyn_picker: Rc<dyn yeban_app::file_picker::FilePicker> = picker.clone();
    host::wire_aether_actions(
        ui,
        Rc::clone(&undo),
        Rc::clone(&engine),
        Rc::clone(&view_cell),
        dyn_picker,
    );
    assert!(
        undo.try_project().is_some(),
        "复现前提：撤销端口必须握着活跃工程"
    );

    ui.invoke_command_execute("export-stems".into());

    // 选择器必须被问恰一次（同步发生在 UI 线程，立即可读）。
    assert_eq!(picker.call_count("folder"), 1, "导出前必须问一次目录选择器");
    let request = picker.last_request("folder").expect("选择器请求必须被记下");
    assert!(
        request.title.contains("主总线已排除"),
        "选择器标题必须直接说明主总线已排除，实得 {:?}",
        request.title
    );
    assert_eq!(
        request.directory,
        Some(stems_dir()),
        "选择器起始目录必须是旧固定目录"
    );
    // “打开输出目录”按钮在起跑时同步点亮（Tier-1 上终局回调跑不到，见文件头）。
    assert!(
        ui.get_module_receipt_open_folder_visible(),
        "导出起跑后回执行必须出现“打开输出目录”按钮"
    );

    // 工作线程跑完才落盘 ⇒ 等选定目录的 manifest（60 秒上限，与 167 同款）。
    let manifest = chosen.join("stems-manifest.json");
    let deadline = Instant::now() + Duration::from_secs(60);
    while !manifest.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
    }
    let files = list_files(&chosen);
    eprintln!(
        "[2005214 臂A] manifest={manifest:?} exists={} files={files:?}",
        manifest.exists()
    );
    assert!(
        manifest.exists(),
        "选定目录的 manifest 必须落盘（60 秒内），目录内容 {files:?}"
    );
    let wavs: Vec<_> = files.iter().filter(|(n, _)| n.ends_with(".wav")).collect();
    assert!(
        !wavs.is_empty(),
        "选定目录至少一条分轨 WAV 必须落盘，目录内容 {files:?}"
    );
    assert!(
        wavs.iter().all(|(_, len)| *len > 0),
        "选定目录的分轨 WAV 必须非空，目录内容 {files:?}"
    );
    // manifest 必须点名主总线被跳过（`reason: "masterBusTrack"`）。
    let manifest_text = std::fs::read_to_string(&manifest).expect("manifest 必须能读回");
    assert!(
        manifest_text.contains("masterBusTrack"),
        "manifest 必须记录主总线跳过，实得 {manifest_text}"
    );
    // 固定目录必须干净 —— 证明臂用了选定目录，而不是旧固定目录。
    assert!(
        !stems_dir().join("stems-manifest.json").exists(),
        "固定目录不得出现 manifest（臂必须用选定目录）"
    );

    let _ = std::fs::remove_dir_all(&chosen);
    clear_stems_dir();
}

/// 臂 B：选择器取消 ⇒ 什么都不写盘。
fn cancel_arm() {
    clear_stems_dir();
    let picker = ScriptedPicker::cancelling();

    let project: YebanProjectV1 = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<2005214-cancel>", "yeban-app", project.clone(), NOW_MS)
            .expect("撤销会话必须能打开"),
    ));
    let production = ProductionLoop::start(&project, 0).expect("引擎重建");
    let engine = production.engine_handle();
    let view_cell = Rc::new(RefCell::new(view.clone()));

    let live = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口");
    let ui = live.ui();

    let _ = host::wire_module_actions_with(
        ui,
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    let dyn_picker: Rc<dyn yeban_app::file_picker::FilePicker> = picker.clone();
    host::wire_aether_actions(
        ui,
        Rc::clone(&undo),
        Rc::clone(&engine),
        Rc::clone(&view_cell),
        dyn_picker,
    );
    assert!(
        undo.try_project().is_some(),
        "复现前提：撤销端口必须握着活跃工程"
    );

    ui.invoke_command_execute("export-stems".into());

    assert_eq!(
        picker.call_count("folder"),
        1,
        "取消臂也必须问一次目录选择器"
    );
    // 取消是同步返回（不 spawn worker）：等 2 秒，让任何误写的异步产物现形。
    std::thread::sleep(Duration::from_secs(2));
    assert!(
        !ui.get_export_stems_exporting(),
        "选择器取消后不得进入导出在途态"
    );
    assert!(
        !ui.get_module_receipt_open_folder_visible(),
        "选择器取消后不得出现“打开输出目录”按钮"
    );
    let files = list_files(&stems_dir());
    assert!(
        !stems_dir().join("stems-manifest.json").exists(),
        "选择器取消后固定目录不得出现 manifest，目录内容 {files:?}"
    );
    assert!(
        files.iter().all(|(n, _)| !n.ends_with(".wav")),
        "选择器取消后固定目录不得出现 WAV，目录内容 {files:?}"
    );

    clear_stems_dir();
}
