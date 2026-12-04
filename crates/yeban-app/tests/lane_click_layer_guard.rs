//! **自动化泳道可见时，片段覆盖区与空白区的单击都归自动化编辑**（T-FIX-2005411）。
//!
//! 旧判据（T-FIX-968）钉的是相反行为：片段本体点击优先。Windows 实机
//! `T-WIN-VAL-20261204-112` / `DEF-112-01` 判 FAIL —— 覆盖区内的自动化编辑被
//! 片段命中面抢占，用户无法完成该区编辑；空白区 PASS。
//!
//! 本判据用**真实合成点击**钉住修复后的两路：
//!
//! | 判据 | 证的事 |
//! | :--- | :--- |
//! | ① | 单击片段本体（`clip-{ulid}-body` 中心，落在泳道带内）⇒ 自动化点数 +1，**不**把这次单击当成片段选中 |
//! | ② | 单击片段**外**的同一泳道热区 ⇒ 自动化点数 +1 |
//!
//! 两击都在同一条轨、同一条泳道带内，唯一差别是 x 是否落在片段覆盖区 —
//! 区分的正是「片段命中面是否把泳道单击吃掉」这条路径。
//!
//! ## 平台约束
//!
//! `slint::platform::set_platform` 是线程局部的且每线程只能装配一次 ⇒ 本文件
//! 只保留这一条建窗判据；其余纯函数判据在别的测试文件里。

#![allow(unused)]
use std::cell::RefCell;
use std::rc::Rc;

use slint::Model as _;
use yeban_app::bridge::{ClipView, ViewState, demo_project};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort as _};

const NOW_MS: u64 = 1_700_000_000_000;
const WINDOW: Size = Size::new(1440, 900);
const FLICKABLE: &str = "arr-lanes-flickable";

/// 片段绘制几何（与 `host::clip_marquee_hits` 的判据侧复算同源）。
fn block_rect(view: &ViewState, clip: &ClipView) -> (f32, f32, f32, f32) {
    let ys = view.track_ys();
    let heights = view.track_heights();
    (
        clip.x.max(0.0),
        ys[clip.track_index] + 4.0,
        clip.width.max(12.0),
        (heights[clip.track_index] - 8.0).max(52.0),
    )
}

fn lane_points(undo: &Rc<UndoPort>, target: &yeban_model::AutomationTarget) -> Vec<(u64, f32)> {
    let project = undo.try_project().expect("工程必须可读");
    let track = project
        .tracks
        .get(&target.track_id())
        .expect("目标轨道必须存在");
    track
        .automation_lanes
        .get(target)
        .map_or_else(Vec::new, |lane| {
            lane.points.values().map(|p| (p.tick, p.value)).collect()
        })
}

fn lane_point_count(undo: &Rc<UndoPort>, target: &yeban_model::AutomationTarget) -> usize {
    let project = undo.try_project().expect("工程必须可读");
    let track = project
        .tracks
        .get(&target.track_id())
        .expect("目标轨道必须存在");
    track
        .automation_lanes
        .get(target)
        .map_or(0, |lane| lane.points.len())
}

#[test]
fn covered_clip_and_blank_lane_both_edit_automation() {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("演示工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<lane-click-layer>", "yeban-app", project.clone(), NOW_MS)
            .expect("打开"),
    ));
    let live_view = Rc::new(RefCell::new(view.clone()));
    host::wire_clip_scope(port.ui(), Rc::clone(&live_view), Some(Rc::clone(&undo)));
    // 片段本体的 `up` 只有在 `clip-drag-grab` 返回 true（未拖动）时才报
    // `clip-select`；产品进程同样接这个端口。
    host::wire_clip_drag(port.ui(), &undo);
    host::wire_automation_lane_click(port.ui(), &undo);
    host::wire_automation_lane_drag(port.ui(), &undo);
    assert!(
        port.ui().get_automation_visible(),
        "本判据测的是默认态：自动化泳道必须可见"
    );
    port.refresh_tree(None).expect("必须能抓控件树");

    let bounds = port
        .tree()
        .find_by_id(FLICKABLE)
        .expect("控件树里必须有编曲滚动面")
        .bounds
        .expect("滚动面必须有几何");
    let origin_x = f64::from(port.ui().get_track_headers_width()) + 5.0;
    let visible_tx_max = (bounds.width as f32) - (origin_x as f32) - 24.0;

    // 取一条轨、它的第一卷片段、同一轨的第一条泳道。
    let clip = view
        .clips
        .iter()
        .find(|clip| {
            let (x, _, w, _) = block_rect(&view, clip);
            x + w / 2.0 < visible_tx_max
        })
        .expect("演示工程必须有可见片段");
    let (cx, cy, cw, ch) = block_rect(&view, clip);
    let clip_center_y = cy + ch / 2.0;
    // 必须选「覆盖片段中心的那条带」，否则点会落到同轨的另一条泳道，
    // 断言就测不到被抢占的路径。
    let lane = view
        .automation_lanes
        .iter()
        .find(|lane| {
            lane.track_index == clip.track_index
                && clip_center_y >= lane.band_y
                && clip_center_y < lane.band_y + lane.band_height
        })
        .expect("片段中心必须落在所属轨的某条泳道带内");
    // 缺陷路径守卫：片段本体中心必须落在一条泳道带内。
    assert!(
        view.automation_lanes.iter().any(|lane| {
            lane.track_index == clip.track_index
                && clip_center_y >= lane.band_y
                && clip_center_y < lane.band_y + lane.band_height
        }),
        "片段本体中心必须落在泳道带内（否则测不到被吞路径）：track {} y {clip_center_y}",
        clip.track_index
    );

    // ① 片段本体中心：真实合成按下/释放。
    let body_id = format!("clip-{}-body", clip.placement_id);
    let body_bounds = port
        .tree()
        .find_by_id(&body_id)
        .and_then(|node| node.bounds)
        .expect("片段本体必须进控件树");
    let points_before_clip_click = lane_points(&undo, &lane.target);
    // x 取片段横向中心，y 取命中泳道带的纵向中心（仍在片段内）：
    // 这样点到的就是 `lane.target` 的中间值，能区分「改值」与「根本没收到」。
    let body_click_y =
        f64::from(lane.band_y + lane.band_height / 2.0 - (view.track_ys()[clip.track_index] + 4.0));
    assert!(
        body_click_y > 0.0 && body_click_y < f64::from(body_bounds.height),
        "泳道中心必须在片段拖动面内：{body_click_y} / {}",
        body_bounds.height
    );
    port.dispatch_pointer_down(
        &body_id,
        f64::from(body_bounds.width) / 2.0,
        body_click_y,
        PointerButton::Left,
    )
    .expect("片段本体必须可按下");
    port.dispatch_pointer_up(PointerButton::Left)
        .expect("释放必须送达");

    let selected: Vec<String> = port
        .ui()
        .get_selected_clip_ulids()
        .iter()
        .map(|id| id.to_string())
        .collect();
    assert!(
        !selected.contains(&clip.placement_id),
        "覆盖区单击必须归自动化编辑，不得同时把片段选中：{selected:?}"
    );
    assert_ne!(
        port.ui().get_selected_clip_ulid().as_str(),
        clip.placement_id.as_str(),
        "主选中不得被覆盖区自动化编辑抢成片段"
    );
    let points_after_clip_click = lane_points(&undo, &lane.target);
    assert_ne!(
        points_after_clip_click, points_before_clip_click,
        "片段覆盖区单击必须改到自动化点（新增或改值；DEF-112-01：不得被片段命中面吃掉）"
    );

    // 覆盖区已有自动化点的拖动也必须可达：按下点、纵向拖 8px、松手提交。
    // 与上一击隔开，避免被当成片段双击（双击另有片段编辑器语义）。
    std::thread::sleep(std::time::Duration::from_millis(600));
    let point_x = f64::from(body_bounds.width) / 2.0;
    let point_y = body_click_y;
    port.dispatch_pointer_down(&body_id, point_x, point_y, PointerButton::Left)
        .expect("覆盖区既有点必须可按下");
    port.dispatch_pointer_move(
        f64::from(body_bounds.x) + point_x,
        f64::from(body_bounds.y) + point_y + 8.0,
    )
    .expect("覆盖区点拖动必须送达");
    port.dispatch_pointer_up(PointerButton::Left)
        .expect("覆盖区点拖动松手必须送达");
    assert_ne!(
        lane_points(&undo, &lane.target),
        points_after_clip_click,
        "覆盖区既有点的纵向拖动必须提交改值，不得被片段拖动面抢走"
    );

    // ② 同一泳道带、片段右侧的空白热区：单击仍归泳道。
    let lane_click_x = cx + cw + 20.0;
    let lane_click_y = lane.band_y + lane.band_height / 2.0;
    assert!(
        lane_click_x < visible_tx_max,
        "片段外泳道点击必须在可见宽内：{lane_click_x} vs {visible_tx_max}"
    );
    let points_before_lane_click = lane_point_count(&undo, &lane.target);
    port.dispatch_pointer_down(
        FLICKABLE,
        origin_x + f64::from(lane_click_x),
        f64::from(lane_click_y),
        PointerButton::Left,
    )
    .expect("片段外泳道必须可按下");
    port.dispatch_pointer_up(PointerButton::Left)
        .expect("释放必须送达");
    assert_eq!(
        lane_point_count(&undo, &lane.target),
        points_before_lane_click + 1,
        "片段外泳道热区单击必须新增一个自动化点"
    );
    assert_ne!(
        port.ui().get_selected_clip_ulid().as_str(),
        clip.placement_id.as_str(),
        "空白泳道加点也不得把片段误选中"
    );
}
