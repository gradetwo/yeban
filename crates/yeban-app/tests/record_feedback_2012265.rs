//! T-FIX-2012265：录音拒绝原因必须分开显示；起录成功必须换掉旧“录音完成”。
//!
//! 两个用户可见的坑：
//! 1. 落盘失败统一加“没有进工程”前缀后，`NoTargetTrack` 与
//!    `OverlappingPlacements` 被折叠成同一句泛化提示，用户不知道是无轨还是重叠；
//! 2. 起录成功后模块状态栏仍留着上一条“录音完成”，和录音红灯互相打脸。
//!
//! 判据从产品端口 `UiRecordOutcome` 进，断言模块栏文案；不为测试另造一套映射。

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::host::RecordOutcomePort;
use yeban_app::record_device::SilenceFactory;
use yeban_app::record_landing::RecordLandingError;
use yeban_app::record_wav::{RecordOptions, RecordPlan};
use yeban_app::scene::DemoScene;
use yeban_model::EntityId;
use yeban_model::samples::filled_project;

const WINDOW: yeban_ui_test_port::Size = yeban_ui_test_port::Size::new(1440, 900);

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-record-feedback-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self(dir)
    }

    fn take(&self) -> PathBuf {
        self.0.join("take.wav")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn options() -> RecordOptions {
    RecordOptions {
        seconds: 1.0,
        sample_rate: 48_000,
        channels: 2,
        capacity_frames: 8192,
        drain_batch: 512,
        ..RecordOptions::default()
    }
}

#[test]
fn record_rejections_stay_distinct_and_start_clears_the_old_completed_status() {
    let scratch = Scratch::new();
    let _tier1 =
        yeban_ui_test_port::render::Tier1Window::install(WINDOW).expect("装 Tier-1 无头平台");
    let mut project = filled_project();
    project.transport.count_in_bars = 0;
    let view = ViewState::from_project(&project).expect("装配时投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window(&view, &scene).expect("生产窗口构造入口");
    host::apply_language(&ui, yeban_app::cli::Language::ZhCn);

    // 先模拟上一条录音留下的完成态。
    ui.set_module_status("录音已经完成，文件已写进工程".into());
    ui.set_module_status_text("录音完成".into());

    let _recorder = host::wire_record(
        &ui,
        Some(Rc::new(RefCell::new(project))),
        None,
        RecordPlan {
            path: scratch.take(),
            options: options(),
        },
        Rc::new(SilenceFactory),
        Rc::new(host::UiRecordOutcome),
    );
    ui.invoke_toggle_record();
    assert!(ui.get_recording(), "起录必须成功（静音源能开）");
    assert_eq!(
        ui.get_module_status_text().as_str(),
        "录音中",
        "起录成功必须立刻换掉上一条“录音完成”"
    );
    assert!(
        !ui.get_module_status_text().contains("录音完成"),
        "旧完成态不得残留"
    );

    // 停录收尾，避免后台线程悬在本判据末尾。
    ui.invoke_toggle_record();
    assert!(!ui.get_recording(), "停录后录音态必须归零");
    let settle_until = std::time::Instant::now() + Duration::from_secs(1);
    while std::time::Instant::now() < settle_until {
        slint::platform::update_timers_and_animations();
        std::thread::sleep(Duration::from_millis(10));
    }

    let no_target_reason = format!(
        "录音已落盘但没有进工程：{}。WAV：{}",
        RecordLandingError::NoTargetTrack,
        scratch.take().display()
    );
    host::UiRecordOutcome.report(&ui, Some(no_target_reason));
    let no_target_copy = ui.get_module_status_text().to_string();
    assert!(no_target_copy.contains("没有选中的音频轨可放"));
    assert!(no_target_copy.contains("Arm"), "必须给“选轨/待录”的下一步");
    assert!(no_target_copy.contains("不会丢"));

    let overlap_reason = format!(
        "录音已落盘但没有进工程：{}。WAV：{}",
        RecordLandingError::OverlappingPlacements {
            track: EntityId::new(),
            start_tick: 0,
            end_tick: 3840,
            conflicts: vec![EntityId::new()],
        },
        scratch.take().display()
    );
    host::UiRecordOutcome.report(&ui, Some(overlap_reason));
    let overlap_copy = ui.get_module_status_text().to_string();
    assert!(overlap_copy.contains("已有会发声的片段"));
    assert!(overlap_copy.contains("空白时间"), "必须给换时段的下一步");
    assert!(
        !overlap_copy.contains("录音没能开始"),
        "录音已落盘，不能谎报没开始"
    );
    assert_ne!(
        no_target_copy, overlap_copy,
        "无目标轨与重叠必须显示为两条不同原因"
    );
}
