//! T-FIX-2015932：自动化泳道提示必须列出 Alt+单击删除入口；删除未命中时
//! toast 必须直接给具体原因，而不是通用“被模型拒绝了”。
//!
//! - 前提复现（ISS-MXFJQ18A-728F2B）：泳道悬浮提示只写“单击：修改/新增自动化点 ·
//!   Shift+单击：新增点 · Ctrl+单击：切换曲线”，完全没提 Alt+单击删除；
//!   Alt+单击空白处未命中时，`report_rejected` 把“此处没有可删除的点”当 action
//!   拼进通用模板，toast 变成“……没有可删除的点没有生效：这一步被模型拒绝了，
//!   工程没有变化。再试一次……”——句子拼坏不说，未命中根本没有提交可言，
//!   “被模型拒绝、再试一次”还是错的 framing（同一空位置重试永远不会成功）。
//! - 修复判据：悬停鼓轨音量泳道，`Theme.hover-tip` 含“Alt+单击：删除点”；
//!   在鼓轨音量泳道 A3（tick 3840）之后 960 tick 处调用删除，toast 含
//!   “此处没有可删除的点”，不含“被模型拒绝了”/“再试一次”，点数仍为 3。

use std::cell::RefCell;
use std::rc::Rc;

use slint::ComponentHandle as _;
use slint::LogicalPosition;
use slint::Model as _;
use yeban_app::automation::project_lanes_at_cursor;
use yeban_app::bridge::{DEFAULT_TICKS_PER_PIXEL, ViewState, demo_project};
use yeban_app::cli::Language;
use yeban_app::host;
use yeban_app::i18n::tr_in;
use yeban_app::input::InputContext;
use yeban_app::scene::DemoScene;
use yeban_app::ui::{MainWindow, Theme};
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::AutomationTarget;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size, UiTestPort};

/// 新提示的完整 msgid（与 `arrangement.slint` 的 `@tr` 字面一致）。
const LANE_TOOLTIP_MSGID: &str =
    "单击：修改/新增自动化点 · Shift+单击：新增点 · Ctrl+单击：切换曲线 · Alt+单击：删除点";

/// 演示工程鼓轨（track_index 0）音量泳道的点数。
fn drum_volume_point_count(undo: &UndoPort) -> usize {
    undo.with_project(|project| {
        let track = project
            .tracks
            .values()
            .find(|track| track.name == "鼓")
            .expect("演示工程有鼓轨");
        let target = AutomationTarget::TrackVolume { track_id: track.id };
        let lane = track
            .automation_lanes
            .get(&target)
            .expect("鼓轨音量泳道存在");
        lane.points.len()
    })
    .expect("读回工程")
}

/// 建 LivePort 主窗口并接好编辑面；返回（端口，undo，鼓轨音量泳道 index）。
fn setup_drum_volume_lane() -> (LivePort<MainWindow>, Rc<UndoPort>, usize) {
    let project = demo_project();
    // 鼓轨音量泳道（track_index 0，target_key "volume"）：A1 tick 0、A2 tick 1920、
    // A3 tick 3840；鼓片段占 tick 0..3840（屏上 0..128px）。
    let lanes =
        project_lanes_at_cursor(&project, DEFAULT_TICKS_PER_PIXEL, 0).expect("投影演示工程泳道");
    let lane = lanes
        .iter()
        .find(|lane| lane.track_index == 0 && lane.target_key == "volume")
        .expect("鼓轨音量泳道存在");
    assert!(!lane.folded, "鼓轨音量泳道必须未折叠，否则点不可点");
    let lane_index = lane.index;

    let view = ViewState::from_project(&project).expect("演示工程投影");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let session = UndoSession::open("2015932-delete-toast", "ui-test", project.clone(), 1)
        .expect("测试工程开会话");
    let undo = Rc::new(UndoPort::new(session));
    host::wire_edit_surfaces(port.ui(), &undo);
    host::wire_undo(port.ui(), &undo);
    let context = Rc::new(RefCell::new(InputContext::new()));
    host::wire_keys(port.ui(), context, Some(Rc::clone(&undo)), None, None);
    port.window().request_redraw();
    let _ = port.window().capture().expect("预热编曲绘制");
    let _ = port.refresh_tree(None).expect("抓编曲控件树");

    let ui = port.ui();
    assert_eq!(ui.get_roll_scroll_x(), 0.0, "测试起手横向滚动必须为 0");
    assert!(ui.get_automation_visible(), "测试起手自动化泳道必须可见");
    // 泳道带几何已投影，否则删除回调算不出泳道。
    assert!(
        ui.get_automation_lane_band_ys().row_count() > lane_index,
        "泳道带模型必须覆盖鼓轨音量泳道"
    );
    (port, undo, lane_index)
}

#[test]
fn lane_tooltip_lists_alt_click_delete() {
    let (port, _undo, _lane_index) = setup_drum_volume_lane();
    let ui = port.ui();
    // 悬停鼓轨音量泳道上片段之外的空白处（屏上 x=300，tick 9000，超出鼓片段
    // 0..128px），让 lane-touch 的 TooltipBubble 显示。
    let lanes = project_lanes_at_cursor(&demo_project(), DEFAULT_TICKS_PER_PIXEL, 0)
        .expect("投影演示工程泳道");
    let lane = lanes
        .iter()
        .find(|lane| lane.track_index == 0 && lane.target_key == "volume")
        .expect("鼓轨音量泳道存在");
    let lane_node = port
        .tree()
        .iter()
        .find(|node| node.id == lane.element_id)
        .and_then(|node| node.bounds)
        .expect("鼓轨音量泳道带必须有几何");
    let hover_x = lane_node.x as f32 + 300.0;
    let hover_y = lane_node.y as f32 + lane_node.height as f32 / 2.0;
    port.window()
        .pointer_move(LogicalPosition::new(hover_x, hover_y));
    port.window().request_redraw();
    let tip = ui.global::<Theme<'_>>().get_hover_tip().to_string();
    // 提示走 @tr，locale 随环境；与中文原文或英文译文精确比对完整文案。
    assert!(
        tip == tr_in(Language::ZhCn, LANE_TOOLTIP_MSGID)
            || tip == tr_in(Language::EnUs, LANE_TOOLTIP_MSGID),
        "泳道悬浮提示必须完整列出单击/Shift/Ctrl/Alt+单击删除，实测：{tip}"
    );
    // 英文词表同步：新 msgid 必须有英文译文，否则切英文时提示退回中文。
    let en_tip = tr_in(Language::EnUs, LANE_TOOLTIP_MSGID);
    assert!(
        en_tip.contains("Alt+click: delete point"),
        "英文词表的新提示必须含 Alt+click 删除，实测：{en_tip}"
    );
}

#[test]
fn delete_miss_toasts_specific_reason_not_model_rejected() {
    let (port, undo, lane_index) = setup_drum_volume_lane();
    let ui = port.ui();
    assert_eq!(
        drum_volume_point_count(&undo),
        3,
        "起手鼓轨音量泳道须为 A1/A2/A3 三点"
    );
    // 未命中点：tick 4800（x=160px），距最近点 A3（tick 3840）960 tick，
    // 远超 8*ticks_per_pixel=240 tick 的容差；y 取泳道带中部。
    let tops = ui.get_automation_lane_band_ys();
    let heights = ui.get_automation_lane_band_heights();
    let band_top = tops.row_data(lane_index).expect("鼓轨音量泳道带顶");
    let band_height = heights.row_data(lane_index).expect("鼓轨音量泳道带高");
    let click_x = 160.0f32;
    let click_y = band_top - 42.0 + band_height / 2.0;
    ui.invoke_automation_lane_delete(click_x, click_y);
    port.window().request_redraw();
    assert!(
        ui.get_show_floating_toast(),
        "删除未命中必须弹出 toast，不能静默"
    );
    let toast = ui.get_toast_message().to_string();
    assert!(
        toast.contains("此处没有可删除的点"),
        "未命中 toast 必须直接给具体原因，实测：{toast}"
    );
    assert!(
        !toast.contains("被模型拒绝了"),
        "未命中根本没有提交，toast 不得说被模型拒绝，实测：{toast}"
    );
    assert!(
        !toast.contains("再试一次"),
        "未命中重试同一空位置永远不会成功，toast 不得叫用户再试一次，实测：{toast}"
    );
    assert_eq!(
        drum_volume_point_count(&undo),
        3,
        "未命中删除不得改动工程点数"
    );
}
