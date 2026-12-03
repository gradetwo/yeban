//! T-ISS-MWW4H7LK-40DD0A：启动选择器的三条打开路径（最近 / 模板 / 文件选择器）
//! 必须复用 T-FIX-428 的后台加载，UI 线程只做排空；取消不是失败。
//!
//! Tier-1 没有事件循环代理 ⇒ 工作线程的 `upgrade_in_event_loop` 只留下状态，
//! 判据用 `StartupOpenLoad::wait()` + `apply()` 做确定性排空；生产路径的排空
//! 回调调的是同一个 `apply_startup_open_result`。

#![allow(unused)]
#[path = "common/mod.rs"]
mod common;

use std::cell::RefCell;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;

use common::ScriptedPicker;
use slint::ComponentHandle;
use slint::Model as _;
use yeban_app::bridge::ViewState;
use yeban_app::file_picker::FilePicker;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::startup_chooser::NewProjectDetails;
use yeban_app::templates::TemplateRoots;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession, project_fingerprint};
use yeban_ui_test_port::Size;
use yeban_ui_test_port::render::Tier1Window;

const NOW_MS: u64 = 1_760_000_000_000;
const NOTE_COUNT: usize = 100_000;
const ASSET_CHUNKS: usize = 4;
const ASSET_CHUNK_BYTES: usize = 8 * 1024 * 1024;
const HISTORY_BYTES: usize = 8 * 1024 * 1024;

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct SettingsEnv {
    previous: Option<OsString>,
}

impl SettingsEnv {
    fn set(path: &Path) -> Self {
        let previous = std::env::var_os(yeban_app::settings::SETTINGS_PATH_ENV);
        // SAFETY: 调用方持有 ENV_LOCK。
        unsafe {
            std::env::set_var(yeban_app::settings::SETTINGS_PATH_ENV, path);
        }
        Self { previous }
    }
}

impl Drop for SettingsEnv {
    fn drop(&mut self) {
        // SAFETY: 守卫在 ENV_LOCK 释放前析构。
        unsafe {
            match &self.previous {
                Some(value) => std::env::set_var(yeban_app::settings::SETTINGS_PATH_ENV, value),
                None => std::env::remove_var(yeban_app::settings::SETTINGS_PATH_ENV),
            }
        }
    }
}

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-startup-bg-{}-{}",
            std::process::id(),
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

fn random_bytes(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        out.extend_from_slice(&state.wrapping_mul(0x2545F4914F6CDD1D).to_le_bytes());
    }
    out.truncate(len);
    out
}

fn write_large_container(dir: &Path, name: &str) -> (PathBuf, String) {
    let project = yeban_model::samples::project_with_notes(NOTE_COUNT);
    let fingerprint = project_fingerprint(&project).expect("夹具工程指纹");
    let mut assets = yeban_model::samples::filled_project_assets();
    for i in 0..ASSET_CHUNKS {
        let bytes = random_bytes(ASSET_CHUNK_BYTES, 0xC10C + i as u64);
        assets.push((yeban_model::ids::AssetHash::of_bytes(&bytes), bytes));
    }
    let archive = yeban_model::container::ProjectArchive {
        project,
        history_dag: random_bytes(HISTORY_BYTES, 0xD46),
        proposals: None,
        assets,
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    };
    let path = dir.join(name);
    yeban_app::save::save_archive_file(&archive, &path).expect("写出一份真容器");
    (path, fingerprint)
}

fn window(initial: &yeban_model::YebanProjectV1) -> (Tier1Window, MainWindow) {
    let tier1 = Tier1Window::install(Size::new(1440, 900)).expect("装 Tier-1 无头平台");
    let view = ViewState::from_project(initial).expect("投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window_with_console_tab(&view, &scene, 1).expect("生产窗口构造入口");
    (tier1, ui)
}

fn runtime(port: &Rc<UndoPort>) -> Rc<host::PortOpenProject> {
    Rc::new(host::PortOpenProject {
        port: Rc::clone(port),
        production: None,
        quanta: 0,
        after: Rc::new(|_, _, _| Ok(())),
    })
}

fn fingerprint(undo: &UndoPort) -> String {
    project_fingerprint(&undo.project()).expect("当前工程指纹")
}

#[test]
fn startup_chooser_three_open_paths_are_background_and_cancellable() {
    let _env_guard = ENV_LOCK.lock().expect("ENV_LOCK");
    let scratch = Scratch::new();
    let _settings = SettingsEnv::set(&scratch.dir.join("settings.json"));
    let (fixture, fixture_fingerprint) = write_large_container(&scratch.dir, "large.yeban");
    let template_dir = scratch.dir.join("factory").join("风格").join("子风格");
    std::fs::create_dir_all(&template_dir).expect("建模板目录");
    let template_path = template_dir.join("大型模板.yeban");
    std::fs::copy(&fixture, &template_path).expect("复制模板夹具");
    let template_before = std::fs::read(&template_path).expect("读模板字节");
    let roots = TemplateRoots {
        factory: scratch.dir.join("factory"),
        user: scratch.dir.join("user"),
    };
    std::fs::create_dir_all(&roots.user).expect("建用户模板根");

    let placeholder = yeban_model::samples::filled_project();
    let (tier1, ui) = window(&placeholder);
    let port = Rc::new(UndoPort::new(
        UndoSession::open("<startup-bg>", "yeban-app", placeholder.clone(), NOW_MS)
            .expect("撤销会话必须能打开"),
    ));
    let concrete = runtime(&port);
    let titled: Rc<dyn host::OpenProjectRuntime> = concrete.clone();
    let picker = ScriptedPicker::answering_open(fixture.clone());
    let picker_trait: Rc<dyn FilePicker> = picker.clone();
    yeban_app::settings::record_recent_project(&fixture, NOW_MS);
    let load = host::wire_startup_chooser(
        &ui,
        picker_trait,
        titled,
        concrete,
        roots,
        NewProjectDetails::from_project(&placeholder),
    );
    ui.set_startup_chooser_open(true);

    // ---- 1. 最近工程 --------------------------------------------------
    ui.invoke_startup_category_selected(1);
    assert_eq!(
        ui.get_startup_rows().iter().count(),
        1,
        "最近分类应有一条活记录"
    );
    ui.invoke_startup_entry_activated(0);
    assert!(load.is_in_flight(), "大夹具必须慢到能观测到后台加载在飞");
    assert!(
        ui.get_startup_open_loading(),
        "启动器必须立刻摆出可见的加载条"
    );
    assert!(
        ui.get_startup_open_status().contains('%'),
        "加载条必须有进度文本，实际 `{}`",
        ui.get_startup_open_status()
    );
    assert!(load.wait(), "最近工程加载必须能在后台跑完");
    let thread = load
        .progress()
        .load_thread
        .expect("阶段回调必须记下读盘线程");
    assert_ne!(
        thread,
        std::thread::current().id(),
        "读盘 / 解码不得跑在 UI 线程上"
    );
    assert!(load.apply(&ui), "最近工程结果必须能排空");
    assert!(!ui.get_startup_open_loading(), "排空后加载条必须收起");
    assert_eq!(
        fingerprint(&port),
        fixture_fingerprint,
        "最近工程必须真的换入"
    );
    assert!(
        ui.get_module_status().contains("via=recent"),
        "回执必须写 via=recent"
    );
    assert!(!ui.get_startup_chooser_open(), "打开成功后选择器必须关");

    // ---- 2. 模板（未命名副本） -----------------------------------------
    ui.set_startup_chooser_open(true);
    ui.invoke_startup_category_selected(3);
    let template_index = ui
        .get_startup_rows()
        .iter()
        .find(|row| row.kind == 2 && row.entry_index >= 0)
        .map(|row| row.entry_index)
        .expect("模板分类必须有大模板行");
    ui.invoke_startup_entry_activated(template_index);
    assert!(load.is_in_flight(), "模板打开必须在后台加载");
    assert!(load.wait(), "模板加载必须能在后台跑完");
    assert!(load.apply(&ui), "模板结果必须能排空");
    assert_eq!(
        fingerprint(&port),
        fixture_fingerprint,
        "模板必须作为未命名副本换入"
    );
    assert!(
        ui.get_module_status().contains("via=template"),
        "回执必须写 via=template"
    );
    assert!(!ui.get_startup_chooser_open(), "模板打开后选择器必须关");
    assert_eq!(
        std::fs::read(&template_path).expect("再读模板字节"),
        template_before,
        "打开模板不得回写源文件"
    );

    // ---- 3. 文件选择器 -------------------------------------------------
    ui.set_startup_chooser_open(true);
    ui.invoke_startup_open_existing();
    assert!(load.is_in_flight(), "文件选择器打开必须在后台加载");
    assert!(load.wait(), "文件选择器加载必须能在后台跑完");
    assert!(load.apply(&ui), "文件选择器结果必须能排空");
    assert_eq!(
        fingerprint(&port),
        fixture_fingerprint,
        "文件选择器必须真的换入"
    );
    assert!(
        ui.get_module_status().contains("via=file"),
        "回执必须写 via=file"
    );
    assert_eq!(picker.call_count("open"), 1, "文件选择器只应被问一次");

    // ---- 4. 取消：原工程一位不动，回执 cancelled 不是 error ------------
    let before_cancel = fingerprint(&port);
    ui.set_startup_chooser_open(true);
    ui.invoke_startup_open_existing();
    assert!(
        load.is_in_flight(),
        "取消场景要求加载仍在飞（夹具不能太小）"
    );
    ui.invoke_cancel_startup_open();
    assert!(load.wait(), "取消后工作线程必须能收尾");
    assert!(load.apply(&ui), "取消结果必须能排空");
    assert_eq!(
        fingerprint(&port),
        before_cancel,
        "取消后当前工程必须一位不动"
    );
    let receipt = ui.get_module_status().to_string();
    assert!(
        receipt.contains("outcome=cancelled"),
        "取消必须写 outcome=cancelled：{receipt}"
    );
    assert!(
        !receipt.contains("outcome=error"),
        "取消不是失败：{receipt}"
    );
    assert!(ui.get_startup_chooser_open(), "取消后选择器仍应留在原地");
}

/// T-FIX-952：文件型 demo 必须在**后台**读盘 / 解容器，点击后先有可见
/// 在途态；成功后走未命名副本、不写最近清单。
#[test]
fn file_demo_open_is_background_and_visible_before_the_worker() {
    let _env_guard = ENV_LOCK.lock().expect("ENV_LOCK");
    let scratch = Scratch::new();
    let _settings = SettingsEnv::set(&scratch.dir.join("settings.json"));
    let demos = scratch.dir.join("demos");
    std::fs::create_dir_all(&demos).expect("建演示目录");
    let demo_path = demos.join("large-demo.yeban");
    write_large_container(&demos, "large-demo.yeban");
    let demo_before = std::fs::read(&demo_path).expect("读 demo 源字节");

    let previous_demos = std::env::var_os(yeban_app::startup_chooser::DEMOS_DIR_ENV);
    // SAFETY: 调用方持有 ENV_LOCK，且本测试二进制内没有别的线程读该变量。
    unsafe {
        std::env::set_var(yeban_app::startup_chooser::DEMOS_DIR_ENV, demos.as_os_str());
    }
    struct DemosEnv(Option<OsString>);
    impl Drop for DemosEnv {
        fn drop(&mut self) {
            // SAFETY: 守卫在 ENV_LOCK 释放前析构。
            unsafe {
                match &self.0 {
                    Some(value) => {
                        std::env::set_var(yeban_app::startup_chooser::DEMOS_DIR_ENV, value)
                    }
                    None => std::env::remove_var(yeban_app::startup_chooser::DEMOS_DIR_ENV),
                }
            }
        }
    }
    let _demos = DemosEnv(previous_demos);

    let placeholder = yeban_model::samples::filled_project();
    let (tier1, ui) = window(&placeholder);
    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            "<startup-demo-bg>",
            "yeban-app",
            placeholder.clone(),
            NOW_MS,
        )
        .expect("撤销会话必须能打开"),
    ));
    let concrete = runtime(&port);
    let titled: Rc<dyn host::OpenProjectRuntime> = concrete.clone();
    let picker = ScriptedPicker::answering_open(scratch.dir.join("unused.yeban"));
    let picker_trait: Rc<dyn FilePicker> = picker;
    let roots = TemplateRoots {
        factory: scratch.dir.join("factory"),
        user: scratch.dir.join("user"),
    };
    let load = host::wire_startup_chooser(
        &ui,
        picker_trait,
        titled,
        concrete,
        roots,
        NewProjectDetails::from_project(&placeholder),
    );
    ui.set_startup_chooser_open(true);

    // 演示扫描在工作线程；判据用生产同一个排空函数推进到列表就绪。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while std::time::Instant::now() < deadline {
        host::poll_startup_demo_scan_for_test(&ui);
        ui.invoke_startup_category_selected(2);
        if ui
            .get_startup_rows()
            .iter()
            .any(|row| row.kind == 2 && row.entry_index >= 0)
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let demo_index = ui
        .get_startup_rows()
        .iter()
        .find(|row| row.kind == 2 && row.entry_index >= 0)
        .map(|row| row.entry_index)
        .expect("演示分类必须有本地文件 demo 行");
    let before = fingerprint(&port);
    ui.invoke_startup_entry_activated(demo_index);

    assert!(load.is_in_flight(), "大 demo 必须慢到能观测到后台加载在飞");
    assert!(
        ui.get_startup_open_loading(),
        "点击 demo 后必须立刻摆出可见的加载条"
    );
    assert!(
        ui.get_startup_open_status().contains('%') || ui.get_startup_open_status().contains("读取"),
        "加载条必须有阶段 / 进度文本，实际 `{}`",
        ui.get_startup_open_status()
    );
    assert!(load.wait(), "demo 加载必须能在后台跑完");
    let thread = load
        .progress()
        .load_thread
        .expect("阶段回调必须记下读盘线程");
    assert_ne!(
        thread,
        std::thread::current().id(),
        "demo 读盘 / 解码不得跑在 UI 线程上"
    );
    assert!(load.apply(&ui), "demo 结果必须能排空");
    assert!(!ui.get_startup_open_loading(), "排空后加载条必须收起");
    assert!(
        !ui.get_startup_chooser_open(),
        "demo 打开成功后选择器必须关"
    );
    assert!(
        ui.get_module_status().contains("via=demo"),
        "回执必须写 via=demo：{}",
        ui.get_module_status()
    );
    // 未命名副本会换成 demo 的 10 万音符工程；取消/失败分支的"当前工程一位
    // 不动"由通用后台判据钉住，这里只钉成功换入与不回写最近。
    assert_ne!(fingerprint(&port), before, "demo 必须真的换入当前工程");
    assert_eq!(
        std::fs::read(&demo_path).expect("再读 demo 源字节"),
        demo_before,
        "打开 demo 不得回写源文件"
    );

    let _ = tier1;
}
