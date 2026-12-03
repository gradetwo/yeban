//! T-FIX-2005098：清空时长后直接导出 / 手敲路径补 `.wav` 的端到端判据。
//!
//! 与 `d_ui_28_export_length_seeds_from_audible_end.rs` 分开成独立测试目标：
//! WAV 导出有进程级静态在途/取消标志，同进程并发导出会互相污染。

#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use live::{LiveWiringOptions, build_live_ui_with};
use slint::ComponentHandle;
use yeban_app::bridge::ViewState;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::YebanProjectV1;
use yeban_ui_test_port::port::{KeyCode, Permission};
use yeban_ui_test_port::render::report_line;

const NOW_MS: u64 = 1_700_000_000_000;
const LENGTH_TOLERANCE_SECONDS: f64 = 0.1;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-t2005098-{tag}-{}-{}",
            std::process::id(),
            yeban_model::ids::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self(dir)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn build(project: &YebanProjectV1) -> live::LiveUi {
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<t2005098>", "yeban-app", project.clone(), NOW_MS)
            .expect("撤销会话必须能打开"),
    ));
    build_live_ui_with(
        project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            undo: Some(Rc::clone(&undo)),
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面")
}

fn press(live: &mut live::LiveUi, key: KeyCode) {
    live.dispatch_key_press(key)
        .expect("按键注入必须落到活窗口");
}

fn focus_export_button(live: &mut live::LiveUi, ui: &yeban_app::ui::MainWindow) {
    for control in 1..=6 {
        press(live, KeyCode::Tab);
        assert_eq!(
            ui.get_export_wav_focused_control(),
            control,
            "Tab 后控制格必须是 {control}"
        );
    }
}

struct WavInfo {
    sample_rate: u32,
    frames: u64,
}

fn wav_info(path: &Path) -> WavInfo {
    let bytes = std::fs::read(path)
        .unwrap_or_else(|error| panic!("读导出的 WAV {}: {error}", path.display()));
    assert!(bytes.len() >= 44, "WAV 文件头至少 44 字节");
    assert_eq!(&bytes[0..4], b"RIFF", "必须是 RIFF 容器");
    assert_eq!(&bytes[8..12], b"WAVE", "必须是 WAVE");
    let mut offset = 12;
    let mut info = WavInfo {
        sample_rate: 0,
        frames: 0,
    };
    let mut channels = 0u16;
    let mut bits = 0u16;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let body = offset + 8;
        match id {
            b"fmt " => {
                channels = u16::from_le_bytes(bytes[body + 2..body + 4].try_into().unwrap());
                info.sample_rate =
                    u32::from_le_bytes(bytes[body + 4..body + 8].try_into().unwrap());
                bits = u16::from_le_bytes(bytes[body + 14..body + 16].try_into().unwrap());
            }
            b"data" => {
                let frame_bytes = usize::from(channels) * usize::from(bits) / 8;
                assert!(frame_bytes > 0, "fmt 块必须先于 data 块出现");
                info.frames = (size / frame_bytes) as u64;
            }
            _ => {}
        }
        offset = body + size + (size % 2);
    }
    assert!(info.sample_rate > 0, "WAV 头必须有采样率");
    assert!(info.frames > 0, "WAV 数据块必须非空");
    info
}

fn wait_for_wav(path: &Path, timeout: Duration) -> WavInfo {
    let started = Instant::now();
    let mut last_len: Option<u64> = None;
    loop {
        if let Ok(meta) = std::fs::metadata(path)
            && meta.len() > 0
        {
            if last_len == Some(meta.len()) {
                return wav_info(path);
            }
            last_len = Some(meta.len());
        }
        assert!(
            started.elapsed() < timeout,
            "导出超时（{}s）：{} 始终没落盘或没写完",
            timeout.as_secs(),
            path.display()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 清空时长后**不关窗、不重开**直接导出 ⇒ 必须按工程末端、且路径补 `.wav`。
#[test]
fn cleared_duration_and_extensionless_path_fall_back_to_project_end_and_add_wav() {
    let project = yeban_model::samples::filled_project();
    let scratch = Scratch::new("clear-export");
    let mut live = build(&project);
    let ui = live.ui().clone_strong();

    ui.invoke_open_export_wav();
    assert!(ui.get_export_wav_open(), "宿主入口必须打开导出弹窗");
    ui.set_export_wav_seconds("".into());
    let extensionless = scratch.join("manual-entry");
    ui.set_export_wav_path(extensionless.to_string_lossy().into_owned().into());
    focus_export_button(&mut live, &ui);
    press(&mut live, KeyCode::Return);

    let landed = extensionless.with_extension("wav");
    let info = wait_for_wav(&landed, Duration::from_secs(30));
    assert!(
        !extensionless.exists(),
        "手敲路径没有扩展名时必须补 .wav，⛔ 不生成无扩展名文件：{}",
        extensionless.display()
    );

    let end_frames = project
        .tempo()
        .frames_at_tick(
            ViewState::from_project(&project)
                .expect("夹具必须能投影")
                .audible_end_tick(),
            yeban_model::PPQ,
            info.sample_rate,
        )
        .expect("末端必须能换算成帧");
    let tolerance = (LENGTH_TOLERANCE_SECONDS * f64::from(info.sample_rate)).ceil() as u64;
    assert!(
        info.frames >= end_frames,
        "清空时长后必须回退到工程末端：落盘 {} 帧 < 末端 {end_frames} 帧",
        info.frames
    );
    assert!(
        info.frames <= end_frames + tolerance,
        "清空时长后必须就是全曲长度：落盘 {} 帧 vs 末端 {end_frames} 帧（容差 {tolerance} 帧）\
         ⇒ 说明又退回 8 秒缺省（8 秒 = {} 帧）",
        info.frames,
        u64::from(info.sample_rate) * 8
    );
    report_line(&format!(
        "t2005098: landed={} frames={} end_frames={end_frames}",
        landed.display(),
        info.frames
    ));
}
