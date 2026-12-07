//! T-FIX-2005343：通道条插槽行内「移除」入口 + 设备机架重排 —— 活窗口判据。
//!
//! 背景（`T-WIN-VAL-20261203-61`）：Windows 实机报①设备机架卡片没有上移/下移控件、
//! ②通道条（INSERTS）插槽行没有移除入口，只能切到下坞设备机架删。
//!
//! 前提核查（本单在 `228484ac` 上复核，见 `evidence/premise.txt`）：
//! - ① **已成立（已被覆盖）**：`ce610b85`（2026-12-03）已加 `device-move` /
//!   `master-device-move` 回调、下坞卡片的 `↑`/`↓` 按钮与 `Op::MoveDevice` 精确求逆；
//!   本判据仍跑一遍"重排后顺序变化 + 撤销回原序"，把它钉住。
//! - ② **真缺失**：`left_panel.slint` 的 INSERTS 行只有"点击聚焦设备机架"，
//!   行内没有移除控件，也没有对应回调 —— 本单补上。
//!
//! 判据（窗口 1440×900）：
//! | # | 断言 | 基线 228484ac |
//! | ① | 设备机架 `device-1-move-up` 存在；点它之后链顺序 [A,B] → [B,A] | 绿（守卫） |
//! | ② | `undo.perform(UiAction::Undo)` 之后链顺序回到 [A,B] | 绿（守卫） |
//! | ③ | 通道条插槽 `inspector-insert-remove-1` 在无障碍树中 | 红：无此节点 |
//! | ④ | 点它之后模型里第 2 台设备消失、第 1 台还在，且模块回执可见 | 红：无入口 |
//! | ⑤ | 撤销之后两台设备原序回来 | 红：无入口 |
//!
//! ⛔ 不证听感/像素；只钉模型落盘与无障碍节点。

#![allow(unused)]

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::{BuiltinEffect, TrackHeightLayout, ViewState, builtin_effect_device};
use yeban_app::host::{self, ProductionLoop};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UiAction, UndoPort, UndoSession};
use yeban_model::EntityId;
use yeban_model::project::YebanProjectV1;
use yeban_model::samples::filled_project;
use yeban_ui_test_port::port::{Permission, PointerButton};
use yeban_ui_test_port::render::{LivePort, report_line};
use yeban_ui_test_port::{Size, UiTestPort};

const WINDOW: Size = Size::new(1440, 900);
const NOW_MS: u64 = 1_760_000_000_000;
/// 滚动条缩放下每像素 30 tick（与其余界面判据同款）。
const TICKS_PER_PIXEL: u64 = 30;

/// 一台挂两件内置效果的展示轨（EQ + Reverb），主总线清空以免下标被挤。
fn project_with_two_inserts() -> (YebanProjectV1, EntityId, EntityId, EntityId) {
    let mut project = filled_project();
    let master = project.master_bus_track_id;
    let eq = builtin_effect_device(BuiltinEffect::Eq).expect("契约里必须有 EQ");
    let reverb = builtin_effect_device(BuiltinEffect::Reverb).expect("契约里必须有 Reverb");
    let (eq_id, reverb_id) = (eq.id, reverb.id);
    let track = project
        .tracks
        .values_mut()
        .find(|track| track.id != master)
        .expect("filled_project 必须有非主总线轨");
    let track_id = track.id;
    track.devices = vec![eq, reverb];
    project
        .tracks
        .get_mut(&master)
        .expect("filled_project 必须有主总线")
        .devices = Vec::new();
    (project, track_id, eq_id, reverb_id)
}

/// 点一个无障碍节点（与 `device_card_live_a11y` 同款：取节点几何中心再按下/抬起）。
fn click(live: &mut LivePort<MainWindow>, id: &str) {
    let (w, h) = {
        let tree = live.refresh_tree(None).expect("控件树");
        let node = tree
            .find_by_id(id)
            .unwrap_or_else(|| panic!("{id} 不在无障碍树里"));
        let bounds = node.bounds.unwrap_or_else(|| panic!("{id} 必须有几何"));
        (bounds.width as f64 / 2.0, bounds.height as f64 / 2.0)
    };
    live.dispatch_pointer_down(id, w, h, PointerButton::Left)
        .expect("按下");
    live.dispatch_pointer_up(PointerButton::Left).expect("释放");
}

/// 取权威工程里该轨的设备链名字（判定"顺序变化"的唯一读数）。
fn chain_names(port: &UndoPort, track_id: EntityId) -> Vec<String> {
    port.with_project(|project| {
        project
            .tracks
            .get(&track_id)
            .map(|track| {
                track
                    .devices
                    .iter()
                    .map(|device| device.name.clone())
                    .collect()
            })
            .unwrap_or_default()
    })
    .unwrap_or_default()
}

fn chain_ids(port: &UndoPort, track_id: EntityId) -> Vec<EntityId> {
    port.with_project(|project| {
        project
            .tracks
            .get(&track_id)
            .map(|track| track.devices.iter().map(|device| device.id).collect())
            .unwrap_or_default()
    })
    .unwrap_or_default()
}

/// 打开撤销会话的端口（与其余 Tier-1 判据同款装配）。
fn undo_port(project: &YebanProjectV1) -> Rc<UndoPort> {
    Rc::new(UndoPort::new(
        UndoSession::open(
            "<判据 T-FIX-2005343>".to_owned(),
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("打开撤销会话"),
    ))
}

/// 通道条（Inspector）视角：选中那条轨，INSERTS 行按选中轨投影。
fn live_with_strip() -> (
    LivePort<MainWindow>,
    Rc<UndoPort>,
    EntityId,
    EntityId,
    EntityId,
) {
    let (project, track_id, eq_id, reverb_id) = project_with_two_inserts();
    let view = ViewState::from_project_with_zoom_cursor_layout_and_selection(
        &project,
        TICKS_PER_PIXEL,
        0,
        &TrackHeightLayout::default(),
        Some(&track_id.to_string()),
        &std::collections::HashSet::new(),
    )
    .expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let port = undo_port(&project);
    let live = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 2)
    })
    .expect("Tier-1 平台 + 主窗口");
    host::wire_device_rack(live.ui(), &port);
    host::wire_edit_surfaces(live.ui(), &port);
    // 左栏是滚动容器：默认下坞高度会把 INSERTS 压到视口外，无头控件树只收视口内的节点
    // （既有 `t1922_full_hd_layout` 同款现象）。压到下坞 40px ⇒ INSERTS 整块进视口。
    live.ui().set_lower_dock_height(40.0);
    // 投影一次：`selected-track-inserts` 只在 `apply_view` 里写（⛔ 不是窗口构造时）。
    host::apply_view(live.ui(), &view, WINDOW.width as f32, 0.0);
    live.ui().set_selected_track_id(track_id.to_string().into());
    live.ui().set_left_panel_tab("inspector".into());
    live.ui().set_show_left_inspector(true);
    let mut live = live;
    live.refresh_tree(None).expect("控件树");
    (live, port, track_id, eq_id, reverb_id)
}

/// 设备机架（下坞）视角：console tab 2 ⇒ 下坞 active-tab = "devices"。
fn live_with_rack() -> (LivePort<MainWindow>, Rc<UndoPort>, EntityId) {
    let (project, track_id, _eq, _reverb) = project_with_two_inserts();
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let port = undo_port(&project);
    let production = ProductionLoop::start(&project, 0).expect("引擎重建");
    let engine = production.engine_handle();
    let view_cell = Rc::new(RefCell::new(view.clone()));
    let mut live = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 2)
    })
    .expect("Tier-1 平台 + 主窗口");
    host::wire_device_rack(live.ui(), &port);
    host::wire_edit_surfaces(live.ui(), &port);
    host::wire_aether_actions(
        live.ui(),
        Rc::clone(&port),
        Rc::clone(&engine),
        Rc::clone(&view_cell),
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    live.refresh_tree(None).expect("控件树");
    (live, port, track_id)
}

/// 判据 ①：下坞卡片的"下移一台"真实改动链顺序（[EQ, Reverb] → [Reverb, EQ]）。
#[test]
fn rack_move_down_changes_chain_order() {
    let (mut live, port, track_id) = live_with_rack();
    let before = chain_names(&port, track_id);
    assert_eq!(before.len(), 2, "夹具必须有两台设备：{before:?}");
    let tree = live.refresh_tree(None).expect("控件树");
    assert!(
        tree.find_by_id("device-0-move-down").is_some(),
        "设备机架卡片没有下移控件（下坞设备页没打开？）"
    );
    click(&mut live, "device-0-move-down");
    let after = chain_names(&port, track_id);
    assert_eq!(
        after,
        vec![before[1].clone(), before[0].clone()],
        "下移之后链顺序必须真的换了（前后都是两台）"
    );
    report_line("[#2005343 ①] 下移一台后链顺序反转");
}

/// 判据 ②：撤销一次，链顺序回到原样（`Op::MoveDevice` 的精确求逆）。
#[test]
fn rack_move_down_is_undoable() {
    let (mut live, port, track_id) = live_with_rack();
    let before = chain_ids(&port, track_id);
    click(&mut live, "device-0-move-down");
    assert_ne!(
        chain_ids(&port, track_id),
        before,
        "先要真的动了，撤销才有意义"
    );
    let outcome = port.perform(UiAction::Undo);
    assert!(
        !matches!(outcome, yeban_app::undo::ActionOutcome::Refused { .. }),
        "撤销被拒绝：{outcome:?}"
    );
    assert_eq!(chain_ids(&port, track_id), before, "一次撤销回到原顺序");
    report_line("[#2005343 ②] 撤销恢复原设备链");
}

/// 判据 ③：通道条 INSERTS 行自带移除入口（无障碍可发现）。
#[test]
fn strip_insert_remove_is_in_the_a11y_tree() {
    let (mut live, _port, _track_id, _eq, _reverb) = live_with_strip();
    let tree = live.refresh_tree(None).expect("控件树");
    assert!(
        tree.find_by_id("inspector-insert-remove-0").is_some(),
        "第 1 个插槽行没有移除入口（INSERTS 区没渲染？）"
    );
    assert!(
        tree.find_by_id("inspector-insert-remove-1").is_some(),
        "第 2 个插槽行没有移除入口"
    );
    report_line("[#2005343 ③] inspector-insert-remove-0/1 在场");
}

/// 判据 ④⑤：点第 2 个插槽的 × ⇒ 那台设备消失、第 1 台还在、回执可见；撤销两台复原。
#[test]
fn strip_insert_remove_drops_the_device_and_undo_restores() {
    let (mut live, port, track_id, eq_id, reverb_id) = live_with_strip();
    assert_eq!(
        chain_ids(&port, track_id),
        vec![eq_id, reverb_id],
        "夹具顺序"
    );

    click(&mut live, "inspector-insert-remove-1");

    assert_eq!(
        chain_ids(&port, track_id),
        vec![eq_id],
        "第 2 个插槽（Reverb）必须从设备链里消失，EQ 留着"
    );
    assert!(
        live.ui().get_module_status_text().contains("已移除插槽"),
        "移除之后要有可见回执：{:?}",
        live.ui().get_module_status_text()
    );

    let outcome = port.perform(UiAction::Undo);
    assert!(
        !matches!(outcome, yeban_app::undo::ActionOutcome::Refused { .. }),
        "撤销被拒绝：{outcome:?}"
    );
    assert_eq!(
        chain_ids(&port, track_id),
        vec![eq_id, reverb_id],
        "撤销之后两台原序回来"
    );
    report_line("[#2005343 ④⑤] 插槽移除生效且可撤销");
}
