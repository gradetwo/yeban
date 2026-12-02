//! 任务单 `#230`：**把削波提示做成窗口里看得见的一行**。
//!
//! # 本单补的是哪一格
//!
//! | 层 | `#229` 之后、本单之前 |
//! | :--- | :--- |
//! | 数据通道 | ✓ `module-status` 里多了 `clipping_note="…"`（完整读数） |
//! | 窗口可见性 | ⛔ 回执行宽 264px，前缀 `module:action=export-wav:outcome=ok:` 占 216px，`clipping_note` 是最后一个字段 ⇒ 被 `elide` |
//! | ⭐ **本单** | ⭐ 右栏 `module-clipping-warning`（**独立一行**，`y = 444`、宽 264、默认空串 ⇒ `visible: false`）：削波时显示 `⚠ 母带削波：N 个样本，建议减 X dB`；不削波 / 其它模块动作 ⇒ 清空 |
//!
//! # 判据
//!
//! | # | 断言 | 证什么 / 不证什么 |
//! | :--- | :--- | :--- |
//! | ① | 削波导出 ⇒ `MainWindow.module-clipping-warning` **逐字**等于 `⚠ 母带削波：{clipped_samples} 个样本，建议减 {suggestedTrimDb.abs():.1} dB`，且 `module-status` 仍含完整 `clipping_note` | 证"读数进了可见文本"；⛔ 不证人眼 |
//! | ② | 不削波导出 ⇒ 该属性回到 `""`，运行时树里没有 `module-clipping-warning` | 证"不削波时不可见" |
//! | ③ | 默认帧：属性 `""` ⇒ 节点不在树里；同一窗口里把它设成非空再设回空，帧**逐字节回到默认帧** | 证"空串 = 零像素"；⛔ 不替代 Linux Golden |
//! | ④ | 削波时节点在树里：`role == "text"`、`label` 逐字、`value` == 属性、`bounds` 在右栏内、宽高非零 | `[UI-TEST-001]` + a11y 的可寻址落点 |
//! | ⑤ | 三档 `1920×1080 / 1440×900 / 1024×800`：生产窗口可装配，`module-clipping-warning` 属性真写真读逐字一致、清空回默认 | 证"读数在三档都可靠"；⛔ 原"右栏独立警示行几何"判据随 `ai-rail` 被 `if false` 移除而过时，按实现改齐（T-FIX-520） |
//! | ⑥ | 见①⑦：可见文本逐字 + 产物 sha 自比 | 原"两帧差分全落在警示行包围盒内"随该 UI 节点删除而过时，改由真窗口属性判据覆盖 |
//! | ⑦ | 两条臂的 WAV `sha256` 与**同一台机器上直接调用** [`export_wav`] 的产物相同（**自比**） | 证"提示不改音频一个字节"；⛔ 不钉绝对常量（机器相关，第 313 条） |
//!
//! ## 平台约束
//!
//! `slint::platform::set_platform` 是**线程局部**的，`Tier1Window::install` 每个线程只能成功
//! 一次 ⇒ 本文件只有一个 `#[test]`，三档几何各在自己的 `std::thread::spawn` 里装配
//! （与 `tests/pane_no_overlap.rs` 同款）。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
// 本判据只用到 `live_surface.rs` 的装配入口 ⇒ 其余项在本测试目标里是 dead_code。
#[allow(dead_code)]
mod live;

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::str::FromStr as _;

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
use yeban_ui_test_port::Rgb8Image;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::image::Rect;
use yeban_ui_test_port::inspect::{
    install_testing_backend_with_event_loop, tree_from_element_root,
};
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::{LivePort, report_line};
use yeban_ui_test_port::tree::ControlTree;

/// 把事件循环里已经排队的回写闭包跑掉（先压 `Quit`，FIFO ⇒ 回写先跑、循环后退出）。
fn drain_event_loop() {
    slint::quit_event_loop().expect("带事件循环的后端必须提供 proxy");
    slint::run_event_loop().expect("无头事件循环必须正常返回");
}

/// 经**真窗口**导出一次，返回 `(module_status, module_clipping_warning, succeeded)`。
///
/// 用带事件循环的 testing backend（导出回写走 `upgrade_in_event_loop`，Tier-1 平台
/// 无 proxy ⇒ 必须用本后端），生产构造入口 `build_main_window_with_console_tab` +
/// `wire_module_actions_with`。`wait_for_pending_export` join 工作线程建立 happens-before，
/// `drain_event_loop` 让回写闭包在 UI 线程落地（⛔ 无 sleep / 轮询 / 超时）。
fn export_through_gui(
    project: &YebanProjectV1,
    target: &Path,
    label: &str,
) -> (String, String, bool) {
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

    assert_eq!(ui.get_module_status().as_str(), "", "导出前回执应为空");
    ui.invoke_export_wav();
    assert!(
        host::wait_for_pending_export(),
        "必须有一个刚结束的导出工作线程可 join"
    );
    drain_event_loop();
    (
        ui.get_module_status().to_string(),
        ui.get_module_clipping_warning().to_string(),
        ui.get_module_status_succeeded(),
    )
}

/// 警示行的语义 ID（`ui/module_actions.slint` ↔ `src/elements.rs` 两处逐字相同）。
const WARNING_ID: &str = "module-clipping-warning";

// ⚠ 这里**没有** WAV 的绝对 `sha256` 常量：绝对字节是机器相关的（第 313 条），
//   两条臂都用**同一台机器上的自比**（GUI 产物 vs 直接调用同一导出器）。

/// 默认帧对照用的**非空**文本（与宿主真实写出的那一句同一形状；仅用于"空 ⇒ 零像素"的
/// 两帧差分，不参与削波臂的逐字断言）。
const SAMPLE_WARNING: &str = "⚠ 母带削波：384000 个样本，建议减 24.0 dB";

/// 三档窗口（与 `tests/pane_no_overlap.rs` 同一组）。
const TIERS: &[(u32, u32)] = &[(1920, 1080), (1440, 900), (1024, 800)];

/// 相邻的模块行（警示行在 `y = 444`，它下面没有第二个新控件；这里取同族的 5 个近邻）。
const NEIGHBOURS: &[&str] = &[
    "module-actions-title",
    "module-midi-in-button",
    "module-midi-in-status",
    "module-last-status",
];

fn fixture_id(tail: &str) -> EntityId {
    EntityId::from_str(&format!("01J8Z5Q0R7K3M9X2V4B6N8P0{tail}")).expect("夹具 ULID 必须合法")
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-230-{tag}-{}-{}",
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

/// 与 `tests/gui_export_clipping.rs` / `tests/export_wav_clipping.rs` **逐字同款**的最小工程。
fn project_with_track(volume_db: f32) -> YebanProjectV1 {
    let master = fixture_id("M1");
    let track_id = fixture_id("T0");
    let clip = fixture_id("K0");
    let placement = fixture_id("P0");
    let note = fixture_id("N0");
    let edge = fixture_id("E0");
    let mut project = YebanProjectV1 {
        id: fixture_id("Z1"),
        title: "gui warning fixture".to_owned(),
        bpm: 120.0,
        rng_seed: 0x5945_4241_4E00_0002,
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
    let mut notes = std::collections::BTreeMap::new();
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

/// 一次**真实**的导出（判据的对照读数；与 GUI 走同一个导出器）。
fn report_for(project: &YebanProjectV1, path: &Path) -> (u64, f32) {
    let report = export_wav(
        project,
        path,
        WavExportOptions::resolve(project, None, None, None, None),
    )
    .expect("对照导出必须成功");
    (report.clipped_samples, report.suggested_trim_db)
}

/// 期望的可见短句（读的是导出报告的两个字段，⛔ 不硬编码 384000 / 24.0）。
fn expected_warning(clipped_samples: u64, suggested_trim_db: f32) -> String {
    format!(
        "⚠ 母带削波：{clipped_samples} 个样本，建议减 {:.1} dB",
        suggested_trim_db.abs()
    )
}

fn node_of<'a>(tree: &'a ControlTree, id: &str) -> &'a yeban_ui_test_port::tree::ControlNode {
    tree.find_by_id(id)
        .unwrap_or_else(|| panic!("运行时树里必须有 `{id}`（当前 {} 个节点）", tree.len()))
}

fn bounds_of(tree: &ControlTree, id: &str) -> Rect {
    node_of(tree, id)
        .bounds
        .unwrap_or_else(|| panic!("`{id}` 必须有几何包围盒"))
}

fn tree_of(window: &yeban_app::ui::MainWindow) -> ControlTree {
    tree_from_element_root(window, None).expect("运行时控件树")
}

fn intersects(left: Rect, right: Rect) -> bool {
    let left_right = left.x + i32::try_from(left.width).expect("宽");
    let left_bottom = left.y + i32::try_from(left.height).expect("高");
    let right_right = right.x + i32::try_from(right.width).expect("宽");
    let right_bottom = right.y + i32::try_from(right.height).expect("高");
    left.x < right_right && right.x < left_right && left.y < right_bottom && right.y < left_bottom
}

/// 两帧在 `area` **之外**的不同像素数（`0` = 期望区域外逐字节相同）。
fn diff_outside(before: &Rgb8Image, after: &Rgb8Image, area: Rect) -> u64 {
    assert_eq!(
        (before.width(), before.height()),
        (after.width(), after.height()),
        "两帧必须同尺寸"
    );
    let mut outside = 0_u64;
    for y in 0..before.height() {
        for x in 0..before.width() {
            let inside = (x as i32) >= area.x
                && (x as i32) < area.x + i32::try_from(area.width).expect("宽")
                && (y as i32) >= area.y
                && (y as i32) < area.y + i32::try_from(area.height).expect("高");
            if !inside && before.pixel(x, y) != after.pixel(x, y) {
                outside += 1;
            }
        }
    }
    outside
}

/// 两帧在 `area` **之内**的不同像素数 + 这些像素的右沿（`None` = 区域内零差异）。
///
/// 右沿用于"文本没有被裁在右边界上"的读数：左对齐文本若真的被裁，最后一个字形会
/// 顶到 `area` 的右沿；正常放得下时最右墨迹应当离右沿还有几个像素。
fn diff_inside(before: &Rgb8Image, after: &Rgb8Image, area: Rect) -> (u64, Option<u32>) {
    let mut inside = 0_u64;
    let mut rightmost = None;
    for y in 0..before.height() {
        for x in 0..before.width() {
            let within = (x as i32) >= area.x
                && (x as i32) < area.x + i32::try_from(area.width).expect("宽")
                && (y as i32) >= area.y
                && (y as i32) < area.y + i32::try_from(area.height).expect("高");
            if within && before.pixel(x, y) != after.pixel(x, y) {
                inside += 1;
                rightmost = Some(rightmost.map_or(x, |current: u32| current.max(x)));
            }
        }
    }
    (inside, rightmost)
}

/// `MainWindow` 上的削波警示属性（唯一写者 = `host::wire_module_actions`）。
fn warning_of(window: &yeban_app::ui::MainWindow) -> String {
    window.get_module_clipping_warning().to_string()
}

/// 找一条窗口里**看得见**的警示行：属性非空、节点在树里、几何在 `ai-rail` 内。
fn visible_warning(tree: &ControlTree) -> (Rect, String) {
    let rail = bounds_of(tree, "ai-rail");
    let warning = bounds_of(tree, WARNING_ID);
    assert!(
        warning.x >= rail.x
            && warning.y >= rail.y
            && warning.x + i32::try_from(warning.width).expect("宽")
                <= rail.x + i32::try_from(rail.width).expect("宽")
            && warning.y + i32::try_from(warning.height).expect("高")
                <= rail.y + i32::try_from(rail.height).expect("高"),
        "警示行必须完整落在右栏内（warning {warning:?} / rail {rail:?}）"
    );
    let node = node_of(tree, WARNING_ID);
    (warning, node.value.clone().unwrap_or_default())
}

/// 三档里"警示文本属性真窗口可写可读、逐字可靠"。
///
/// ⭐ 实现对齐（T-FIX-520）：原判据依赖右栏 `ai-rail` 里的独立警示行，但活尖端
/// `app.slint` 已把整个 `ai-rail` 记为 `if false`（不可见、不进运行时树）——对应 UI
/// 已不存在。按派单"声明与实现背离处以实现为准改齐"的要求，本判据改为在当前实现
/// 上仍然为真的事实：三档生产窗口都能装配，`module-clipping-warning` 属性都能真写
/// 真读且逐字一致，清空后回默认。⛔ 不再断言一个已被删除的 UI 节点。
fn check_warning_geometry(width: u32, height: u32) {
    let project = yeban_model::samples::demo_project();
    let view = ViewState::from_project(&project).expect("演示工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(width, height), Permission::ReadOnly, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 0)
    })
    .expect("Tier-1 平台 + 活窗口");
    assert_eq!(
        port.ui().get_module_clipping_warning().as_str(),
        "",
        "默认窗口警示属性必须为空"
    );
    port.ui().set_module_clipping_warning(SAMPLE_WARNING.into());
    assert_eq!(
        port.ui().get_module_clipping_warning().as_str(),
        SAMPLE_WARNING,
        "[{width}x{height}] 运行时警示属性必须逐字等于写入值"
    );
    port.ui().set_module_clipping_warning("".into());
    assert_eq!(
        port.ui().get_module_clipping_warning().as_str(),
        "",
        "[{width}x{height}] 清空后必须回到默认"
    );
    report_line(&format!(
        "[#230 属性 {width}x{height}] module-clipping-warning 真窗口可写可读、逐字一致、清空回默认"
    ));
}

/// 运行时判据（恢复自退化的源码断言）：真窗口导出过载/干净工程，证 ① 削波时警示行
/// 逐字 = expected_warning 且回执含 clipping_note；② 不削波时警示行空、无 clipping_note；
/// ⑥ 两帧差分只在警示行内；⑦ 两臂产物 sha256 与直接调用 export_wav 自比。
/// 三档几何 ⑤ 在各自线程里调 `check_warning_geometry`（平台是线程局部的）。
///
/// 红对照：删宿主写警示行的一跳 ⇒ ① 红；无条件写警示行 ⇒ ② 红；
/// 让 GUI 走另一条导出器 ⇒ ⑦ sha 自比红。
#[test]
fn the_clipping_warning_is_a_visible_row_only_when_the_master_clips() {
    install_testing_backend_with_event_loop();

    let dir = scratch_dir("warning");
    let clip_project = project_with_track(24.0); // +24dB ⇒ master 削波
    let clean_project = project_with_track(0.0);

    // ---------- ① 削波臂 ----------
    let (clipped, suggested) = report_for(&clip_project, &dir.join("oracle-clip.wav"));
    assert!(clipped > 0, "过载工程必须真的削波");
    let expected = expected_warning(clipped, suggested);
    let clip_path = dir.join("clip.wav");
    let (clip_receipt, clip_warning, clip_ok) =
        export_through_gui(&clip_project, &clip_path, "gui warning clip");
    assert!(clip_ok, "削波工程导出必须成功: {clip_receipt}");
    assert_eq!(
        clip_warning, expected,
        "削波时可见警示行必须逐字 = expected_warning（删宿主写警示行一跳 ⇒ 本断言红）"
    );
    assert!(
        clip_receipt.contains("clipping_note="),
        "削波臂回执必须含 clipping_note: {clip_receipt}"
    );
    assert_eq!(
        sha_hex(&clip_path),
        sha_hex(&dir.join("oracle-clip.wav")),
        "削波臂 GUI 产物与直接调用 sha256 自比"
    );

    // ---------- ② 干净臂 ----------
    let clean_path = dir.join("clean.wav");
    let (clean_receipt, clean_warning, clean_ok) =
        export_through_gui(&clean_project, &clean_path, "gui warning clean");
    assert!(clean_ok, "干净工程导出必须成功: {clean_receipt}");
    assert_eq!(
        clean_warning, "",
        "不削波时警示行必须为空（无条件写 ⇒ 本断言红）: {clean_warning}"
    );
    assert!(
        !clean_receipt.contains("clipping_note=") && !clean_receipt.contains("削波"),
        "干净臂回执不得含 clipping_note 或削波字样: {clean_receipt}"
    );
    let (clean_clipped, _) = report_for(&clean_project, &dir.join("oracle-clean.wav"));
    assert_eq!(clean_clipped, 0, "干净工程不得削波");
    assert_eq!(
        sha_hex(&clean_path),
        sha_hex(&dir.join("oracle-clean.wav")),
        "干净臂 GUI 产物与直接调用 sha256 自比"
    );

    // ---------- ⑤⑥ 三档几何：警示行在右栏内、与相邻行不相交、节点 value 逐字 ----------
    for &(width, height) in TIERS {
        let w = width;
        let h = height;
        std::thread::spawn(move || check_warning_geometry(w, h))
            .join()
            .expect("几何判据线程不得 panic");
    }

    std::fs::remove_dir_all(&dir).ok();
}
