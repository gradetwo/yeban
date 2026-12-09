//! T-FIX-2016038 回归：上一工程的 Missing/Engine error 横幅，不得在
//! 成功打开有效 SFZ 工程后残留。
//!
//! 复现（ISS-MXFP2ZHX-F3294A，dou-win-133 真实 UI）：先打开缺失 SFZ 的
//! 工程（发布失败 → 顶部横幅“有声轨道的音源没装好”），点 `Not now` 关
//! 弹窗；再 `File > Open` 打开有效 SFZ 工程——报告 `No load warnings`、
//! 播放有电平，但顶部横幅仍在。根因：`open_archive_runtime` 的 reload
//! 已把新快照装进引擎，但 `after` 的 `mark_applied` 让下一跳判定“已应
//! 用”而不发布，横幅若只靠 `Published` 清理就会永远残留。修复后成功换
//! 工程即在 open 路径上清横幅；装载失败仍置新横幅。
//!
//! 本测试直接驱动 `open_archive`（测试线程内无心跳 tick），正好把“换
//! 工程成功即清横幅”钉在 open 路径上：修前横幅残留 → 失败，修后清
//! 空 → 通过。

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host::{
    self, EnginePublishOutcome, OpenProjectRuntime, PortOpenProject, ProductionLoop,
};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::container::ProjectArchive;
use yeban_model::project::SamplerBinding;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

/// 写一份真正能解码的有效 SFZ 夹具：合成 kick 采样 + 引用它的 SFZ。
/// 返回 `(工程目录, SFZ 绝对路径)`；调用方负责清理目录。
fn write_valid_sfz_fixture() -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("yeban-t2016038-valid-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let (_hash, kick) = yeban_model::samples::filled_project_assets()
        .into_iter()
        .next()
        .expect("filled_project_assets 必须有一件 kick 采样");
    std::fs::write(dir.join("kick.wav"), kick).expect("write kick.wav");
    let sfz = dir.join("instrument-01.sfz");
    std::fs::write(&sfz, "<region>sample=kick.wav key=60 lovel=0 hivel=127\n")
        .expect("write instrument-01.sfz");
    (dir, sfz)
}

/// 给 `filled_project` 的第一条非主总线轨绑上采样器。
fn project_with_sampler(sfz_path: &Path) -> yeban_model::YebanProjectV1 {
    let mut project = yeban_model::samples::filled_project();
    let master = project.master_bus_track_id;
    let target = project
        .tracks
        .values_mut()
        .find(|track| track.id != master)
        .expect("filled_project 必须有非主总线轨");
    target.sampler = Some(SamplerBinding {
        path: sfz_path.display().to_string(),
        note_octave_override: None,
    });
    project
}

/// 搭一套带真窗口的换工程 harness：窗口 + 生产环（工程 A）+ 撤销端口。
/// 返回 `(LivePort, PortOpenProject)`；调用方在用完后清理夹具目录。
fn open_harness(
    project_a: &yeban_model::YebanProjectV1,
) -> (LivePort<yeban_app::ui::MainWindow>, Rc<PortOpenProject>) {
    let view = ViewState::from_project(project_a).expect("filled_project 必须能投影");
    let scene = DemoScene::from_view(&view);
    let size = Size::new(scene.viewport_width, scene.viewport_height);
    let port = LivePort::new(size, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let production = Rc::new(RefCell::new(
        ProductionLoop::start(project_a, 0).expect("生产环必须能启动"),
    ));
    let session = UndoSession::open("t2016038", "ui-test", project_a.clone(), 1)
        .expect("测试工程必须能开会话");
    let undo = Rc::new(UndoPort::new(session));
    let opener = Rc::new(PortOpenProject {
        port: undo,
        production: Some(production),
        quanta: 0,
        after: Rc::new(|_, _, _| Ok(())),
    });
    (port, opener)
}

fn archive_of(project: yeban_model::YebanProjectV1) -> ProjectArchive {
    ProjectArchive {
        project,
        history_dag: Vec::new(),
        proposals: None,
        assets: Vec::new(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    }
}

/// 成功换有效 SFZ 工程后，上一工程的横幅必须清掉。
#[test]
fn successful_open_of_valid_sfz_project_clears_stale_engine_banner() {
    let project_a = yeban_model::samples::filled_project();
    let (port, opener) = open_harness(&project_a);
    let ui = port.ui();
    // 模拟上一工程发布失败留下的横幅（旧工程缺失 SFZ 时 tick 置上的同一文案）。
    host::apply_engine_error(
        ui,
        EnginePublishOutcome::Failed("SFZ load failed: missing instrument.sfz"),
    );
    assert!(
        !ui.get_engine_error().is_empty(),
        "前置条件：横幅必须先立起来，实测为空"
    );
    assert!(
        ui.get_engine_error().contains("音源没装好"),
        "前置条件：横幅应为 SFZ 缺失文案，实测：{}",
        ui.get_engine_error()
    );

    let (dir, sfz) = write_valid_sfz_fixture();
    let project_b = project_with_sampler(&sfz);
    let opened = opener.open_archive(
        ui,
        "switch-valid.yeban",
        archive_of(project_b),
        Some(&dir),
        Some(&dir.join("switch-valid.yeban")),
    );
    let open_result = opened.is_ok();
    let banner_after = ui.get_engine_error().to_string();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(open_result, "有效 SFZ 工程必须能打开成功");
    assert!(
        banner_after.is_empty(),
        "成功换工程后上一工程的横幅必须清掉，实测仍残留：{banner_after}"
    );
}

/// 装载失败时横幅不得被清掉：换工程失败必须置上新错误横幅。
#[test]
fn failed_open_keeps_engine_banner_with_new_error() {
    let project_a = yeban_model::samples::filled_project();
    let (port, opener) = open_harness(&project_a);
    let ui = port.ui();
    host::apply_engine_error(
        ui,
        EnginePublishOutcome::Failed("SFZ load failed: missing instrument.sfz"),
    );
    assert!(
        !ui.get_engine_error().is_empty(),
        "前置条件：横幅必须先立起来"
    );

    let dir = std::env::temp_dir().join(format!("yeban-t2016038-bad-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let missing_sfz = dir.join("missing-instrument-xyz.sfz");
    let project_b = project_with_sampler(&missing_sfz);
    let opened = opener.open_archive(
        ui,
        "missing-sample.yeban",
        archive_of(project_b),
        Some(&dir),
        Some(&dir.join("missing-sample.yeban")),
    );
    let banner_after = ui.get_engine_error().to_string();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(opened.is_err(), "缺失 SFZ 的工程打开必须失败");
    assert!(
        !banner_after.is_empty(),
        "装载失败时横幅不得被清掉，实测被清空了"
    );
    assert!(
        banner_after.contains("音源没装好"),
        "装载失败后横幅应为新工程的 SFZ 缺失文案，实测：{banner_after}"
    );
}
