//! T-FIX-1478：**保存成功后记进「最近打开」**。
//!
//! ## 缺陷（实测形状）
//!
//! `settings::record_recent_project` 只在打开路径调用（`host.rs` 五处：
//! 打开工程、新建并打开、启动页打开）；保存链 `on_save_project` 与
//! `on_save_project_as` 段内无调用 ⇒ 另存为新工程后重启，「最近打开」
//! 只有旧工程，新工程不在内（ISS-MX0M2VPT-4956E9，dou-win-133 在
//! Windows nightly 实测）。
//!
//! ## 判据
//!
//! 单 `#[test]`（`YEBAN_SETTINGS_PATH` 是进程级环境变量，见
//! `recent_projects_prune.rs` 同款纪律），五段；**单活窗口**（Slint
//! 平台每进程只初始化一次，第二个 `LivePort::new` 会报
//! `PlatformUnavailable`，故失败/取消两腿改走**重接保存线**——
//! `wire_save_with_engine` 可重复调用，`on_*` 是覆盖语义，生产换工程
//! 时本来就会重接）：
//!
//! ① 种子：旧工程经活窗口保存一次写出真文件，最近列表由判据显式写成
//!    只有它（时刻 1000）；
//! ② 另存为新路径：`invoke_save_project_as` ⇒ 新文件落盘，且最近列表
//!    首位是新路径、旧工程第二位；
//! ③ 重启（重读 settings）：`settings::load()` 后顺序一位不变；
//! ④ 普通保存刷新时间戳：把新条目的时刻改回 1000 再按一次保存 ⇒ 时刻
//!    被刷新到现在、仍排首位；
//! ⑤ 保存失败 / 取消不改列表：重接保存线到不可写目标保存失败、重接
//!    到取消选择器后另存为取消，两次之后列表与④结束时逐条相同。
//!
//! ## 怎么变红
//!
//! * 删掉 `host.rs` 里 `Saved` 臂的 `record_recent_project` 调用 ⇒ ② 红
//!   （新路径不在列表里）；
//! * 把记录点挪到落盘之前（或失败臂里也记）⇒ ⑤ 红（失败/取消后列表变了）。

use std::path::PathBuf;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::settings::{RecentProject, SETTINGS_PATH_ENV, Settings};
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::filled_project;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

mod common;

use common::ScriptedPicker;

const NOW: u64 = 1_760_000_000_000;
const WINDOW: Size = Size::new(1440, 900);

/// 一个临时目录，`Drop` 时清理（**绝不污染仓库**）。
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-save-recent-{}-{}",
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

/// `YEBAN_SETTINGS_PATH` 的 RAII 守卫：`Drop` 时恢复原值（⛔ 不把这次
/// 覆盖泄漏给同进程其它判据；中途 panic 也不泄漏）。
struct SettingsPathGuard {
    previous: Option<std::ffi::OsString>,
}

impl SettingsPathGuard {
    fn set(path: &std::path::Path) -> Self {
        let previous = std::env::var_os(SETTINGS_PATH_ENV);
        // SAFETY: 本文件只有一个 #[test]，进程内没有其它线程读
        // `SETTINGS_PATH_ENV`；`Drop` 时恢复原值。
        unsafe {
            std::env::set_var(SETTINGS_PATH_ENV, path);
        }
        Self { previous }
    }
}

impl Drop for SettingsPathGuard {
    fn drop(&mut self) {
        // SAFETY: 同上。
        unsafe {
            match &self.previous {
                Some(value) => std::env::set_var(SETTINGS_PATH_ENV, value),
                None => std::env::remove_var(SETTINGS_PATH_ENV),
            }
        }
    }
}

/// （重）接保存线：`on_save_project` / `on_save_project_as` 是覆盖语义，
/// 重复调用即换掉上一套目标与选择器（生产换工程时同款重接）。
fn wire_save(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    target: Option<PathBuf>,
    picker: Rc<dyn yeban_app::file_picker::FilePicker>,
) {
    host::wire_save_with_engine(
        ui,
        host::SaveStatus {
            target,
            project: Rc::clone(&port.project_shared().expect("端口有会话")),
        },
        Some(Rc::clone(port)),
        picker,
        None,
        None,
    );
}

#[test]
fn save_as_records_the_new_path_first_and_failures_record_nothing() {
    let scratch = Scratch::new();
    let settings_file = scratch.dir.join("settings.json");
    let _guard = SettingsPathGuard::set(&settings_file);

    let old_path = scratch.dir.join("smoke.yeban");
    let new_path = scratch.dir.join("t615-adapt.yeban");
    let project = filled_project();

    // 单活窗口：目标旧工程 + 另存为选择器（固定答新路径）。
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let live = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口");
    let ui = live.ui();
    let port = Rc::new(UndoPort::new(
        UndoSession::open("t1478", "yeban-app", project.clone(), NOW).expect("撤销会话"),
    ));
    wire_save(
        ui,
        &port,
        Some(old_path.clone()),
        ScriptedPicker::answering_save(new_path.clone()),
    );

    // ① 种子：旧工程先经保存写出真文件；最近列表由判据显式写成只有它
    //    （时刻 1000）—— 种子列表本身是判据的手写输入，不是被测行为。
    ui.invoke_save_project();
    assert!(old_path.exists(), "夹具前提：旧工程必须真的落盘");
    assert!(
        ui.get_save_status().to_string().contains("已保存"),
        "夹具前提：旧工程保存必须成功"
    );
    let canonical_old = std::fs::canonicalize(&old_path).expect("旧工程已落盘");
    let seed = Settings {
        recent_projects: vec![RecentProject {
            path: canonical_old.clone(),
            opened_at_unix_ms: 1000,
        }],
        ..Settings::default()
    };
    yeban_app::settings::save(&seed).expect("夹具：写种子设置");

    // ② 另存为新路径：对话框给新路径 ⇒ 新文件落盘，最近列表首位是新路径。
    ui.invoke_save_project_as();
    assert!(new_path.exists(), "另存为必须真的写出新文件");
    let status = ui.get_save_status().to_string();
    assert!(
        status.contains("已保存"),
        "另存为成功后状态栏必须报已保存，实际 status = {status:?}"
    );
    let after_save_as = yeban_app::settings::load_from(&settings_file).recent_projects;
    assert_eq!(after_save_as.len(), 2, "另存为后列表应是新旧两条");
    let canonical_new = std::fs::canonicalize(&new_path).expect("新工程已落盘");
    assert_eq!(
        after_save_as[0].path, canonical_new,
        "另存为后新路径必须排首位"
    );
    assert_eq!(after_save_as[1].path, canonical_old, "旧工程退到第二位");
    assert!(
        after_save_as[0].opened_at_unix_ms > 1000,
        "新条目的时刻必须是落盘此刻（> 种子时刻 1000），实际 = {}",
        after_save_as[0].opened_at_unix_ms
    );

    // ③ 重启（重读 settings）：顺序一位不变。
    let reloaded = yeban_app::settings::load();
    assert_eq!(
        reloaded.recent_projects, after_save_as,
        "重启重读后最近列表必须与保存后逐条相同"
    );

    // ④ 普通保存刷新时间戳：把新条目的时刻改回 1000 再按一次保存
    //    （此时 `chosen` 已是新路径 ⇒ 写回新文件）。
    let rewound = Settings {
        recent_projects: vec![
            RecentProject {
                path: canonical_new.clone(),
                opened_at_unix_ms: 1000,
            },
            RecentProject {
                path: canonical_old.clone(),
                opened_at_unix_ms: 1000,
            },
        ],
        ..Settings::default()
    };
    yeban_app::settings::save(&rewound).expect("夹具：把时刻改回 1000");
    ui.invoke_save_project();
    assert!(
        ui.get_save_status().to_string().contains("已保存"),
        "普通保存成功后状态栏必须报已保存"
    );
    let after_resave = yeban_app::settings::load_from(&settings_file).recent_projects;
    assert_eq!(
        after_resave[0].path, canonical_new,
        "普通保存后新路径仍排首位"
    );
    assert!(
        after_resave[0].opened_at_unix_ms > 1000,
        "普通保存必须把时刻刷新到现在，实际 = {}",
        after_resave[0].opened_at_unix_ms
    );

    // ⑤ 保存失败不改列表：重接到不可写目标（父级是普通文件 ⇒ 落盘失败）。
    let blocker = scratch.dir.join("blocker");
    std::fs::write(&blocker, b"not a directory").expect("夹具：占位文件");
    let doomed = blocker.join("fail.yeban");
    wire_save(
        ui,
        &port,
        Some(doomed.clone()),
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    ui.invoke_save_project();
    assert!(
        !doomed.exists(),
        "失败的保存不得写出文件：{}",
        doomed.display()
    );
    assert!(
        ui.get_save_status().to_string().contains("保存失败"),
        "失败的保存必须响亮报失败，实际 status = {:?}",
        ui.get_save_status().to_string()
    );
    let after_failure = yeban_app::settings::load_from(&settings_file).recent_projects;
    assert_eq!(
        after_failure, after_resave,
        "保存失败后最近列表必须一位不动"
    );

    // ⑤ 另存为取消不改列表：重接到取消选择器 ⇒ 对话框回 None ⇒ 什么都不做。
    let cancelling = ScriptedPicker::cancelling();
    wire_save(ui, &port, Some(new_path.clone()), cancelling.clone());
    ui.invoke_save_project_as();
    assert_eq!(
        cancelling.call_count("save"),
        1,
        "取消腿必须真的问过一次对话框"
    );
    let after_cancel = yeban_app::settings::load_from(&settings_file).recent_projects;
    assert_eq!(
        after_cancel, after_resave,
        "另存为取消后最近列表必须一位不动"
    );
}
