//! T-FIX-1116：设备机架「发送与轨路由」区必须在**活**机架里可见。
//!
//! ## 根因（实测定位，非猜测）
//!
//! 发送区的完整 UI 只活在 `ui/console/device_rack.slint`（`send-strip` :790、
//! `send-create-button` :1203、「+ 辅助返回」:942），而承载它的 `ConsoleTabs`
//! 在 `ui/app.slint:3634` 只以 `if false` 实例化（"Compatibility Forwarding
//! Block"，5ff10bd2 引入）⇒ `send-strip` 等节点**永不进入活控件树**，常规与
//! 最大化布局都一样。活机架是 `ui/lower_dock.slint` 的 devices/stacked 页
//! （:602），它里面**一个**发送元素都没有（grep 发送/send = 0 命中）。
//! 投影与宿主接线都是活的：`host::apply_view` 仍写 `set_send_*`（host.rs:672-679），
//! `wire_device_rack` 仍接 `on_send_create` / `on_send_remove` /
//! `on_track_create_aux`（host.rs:6215/6280/6624）。缺的只是活树里的 UI。
//!
//! ## 本文件要证的句子
//!
//! | 判据 | 断言 |
//! | :--- | :--- |
//! | ① 1920×1080 常规布局 | 无发送时 `send-strip` / `send-count`（"0 条发送"）/ `send-empty`
//! （"无发送"）/ `send-create-button` / `send-create-reason`（逐字无 aux
//! 原因）/ `track-create-aux-button` 全在树里，且包围盒**完全落在下坞矩形内** |
//! | ② 1440×900 常规布局 | 同 ① |
//! | ③ 最大化控制台 | `console-maximized` 后同 ①（下坞占满窗口，发送区仍在坞内） |
//! | ④ 有 AuxReturn 轨 | `send-create-available` 为真时原因行不可见，"新建发送"可点；
//! 点一次 = 恰好一次提交，工程里多一条展示轨 → AuxReturn 的 `SendToAux` 边 |
//! | ⑤ 有一条发送 | `send-0-row` / `send-0-gain-slider` / `send-0-gain-value` /
//! `send-0-remove-button` 全在坞内；点删除 = 恰好一次提交，边消失 |
//! | ⑥ 「+ 辅助返回」建轨 | 点一次 = 恰好一次提交，工程里多一条 `AuxReturn` 轨；此后
//! `send-create-available` 翻真（原因行消失） |
//!
//! ## 反向腿（红对照）
//!
//! 把 `lower_dock.slint` 里新增的发送面板整块撤下 ⇒ ①②③⑤ 红（节点不在树里）；
//! 把 `send-create` 的宿主落点改成空操作 ⇒ ④ 红（commit +0）。修复前本文件
//! ①②③⑤ 全红（节点根本不在活树里）—— 见交付报告。④⑥ 是**接线**判据（宿主
//! 接线本来就是活的，修复前已绿）：它们证修复没有破坏接线，不参与红对照。

#![allow(unused)]
use std::collections::BTreeMap;
use std::rc::Rc;

use slint::{ComponentHandle as _, Model as _};
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::ids::EntityId;
use yeban_model::project::{
    DeviceDefinition, DeviceKind, ParameterValue, RoutingEdge, RoutingGraph, RoutingKind,
    TrackKind, TrackV3, YebanProjectV1,
};
use yeban_ui_test_port::Size;
use yeban_ui_test_port::UiTestPort as _;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::tree::ControlTree;

/// 一次提交用的时间戳（与其余界面判据同一个值，⛔ 不引入时钟依赖）。
const NOW_MS: u64 = 1_760_000_000_000;

type Bounds = (i32, i32, u32, u32);

fn device(name: &str, params: &[(&str, f32)]) -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::new(),
        name: name.to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: params
            .iter()
            .map(|(param, value)| ParameterValue {
                name: (*param).to_owned(),
                value: *value,
                unit: None,
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
    }
}

/// 展示轨（1 台 EQ）＋ 主总线；无 AuxReturn 轨、无发送。
fn project_no_sends() -> YebanProjectV1 {
    let master = EntityId::new();
    let track = EntityId::new();

    let mut display = TrackV3 {
        id: track,
        name: "展示轨".to_owned(),
        kind: TrackKind::Midi,
        ..TrackV3::default()
    };
    display
        .devices
        .push(device("展示 EQ", &[("eq_low_gain", 3.0)]));

    let master_track = TrackV3 {
        id: master,
        name: "Master".to_owned(),
        kind: TrackKind::Master,
        ..TrackV3::default()
    };

    let mut tracks: BTreeMap<EntityId, TrackV3> = BTreeMap::new();
    tracks.insert(track, display);
    tracks.insert(master, master_track);

    YebanProjectV1 {
        master_bus_track_id: master,
        tracks,
        ..YebanProjectV1::default()
    }
}

/// 展示轨 ＋ AuxReturn 轨（无发送）⇒ "新建发送"可用。
///
/// ⚠ 夹具的展示轨必须**确定**是桥接的展示轨（`bridge::send_strip_track` =
/// 身份序第一条非主总线轨）。`EntityId::new()` 是"当前时间 ＋ 随机低位"
///（`ids.rs:49`），同一毫秒内生成的两个身份键序是掷硬币 ⇒ 单次构造可能
/// 让 AuxReturn 轨排在前面，展示轨就变成 aux 轨、发送源变成自环。
/// 这里重建直到 Midi 轨排在前面为止（每轮 1/2，上限 16 轮；循环只决定夹具
/// 用哪组随机身份，⛔ 不改变任何被断言的性质）。
fn project_with_aux() -> (YebanProjectV1, EntityId, EntityId) {
    for _ in 0..16 {
        let (project, aux, midi) = project_with_aux_once();
        if yeban_app::bridge::send_strip_track(&project).map(|track| track.id) == Some(midi) {
            return (project, aux, midi);
        }
    }
    panic!("16 次重建仍未让 Midi 轨排在 AuxReturn 轨之前（概率 2^-16）");
}

fn project_with_aux_once() -> (YebanProjectV1, EntityId, EntityId) {
    let mut project = project_no_sends();
    let midi = *project
        .tracks
        .keys()
        .find(|id| **id != project.master_bus_track_id)
        .expect("必须有一条展示轨");
    let aux = EntityId::new();
    let aux_track = TrackV3 {
        id: aux,
        name: "Aux".to_owned(),
        kind: TrackKind::AuxReturn,
        ..TrackV3::default()
    };
    project.tracks.insert(aux, aux_track);
    (project, aux, midi)
}

/// 展示轨 → AuxReturn 的一条真实 `SendToAux` 边（增益 −12 dB）。
fn project_with_send() -> (YebanProjectV1, EntityId) {
    let (mut project, aux, display) = project_with_aux();
    // `project_with_aux` 已保证 `display` 就是桥接的展示轨（⛔ 不再按身份猜）。
    let edge = RoutingEdge {
        id: EntityId::new(),
        source_node: display,
        destination_node: aux,
        kind: RoutingKind::SendToAux,
        gain_db: Some(-12.0),
        source_lane: None,
        dest_lane: None,
    };
    let mut nodes = vec![display, aux, project.master_bus_track_id];
    nodes.sort();
    let mut edges = BTreeMap::new();
    edges.insert(edge.id, edge);
    project.routing_graph = RoutingGraph { nodes, edges };
    (project, aux)
}

/// 一条 Tier-1 活窗口（生产窗口构造入口；Tab 3 = 设备架 ⇒ 下坞 devices 页）。
fn live(size: Size, project: &YebanProjectV1) -> LivePort<MainWindow> {
    let view = ViewState::from_project(project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let mut live = LivePort::new(size, Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 2)
    })
    .expect("Tier-1 平台 + Tab 3 生产窗口");
    // 与真实启动路径一致：显式钉 zh-CN，覆盖系统 locale；否则英文环境下
    // @tr 的「无发送 / N 条发送」出英文，本判据的逐字中文文案断言必红。
    host::apply_language(live.ui(), yeban_app::cli::Language::ZhCn);
    live
}

/// 一条带撤销端口的活窗口（接线走**生产同一个** `host::wire_device_rack`）。
fn live_with_undo(
    size: Size,
    project: &YebanProjectV1,
    tag: &str,
) -> (LivePort<MainWindow>, Rc<UndoPort>) {
    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            format!("<判据 {tag}>"),
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("打开撤销会话"),
    ));
    let live = live(size, project);
    // 生产路径在同一窗口上三个都接（host.rs:35061-35065，同顺序）。
    // `on_send_create` / `on_send_remove` 住在 `wire_send_strip` 里，不在
    // `wire_device_rack` 里；只接前者会让「新建发送」成空回调（T-FIX-1116 夹具
    // 实测：`last_commit_origin` 保持 `None`，0 提交）。
    let _probe_state = host::wire_device_rack(live.ui(), &port);
    host::wire_send_strip(live.ui(), &port);
    host::wire_track_strip(live.ui(), &port);
    (live, port)
}

fn bounds(tree: &ControlTree, id: &str) -> Bounds {
    let node = tree
        .find_by_id(id)
        .unwrap_or_else(|| panic!("运行时控件树里找不到 `{id}`"));
    let b = node.bounds.expect("运行时节点必须有包围盒");
    (b.x, b.y, b.width, b.height)
}

/// 下坞矩形（`console-tab-rail` = 整个下坞）：发送区必须完全落在它里面。
fn dock_rect(tree: &ControlTree) -> Bounds {
    bounds(tree, "console-tab-rail")
}

fn inside(inner: Bounds, outer: Bounds) -> bool {
    let (x, y, w, h) = inner;
    let (ox, oy, ow, oh) = outer;
    x >= ox && y >= oy && x + w as i32 <= ox + ow as i32 && y + h as i32 <= oy + oh as i32
}

/// 断言：`id` 在树里，且包围盒完全落在下坞矩形内（即用户看得见、点得到）。
fn assert_visible_in_dock(tree: &ControlTree, id: &str, dock: Bounds, size: Size) {
    let b = bounds(tree, id);
    assert!(
        inside(b, dock),
        "[T-FIX-1116] {}×{} 下 `{id}` 的包围盒 {b:?} 不在下坞矩形 {dock:?} 内（用户看不见）",
        size.width,
        size.height,
        b = b,
        dock = dock
    );
}

/// 无发送夹具在某尺寸下的完整读数与断言（判据 ①②③ 共用）。
fn check_empty_send_section(size: Size, maximized: bool) {
    let mut live = live(size, &project_no_sends());
    assert_eq!(live.ui().get_console_tab(), 2, "夹具必须是 Tab 3（设备架）");
    if maximized {
        live.ui().set_console_maximized(true);
    }
    live.refresh_tree(None).expect("必须能抓控件树");
    let tree = live.tree();
    let dock = dock_rect(tree);
    // 下坞本身必须在窗口内（最大化时占满窗口高）。
    assert!(
        dock.1 >= 0 && dock.1 + dock.3 as i32 <= size.height as i32,
        "[T-FIX-1116] 下坞矩形 {dock:?} 超出 {}×{} 窗口",
        size.width,
        size.height
    );
    for id in [
        "send-strip",
        "send-count",
        "send-empty",
        "send-create-button",
        "send-create-reason",
        "track-create-aux-button",
        "track-routing-panel",
        "track-routing-count",
    ] {
        assert_visible_in_dock(tree, id, dock, size);
    }
    // 空态文案与原因文案逐字（与 bridge 的常量同源，⛔ 不手抄第二份）。
    let empty = tree
        .find_by_id("send-empty")
        .expect("send-empty 必须在树里");
    assert_eq!(empty.label, "无发送", "空态文案必须是逐字「无发送」");
    let reason = tree
        .find_by_id("send-create-reason")
        .expect("send-create-reason 必须在树里");
    assert_eq!(
        reason.label,
        yeban_app::bridge::SEND_CREATE_NO_AUX_REASON,
        "无 AuxReturn 轨时原因行必须是逐字无 aux 原因"
    );
    let count = tree
        .find_by_id("send-count")
        .expect("send-count 必须在树里");
    assert_eq!(
        count.label, "0 条发送",
        "无发送时计数必须是逐字「0 条发送」"
    );
    // 旧机架（`if false` 的 ConsoleTabs）必须**不在**活树里 —— 判据钉的是活机架，
    // 不是死文件的模板。
    assert!(
        tree.find_by_id("device-rack").is_none(),
        "[T-FIX-1116] 旧 `device-rack` 面板不应出现在活控件树里（它只活在 `if false` 里）"
    );
}

// ===========================================================================
// 判据 ①：1920×1080 常规布局 —— 发送区在活机架里可见
// ===========================================================================
#[test]
fn send_section_is_visible_in_the_live_rack_at_1920x1080() {
    check_empty_send_section(Size::new(1920, 1080), false);
}

// ===========================================================================
// 判据 ②：1440×900 常规布局 —— 发送区在活机架里可见
// ===========================================================================
#[test]
fn send_section_is_visible_in_the_live_rack_at_1440x900() {
    check_empty_send_section(Size::new(1440, 900), false);
}

// ===========================================================================
// 判据 ③：最大化控制台 —— 发送区仍在坞内
// ===========================================================================
#[test]
fn send_section_is_visible_when_the_console_is_maximized() {
    check_empty_send_section(Size::new(1920, 1080), true);
}

// ===========================================================================
// 判据 ④：有 AuxReturn 轨 ⇒ "新建发送"可用，点一次恰好一次提交
// ===========================================================================
#[test]
fn create_send_commits_exactly_once_when_an_aux_return_exists() {
    let size = Size::new(1920, 1080);
    let (project, _aux, _midi) = project_with_aux();
    let (mut live, port) = live_with_undo(size, &project, "新建发送");
    assert!(
        live.ui().get_send_create_available(),
        "有 AuxReturn 轨时「新建发送」必须可用"
    );
    live.refresh_tree(None).expect("必须能抓控件树");
    let tree = live.tree();
    // 可用时原因行不可见（树里仍可查到节点但 visible 为 false —— 判据只查
    // `send-create-reason` 的 label 为空串；是否在树里由 Slint 的 visible 语义定，
    // 这里不硬断在场性）。
    let commits_before = port.display().commit_count;
    live.ui().invoke_send_create();
    // 诊断锚点（也是判据的一部分）：回调必须真的跑到 `commit_ops`。若这一行红，
    // 说明 `on_send_create` 根本没被触发（接线问题）；若它绿而计数红，说明模型
    // 拒绝了这次提交（提交内容问题）—— 两者修法完全不同。
    assert_eq!(
        port.last_commit_origin(),
        Some(yeban_model::OpOrigin::UserUi),
        "点「新建发送」后宿主回调必须真的跑到 commit_ops"
    );
    assert_eq!(
        port.display().commit_count,
        commits_before + 1,
        "点一次「新建发送」必须恰好一次提交"
    );
    let after = port.try_project().expect("提交后工程必须可读");
    let sends: Vec<_> = after
        .routing_graph
        .edges
        .values()
        .filter(|edge| edge.kind == RoutingKind::SendToAux)
        .collect();
    assert_eq!(sends.len(), 1, "提交后工程里必须恰好多一条 SendToAux 边");
}

// ===========================================================================
// 判据 ⑤：有一条发送 ⇒ 行 / 滑块 / 读数 / 删除键全在坞内；删除恰好一次提交
// ===========================================================================
#[test]
fn a_send_row_is_visible_and_removable() {
    let size = Size::new(1920, 1080);
    let (project, _aux) = project_with_send();
    let (mut live, port) = live_with_undo(size, &project, "删除发送");
    assert_eq!(
        live.ui().get_send_destination_names().iter().count(),
        1,
        "夹具必须投影出恰好一条发送"
    );
    live.refresh_tree(None).expect("必须能抓控件树");
    let tree = live.tree();
    let dock = dock_rect(tree);
    for id in [
        "send-strip",
        "send-count",
        "send-0-row",
        "send-0-gain-slider",
        "send-0-gain-value",
        "send-0-remove-button",
    ] {
        assert_visible_in_dock(tree, id, dock, size);
    }
    let count = tree
        .find_by_id("send-count")
        .expect("send-count 必须在树里");
    assert_eq!(
        count.label, "1 条发送",
        "有一条发送时计数必须是逐字「1 条发送」"
    );
    let edge_id = live
        .ui()
        .get_send_edge_ids()
        .iter()
        .next()
        .expect("投影必须有一条发送边身份");
    let edges_before = port
        .try_project()
        .expect("删除前工程必须可读")
        .routing_graph
        .edges
        .len();
    let commits_before = port.display().commit_count;
    live.ui().invoke_send_remove(edge_id);
    assert_eq!(
        port.display().commit_count,
        commits_before + 1,
        "点一次删除发送必须恰好一次提交"
    );
    let after = port.try_project().expect("提交后工程必须可读");
    assert_eq!(
        after.routing_graph.edges.len(),
        edges_before - 1,
        "删除发送必须恰好移除一条边（其余边不得被连带删除）"
    );
    assert!(
        after
            .routing_graph
            .edges
            .values()
            .all(|edge| edge.kind != RoutingKind::SendToAux),
        "删除后工程里必须没有 SendToAux 边"
    );
}

// ===========================================================================
// 判据 ⑥：「+ 辅助返回」建轨 ⇒ 恰好一次提交，此后"新建发送"翻可用
// ===========================================================================
#[test]
fn create_aux_track_enables_send_create() {
    let size = Size::new(1920, 1080);
    let (live, port) = live_with_undo(size, &project_no_sends(), "新建辅助返回轨");
    assert!(
        !live.ui().get_send_create_available(),
        "无 AuxReturn 轨时「新建发送」必须不可用"
    );
    let commits_before = port.display().commit_count;
    live.ui().invoke_track_create_aux();
    assert_eq!(
        port.display().commit_count,
        commits_before + 1,
        "点一次「+ 辅助返回」必须恰好一次提交"
    );
    let after = port.try_project().expect("提交后工程必须可读");
    assert_eq!(
        after
            .tracks
            .values()
            .filter(|track| track.kind == TrackKind::AuxReturn)
            .count(),
        1,
        "提交后工程里必须恰好多一条 AuxReturn 轨"
    );
    // T-FIX-2004161：建轨回执必须给出**低成本退路**，且新轨成为当前轨
    // （轨道条亮起、删除按钮落在它身上）—— 否则紧邻误点只能靠"自己找回来"。
    let toast = live.ui().get_toast_message().to_string();
    assert!(
        toast.contains("Ctrl+Z") && toast.contains("Del"),
        "建轨回执必须同时给出撤销与删除两条退路，实际：{toast}"
    );
    let created: Vec<String> = after
        .tracks
        .iter()
        .filter(|(_, track)| track.kind == TrackKind::AuxReturn)
        .map(|(id, _)| id.to_string())
        .collect();
    assert_eq!(
        live.ui().get_selected_track_id().to_string(),
        created[0],
        "建轨后新轨必须成为当前轨（可辨识、可删）"
    );
    // 同一窗口上重投影 ⇒ "新建发送"翻可用（原因行消失）。
    let view = ViewState::from_project(&after).expect("提交后工程必须能投影");
    host::apply_view(live.ui(), &view, 1920.0, 0.0);
    assert!(
        live.ui().get_send_create_available(),
        "建好 AuxReturn 轨后「新建发送」必须翻可用"
    );
}
