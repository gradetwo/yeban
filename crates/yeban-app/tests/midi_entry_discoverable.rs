//! T-FIX-918：空工程里"可发现的 MIDI 录入入口"活窗口判据。
//!
//! ## 来源与问题
//!
//! ISS-MWYOTZU8-F71F4C（dou-win-134，Windows 桌面版实机模拟）：空工程且无 MIDI 硬件时，
//! 用户找不到 MIDI 录入入口 —— 红色录音键只做音频；可行的建片段入口藏在轨道菜单深处，
//! 且 `clip_create_ops_on` 在**无轨时拒绝**。
//!
//! ## 修法（本判据钉住）
//!
//! * 文件菜单新增"新建 MIDI 片段并打开钢琴卷帘..."；
//! * 顶栏新增独立常显按钮 `transport-midi-entry-button`（⛔ 不碰红色音频录音键）；
//! * 两者都走 `command-execute("midi-quickstart")` ⇒ `bridge::midi_entry_ops`：空工程
//!   原子建轨＋片段，有 MIDI 轨时补片段（幂等）；随后选中片段 / 切铅笔 / 开卷帘，并给
//!   无设备路径的可见提示。
//!
//! ## 判据表
//!
//! | 判据 | 答的问题 | 红对照 |
//! | :--- | :--- | :--- |
//! | [`entry_is_discoverable_from_empty_project`] | 空工程主界面够得到入口吗（顶栏按钮在场且可点，a11y 默认动作命中同一落点） | 顶栏无该 id / 未接线 ⇒ 红 |
//! | [`a_click_creates_midi_track_clip_and_focuses_the_roll`] | 点入口真的建轨道/片段并落在可编辑卷帘吗 | 不建轨 / 不开卷帘 / 非铅笔 ⇒ 红 |
//! | [`a_second_click_is_idempotent_and_no_device_hint_is_visible`] | 再点一次会不会重复摆片段？无设备路径有可见提示吗 | 重复片段 / 无回执 ⇒ 红 |
//! | [`audio_record_button_stays_audio_and_is_distinct`] | 红色录音键语义保持音频，且与 MIDI 入口分离吗 | 红键改录 MIDI / 文案混 MIDI ⇒ 红 |
//!
//! ## 边界
//!
//! 无头 harness 里 `build_main_window` 不走启动路径的 `apply_language`，Slint 按系统
//! locale 自动选词表 ⇒ 凡逐字核对中文文案处先 `apply_language(ZhCn)` 钉语言前提；判据
//! 另在 `EnUs` 下复跑可见提示，证明双语言口径。⛔ 本判据不联网、不枚举真实 MIDI 硬件
//! （默认档 `midi-input` feature 关闭），只钉"无设备路径响亮、不静默"。

#![allow(unused)]
use std::cell::RefCell;
use std::rc::Rc;

use slint::ComponentHandle as _;
use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::engine_host::EngineHost;
use yeban_app::host::{self, ProductionLoop};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::TrackKind;
use yeban_model::samples::default_project;
use yeban_ui_test_port::Permission;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::inspect::find_by_accessible_id;
use yeban_ui_test_port::render::LivePort;

const NOW_MS: u64 = 1_700_000_000_000;
const MIDI_ENTRY_ID: &str = "transport-midi-entry-button";
const RECORD_ID: &str = "transport-record-button";

/// 空工程 + 生产同序接线（`wire_aether_actions` 装 `on_command_execute` 真分派）。
fn empty_project_rig() -> (
    MainWindow,
    Rc<UndoPort>,
    LivePort<MainWindow>,
    Rc<RefCell<EngineHost>>,
) {
    let project = default_project();
    let master_tracks = project.tracks.len();
    let view = ViewState::from_project(&project).expect("空工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<T-FIX-918>", "yeban-app", project.clone(), NOW_MS)
            .expect("打开撤销会话"),
    ));
    // 生产在引擎启动失败时退到的同一条路（`ProductionLoop::without_engine`）：
    // 本判据不验音频，只要 `on_command_execute` 的真实分派。
    let production = ProductionLoop::without_engine();
    let engine = production.engine_handle();
    let view_cell = Rc::new(RefCell::new(view.clone()));
    let live = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口");
    let ui = live.ui();
    // 钉语言前提：逐字核对中文文案。
    host::apply_language(ui, Language::ZhCn);
    host::wire_aether_actions(
        ui,
        Rc::clone(&undo),
        Rc::clone(&engine),
        view_cell,
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    (slint::ComponentHandle::clone_strong(ui), undo, live, engine)
}

/// 数权威工程里的非主总线 MIDI 轨数。
fn midi_track_count(port: &UndoPort) -> usize {
    port.try_project()
        .map(|p| {
            p.tracks
                .values()
                .filter(|t| t.kind == TrackKind::Midi && t.id != p.master_bus_track_id)
                .count()
        })
        .unwrap_or(0)
}

/// 数"tick 0 上的 MIDI 片段摆放"数。
fn midi_clip_at_zero_count(port: &UndoPort) -> usize {
    port.try_project()
        .map(|p| {
            p.tracks
                .values()
                .filter(|t| {
                    t.clips.values().any(|pl| {
                        pl.start_tick == 0
                            && matches!(
                                p.clip_pool.get(&pl.clip_id).map(|e| &e.content),
                                Some(yeban_model::project::ClipContent::Midi { .. })
                            )
                    })
                })
                .count()
        })
        .unwrap_or(0)
}

fn source(file: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(file))
        .unwrap_or_else(|_| panic!("读 {file}"))
}

/// ① 空工程主界面够得到入口：顶栏按钮在场、可见、可点；两个入口都指向同一条命令。
#[test]
fn entry_is_discoverable_from_empty_project() {
    let (ui, undo, _live, _engine) = empty_project_rig();
    assert!(
        midi_track_count(&undo) == 0,
        "前提：空工程没有非主总线 MIDI 轨（复现证据）"
    );

    let handle = find_by_accessible_id(&ui, MIDI_ENTRY_ID)
        .unwrap_or_else(|| panic!("空工程活控件树必须含 `{MIDI_ENTRY_ID}`（修复前没有 ⇒ 红对照）"));
    let label = handle.accessible_label().unwrap_or_default().to_string();
    assert!(
        label.contains("MIDI") && label.contains("钢琴卷帘"),
        "入口文案必须说清是 MIDI 录入并打开卷帘：{label:?}"
    );

    // 顶栏按钮的指针落点与无障碍默认动作都接到 `root.midi-entry()`（源码两侧同源），
    // 而 app.slint 把它转发到 `command-execute("midi-quickstart")`。
    let bar = source("ui/transport_bar.slint");
    let record_start = bar
        .find("accessible-id: \"transport-midi-entry-button\"")
        .expect("transport_bar.slint 必须有 MIDI 入口 id");
    let block = &bar[record_start..];
    assert!(
        block.contains("root.midi-entry()"),
        "MIDI 入口的无障碍默认动作必须走 root.midi-entry()"
    );
    assert!(
        block
            .lines()
            .any(|l| l.contains("clicked") && l.contains("root.midi-entry()")),
        "MIDI 入口的指针点击必须走 root.midi-entry()"
    );

    let app = source("ui/app.slint");
    assert!(
        app.lines()
            .any(|l| l.contains("midi-entry =>") && l.contains("\"midi-quickstart\"")),
        "app.slint 必须把顶栏 midi-entry 转发到 command-execute(\"midi-quickstart\")"
    );
    assert!(
        app.lines()
            .any(|l| l.contains("MenuItem") && l.contains("midi-quickstart") && l.contains("MIDI")),
        "文件菜单必须有走同一命令的 MIDI 片段入口"
    );
}

/// ② 点入口真的建轨 + 片段，并把焦点落在可编辑的钢琴卷帘。
#[test]
fn a_click_creates_midi_track_clip_and_focuses_the_roll() {
    let (ui, undo, _live, _engine) = empty_project_rig();
    let base_commits = undo.display().commit_count;
    let handle = find_by_accessible_id(&ui, MIDI_ENTRY_ID).expect("入口在场");
    handle.invoke_accessible_default_action();

    let project = undo.try_project().expect("权威工程");
    assert!(
        midi_track_count(&undo) == 1,
        "空工程点入口必须建出一条非主总线 MIDI 轨"
    );
    assert!(
        midi_clip_at_zero_count(&undo) == 1,
        "新 MIDI 轨 tick 0 上必须恰好一条空片段"
    );
    let midi_track = project
        .tracks
        .values()
        .find(|t| t.kind == TrackKind::Midi && t.id != project.master_bus_track_id)
        .expect("刚建的 MIDI 轨");
    assert_eq!(
        ui.get_selected_track_id().to_string(),
        midi_track.id.to_canonical_string(),
        "新轨必须成为选中轨（否则用户找不到可编辑焦点）"
    );
    let placement = midi_track
        .clips
        .values()
        .find(|pl| pl.start_tick == 0)
        .expect("刚摆的片段");
    assert_eq!(
        ui.get_selected_clip_ulid().to_string(),
        placement.id.to_canonical_string(),
        "新片段必须成为选中片段"
    );
    assert_eq!(
        ui.get_active_tool_name().to_string(),
        "draw",
        "入口落点必须切到铅笔／绘制工具 `draw`（下一步就是画音符）"
    );
    assert!(
        ui.get_show_lower_dock(),
        "入口落点必须打开下方停靠区（卷帘在那儿）"
    );
    assert!(
        source("src/host.rs").contains("invoke_apply_dock_tab(\"pianoroll\".into())"),
        "落点必须切到 pianoroll 坞页"
    );
    // 同批一次提交：建轨 + 建片段 = 一步可撤销编辑（基线含一条根提交）。
    assert_eq!(
        undo.display().commit_count,
        base_commits + 1,
        "建轨＋摆片段必须同批一次提交（⛔ 不是两步半成品）"
    );
}

/// ③ 再点一次不重复摆片段，且无设备路径有可见提示（中/英双语口径）。
#[test]
fn a_second_click_is_idempotent_and_no_device_hint_is_visible() {
    let (ui, undo, _live, _engine) = empty_project_rig();
    let base_commits = undo.display().commit_count;
    let handle = find_by_accessible_id(&ui, MIDI_ENTRY_ID).expect("入口在场");
    handle.invoke_accessible_default_action();
    let commits = undo.display().commit_count;
    assert_eq!(
        commits,
        base_commits + 1,
        "第一次点击只提交一批（含一条根提交的基线）"
    );
    assert_eq!(midi_clip_at_zero_count(&undo), 1, "第一次点击摆一条片段");

    handle.invoke_accessible_default_action();
    assert_eq!(
        undo.display().commit_count,
        commits,
        "第二次点击必须幂等（⛔ 不再提交，也⛔ 重复摆片段）"
    );
    assert_eq!(
        midi_clip_at_zero_count(&undo),
        1,
        "第二次点击之后 tick 0 仍只有一条片段"
    );

    // 可见回执：绝不静默 —— 点入口必有 toast，且说清无设备时怎么录。
    assert!(
        ui.get_show_floating_toast(),
        "入口必须给可见回执（⛔ 静默）"
    );
    let toast = ui.get_toast_message().to_string();
    assert!(
        toast.contains("钢琴卷帘") && toast.contains("键盘"),
        "回执必须说清已打开卷帘且无设备时可用键盘录入：{toast:?}"
    );

    // 双语言口径：纯函数层同一条提示在 `EnUs` 下同样说清键盘路径。
    let project = undo.try_project().expect("权威工程");
    let plan = yeban_app::bridge::midi_entry_ops(&project, None).expect("幂等分支");
    assert!(plan.ops.is_empty(), "幂等分支不产 Op");
    let en = host::midi_entry_feedback(Language::EnUs, &plan);
    assert!(
        en.contains("piano roll") && en.contains("keyboard"),
        "英文回执必须同口径：{en:?}"
    );
}

/// ④ 红色录音键语义保持音频，且与 MIDI 入口是两个独立落点。
#[test]
fn audio_record_button_stays_audio_and_is_distinct() {
    let (ui, _undo, _live, _engine) = empty_project_rig();
    assert!(
        find_by_accessible_id(&ui, RECORD_ID).is_some(),
        "红色录音键必须仍在场"
    );
    assert_ne!(RECORD_ID, MIDI_ENTRY_ID, "两个入口必须是不同 id");

    let bar = source("ui/transport_bar.slint");
    let rec_at = bar
        .find("accessible-id: \"transport-record-button\"")
        .expect("录音键 id");
    let midi_at = bar
        .find("accessible-id: \"transport-midi-entry-button\"")
        .expect("MIDI 入口 id");
    // 录音键块 = 录音键 id 到 MIDI 入口 id 之间；只看非注释行，
    // 因为中间的说明注释本来就会提到 MIDI。
    assert!(
        !bar[rec_at..midi_at]
            .lines()
            .any(|l| !l.contains("//") && l.contains("MIDI")),
        "红色录音键块⛔ 不得混入 MIDI 语义"
    );
    assert!(
        !bar[midi_at..].contains("toggle-record"),
        "MIDI 入口⛔ 不得落到音频录音回调"
    );
}
