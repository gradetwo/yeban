//! `D-EX-1`：导出**母线限制器**在 GUI 里可达，并且它真的在母带上工作过。
//!
//! # 缺陷的两半（都在创作轮实测到，登记于 `docs/DEVELOPMENT_LEDGER.md`）
//!
//! | 半 | 修前 | 修后 |
//! | :--- | :--- | :--- |
//! | **能力到不了界面** | `WavExportOptions.limiter` 一直在：CLI `--limiter`、MCP `yeban_render{limiter}`、`render_core` 都消费它 —— ⛔ 只有 GUI 的导出面没有这个开关，人在窗口里**永远**导出一个不限制的版本，还以为导出＝听到的那个 | 对话框第五格 `export-wav-limiter-switch`；宿主在 `WavExportOptions::resolve()` **之后**赋 `wav_options.limiter`（⛔ 不给 `resolve()` 加形参：那是 GUI 与 CLI **共用**的唯一口径处，加形参会把"两边缺省逐字节相同"拆成两份） |
//! | **读数只在削波时发** | `true_peak_dbtp` / `headroom_db` / `limiter_reductions` 早就算好了，⛔ 却拴在 `if let Some(note) = clipping_note()` 上 ⇒ "贴轨但没削平"那一格一片空白（实测：引擎自报 `headroomDb = 5.18e-07`，GUI 回执里什么都没有） | 四条读数**恒发**，发在 `clipping_note` **之前**（长文案的门一位未动，⛔ 不削波仍不发它） |
//!
//! # 判据（四臂，其中①②各含一条字节自比）＋ 一条不开窗口的纯函数臂
//!
//! | 判据 | 钉住的事实 |
//! | :--- | :--- |
//! | ①（关） | GUI 导出过载工程 ⇒ 回执**逐字** ＝ `wav_export_receipt(off 报告, 路径, false) ＋ clipping_note`；`limiter=off`、`limiter_reductions=0`；产物 sha256 ＝ 同一次运行**直接调用** `export_wav`（`limiter:false`）的产物（自比） |
//! | ②（开） | 同一装配、同一工程，只把根属性翻真 ⇒ 回执**逐字** ＝ `wav_export_receipt(on 报告, 路径, true)`（⛔ 没有 `clipping_note`）；且 **`limiter_reductions > 0`**、**`clipped_samples == 0`**、`true_peak_dbtp` 比关那一臂**低**；产物 sha256 ＝ 直接调用（`limiter:true`）的产物 |
//! | ③（不是装饰） | 两条臂的产物 sha256 **不相等** ⇒ 勾选框改的是母带，不是回执上的一个字 |
//! | ④（关回去） | 把开关再翻回假 ⇒ 产物与 ① **逐字节相同**、回执同形（只有路径不同）⇒ 它是**每次调用**的修饰量，⛔ 不留在链路上、⛔ 不写进工程（**模型侧**读数：`port.fingerprint()` 与 `port.records().len()` 一位不变 —— ⛔ 不是界面那个 `undo-commit-count`，它的唯一写者根本不经过导出这条路） |
//!
//! ## 为什么 ② 断的是"压过 N > 0 个样本"，不是"峰值 ≤ 阈值"
//!
//! `yeban-dsp/src/limiter.rs` 的 `reduction_count` 文档自己警告过：只断言"峰值 ≤ 阈值"
//! 在**从未越阈值**的夹具上永真（假绿）。所以这里用**过载**夹具（母线 `volume_db = +24`），
//! 并要求计数 `> 0` —— 那才是"限制器真的在这条链路上、真的被驱动过"的结构证据。
//!
//! ## ⛔ 没有绝对常量
//!
//! 回执里的每个数字都取自**同一次运行**的直接调用报告；`sha256` 只做**自比**
//! （绝对字节来自 `sin`/`libm`/FMA，机器相关，第 313 条；钉常量只能描述某一台机器）。
//!
//! ## 平台约束：装平台的 `#[test]` 只有一个
//!
//! `slint::platform::set_platform` 是**线程局部**的，`Tier1Window::install` 每线程只能成功
//! 一次 ⇒ 同款用法见 `tests/gui_export_clipping.rs` / `tests/ui_export_dialog.rs`。
//! 本文件第一条判据独占"活窗口"这条线程；第二条（`the_readouts_are_emitted_…`）
//! **不开窗口**、只调 `export_wav` ⇒ 它与平台无关，可以安全地并存。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
// 本判据只用到 `live_surface.rs` 的装配入口 ⇒ 其余项在本测试目标里是 dead_code。
#[allow(dead_code)]
mod live;

// ⭐ 回执形状的第二份（唯一一份）住在 `tests/common/mod.rs`。
mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::str::FromStr as _;

use common::wav_export_receipt;
use live::{LiveWiringOptions, build_live_ui_with};
use yeban_app::bridge::ViewState;
use yeban_app::export_wav::{WavExportOptions, export_wav};
use yeban_app::host;
use yeban_app::host::{ModulePaths, wire_module_actions_with};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::{
    AssetHash, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, LoopConfig, MidiNote,
    RoutingEdge, RoutingKind, TrackKind, TrackV3, YebanProjectV1,
};
use yeban_ui_test_port::inspect::install_testing_backend_with_event_loop;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::report_line;

/// 把事件循环里已经排队的回写闭包跑掉（先压 `Quit`，FIFO ⇒ 回写先跑、循环后退出）。
fn drain_event_loop() {
    slint::quit_event_loop().expect("带事件循环的后端必须提供 proxy");
    slint::run_event_loop().expect("无头事件循环必须正常返回");
}

/// 经**真窗口**导出一次并返回 `module_status` 原文。
///
/// `limiter` 为 `Some(bool)` 时在导出前翻 `export-wav-limiter` 根属性（与对话框第五格
/// 两向绑定的同一位）。`wait_for_pending_export` join 工作线程建立 happens-before，
/// `drain_event_loop` 让回写在 UI 线程落地（⛔ 无 sleep / 轮询 / 超时）。
fn export_through_gui(
    project: &YebanProjectV1,
    target: &Path,
    label: &str,
    limiter: Option<bool>,
) -> String {
    let port = Rc::new(UndoPort::new(
        UndoSession::open(label, "yeban-app", project.clone(), 1).expect("打开撤销会话"),
    ));
    let view = ViewState::from_project(project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window_with_console_tab(&view, &scene, 0).expect("生产窗口");
    let mut paths = ModulePaths::from_env();
    paths.export_wav = target.to_path_buf();
    let _midi = wire_module_actions_with(
        &ui,
        Some(Rc::clone(&port)),
        paths,
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    if let Some(on) = limiter {
        ui.set_export_wav_limiter(on);
        if !on {
            ui.set_export_wav_limiter_explicit_off(true);
        }
    }
    assert_eq!(ui.get_module_status().as_str(), "", "导出前回执应为空");
    ui.invoke_export_wav();
    assert!(
        host::wait_for_pending_export(),
        "必须有一个刚结束的导出工作线程可 join"
    );
    drain_event_loop();
    ui.get_module_status().to_string()
}

/// 回执字段名闭集：只用于把"值里自带的冒号"排除在切分边界之外。
const RECEIPT_KEYS: [&str; 21] = [
    "action",
    "outcome",
    "path",
    "frames",
    "sample_rate",
    "channels",
    "bits",
    "bytes",
    "source",
    "digest",
    "audio_clips_rendered",
    "audio_clips_skipped",
    "limiter",
    "limiter_reductions",
    "true_peak_dbtp",
    "preflight_peak_dbfs",
    "auto_limiter_on",
    "headroom_db",
    "integrated_lufs",
    "loudness_range_lu",
    "clipping_note",
];

fn receipt_field_end(receipt: &str, at: usize, skip: &str) -> Option<usize> {
    let mut index = at;
    while index < receipt.len() {
        if receipt.as_bytes()[index] == b':' {
            for key in RECEIPT_KEYS {
                if key == skip {
                    continue;
                }
                let rest = &receipt[index + 1..];
                if rest.starts_with(key) && rest[key.len()..].starts_with('=') {
                    return Some(index);
                }
            }
        }
        index += 1;
    }
    None
}

/// 顶层字段取值（引号感知，`#321`）；缺席 `None`，引号值保留引号。
fn field_of_opt(receipt: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=");
    let mut in_quotes = false;
    for (index, byte) in receipt.bytes().enumerate() {
        match byte {
            b'"' => in_quotes = !in_quotes,
            b':' if !in_quotes => {
                let start = index + 1;
                if receipt[start..].starts_with(&needle) {
                    let value_start = start + needle.len();
                    if receipt[value_start..].starts_with('"') {
                        let close = receipt[value_start + 1..].find('"').expect("引号必须闭合");
                        return Some(receipt[value_start..=value_start + 1 + close].to_owned());
                    }
                    let end = receipt_field_end(receipt, value_start, key).unwrap_or(receipt.len());
                    return Some(receipt[value_start..end].to_owned());
                }
            }
            _ => {}
        }
    }
    None
}

fn field_of(receipt: &str, key: &str) -> String {
    field_of_opt(receipt, key).unwrap_or_else(|| panic!("顶层字段 `{key}` 缺席: {receipt}"))
}

fn fixture_id(tail: &str) -> EntityId {
    EntityId::from_str(&format!("01J8Z5Q0R7K3M9X2V4B6N8P0{tail}")).expect("夹具 ULID 必须合法")
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-dex1-{tag}-{}-{}",
        std::process::id(),
        EntityId::new()
    ));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

fn sha_hex(path: &Path) -> String {
    AssetHash::of_bytes(&std::fs::read(path).expect("读产物"))
        .as_str()
        .to_owned()
}

/// 与 `tests/gui_export_clipping.rs` **逐字同款**的最小工程：master ＋ 一条 MIDI 轨。
///
/// `volume_db` 是**主总线之前**那条轨的推子；`+24` 把母线推到满量程之上（① 那一臂
/// 会量出 `clipped_samples > 0`），限制器就是为这一种工程存在的。
fn project_with_track(volume_db: f32) -> YebanProjectV1 {
    let master = fixture_id("M1");
    let track_id = fixture_id("T0");
    let clip = fixture_id("K0");
    let placement = fixture_id("P0");
    let note = fixture_id("N0");
    let edge = fixture_id("E0");
    let mut project = YebanProjectV1 {
        id: fixture_id("Z1"),
        title: "gui limiter fixture".to_owned(),
        bpm: 120.0,
        rng_seed: 0x5945_4241_4E00_0001,
        master_bus_track_id: master,
        ..YebanProjectV1::default()
    };
    project.tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    project.routing_graph.nodes.push(master);
    let mut track = TrackV3 {
        id: track_id,
        name: "Lead".to_owned(),
        kind: TrackKind::Midi,
        volume_db,
        ..TrackV3::default()
    };
    track.clips.insert(
        placement,
        ClipPlacement {
            id: placement,
            clip_id: clip,
            start_tick: 0,
            duration_ticks: 1_920,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    let mut notes = BTreeMap::new();
    notes.insert(
        note,
        MidiNote {
            velocity: 127,
            ..MidiNote::new(note, 0, 69, 1_920)
        },
    );
    project.clip_pool.insert(
        clip,
        ClipPoolEntry {
            id: clip,
            name: "clip0".to_owned(),
            content: ClipContent::Midi { notes },
        },
    );
    project.tracks.insert(track_id, track);
    project.routing_graph.nodes.push(track_id);
    project.routing_graph.edges.insert(
        edge,
        RoutingEdge {
            id: edge,
            source_node: track_id,
            destination_node: master,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    project.validate().expect("夹具工程必须合法");
    project
}

/// 一份直接调用的选项：与宿主的赋值顺序**逐字同形**（先 `resolve()`，后赋 `limiter`）。
///
/// ⛔ 不是 `WavExportOptions { limiter, ..resolve() }` —— 那会让判据比的是"另一条
/// 构造路"，而宿主走的是"resolve 之后改一个字段"。两者今天恰好同值，明天未必。
fn options_with_limiter(project: &YebanProjectV1, limiter: bool) -> WavExportOptions {
    let mut options = WavExportOptions::resolve(project, None, None, None, None::<u64>);
    options.limiter = limiter;
    options
}

/// 运行时判据（恢复自退化的源码断言）：经真窗口翻 `export-wav-limiter` 根属性导出，
/// 证 ①关/②开两臂回执逐字 = `wav_export_receipt` ± clipping_note、③两臂产物不同、
/// ④关回去产物与①逐字相同。每臂产物与同一次直接调用 `export_wav` sha 自比。
///
/// 红对照：宿主忽略 `export-wav-limiter` 属性 ⇒ ②③红；关回去留残余 ⇒ ④红；
/// GUI 换另一条导出器 ⇒ sha 自比红。
#[test]
fn the_gui_limiter_switch_reaches_the_master_bus_and_the_receipt_says_so() {
    install_testing_backend_with_event_loop();

    let dir = scratch_dir("limiter");
    let project = project_with_track(24.0); // +24dB ⇒ 母带削波、限制器有样本可压

    // ---------- ① 关 ----------
    let off_path = dir.join("off.wav");
    let off_receipt = export_through_gui(&project, &off_path, "gui limiter off", Some(false));
    let off_frames: u64 = off_receipt
        .split(":frames=")
        .nth(1)
        .and_then(|rest| rest.split(':').next())
        .and_then(|value| value.parse().ok())
        .expect("回执必须带 frames");
    let mut off_options = WavExportOptions::resolve(&project, None, None, None, Some(off_frames));
    off_options.limiter = false;
    let mut on_options = off_options;
    on_options.limiter = true;
    let off_oracle = dir.join("off-oracle.wav");
    let off_direct = export_wav(&project, &off_oracle, off_options).expect("关臂直接对照");
    let off_note =
        field_of_opt(&off_receipt, "clipping_note").expect("过载工程关臂须有 clipping_note");
    let legacy_off = wav_export_receipt(&off_direct, &off_path, false);
    assert_eq!(
        off_receipt,
        format!("{legacy_off}:clipping_note={off_note}"),
        "①关臂回执必须逐字 = wav_export_receipt(off) + clipping_note"
    );
    assert_eq!(field_of(&off_receipt, "limiter"), "off");
    assert_eq!(field_of(&off_receipt, "limiter_reductions"), "0");
    assert_eq!(
        sha_hex(&off_path),
        sha_hex(&off_oracle),
        "①关臂 GUI 产物 sha256 自比"
    );

    // ---------- ② 开 ----------
    let on_path = dir.join("on.wav");
    let on_receipt = export_through_gui(&project, &on_path, "gui limiter on", Some(true));
    let on_oracle = dir.join("on-oracle.wav");
    let on_direct = export_wav(&project, &on_oracle, on_options).expect("开臂直接对照");
    assert_eq!(
        on_receipt,
        wav_export_receipt(&on_direct, &on_path, true),
        "②开臂回执必须逐字 = wav_export_receipt(on)（⛔ 无 clipping_note）"
    );
    assert_eq!(field_of(&on_receipt, "limiter"), "on");
    let reductions: u64 = field_of(&on_receipt, "limiter_reductions")
        .parse()
        .expect("limiter_reductions 是整数");
    assert!(reductions > 0, "②限制器必须真的压过样本（>0）");
    assert_eq!(on_direct.clipped_samples, 0, "开臂不得削波样本");
    assert_eq!(
        sha_hex(&on_path),
        sha_hex(&on_oracle),
        "②开臂 GUI 产物 sha256 自比"
    );

    // ---------- ③ 不是装饰 ----------
    assert_ne!(
        sha_hex(&off_path),
        sha_hex(&on_path),
        "③两臂产物 sha256 必须不同（勾选框改的是母带不是一个字）"
    );

    // ---------- ④ 关回去 ----------
    let back_path = dir.join("back.wav");
    let back_receipt = export_through_gui(&project, &back_path, "gui limiter back", Some(false));
    assert_eq!(
        field_of(&back_receipt, "limiter"),
        "off",
        "④关回去 limiter 必须回到 off"
    );
    assert_eq!(
        sha_hex(&back_path),
        sha_hex(&off_path),
        "④关回去产物必须与①逐字节相同（每次调用的修饰量，⛔ 不留残余）"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// `D-EX-1` 的**纯函数**臂：回执形状里四个读数**恒发**，与 `limiter` 取值无关。
///
/// 这一条不开窗口、不导音频，把"`limiter:false` 时读数也在场"这件事钉在一个
/// 不需要 `slint::platform` 的位置上（`gui_export_clipping.rs` 的干净臂走的是
/// 整条 GUI 路，红的时候分不清是宿主没发还是平台没装起来）。
#[test]
fn the_readouts_are_emitted_whether_the_limiter_is_on_or_off() {
    // 纯函数臂（不开窗口、不装平台）：直接调用唯一导出口径，核对四条峰值读数
    // **恒发**（与 limiter 取值无关）—— 它们曾拴在 clipping_note 上导致贴轨格空白。
    let dir = scratch_dir("readouts");
    let project = project_with_track(0.0); // 不削波 ⇒ 旧实现下这格读数全空
    for limiter in [false, true] {
        let out = dir.join(format!("readouts-{limiter}.wav"));
        let report = export_wav(&project, &out, options_with_limiter(&project, limiter))
            .expect("直接导出必须成功");
        let receipt = wav_export_receipt(&report, &out, limiter);
        // 四条读数都在场（D-EX-1 恒发）；clipping_note 不在这份形状里。
        assert!(
            field_of_opt(&receipt, "true_peak_dbtp").is_some(),
            "limiter={limiter} 时 true_peak_dbtp 必须恒发"
        );
        assert!(
            field_of_opt(&receipt, "headroom_db").is_some(),
            "limiter={limiter} 时 headroom_db 必须恒发"
        );
        assert!(
            field_of_opt(&receipt, "limiter_reductions").is_some(),
            "limiter={limiter} 时 limiter_reductions 必须恒发"
        );
        assert!(
            field_of_opt(&receipt, "limiter").is_some(),
            "limiter={limiter} 时 limiter 位必须恒发"
        );
        assert_ne!(
            field_of(&receipt, "true_peak_dbtp"),
            "null",
            "limiter={limiter} 时真峰值必须非 null"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}
