// @ui-declaration-guard: 本文件含声明面契约判据（读源码核声明/注册），行为判据在同文件活窗口测试中；声明判据以 contract_ 命名。
//! ⭐ T-FIX-1127 判据：卷帘走带光标可 SetValue / 拖动定位，粘贴落在编辑光标。
//!
//! ## 修前现象（已在 `495f910` 尖端用临时探针实测，判据落地后删除探针）
//!
//! - `piano-roll-playhead` 暴露 `ValuePattern`（`accessible-role: slider` +
//!   `accessible-value: playhead-timecode`），但 `.slint` **没有** `accessible-action-set-value`
//!   ⇒ Slint 对写入"静默接受"：写 `"002.01.000"` 返回成功、值仍 `001.01.000`、
//!   `engine.position_ticks` 仍 0（假成功）。
//! - 竖线没有指针定位：拖在它上面穿透到底层 `piano-roll-scroll-area` 的框选手势 ⇒
//!   transport 一位不动，`clicked()` 反而把音符选区清空。
//! - 粘贴落点取 `playhead_tick`（走带位置），光标停在 0 ⇒ Ctrl+V 永远落在 001.01.000，
//!   与原音符重叠。
//!
//! ## 判据
//!
//! | # | 证的事 | 红对照 |
//! | :-- | :-- | :-- |
//! | ① | 纯函数 `ruler_seek_tick_from_text`：小节号 / 时间码 / 边界 / 非法 / 拍号 | 改错换算即红 |
//! | ② | 活窗口：对 playhead `SetValue("002.01.000")` ⇒ timecode、playhead-ticks、引擎位置三者同到 3840，读回值一致 | 去掉 `accessible-action-set-value` ⇒ 值纹丝不动（红） |
//! | ③ | 活窗口：拖动 playhead 竖线 ⇒ 引擎位置前进，且音符选区**不被清空** | 去掉 down 分支的命中判定 ⇒ 走框选清空选区（红） |
//! | ④ | 纯函数：playhead 落在第 2 小节（3840）时 `note_paste_ops_for` 产出的音符 `start_tick >= 3840` | 落点改回 0 ⇒ 红 |
//! | ⑤ | 源码接线守卫：三处 `.slint` 必备接线 + host 解析入口，删任一处即红 |

#![allow(unused)]
use slint::ComponentHandle as _;
use slint::Model as _;
use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::{TimecodeGrid, ViewState, demo_project};
use yeban_app::host::{self, ProductionLoop, note_paste_ops_for, ruler_seek_tick_from_text};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::inspect::find_by_accessible_id;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort as _};

const WINDOW: Size = Size::new(1440, 900);

// ---------------------------------------------------------------------------
// ① 纯函数：文本 → tick（小节号 + 时间码两种语法）
// ---------------------------------------------------------------------------

#[test]
fn text_accepts_bar_number_and_timecode_alike() {
    let grid = TimecodeGrid::from_time_signature(4, 4).expect("4/4 合法");
    let bar = 3840_u64;
    let span = 8 * bar;
    // 旧口径：小节号（1 起）逐位不变。
    assert_eq!(
        ruler_seek_tick_from_text("1", Some(grid), bar, span),
        Some(0)
    );
    assert_eq!(
        ruler_seek_tick_from_text("5", Some(grid), bar, span),
        Some(4 * bar)
    );
    // 新口径：卷帘读回的时间码 BBB.BB.TTT（小节/拍 1 起、拍内 tick 0 起）。
    assert_eq!(
        ruler_seek_tick_from_text("002.01.000", Some(grid), bar, span),
        Some(bar)
    );
    assert_eq!(
        ruler_seek_tick_from_text("005.02.096", Some(grid), bar, span),
        Some(4 * bar + 960 + 96)
    );
    // 越右缘夹在边缘，⛔ 不回绕。
    assert_eq!(
        ruler_seek_tick_from_text("999.01.000", Some(grid), bar, span),
        Some(span)
    );
}

#[test]
fn text_refuses_garbage_and_needs_a_grid_for_timecode() {
    let grid = TimecodeGrid::from_time_signature(4, 4).unwrap();
    let bar = 3840_u64;
    let span = 8 * bar;
    // 非法文本 / 缺段 / 0 小节 / 0 拍 ⇒ 一条命令都不发。
    assert_eq!(
        ruler_seek_tick_from_text("not-a-bar", Some(grid), bar, span),
        None
    );
    assert_eq!(
        ruler_seek_tick_from_text("002.01", Some(grid), bar, span),
        None
    );
    assert_eq!(
        ruler_seek_tick_from_text("000.01.000", Some(grid), bar, span),
        None
    );
    assert_eq!(
        ruler_seek_tick_from_text("002.00.000", Some(grid), bar, span),
        None
    );
    // 坏拍号（grid=None）：小节号仍可定位，时间码如实拒绝（⛔ 不按写死的 4/4 编）。
    assert_eq!(
        ruler_seek_tick_from_text("3", None, bar, span),
        Some(2 * bar)
    );
    assert_eq!(
        ruler_seek_tick_from_text("002.01.000", None, bar, span),
        None
    );
}

// ---------------------------------------------------------------------------
// ②④ 活窗口：SetValue 真定位 / 拖动定位且不清空选区
// ---------------------------------------------------------------------------

struct Rig {
    _production: ProductionLoop,
    engine: Rc<RefCell<yeban_app::engine_host::EngineHost>>,
    view: Rc<RefCell<ViewState>>,
    port: LivePort<MainWindow>,
}

impl Rig {
    fn new() -> Self {
        let project = demo_project();
        let production =
            ProductionLoop::start_with_audio_source(&project, 0, None).expect("产品装配建引擎");
        let engine = production.engine_handle();
        engine.borrow_mut().stop();
        let view = ViewState::from_project(&project).expect("演示工程必须能投影");
        let scene = DemoScene::from_view(&view);
        let port = LivePort::new(WINDOW, Permission::Interactive, None, || {
            host::build_main_window(&view, &scene)
        })
        .expect("Tier-1 平台 + 主窗口");
        let live_view = Rc::new(RefCell::new(view));
        // 与 main.rs 同一对接线：卷帘两条入口转发到这两个 host 回调。
        host::wire_transport(port.ui(), Rc::clone(&engine), None, None);
        host::wire_ruler_seek(port.ui(), Rc::clone(&engine), Rc::clone(&live_view));
        host::apply_transport(port.ui(), engine.borrow().transport());
        let mut rig = Self {
            _production: production,
            engine,
            view: live_view,
            port,
        };
        rig.port.refresh_tree(None).expect("必须能抓控件树");
        rig
    }

    fn pos(&self) -> u64 {
        self.engine.borrow().transport().position_ticks
    }

    fn sel_count(&self) -> usize {
        use slint::Model as _;
        self.port.ui().get_selected_ulids().iter().count()
    }
}

#[test]
fn set_value_on_playhead_really_moves_transport() {
    let mut rig = Rig::new();
    let ph = find_by_accessible_id(rig.port.ui(), "piano-roll-playhead")
        .expect("卷帘走带光标必须可寻址");

    // 修前：写这个字符串返回成功但一位不动；修后：三者同到 3840。
    ph.set_accessible_value("002.01.000");
    assert_eq!(rig.pos(), 3840, "时间码 SetValue 必须真正改 transport");
    assert_eq!(rig.port.ui().get_playhead_ticks(), 3840, "界面镜面同值");
    assert_eq!(
        rig.port.ui().get_timecode().as_str(),
        "002.01.000",
        "时间码读数一致"
    );

    // 读回值 = 写入值（ValuePattern 与同源模型一致）。
    let tree = rig.port.refresh_tree(None).expect("控件树");
    let readback = tree
        .find_by_id("piano-roll-playhead")
        .and_then(|n| n.value.clone())
        .expect("playhead 必须有 accessible-value");
    assert_eq!(readback, "002.01.000", "读回值必须与写入的时间码一致");

    // 非法文本：一条命令都不发，位置不动。
    let before = rig.pos();
    ph.set_accessible_value("not-a-bar");
    assert_eq!(rig.pos(), before, "非法文本不得改 transport");
}

#[test]
fn dragging_playhead_seeks_and_keeps_note_selection() {
    let mut rig = Rig::new();
    // 归零 + 预置一颗音符选区（拖光标不该动它）。
    let ph = find_by_accessible_id(rig.port.ui(), "piano-roll-playhead").unwrap();
    ph.set_accessible_value("1");
    assert_eq!(rig.pos(), 0, "先归零");
    rig.port
        .ui()
        .set_selected_ulids(slint::ModelRc::new(slint::VecModel::from(vec![
            slint::SharedString::from("01JTESTDRAG00000000000000"),
        ])));
    rig.port.ui().set_selected_note_count(1);
    let sel_before = rig.sel_count();
    assert_eq!(sel_before, 1, "预置选区必须成功");

    // playhead 竖线在 scroll-area 内的局部列 = 56 + space-5(12) + tick/tpp − scroll。
    // 初始 tick=0、scroll=0 ⇒ 68px；y 取网格带内 60px。
    let roll_tpp = rig.port.ui().get_roll_ticks_per_pixel();
    let tree = rig.port.refresh_tree(None).unwrap();
    let sa = tree
        .find_by_id("piano-roll-scroll-area")
        .unwrap()
        .bounds
        .unwrap();
    let start_x = 56.0 + 12.0;
    let y = 60.0;
    rig.port
        .dispatch_pointer_down("piano-roll-scroll-area", start_x, y, PointerButton::Left)
        .expect("down 必须送达");
    // 拖到第 2 小节线：tick 3840 ⇒ 局部列 = 68 + 3840/roll_tpp。
    let target_local_x = 56.0 + 12.0 + (3840.0 / roll_tpp as f64);
    rig.port
        .dispatch_pointer_move(sa.x as f64 + target_local_x, sa.y as f64 + y)
        .expect("move 必须送达");
    rig.port
        .dispatch_pointer_up(PointerButton::Left)
        .expect("up 必须送达");

    assert!(rig.pos() > 0, "拖动光标必须让 transport 前进");
    assert_eq!(
        rig.port.ui().get_timecode().as_str(),
        "002.01.000",
        "落在第 2 小节"
    );
    assert_eq!(rig.sel_count(), sel_before, "拖动光标不得清空音符选区");
}

// ---------------------------------------------------------------------------
// ④ 纯函数：粘贴落点 = 编辑光标（工程绝对 tick）
// ---------------------------------------------------------------------------

#[test]
fn paste_at_second_bar_starts_notes_at_or_after_3840() {
    let mut project = yeban_model::samples::filled_project();
    // 找一个含 ≥2 音符、且 start_tick=0 的 MIDI 摆放，覆盖到第 2 小节。
    let mut target = None;
    for track in project.tracks.values() {
        for placement in track.clips.values() {
            let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
                continue;
            };
            let Some(notes) = entry.content.notes() else {
                continue;
            };
            if notes.len() >= 2 && placement.start_tick == 0 && placement.duration_ticks >= 3840 {
                target = Some((
                    placement.id.to_canonical_string(),
                    notes
                        .keys()
                        .take(2)
                        .map(ToString::to_string)
                        .collect::<Vec<_>>(),
                    placement.duration_ticks,
                ));
                break;
            }
        }
        if target.is_some() {
            break;
        }
    }
    let (ulid, selected, duration) = target.expect("夹具必须有覆盖第 2 小节的 MIDI 摆放");

    let clipboard = host::note_clipboard_notes_for(&project, &selected);
    assert_eq!(clipboard.len(), 2, "复制选中 2 颗");

    // 编辑光标停在第 1 小节（0）：落点 < 3840（修前现象）。
    let (ops_1, _) = note_paste_ops_for(&project, &clipboard, &ulid, 0);
    let starts_1: Vec<u64> = ops_1
        .iter()
        .map(|op| match op {
            yeban_model::ops::Op::AddNote { note, .. } => note.start_tick,
            _ => panic!("只允许 AddNote"),
        })
        .collect();
    assert!(
        starts_1.len() == 2 && starts_1.iter().all(|s| *s < 3840),
        "修前：光标在 0 ⇒ 原音符重叠"
    );

    // 编辑光标定位到第 2 小节（3840，且仍在片段 [0, duration) 内）：落点 >= 3840。
    let playhead = 3840_u64.min(duration - 1);
    let (ops_2, _) = note_paste_ops_for(&project, &clipboard, &ulid, playhead);
    assert_eq!(ops_2.len(), 2, "第 2 小节内必须可粘贴");
    let starts_2: Vec<u64> = ops_2
        .iter()
        .map(|op| match op {
            yeban_model::ops::Op::AddNote { note, .. } => note.start_tick,
            _ => panic!("只允许 AddNote"),
        })
        .collect();
    assert!(
        starts_2.len() == 2 && starts_2.iter().all(|s| *s >= playhead),
        "修后：光标在第 2 小节 ⇒ 音符 start_tick >= 落点"
    );
}

// ---------------------------------------------------------------------------
// ⑤ 源码接线守卫（删任一处即红）
// ---------------------------------------------------------------------------

#[test]
fn contract_wiring_is_complete_and_has_red_contrast() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let pr = std::fs::read_to_string(root.join("ui/console/piano_roll.slint"))
        .expect("读 piano_roll.slint");
    let dock =
        std::fs::read_to_string(root.join("ui/lower_dock.slint")).expect("读 lower_dock.slint");
    let app = std::fs::read_to_string(root.join("ui/app.slint")).expect("读 app.slint");
    let host = std::fs::read_to_string(root.join("src/host.rs")).expect("读 host.rs");

    let required = [
        (
            "piano_roll.slint: SetValue action",
            pr.contains("accessible-action-set-value(v) => { root.roll-seek-bar(v); }"),
        ),
        (
            "piano_roll.slint: 命中判定",
            pr.contains("root.playhead-dragging = true;"),
        ),
        (
            "piano_roll.slint: 拖动上报",
            pr.contains("root.roll-seek(self.mouse-x - 56px - Tokens.space-5);"),
        ),
        (
            "lower_dock.slint: 转发",
            dock.contains("roll-seek-bar(v) => { root.roll-seek-bar(v); }"),
        ),
        (
            "app.slint: 接到 host",
            app.contains("roll-seek(x) => { root.ruler-seek(x); }"),
        ),
        (
            "host.rs: 时间码解析入口",
            host.contains("pub fn ruler_seek_tick_from_text("),
        ),
        (
            "host.rs: SetValue 用新解析",
            host.contains("ruler_seek_tick_from_text(&value, grid, bar, span)"),
        ),
    ];
    let missing: Vec<&str> = required
        .iter()
        .filter(|(_, ok)| !ok)
        .map(|(n, _)| *n)
        .collect();
    assert!(missing.is_empty(), "必备接线缺失：{missing:?}");

    // 红对照：把 SetValue action 这一行删掉 ⇒ 守卫必须红。
    let mutated = pr.replace(
        "accessible-action-set-value(v) => { root.roll-seek-bar(v); }",
        "// removed by red-contrast probe",
    );
    assert!(
        !mutated.contains("accessible-action-set-value(v)"),
        "红对照：删掉 action 后必须不再命中"
    );
}
