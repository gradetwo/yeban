//! ⭐ 判据：录音采样率必须跟随工程采样率（不是恒为 48 kHz）。
//!
//! 产品路径：`ui.invoke_toggle_record()` → `host::RecordControl::toggle()`
//! → `Recorder::start_with_factory()`。本文件只走**无头**装配（静音源，不碰真设备），
//! 起录 → 停录 → 读落盘 WAV 的 RIFF `fmt ` 里的采样率。
//!
//! 红对照：把工程改成 44.1 kHz 后，修复前的实现仍写 48 kHz ⇒ 第一段红；
//! 修复后写 44.1 kHz ⇒ 绿。同一段再跑 48 kHz，断言行为与修复前逐位一致（采样率）。

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::host;
use yeban_app::record_device::SilenceFactory;
use yeban_app::record_wav::{RecordOptions, RecordPlan};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::SampleRate;
use yeban_model::samples::filled_project;

const NOW: u64 = 1_760_000_000_000;
const WINDOW: yeban_ui_test_port::Size = yeban_ui_test_port::Size::new(1440, 900);

/// 起录时注入的 `RecordOptions` 仍是旧的 48 kHz 默认——修复必须**覆盖**它，
/// 以工程采样率为准；这样判据验的是产品起录路径，而不是夹具预先改好参数。
fn injected_options_48k() -> RecordOptions {
    RecordOptions {
        seconds: 1.0,
        sample_rate: 48_000,
        channels: 2,
        capacity_frames: 48_000,
        drain_batch: 512,
        ..RecordOptions::default()
    }
}

fn read_fmt_sample_rate(path: &std::path::Path) -> Option<(u32, u16, u16, usize)> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    // 标准 PCM WAV：`fmt ` 在偏移 12，`data` 在 36（hound 的 44 字节头）。
    if &bytes[12..16] != b"fmt " {
        return None;
    }
    let channels = u16::from_le_bytes([bytes[22], bytes[23]]);
    let sample_rate = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]);
    let bits = u16::from_le_bytes([bytes[34], bytes[35]]);
    Some((sample_rate, channels, bits, bytes.len().saturating_sub(44)))
}

fn record_one_take(
    tier1: &yeban_ui_test_port::render::Tier1Window,
    rate: SampleRate,
) -> (u32, u16, u16, usize) {
    let mut project = filled_project();
    project.transport.count_in_bars = 0;
    project.audio_config.sample_rate = rate;
    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window(&view, &scene).expect("建窗口");
    tier1.resize(WINDOW).expect("resize");

    let port = Rc::new(UndoPort::new(
        UndoSession::open("t-fix-2003599", "yeban-app", project.clone(), NOW).expect("开会话"),
    ));
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2003599-{}-{}",
        std::process::id(),
        yeban_model::ids::EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    let wav = dir.join("take.wav");

    host::wire_record(
        &ui,
        Some(Rc::new(RefCell::new(project))),
        Some(Rc::clone(&port)),
        RecordPlan {
            path: wav.clone(),
            options: injected_options_48k(),
        },
        Rc::new(SilenceFactory),
        Rc::new(host::UiRecordOutcome),
    );

    ui.invoke_toggle_record();
    assert!(ui.get_recording(), "{rate:?}: 起录必须成功");
    std::thread::sleep(Duration::from_millis(500));
    ui.invoke_toggle_record();
    assert!(!ui.get_recording(), "{rate:?}: 停录后界面必须归零");

    // 停录落地在后台线程；等 WAV 完整出现（最多 5 s），⛔ 不读半截头。
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(fmt) = read_fmt_sample_rate(&wav)
            && fmt.3 > 0
        {
            let _ = std::fs::remove_dir_all(&dir);
            return fmt;
        }
        assert!(
            Instant::now() < deadline,
            "{rate:?}: 停录后 5 s 内没有可读的 WAV 落盘：{}",
            wav.display()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn record_wav_sample_rate_follows_the_project_rate() {
    // ⚠ Slint 后端一个进程只能初始化一次：两段共用一个 Tier-1 平台，各自新建窗口。
    let tier1 =
        yeban_ui_test_port::render::Tier1Window::install(WINDOW).expect("装 Tier-1 无头平台");

    // 44.1 kHz：修复前是红（落盘仍是 48 kHz），修复后是绿。
    let (rate_44, channels_44, bits_44, bytes_44) = record_one_take(&tier1, SampleRate::Hz44100);
    assert_eq!(rate_44, 44_100, "工程 44.1 kHz ⇒ WAV 头必须写 44.1 kHz");
    assert_eq!(channels_44, 2, "请求立体声、静音源也立体声 ⇒ 2 声道");
    assert_eq!(bits_44, 24, "录音落盘固定 24 bit");
    assert!(bytes_44 > 0, "必须真的录到样本，不能只有空头");

    // 48 kHz：修复前已经是绿；修复后必须保持（零回归）。
    let (rate_48, _, _, bytes_48) = record_one_take(&tier1, SampleRate::Hz48000);
    assert_eq!(rate_48, 48_000, "工程 48 kHz ⇒ WAV 头仍是 48 kHz");
    assert!(bytes_48 > 0, "48 kHz 必须照常录到样本");

    // 无工程：读不到采样率 ⇒ 响亮失败，⛔ 不静默回落 48 kHz 继续录。
    // 文案断言钉死源语言（建窗不走启动路径的 apply_language）。
    let no_project = filled_project();
    let no_project_view = ViewState::from_project(&no_project).expect("投影");
    let no_project_scene = DemoScene::from_view(&no_project_view);
    let no_project_ui =
        host::build_main_window(&no_project_view, &no_project_scene).expect("建无工程窗口");
    host::apply_language(&no_project_ui, Language::ZhCn);
    host::wire_record(
        &no_project_ui,
        None,
        None,
        RecordPlan {
            path: std::env::temp_dir().join("yeban-t2003599-no-project.wav"),
            options: injected_options_48k(),
        },
        Rc::new(SilenceFactory),
        Rc::new(host::UiRecordOutcome),
    );
    no_project_ui.invoke_toggle_record();
    assert!(
        !no_project_ui.get_recording(),
        "读不到工程采样率时 ⛔ 不得起录"
    );
    assert!(
        no_project_ui.get_toast_message().contains("采样率"),
        "界面必须响亮写明采样率读取失败，实得：{}",
        no_project_ui.get_toast_message()
    );
}
