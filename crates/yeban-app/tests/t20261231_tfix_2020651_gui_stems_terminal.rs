//! T-FIX-2020651：GUI 分轨导出必须收口——完成转终态、渲染中取消转终态不回退。
//! ISS-MYA88Z4W-07FA83（完成不收口）＋ ISS-MXYXY2LZ-109498（渲染中取消无终态）。
//!
//! 根因：worker 的进度回调由渲染块驱动（每 128 帧一次；65s 工程 4 次渲染约
//! 9.7 万次），每次回调都 `format!` 文案并 `upgrade_in_event_loop` 一条投递。
//! UI 事件队列被过期进度灌满，终局投递排在数万条之后永远轮不到：底栏永久停在
//! 在途百分比（29%/31%），取消按钮常驻、无终局回执；取消受理后排队中的进度
//! tick 又把「正在取消…」回退成在途进度。
//!
//! 修复：worker 只写最新快照 + 合并投递进度 tick（同一时刻最多一个在途投递，
//! UI 线程排空时读最新快照）；终局载荷落槽后由 [`host::apply_stems_export_outcome`]
//! 收口；取消受理 / 已收口时 [`host::apply_pending_stems_progress`] 不回退界面。
//!
//! harness 说明：LivePort 的 Tier1Platform 不提供 event-loop proxy，worker 的
//! `upgrade_in_event_loop` 投递在 harness 里不会被执行——本测试直接调用生产
//! 排空函数 `host::apply_stems_export_outcome` / `host::apply_pending_stems_progress`
//! （与事件循环投递执行的是同一段 handler），唯一绕过的是 Slint 事件循环投递本身。
//!
//! 红对照：基线 `1b8b41c` 的 worker 没有终局槽与排空入口，渲染完成后 UI 仍停在
//! 「正在导出分轨 …」在途态（收口永远 pending）；取消受理后进度 tick 会把
//! 「正在取消…」回退成在途进度。

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::file_picker::{FilePicker, PickerRequest};
use yeban_app::host::{self, ModulePaths};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::YebanProjectV1;
use yeban_model::samples::{demo_project, demo_project_assets};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

type Port = LivePort<MainWindow>;

/// 分轨导出状态是进程级单例（单飞标志 / 进度快照 / 终局槽）：两条判据必须串行跑。
static GUI_STEMS_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 只给「选文件夹」应答的测试 picker：直接返回夹具输出目录。
struct FolderPicker {
    dir: PathBuf,
}

impl FilePicker for FolderPicker {
    fn choose_open(&self, _request: &PickerRequest) -> Option<PathBuf> {
        None
    }

    fn choose_save(&self, _request: &PickerRequest) -> Option<PathBuf> {
        None
    }

    fn choose_folder(&self, _request: &PickerRequest) -> Option<PathBuf> {
        Some(self.dir.clone())
    }
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-gui-tfix-2020651-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

/// 把演示工程时间轴拉长 `factor` 倍，并剥掉设备/自动化（渲染更可控、无效果尾音）。
fn stretched_demo_project(factor: u64) -> YebanProjectV1 {
    let mut project = demo_project();
    for track in project.tracks.values_mut() {
        track.devices.clear();
        track.automation_lanes.clear();
        for placement in track.clips.values_mut() {
            placement.start_tick *= factor;
            placement.duration_ticks *= factor;
        }
    }
    project
}

struct Harness {
    port: Port,
}

fn boot(project: &YebanProjectV1, out: &Path) -> Harness {
    let view = ViewState::from_project(project).expect("project view");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    host::apply_language(port.ui(), Language::ZhCn);
    let session = UndoSession::open("t20261231_tfix_2020651", "ui-test", project.clone(), 1)
        .expect("undo session");
    let undo = Rc::new(UndoPort::new(session));
    undo.replace_assets(demo_project_assets());
    let _midi = host::wire_module_actions_with(
        port.ui(),
        Some(Rc::clone(&undo)),
        ModulePaths::default(),
        Rc::new(FolderPicker {
            dir: out.to_path_buf(),
        }),
    );
    let engine = Rc::new(std::cell::RefCell::new(
        yeban_app::engine_host::EngineHost::new(),
    ));
    let live_view = Rc::new(std::cell::RefCell::new(
        ViewState::from_project(project).expect("live view"),
    ));
    host::wire_aether_actions(
        port.ui(),
        Rc::clone(&undo),
        engine,
        live_view,
        Rc::new(FolderPicker {
            dir: out.to_path_buf(),
        }),
    );
    Harness { port }
}

#[test]
fn gui_stems_export_reaches_terminal_and_late_progress_cannot_revert() {
    let _serial = GUI_STEMS_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let out = scratch_dir("complete");
    let project = demo_project();
    let harness = boot(&project, &out);
    let ui = harness.port.ui();

    ui.invoke_command_execute("export-stems".into());
    assert!(
        host::stems_export_in_flight(),
        "export-stems 受理后必须进入在途态"
    );
    assert!(
        ui.get_export_stems_exporting(),
        "受理后在途标志 export-stems-exporting 必须为 true"
    );

    // 等 worker 做完（渲染 + 落盘）。
    assert!(
        host::wait_for_pending_export(),
        "必须 join 到分轨导出 worker"
    );

    // 终局排空之前仍是在途（pending）态——红对照点：旧实现到这里 UI 永远停在此态。
    assert!(
        ui.get_export_stems_exporting(),
        "排空终局前 UI 仍应保持在途（等待 UI 线程收口）"
    );
    assert!(
        host::stems_progress_snapshot().total > 0,
        "worker 应已把最新进度快照写进槽里"
    );

    // UI 线程排空终局：回执、按钮、进度条、单飞标志一次性收口。
    assert!(
        host::apply_stems_export_outcome(ui),
        "终局载荷必须被排空并收口"
    );
    let terminal_text = ui.get_module_status_text().to_string();
    assert!(
        terminal_text.starts_with("分轨导出完成"),
        "终局回执应落在常驻状态行: {terminal_text}"
    );
    assert!(
        terminal_text.contains("3 条"),
        "回执应给出分轨数: {terminal_text}"
    );
    assert!(
        !ui.get_export_stems_exporting(),
        "终局后取消按钮必须撤下（export-stems-exporting=false）"
    );
    assert!(!ui.get_export_stems_cancelling());
    assert_eq!(ui.get_module_status_progress(), -1, "终局后进度条归位");
    assert!(
        !host::stems_export_in_flight(),
        "终局后单飞标志必须释放（可立即再导出）"
    );

    // 幂等：同一终局不会被二次收口。
    assert!(!host::apply_stems_export_outcome(ui));
    // 迟到的进度 tick 不得把终局回执回退成在途进度。
    assert!(!host::apply_pending_stems_progress(ui));
    assert_eq!(
        ui.get_module_status_text().to_string(),
        terminal_text,
        "终局回执不得被迟到进度回退"
    );

    // 产物确实落盘（3 WAV + manifest）。
    assert!(
        out.join("stems-manifest.json").is_file(),
        "manifest 必须落盘"
    );
    let wavs = std::fs::read_dir(&out)
        .expect("read out dir")
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "wav"))
        .count();
    assert_eq!(wavs, 3, "演示工程应导出 3 条分轨 WAV");
}

#[test]
fn cancel_during_render_keeps_cancel_text_and_reaches_cancelled_terminal() {
    let _serial = GUI_STEMS_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let out = scratch_dir("cancel");
    // 拉长 6 倍（约 30s）确保渲染持续足够久，取消落在逐轨渲染中段。
    let project = stretched_demo_project(6);
    let harness = boot(&project, &out);
    let ui = harness.port.ui();

    ui.invoke_command_execute("export-stems".into());
    assert!(host::stems_export_in_flight(), "导出应进入在途态");

    // 等到进度快照显示「已进入逐轨渲染且轨内有帧进度」。
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let snapshot = host::stems_progress_snapshot();
        if snapshot.current.is_some() && snapshot.track_done > 0 {
            break;
        }
        assert!(
            host::stems_export_in_flight(),
            "取消前导出不应已经结束（夹具太短会掩盖渲染中取消）"
        );
        assert!(
            Instant::now() < deadline,
            "等待逐轨渲染进度超时；snapshot={snapshot:?}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }

    // 渲染中点取消：受理置灰 + 状态行切到「正在取消…」。
    ui.invoke_command_execute("cancel-stems-export".into());
    assert!(ui.get_export_stems_cancelling(), "取消受理必须置灰取消按钮");
    let cancel_text = ui.get_module_status_text().to_string();
    assert!(
        cancel_text.contains("正在取消分轨导出"),
        "受理后状态行应是取消受理文案: {cancel_text}"
    );

    // 取消受理后，已排队 / 新到的进度 tick 都不得把「正在取消…」回退成在途进度。
    assert!(
        !host::apply_pending_stems_progress(ui),
        "取消受理后进度 tick 必须被丢弃"
    );
    assert_eq!(
        ui.get_module_status_text().to_string(),
        cancel_text,
        "取消受理文案不得被进度回退"
    );

    // 等 worker 按令牌收手（取消终局）。
    assert!(
        host::wait_for_pending_export(),
        "必须 join 到取消中的分轨导出 worker"
    );
    assert!(
        ui.get_export_stems_exporting(),
        "终局排空之前仍停在取消受理态（未收口）"
    );
    assert!(host::apply_stems_export_outcome(ui), "取消终局必须被排空");
    let terminal_text = ui.get_module_status_text().to_string();
    assert!(
        terminal_text.starts_with("分轨导出已取消"),
        "取消终局回执应落在常驻状态行: {terminal_text}"
    );
    assert!(
        !ui.get_export_stems_exporting(),
        "取消终局后导出按钮必须撤下"
    );
    assert!(
        !ui.get_export_stems_cancelling(),
        "取消终局后置灰态必须清掉"
    );
    assert_eq!(ui.get_module_status_progress(), -1, "取消终局后进度条归位");
    assert!(!host::stems_export_in_flight(), "取消终局后单飞标志释放");

    // 取消不落半成品：输出目录必须仍为空（旧文件未改动）。
    let leftovers: Vec<PathBuf> = std::fs::read_dir(&out)
        .expect("read out dir")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .collect();
    assert!(
        leftovers.is_empty(),
        "渲染中取消不得落盘任何文件: {leftovers:?}"
    );
}
