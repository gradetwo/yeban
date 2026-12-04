//! **导出 WAV 的时长缺省 = 工程可闻末端**（`D-UI-28`）—— 端到端判据。
//!
//! ## 本文件要证的句子
//!
//! 打开「导出 WAV」弹窗时，**时长那一格自动填上整首曲子的长度**（而不是写死 8 秒），
//! 于是"按缺省点导出"产出的是**全曲**；用户改过的那一格重开时逐字保留；清空它 ⇒ 重新
//! 播种；没有内容的工程 ⇒ ⛔ 不编一个假数。
//!
//! ## 为什么缺口是真的（不是审美问题）
//!
//! `ui/dialogs/export_wav_dialog.slint` 原来在**两处**写死 `seconds: "8"`（根属性与对话框
//! 自己的 `in-out`）。一份几分钟的工程，创作者点开弹窗、什么都不改、按「导出」⇒ 拿到
//! 8 秒的片段，**界面上没有任何地方说这件事**。这是"UI 看起来能用、实际会静默毁掉产物"
//! 的那一类缺口。
//!
//! ## 为什么补在宿主、不补在 `resolve`
//!
//! [`yeban_app::export_wav::WavExportOptions::resolve`] 的 8 秒缺省是三方**底层共用**
//! 的那一份，五处既有判据把 `frames=384000` 钉在上面。播种落在"打开弹窗"这一刻 ⇒
//! 共用口径一位不改，GUI 行为逐字节不变。T-FIX-360 起 CLI 也在**调用方**按同一末端
//! 推导（不再借产品默认保字节），但 ⛔ 不改本函数。
//!
//! ## `T-FIX-2003005` 恢复说明（本文件曾被退化成"只证助手函数"）
//!
//! 退化形态：`#[test]` 体只剩对 `export_wav::project_audible_end_seconds` 的三条
//! 断言（有末端 ⇒ 值有限为正、等于手算、空工程 ⇒ `None`）。那三条**全在助手函数内部**，
//! 宿主 `host.rs::on_open_export_wav` 哪天不再播种、或退回写死 8 秒，它们**照样全绿** ——
//! 判据钉的是"公式对不对"，不是"打开弹窗后那一格真的变成全曲、按缺省导出真的产出全曲"。
//!
//! 恢复后的判据全部走**活窗口 + 真宿主回调 + 真落盘文件**（`invoke_open_export_wav()` /
//! `KeyCode::Return` / 解析 WAV 头），⛔ 不读源码、⛔ 不调被测助手函数来自证：
//!
//! | 判据 | 证的事 |
//! | :--- | :--- |
//! | ①（未打开） | 时长格初始为**空串**（⛔ 不再是 `"8"`） |
//! | ②（打开播种） | `invoke_open_export_wav()` ⇒ 该格变成**末端三位小数**，且**等于测试侧独立重算值**（末端 tick → `frames_at_tick` 分段累加 → 秒 → 毫秒向上取整；⛔ 不调 `project_audible_end_seconds` 对账，那会变成"助手和自己相等"的循环） |
//! | ③（按缺省导出 = 全曲） | 打开后**一格都不改**、真按 `Return` 导出 ⇒ 落盘帧数与可闻末端帧数**相差 ≤ 100 ms**。⭐ 这条同时是红对照：退回"写死 8 秒"⇒ 写死 8 秒 = 384000 帧，而 `filled_project` 末端只有 7.387 s（354545 帧，7680 tick @128 + 7680 tick @132 分段），差 0.61 s ⇒ 落在 100 ms 容差外，当场红；不再播种 ⇒ 空串落回后端 8 秒缺省，同样红 |
//! | ④（用户值保留） | 该格填 `0.5` ⇒ 关 → 重开，**仍是** `0.5`（⛔ 不被宿主覆盖） |
//! | ⑤（清空重播） | 该格清成空串 ⇒ 关 → 重开，回到同一个末端值（⇒ "保留用户值"⛔ 不是"永远不再播种"） |
//! | ⑥（空工程不编数） | 空工程（只有母线轨 ⇒ 末端 0）⇒ 打开弹窗后该格**仍为空**，⛔ 不播一个算出来的假值（单开一个 `#[test]`：平台每线程只能装配一次，与 ①–⑤ 不能同住一个测试） |
//!
//! ## 未覆盖（如实登记）
//!
//! * 「工程变长 ⇒ 重开刷新」与「超一小时上限」两条要靠提交 `Op::SetTempo` / 造 4735 秒
//!   工程，本恢复版**没有**纳入：前者需要撤销端口提交 Op 的活窗口夹具，后者要一次
//!   172.8 M 帧的导出。两者都在 CI 里没意义；刷新口径由 ⑤（"无人动过 ⇒ 重新播种"）
//!   与 `host.rs` 的 `untouched` 判定共同覆盖，上限口径由
//!   `tests/project_audible_end_parity.rs` 的等价判据覆盖。
//!
//! ## 平台约束
//!
//! `slint::platform::set_platform` 是线程局部的，且每个线程只能装配一次 ⇒
//! 本文件两个 `#[test]` 各装一个窗口（`cargo test` 默认每测试一个线程），
//! ⛔ 不要在同一测试里装两次 —— 见 `crates/yeban-ui-test-port/src/render.rs` 的线程约束一节。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
// 本判据只用到 `live_surface.rs` 的一部分 ⇒ 其余项在本测试目标里是 dead_code
// （`-D warnings` 会判红）。同款见 `tests/a11y_screen_reader.rs`。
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
use yeban_ui_test_port::UiTestPort as _;
use yeban_ui_test_port::port::{KeyCode, Permission};
use yeban_ui_test_port::render::report_line;

/// 会话打开时刻（与 `tests/ui_export_dialog.rs` 同一个夹具常量）。
const NOW_MS: u64 = 1_700_000_000_000;

/// 播种读数与真导出帧数之间允许的偏差（100 ms）。
///
/// 播种文本保留三位小数（毫秒向上取整），所以落盘帧数只会**略多于**末端帧数；
/// 100 ms 的窗口足够容纳这次取整，又远小于"写死 8 秒"造成的 0.6 s 缺口 ⇒
/// 红对照（退回写死时长）落在窗口外，红得干净。
const LENGTH_TOLERANCE_SECONDS: f64 = 0.1;

/// 测试产物落在临时目录里（`Drop` 时清理，**绝不污染仓库**）。
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-d-ui-28-{tag}-{}-{}",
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

/// 活窗口 + 真撤销端口（⛔ 不能用 `..Default::default()` 的 `undo: None`：
/// 秒数播种（`audible_end_seconds`）与导出（`on_export_wav` 读工程）都要它；
/// 生产 GUI 在 `main.rs` 传的也是 `Some(undo_port)`）。
fn build(project: &YebanProjectV1) -> live::LiveUi {
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<d-ui-28>", "yeban-app", project.clone(), NOW_MS)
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

/// 测试侧**独立**手算的可闻末端秒数（三位小数，与宿主播种格式同口径）。
///
/// ⛔ 刻意不调 `export_wav::project_audible_end_seconds`：那是被测链路的助手，
/// 用它算期望值就变成"助手等于自己"，宿主哪天不播种也红不了（本文件退化形态的教训）。
fn expected_seconds_text(project: &YebanProjectV1) -> String {
    let end_tick = ViewState::from_project(project)
        .expect("夹具必须能投影")
        .audible_end_tick();
    assert!(end_tick > 0, "填充工程必须有可闻末端");
    // 独立重算：末端 tick → 帧（分段 tempo 累加，只取整一次）→ 秒 → 毫秒**向上**取整。
    // ⛔ 不调 `project_audible_end_seconds`（被测链路）自证。
    let hz = project.sample_rate().hz();
    let frames = project
        .tempo()
        .frames_at_tick(end_tick, yeban_model::PPQ, hz)
        .expect("末端必须能换算成帧");
    let seconds = frames as f64 / f64::from(hz);
    assert!(seconds.is_finite() && seconds > 0.0, "秒数必须有限且为正");
    assert!(seconds < 3600.0, "本夹具不该撞一小时上限");
    format!("{:.3}", (seconds * 1000.0).ceil() / 1000.0)
}

fn press(live: &mut live::LiveUi, key: KeyCode) {
    live.dispatch_key_press(key)
        .expect("按键注入必须落到活窗口（Interactive 档）");
}

/// 打开 → 关 → 再打开（只走真宿主回调，⛔ 不直接 `set_` 属性）。
fn reopen(ui: &yeban_app::ui::MainWindow) {
    ui.invoke_close_export_wav();
    assert!(!ui.get_export_wav_open(), "关闭回调必须关掉弹窗");
    ui.invoke_open_export_wav();
    assert!(ui.get_export_wav_open(), "再打开必须重新打开弹窗");
}

/// 落盘 WAV 的文件头读数（`frames` = 数据字节 / 每帧字节）。
struct WavInfo {
    sample_rate: u32,
    bits: u16,
    channels: u16,
    frames: u64,
}

fn wav_info(path: &Path) -> WavInfo {
    let bytes = std::fs::read(path)
        .unwrap_or_else(|error| panic!("读导出的 WAV {}: {error}", path.display()));
    assert!(
        bytes.len() >= 44,
        "WAV 文件头至少 44 字节：{}",
        path.display()
    );
    assert_eq!(&bytes[0..4], b"RIFF", "必须是 RIFF 容器");
    assert_eq!(&bytes[8..12], b"WAVE", "必须是 WAVE");
    let mut offset = 12;
    let mut info = WavInfo {
        sample_rate: 0,
        bits: 0,
        channels: 0,
        frames: 0,
    };
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let body = offset + 8;
        match id {
            b"fmt " => {
                info.channels = u16::from_le_bytes(bytes[body + 2..body + 4].try_into().unwrap());
                info.sample_rate =
                    u32::from_le_bytes(bytes[body + 4..body + 8].try_into().unwrap());
                info.bits = u16::from_le_bytes(bytes[body + 14..body + 16].try_into().unwrap());
            }
            b"data" => {
                let frame_bytes = usize::from(info.channels) * usize::from(info.bits) / 8;
                assert!(frame_bytes > 0, "fmt 块必须先于 data 块出现");
                info.frames = (size / frame_bytes) as u64;
            }
            _ => {}
        }
        offset = body + size + (size % 2);
    }
    assert!(info.sample_rate > 0, "WAV 文件头里必须有采样率");
    assert!(info.frames > 0, "WAV 数据块必须非空");
    info
}

/// 导出跑在工作线程：有界轮询，等文件落盘且大小稳定（写盘中途的大小会变）。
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
            "导出超时（{}s）：{} 始终没落盘或一直没写完",
            timeout.as_secs(),
            path.display()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 逐格 `Tab` 把焦点送到「导出」格（`export_wav_dialog.slint` 的 `focused-control` 顺序：
/// 路径 → 采样率 → 位深 → 时长 → 限制器 → 导出）。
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

#[test]
fn the_export_length_field_seeds_from_the_audible_end_of_the_project() {
    let project = yeban_model::samples::filled_project();
    let expected = expected_seconds_text(&project);
    let scratch = Scratch::new("seed");
    let mut live = build(&project);
    let ui = live.ui().clone_strong();

    // ① 未打开：时长格是**空串**（⛔ 不是 `"8"`）。
    assert_eq!(
        ui.get_export_wav_seconds().as_str(),
        "",
        "弹窗没打开时时长格必须是空串（⛔ 不许预置 8 秒）"
    );

    // ② 打开播种：等于测试侧独立手算值。
    ui.invoke_open_export_wav();
    assert!(ui.get_export_wav_open(), "宿主入口必须打开导出弹窗");
    assert_eq!(
        ui.get_export_wav_seconds().as_str(),
        expected.as_str(),
        "打开弹窗必须播种为工程可闻末端（独立重算 {expected}）"
    );

    // ③ 一格不改，真按「导出」⇒ 落盘帧数与末端帧数相差 ≤ 100 ms。
    let out = scratch.join("seeded.wav");
    ui.set_export_wav_path(out.to_string_lossy().into_owned().into());
    focus_export_button(&mut live, &ui);
    press(&mut live, KeyCode::Return);
    let info = wait_for_wav(&out, Duration::from_secs(120));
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
        "按缺省导出必须覆盖到末端（落盘 {} 帧 < 末端 {end_frames} 帧 ⇒ 尾巴被截断）",
        info.frames
    );
    assert!(
        info.frames <= end_frames + tolerance,
        "按缺省导出必须**就是**全曲长度：落盘 {} 帧 vs 末端 {end_frames} 帧（容差 {tolerance} 帧）\
         ⇒ 差这么多说明时长格没被播种（写死 8 秒 = {} 帧）",
        info.frames,
        u64::from(info.sample_rate) * 8
    );
    report_line(&format!(
        "d-ui-28: seeded={expected} frames={} end_frames={end_frames} rate={}",
        info.frames, info.sample_rate
    ));
    assert!(ui.get_export_wav_open(), "导出后弹窗仍开着");

    // ④ 用户改过的值重开时逐字保留。
    ui.set_export_wav_seconds("0.5".into());
    // 程序化写入等价于用户手改：`edited` 只在真实键入时翻转 auto 旗标，
    // 判据直接写属性时必须显式落同一语义（否则重开会按“未改”重新播种）。
    ui.set_export_wav_seconds_auto(false);
    reopen(&ui);
    assert_eq!(
        ui.get_export_wav_seconds().as_str(),
        "0.5",
        "用户填的值重开时必须保留（⛔ 被宿主覆盖）"
    );

    // ⑤ 清空 ⇒ 重新播种（"保留用户值"⛔ 不是"永远不再播种"）。
    ui.set_export_wav_seconds("".into());
    reopen(&ui);
    assert_eq!(
        ui.get_export_wav_seconds().as_str(),
        expected.as_str(),
        "清空后重开必须重新播种为可闻末端"
    );

    report_line("d-ui-28: empty/seed/export/preserve/reseed ok");
}

#[test]
fn an_empty_project_seeds_nothing_and_leaves_the_field_blank() {
    let project = yeban_model::samples::default_project();
    let mut live = build(&project);
    let ui = live.ui().clone_strong();

    assert_eq!(
        ui.get_export_wav_seconds().as_str(),
        "",
        "空工程的时长格起点是空串"
    );
    ui.invoke_open_export_wav();
    assert!(ui.get_export_wav_open(), "宿主入口必须打开导出弹窗");
    assert_eq!(
        ui.get_export_wav_seconds().as_str(),
        "",
        "空工程（末端 0）⇒ ⛔ 不播一个算出来的假数，留空让后端 8 秒缺省生效"
    );
    report_line("d-ui-28: empty-project not-seeded ok");
}
