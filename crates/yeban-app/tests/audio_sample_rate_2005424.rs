//! ⭐ **T-FIX-2005424**：音频设置采样率显示与切换入口的**运行期**判据。
//!
//! # 本文件要证的句子
//!
//! 「设置 → 音频」里新增的采样率区段**真的显示读数、真的在不一致时点名两侧数值、
//! 切换入口真的按设备能力分流、失败时响亮回滚** —— 在真实活窗口上走一遍宿主接线，不是只对声明：
//!
//! | 判据 | 证的事 |
//! | :--- | :--- |
//! | ①（纯函数） | 选项文本/下标换算/读数行/不一致提示/不支持文案五条纯函数按口径出值（不一致点名两侧数值；一致/缺失不提示） |
//! | ②（面板供数与几何） | 打开面板 ⇒ 读数行是「工程 48000 Hz · 设备 未接线」（`filled_project` 声明 48000 Hz，无引擎 ⇒ 无设备率）；选项与“不支持切换”文案二选一、互斥；标签/读数/提示落在面板内、位于状态行上方；说明行仍在面板内 |
//! | ③（切换失败响亮回滚） | 有工程、无引擎（`ProductionLoop::without_engine` ⇒ `open_device` 必以 `NoEngine` 失败）时改选「跟随工程」⇒ 设置文件里**仍有** `audio_sample_rate` 键（已回滚）、状态行写明失败与回退、错误级浮动提示可见 |
//! | ④（持久化读回 + 开设备腿修正） | 先存 44100 再开面板 ⇒ 下标/读数一致；`apply_stored_sample_rate` 按已存值修正 `EngineConfig`（存 44100 ⇒ 44100，未存 ⇒ 工程声明值；野值文件 ⇒ 工程声明值）；覆盖只改设备腿请求率，不改工程 |
//!
//! # 平台约束
//!
//! - `slint::platform::set_platform` 线程局部、每线程一次 ⇒ 每个判据各自建
//!   `LivePort`（测试运行器每判据一线程，与 `audio_settings_text_layout.rs` 同款）。
//! - `YEBAN_SETTINGS_PATH` 是进程级变量 ⇒ 判据之间用 [`ENV_LOCK`] 串行
//!   （与 `tests/settings_write_failure_visible.rs` 同一条纪律）；
//!   每个判据用独立临时目录，跑完删掉。
//! - 真声卡上的「切换成功重开设备」一腿在无声卡 CI 上无法观测：判据 ③
//!   钉住的是同一条处理链的失败分支（存盘 → 重开 → 失败 → 回滚 → 响亮）；
//!   成功分支的设备重开由 `ProductionLoop::open_device` 的既有判据覆盖，
//!   覆盖值进 `EngineConfig` 由判据 ④ 的 `apply_stored_sample_rate` 钉住。
//! - 判据 ② 的选项表依赖本机声卡枚举（无声卡 CI 上为空）：断言按“选项/文案
//!   二选一互斥”写，不硬钉具体有几档；读数行只依赖工程与引擎腿，与声卡无关。

use std::cell::RefCell;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;

use slint::{ComponentHandle as _, Model as _};
use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::host::{self, ProductionLoop};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_engine::device::EngineConfig;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort as _};

const NOW_MS: u64 = 1_700_000_000_000;

/// 进程级设置路径环境变量的串行锁（见文件头说明）。
static ENV_LOCK: Mutex<()> = Mutex::new(());

/// 设置路径环境变量的 RAII 守卫（`Drop` 时恢复原值）。
///
/// SAFETY（Rust 2024 的 `set_var` 是 `unsafe`）：本文件的全部 env 判据都先拿
/// [`ENV_LOCK`]，且调用方持有锁的期间本测试二进制里没有其它线程读这个变量；
/// `Drop` 在同一把锁内恢复。
struct TestEnv {
    previous_settings: Option<OsString>,
}

impl TestEnv {
    /// ⚠ 调用方**必须**先持有 [`ENV_LOCK`]（本函数不再锁一次：那是同一把非重入锁）。
    fn new() -> Self {
        Self {
            previous_settings: std::env::var_os(yeban_app::settings::SETTINGS_PATH_ENV),
        }
    }

    fn set_settings(&self, path: &Path) {
        // SAFETY: 调用方持有 ENV_LOCK；本测试进程内没有其它线程读这个变量。
        unsafe {
            std::env::set_var(yeban_app::settings::SETTINGS_PATH_ENV, path);
        }
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        // SAFETY: 守卫比调用方的 ENV_LOCK 先析构（同一测试内后声明者先 drop），
        // 且恢复的是进入时读到的原值。
        unsafe {
            match &self.previous_settings {
                Some(value) => std::env::set_var(yeban_app::settings::SETTINGS_PATH_ENV, value),
                None => std::env::remove_var(yeban_app::settings::SETTINGS_PATH_ENV),
            }
        }
    }
}

/// 每个判据一个独立临时目录（用例名 + 进程号区分，跑完删掉）。
fn test_dir(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("yeban-rate-5424-{name}-{}", std::process::id()))
}

type Bounds = (i32, i32, u32, u32);

/// 装配一台带权威会话的活窗口：`filled_project`（声明 48000 Hz）在端口里，
/// 生产循环是无引擎形态（`open_device` 必失败 ⇒ 回滚分支可观测）。
/// 调用方必须已持有 [`ENV_LOCK`] 并设好 `YEBAN_SETTINGS_PATH`。
fn assemble(
    tag: &str,
) -> (
    LivePort<MainWindow>,
    Rc<UndoPort>,
    Rc<RefCell<ProductionLoop>>,
) {
    let project = yeban_model::samples::filled_project();
    let port = Rc::new(UndoPort::new(
        UndoSession::open(tag, "yeban-app", project.clone(), NOW_MS).expect("打开会话"),
    ));
    let production = Rc::new(RefCell::new(ProductionLoop::without_engine()));
    let demo = demo_project();
    let view = ViewState::from_project(&demo).expect("演示工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let live_port = LivePort::new(Size::new(1280, 800), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let ui = live_port.ui().clone_strong();
    // 与产品进程 `main.rs` 相同的装配顺序：先建窗、后接音频面板。
    host::wire_audio_settings(&ui, Rc::clone(&production), Rc::clone(&port));
    (live_port, port, production)
}

fn rate_labels(ui: &yeban_app::ui::MainWindow) -> Vec<String> {
    ui.get_audio_sample_rate_labels()
        .iter()
        .map(|label| label.to_string())
        .collect()
}

/// ① 纯函数：选项文本/下标换算/读数行/不一致提示/不支持文案。
#[test]
fn sample_rate_pure_functions_follow_the_contract() {
    // 选项文本：首项恒为跟随工程（带工程率），其后按支持表升序列出标准率。
    assert_eq!(
        host::audio_sample_rate_labels(&[44_100, 48_000], 48_000),
        ["跟随工程（48000 Hz）", "44100 Hz", "48000 Hz"],
        "选项表首项必须是跟随工程"
    );
    assert_eq!(
        host::audio_sample_rate_labels(&[], 48_000),
        ["跟随工程（48000 Hz）"],
        "支持表为空时选项表只剩跟随工程（面板改写不支持文案）"
    );
    // 下标换算：已存率在表里 ⇒ 1 + 位置；未存/不在表里 ⇒ 0（跟随工程）。
    assert_eq!(host::audio_sample_rate_index(None, &[44_100, 48_000]), 0);
    assert_eq!(
        host::audio_sample_rate_index(Some(44_100), &[44_100, 48_000]),
        1
    );
    assert_eq!(
        host::audio_sample_rate_index(Some(48_000), &[44_100, 48_000]),
        2
    );
    assert_eq!(
        host::audio_sample_rate_index(Some(96_000), &[44_100, 48_000]),
        0,
        "已存率当前设备不支持 ⇒ 回落到跟随工程"
    );
    // 读数行：两侧并列，缺失明说。
    assert_eq!(
        host::audio_sample_rate_text(Some(48_000), Some(48_000)),
        "工程 48000 Hz · 设备 48000 Hz"
    );
    assert_eq!(
        host::audio_sample_rate_text(Some(48_000), None),
        "工程 48000 Hz · 设备 未接线"
    );
    assert_eq!(
        host::audio_sample_rate_text(None, None),
        "工程 — · 设备 未接线"
    );
    // 不一致提示：只在两侧到齐且不等时出声，且点名两侧数值。
    assert_eq!(
        host::audio_sample_rate_notice(Some(48_000), Some(44_100)),
        "采样率不一致：工程 48000 Hz，设备 44100 Hz，正在实时转换"
    );
    assert_eq!(
        host::audio_sample_rate_notice(Some(48_000), Some(48_000)),
        "",
        "一致时不提示"
    );
    assert_eq!(
        host::audio_sample_rate_notice(Some(48_000), None),
        "",
        "设备未接线时不提示"
    );
    assert_eq!(
        host::audio_sample_rate_notice(None, Some(44_100)),
        "",
        "无工程时不提示"
    );
    // 不支持文案：无设备 / 率不足两个 ⇒ 写明；≥2 个率 ⇒ 空串（显示选择器）。
    assert_eq!(
        host::audio_sample_rate_unsupported_text(false, 0),
        "无输出设备，无法切换采样率"
    );
    assert_eq!(
        host::audio_sample_rate_unsupported_text(true, 1),
        "此设备不支持切换采样率"
    );
    assert_eq!(
        host::audio_sample_rate_unsupported_text(true, 2),
        "",
        "两个率以上即可切换"
    );
}

/// ② 面板供数与几何：读数行、不一致提示、选项/文案二选一、区段落在面板内且在状态行上方。
#[test]
fn sample_rate_panel_shows_readout_and_switches_by_device_capability() {
    let _guard = ENV_LOCK.lock().expect("判据间串行锁");
    let dir = test_dir("panel");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    let _env = TestEnv::new();
    _env.set_settings(&dir.join("settings.json"));

    let (mut live_port, _port, _production) = assemble("sample-rate-panel-t2005424");
    let ui = live_port.ui().clone_strong();
    ui.invoke_open_audio_settings();

    // 读数行只依赖工程与引擎腿：filled_project 声明 48000 Hz，无引擎 ⇒ 设备未接线。
    assert_eq!(
        ui.get_audio_sample_rate_text().to_string(),
        "工程 48000 Hz · 设备 未接线",
        "读数行必须并列工程率与设备实际率"
    );
    assert_eq!(
        ui.get_audio_sample_rate_notice().to_string(),
        "",
        "设备未接线时不一致提示必须为空"
    );
    // 选项与“不支持切换”文案二选一、互斥（有几档依赖本机声卡，不硬钉）。
    let labels = rate_labels(&ui);
    let unsupported = ui.get_audio_sample_rate_unsupported().to_string();
    if labels.is_empty() {
        assert!(
            !unsupported.is_empty(),
            "选项为空时必须写明不支持切换的原因"
        );
        assert_eq!(ui.get_audio_sample_rate_index(), 0, "无选项时下标回落到 0");
    } else {
        assert_eq!(
            labels[0], "跟随工程（48000 Hz）",
            "选项表首项必须是跟随工程（带工程率）"
        );
        assert_eq!(
            ui.get_audio_sample_rate_index(),
            0,
            "未存覆盖时下标 0（跟随工程）"
        );
        assert_eq!(unsupported, "", "可切换时不支持文案必须为空");
    }

    live_port.refresh_tree(None).expect("必须能抓控件树");
    let rect_of = |id: &str| -> Bounds {
        let node = live_port
            .tree()
            .find_by_id(id)
            .unwrap_or_else(|| panic!("控件树里找不到 `{id}`"));
        let b = node.bounds.expect("运行时节点必须有包围盒");
        (b.x, b.y, b.width, b.height)
    };
    let panel = rect_of("audio-settings-panel");
    let label = rect_of("audio-sample-rate-label");
    let text = rect_of("audio-sample-rate-text");
    let notice = rect_of("audio-sample-rate-notice");
    let status = rect_of("audio-device-status");
    let explainer = rect_of("audio-settings-explainer");
    let panel_bottom = panel.1 + panel.3 as i32;
    for (name, rect) in [
        ("采样率标签", label),
        ("采样率读数", text),
        ("不一致提示", notice),
    ] {
        assert!(
            rect.1 + rect.3 as i32 <= panel_bottom,
            "{name}必须完整落在面板内：bottom={} panel_bottom={}",
            rect.1 + rect.3 as i32,
            panel_bottom
        );
        assert!(
            rect.1 + rect.3 as i32 <= status.1,
            "{name}必须在状态行上方：bottom={} status_y={}",
            rect.1 + rect.3 as i32,
            status.1
        );
    }
    // 选择器（可切换时可见）与不支持文案（不可切换时可见）各占同一位置，
    // 都在读数行上方、面板内。
    if labels.is_empty() {
        let unsupported_rect = rect_of("audio-sample-rate-unsupported");
        assert!(
            unsupported_rect.1 + unsupported_rect.3 as i32 <= status.1,
            "不支持文案必须在状态行上方"
        );
    } else {
        let selector = rect_of("audio-sample-rate-selector");
        assert!(
            selector.1 + selector.3 as i32 <= panel_bottom,
            "选择器必须完整落在面板内：bottom={} panel_bottom={}",
            selector.1 + selector.3 as i32,
            panel_bottom
        );
        assert!(
            selector.1 + selector.3 as i32 <= status.1,
            "选择器必须在状态行上方：selector_bottom={} status_y={}",
            selector.1 + selector.3 as i32,
            status.1
        );
    }
    assert!(
        explainer.1 + explainer.3 as i32 <= panel_bottom,
        "说明行被下移后仍须完整落在面板内：bottom={} panel_bottom={}",
        explainer.1 + explainer.3 as i32,
        panel_bottom
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// ③ 切换失败响亮回滚：先存 44100 覆盖，再改选「跟随工程」（无引擎 ⇒ 重开必败）
/// ⇒ 设置里仍有原覆盖键、状态行写明失败与回退、错误级浮动提示可见。
#[test]
fn sample_rate_pick_rolls_back_loudly_when_device_open_fails() {
    let _guard = ENV_LOCK.lock().expect("判据间串行锁");
    let dir = test_dir("rollback");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    let settings_path = dir.join("settings.json");
    let _env = TestEnv::new();
    _env.set_settings(&settings_path);

    // 先存一个覆盖，再开面板、再改选跟随工程。
    yeban_app::settings::save_audio_sample_rate(Some(44_100));
    let (live_port, _port, _production) = assemble("sample-rate-rollback-t2005424");
    let ui = live_port.ui().clone_strong();
    ui.invoke_open_audio_settings();

    ui.invoke_audio_sample_rate_picked(0); // 跟随工程（清除覆盖）

    let saved = std::fs::read_to_string(&settings_path).unwrap_or_default();
    assert!(
        saved.contains("\"audio_sample_rate\": 44100"),
        "重开失败必须回滚设置写回（文件里必须留原覆盖 44100），实际文件：{saved}"
    );
    let status = ui.get_audio_device_status().to_string();
    assert!(
        status.contains("切换采样率失败") && status.contains("已回退到原采样率"),
        "状态行必须写明失败与回退，实际：{status}"
    );
    assert!(
        ui.get_show_floating_toast() && ui.get_toast_is_error(),
        "重开失败必须弹错误级浮动提示"
    );
    assert!(
        ui.get_toast_message()
            .to_string()
            .contains("切换采样率失败"),
        "浮动提示文案必须点名切换失败，实际：{}",
        ui.get_toast_message()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// ④ 持久化读回 + 开设备腿修正：先存 44100 ⇒ 开设备腿用 44100；未存 ⇒ 工程声明值；
/// 野值文件 ⇒ 工程声明值；覆盖只改设备腿请求率，不改工程。
#[test]
fn stored_sample_rate_is_read_back_and_applied_to_device_leg() {
    let _guard = ENV_LOCK.lock().expect("判据间串行锁");
    let dir = test_dir("persist");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    let settings_path = dir.join("settings.json");
    let _env = TestEnv::new();
    _env.set_settings(&settings_path);

    let project = yeban_model::samples::filled_project();
    assert_eq!(
        project.audio_config.sample_rate.hz(),
        48_000,
        "filled_project 声明 48000 Hz"
    );
    // 未存 ⇒ 工程声明值。
    let config = EngineConfig::from_project(&project);
    assert_eq!(config.sample_rate, 48_000);
    assert_eq!(
        host::apply_stored_sample_rate(config).sample_rate,
        48_000,
        "未存覆盖时开设备腿用工程声明值"
    );
    // 已存 44100 ⇒ 44100；工程本身不动。
    yeban_app::settings::save_audio_sample_rate(Some(44_100));
    let config = EngineConfig::from_project(&project);
    assert_eq!(
        host::apply_stored_sample_rate(config).sample_rate,
        44_100,
        "已存 44100 时开设备腿用已存覆盖"
    );
    assert_eq!(
        project.audio_config.sample_rate.hz(),
        48_000,
        "覆盖只改设备腿请求率，⛔ 不改工程声明值"
    );
    // 野值文件（非标准率 44000）⇒ 当作没存过。
    std::fs::write(&settings_path, r#"{"version":1,"audio_sample_rate":44000}"#)
        .expect("写野值设置");
    let config = EngineConfig::from_project(&project);
    assert_eq!(
        host::apply_stored_sample_rate(config).sample_rate,
        48_000,
        "野值覆盖不认，回落到工程声明值"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
