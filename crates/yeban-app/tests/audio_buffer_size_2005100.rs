//! ⭐ **T-FIX-2005100**：音频设置缓冲大小选择控件的**运行期**判据。
//!
//! # 本文件要证的句子
//!
//! 「设置 → 音频」里新增的缓冲档位选择器**真的能切换、真的能持久化、
//! 失败时响亮回滚** —— 在真实活窗口上走一遍宿主接线，不是只对声明：
//!
//! | 判据 | 证的事 |
//! | :--- | :--- |
//! | ①（面板供数） | 打开面板 ⇒ 档位表是 6 档 `64/128/256/512/1024/2048 smp`，当前值 = 工程声明值（`filled_project` 声明 256 帧 ⇒ 下标 2），走带栏读数同步 256；选择器在控件树里、落在面板内、位于状态行上方 |
//! | ②（切换失败响亮回滚） | 有工程、无引擎（`ProductionLoop::without_engine` ⇒ `open_device` 必以 `NoEngine` 失败）时改选 512 ⇒ 设置文件里**没有** `audio_buffer_size` 键（已回滚）、界面下标与走带栏读数回到 256、状态行写明失败与回退、错误级浮动提示可见 |
//! | ③（持久化读回 + 开设备腿修正） | 先存 512 再开面板 ⇒ 下标 3、读数 512；`apply_stored_buffer_size` 按已存值修正 `EngineConfig`（存 512 ⇒ 512，未存 ⇒ 工程声明值） |
//!
//! # 平台约束
//!
//! - `slint::platform::set_platform` 线程局部、每线程一次 ⇒ 每个判据各自建
//!   `LivePort`（测试运行器每判据一线程，与 `audio_settings_text_layout.rs` 同款）。
//! - `YEBAN_SETTINGS_PATH` 是进程级变量 ⇒ 判据之间用 [`ENV_LOCK`] 串行
//!   （与 `tests/settings_write_failure_visible.rs` 同一条纪律）；
//!   每个判据用独立临时目录，跑完删掉。
//! - 真声卡上的「切换成功重开设备」一腿在无声卡 CI 上无法观测：判据 ②
//!   钉住的是同一条处理链的失败分支（存盘 → 重开 → 失败 → 回滚 → 响亮）；
//!   成功分支的设备重开由 `ProductionLoop::open_device` 的既有判据覆盖，
//!   档位值进 `EngineConfig` 由判据 ③ 的 `apply_stored_buffer_size` 钉住。
//!   名义值标注的保留由 `tests/ui_audio_settings_dialog.rs` 的判据 ⑥
//!   （声明面）钉住 —— 无设备打开时状态行是「未接线」行，本来就没有名义值段。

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
    std::env::temp_dir().join(format!("yeban-buffer-5100-{name}-{}", std::process::id()))
}

type Bounds = (i32, i32, u32, u32);

/// 装配一台带权威会话的活窗口：`filled_project`（声明 256 帧）在端口里，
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

fn buffer_labels(ui: &yeban_app::ui::MainWindow) -> Vec<String> {
    ui.get_audio_buffer_size_labels()
        .iter()
        .map(|label| label.to_string())
        .collect()
}

/// ① 面板供数：档位表 6 档、当前值 = 工程声明值 256（下标 2）、读数同步。
#[test]
fn buffer_panel_shows_the_effective_value() {
    let _guard = ENV_LOCK.lock().expect("判据间串行锁");
    let dir = test_dir("panel");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    let _env = TestEnv::new();
    _env.set_settings(&dir.join("settings.json"));

    let (mut live_port, _port, _production) = assemble("buffer-panel-t2005100");
    let ui = live_port.ui().clone_strong();
    ui.invoke_open_audio_settings();

    assert_eq!(
        buffer_labels(&ui),
        [
            "64 smp", "128 smp", "256 smp", "512 smp", "1024 smp", "2048 smp"
        ],
        "档位表必须是 6 档"
    );
    assert_eq!(
        ui.get_audio_buffer_size_index(),
        2,
        "filled_project 声明 256 帧 ⇒ 当前下标 2"
    );
    assert_eq!(
        ui.get_buffer_samples(),
        256,
        "走带栏读数必须同步有效档位 256"
    );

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
    let selector = rect_of("audio-buffer-size-selector");
    let status = rect_of("audio-device-status");
    let panel_bottom = panel.1 + panel.3 as i32;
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
    let _ = std::fs::remove_dir_all(&dir);
}

/// ② 切换失败响亮回滚：改选 512（无引擎 ⇒ 重开必败）⇒ 设置无键、下标与读数回 256、状态行与错误提示写明失败。
#[test]
fn buffer_pick_rolls_back_loudly_when_device_open_fails() {
    let _guard = ENV_LOCK.lock().expect("判据间串行锁");
    let dir = test_dir("rollback");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    let settings_path = dir.join("settings.json");
    let _env = TestEnv::new();
    _env.set_settings(&settings_path);

    let (live_port, _port, _production) = assemble("buffer-rollback-t2005100");
    let ui = live_port.ui().clone_strong();
    ui.invoke_open_audio_settings();
    assert_eq!(
        ui.get_audio_buffer_size_index(),
        2,
        "改选前下标 2（256 帧）"
    );

    ui.invoke_audio_buffer_size_picked(3); // 512 帧

    let saved = std::fs::read_to_string(&settings_path).unwrap_or_default();
    assert!(
        !saved.contains("audio_buffer_size"),
        "重开失败必须回滚设置写回（文件里不能留 audio_buffer_size 键），实际文件：{saved}"
    );
    assert_eq!(
        ui.get_audio_buffer_size_index(),
        2,
        "重开失败必须把界面下标滚回 256 帧"
    );
    assert_eq!(
        ui.get_buffer_samples(),
        256,
        "重开失败必须把走带栏读数滚回 256"
    );
    let status = ui.get_audio_device_status().to_string();
    assert!(
        status.contains("切换缓冲大小失败") && status.contains("已回退到原档位"),
        "状态行必须写明失败与回退，实际：{status}"
    );
    assert!(
        ui.get_show_floating_toast() && ui.get_toast_is_error(),
        "重开失败必须弹错误级浮动提示"
    );
    assert!(
        ui.get_toast_message()
            .to_string()
            .contains("切换缓冲大小失败"),
        "浮动提示文案必须点名切换失败，实际：{}",
        ui.get_toast_message()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// ③ 持久化读回 + 开设备腿修正：先存 512 再开面板 ⇒ 下标 3、读数 512；`apply_stored_buffer_size` 按已存值修正配置。
#[test]
fn stored_buffer_size_is_read_back_on_panel_open() {
    let _guard = ENV_LOCK.lock().expect("判据间串行锁");
    let dir = test_dir("persist");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    let _env = TestEnv::new();
    _env.set_settings(&dir.join("settings.json"));

    let project = yeban_model::samples::filled_project();
    // 开设备腿的修正：未存 ⇒ 工程声明值 256；已存 512 ⇒ 512。
    let config = EngineConfig::from_project(&project);
    assert_eq!(config.block_frames, 256, "filled_project 声明 256 帧");
    assert_eq!(
        host::apply_stored_buffer_size(config).block_frames,
        256,
        "未存档位时开设备腿用工程声明值"
    );
    yeban_app::settings::save_audio_buffer_size(Some(512));
    let config = EngineConfig::from_project(&project);
    assert_eq!(
        host::apply_stored_buffer_size(config).block_frames,
        512,
        "已存 512 时开设备腿用已存档位"
    );

    // 面板读回：再开面板 ⇒ 下标 3、读数 512。
    let (live_port, _port, _production) = assemble("buffer-persist-t2005100");
    let ui = live_port.ui().clone_strong();
    ui.invoke_open_audio_settings();
    assert_eq!(
        ui.get_audio_buffer_size_index(),
        3,
        "已存 512 时面板下标必须是 3"
    );
    assert_eq!(
        ui.get_buffer_samples(),
        512,
        "已存 512 时走带栏读数必须是 512"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
