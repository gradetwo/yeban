//! ⭐ T-ISS-MWX4CZEA：**删一台显示身份已过期的设备，必须可见拒绝**。
//!
//! 修前：两处删除回调（展示轨 `on_device_remove`、主总线 `on_master_device_remove`）
//! 的 6 个拒绝臂都只写 `eprintln!`，桌面双击启动的用户看不到终端 —— 点了删除，
//! 什么也没发生，也不知道为什么。修后：6 个臂都走新助手
//! `report_rejected_with_reason`（模块回执 ＋ 浮动 toast，带逐字原因）。
//!
//! ## 这条判据要证的句子
//!
//! | # | 断言 | 证什么 / 不证什么 |
//! | :--- | :--- | :--- |
//! | ① | 过期显示身份（展示轨）⇒ toast ＋ 模块回执出现逐字原因“这台设备已不在工程里，无法删除”，标成错误，且工程 **Δ0**（提交数不动、邻居一位不动） | 证“过期身份删除可见拒绝，⛔ 不作用到另一台”；⛔ 不证听感 |
//! | ② | 过期显示身份（主总线）⇒ 同款，原因“这台设备已不在主总线上，无法删除” | 同上，主总线那条腿 |
//! | ③ | 正常删除仍生效 | 证“可见化没有改坏正常臂”：有效身份 ⇒ `commit_count +1`、设备真的没了 |
//! | ④ | 非法 ULID ⇒ toast ＋ 模块回执出现“设备身份不是合法的 ULID 文本”，且 **Δ0** | 证 ULID 守卫臂也可见（与同族修复 `7c8505c5b` 对旁通/EQ 守卫的做法对齐） |
//!
//! ## 它**不**证什么
//!
//! ⛔ 不证“无活跃工程”守卫臂：关工程要走真 socket 调 `yeban_close_project`
//! （见 `tests/no_active_project_never_panics.rs`），本文件不搭那套夹具；
//! 该臂与 ④ 是同一行调用形状，覆盖由代码复核兜底。
//! ⛔ 不证 `commit_ops` 失败臂带原因：那条臂此前已可见（`report_rejected`，
//! 通用文案），本单不动它。
//! ⛔ 不证墙钟 / 像素：全部走 Tier-1 `LivePort` ＋ 生产接线
//! `host::wire_device_rack` ＋ 读回权威工程。

#![allow(unused)]
use std::rc::Rc;

use slint::Model as _;
use yeban_app::bridge::{
    DEVICE_REMOVE_NOT_FOUND_REASON, MASTER_DEVICE_REMOVE_NOT_FOUND_REASON, ViewState,
    device_rack_track, master_device_track,
};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::{DeviceDefinition, DeviceKind, ParameterValue, YebanProjectV1};
use yeban_model::samples::filled_project;
use yeban_model::{EntityId, Op};
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

/// 窗口尺寸（与 `device_clip_creation.rs` 同款：Tab 3 面板需要高度余量）。
const WINDOW: Size = Size::new(1440, 1000);

/// 会话打开时刻（与其余界面判据同一个值，⛔ 不引入时钟依赖）。
const NOW_MS: u64 = 1_760_000_000_000;

// ===========================================================================
// 夹具
// ===========================================================================

/// 一台设备：`id` 由调用方给（测试要按身份寻址，所以身份必须握在手里）。
fn device(id: EntityId, name: &str) -> DeviceDefinition {
    DeviceDefinition {
        id,
        name: name.to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: vec![ParameterValue {
            name: "not_a_contract_param".to_owned(),
            value: 1.0,
            unit: None,
        }],
        latency_samples: 0,
        plugin: None,
    }
}

/// 一条“展示轨 ＋ 主总线”的工程（`filled_project` 已有主总线与合法路由）。
fn project_with(
    display_devices: Vec<DeviceDefinition>,
    master_devices: Vec<DeviceDefinition>,
) -> YebanProjectV1 {
    let mut project = filled_project();
    let master = project.master_bus_track_id;
    let track = project
        .tracks
        .values_mut()
        .find(|track| track.id != master)
        .expect("filled_project 必须有非主总线轨");
    track.devices = display_devices;
    project
        .tracks
        .get_mut(&master)
        .expect("filled_project 必须有主总线")
        .devices = master_devices;
    project
}

/// 一条带撤销端口的 Tab 3 活窗口：接线走**生产同一个** `host::wire_device_rack`。
fn live_window_with_rack(
    project: &YebanProjectV1,
    tag: &str,
) -> (LivePort<MainWindow>, Rc<UndoPort>) {
    let view = ViewState::from_project(project).expect("投影");
    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            format!("<判据 {tag}>"),
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("打开撤销会话"),
    ));
    let scene = DemoScene::from_view(&view);
    let live = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 2)
    })
    .expect("Tier-1 平台 + 生产窗口构造入口");
    host::wire_device_rack(live.ui(), &port);
    (live, port)
}

/// 界面里第 `index` 台展示轨设备的**身份**。
fn display_device_id_at(window: &MainWindow, index: usize) -> slint::SharedString {
    window
        .get_device_ids()
        .row_data(index)
        .unwrap_or_else(|| panic!("`device-ids[{index}]` 必须存在"))
}

/// 界面里第 `index` 台主总线设备的**身份**。
fn master_device_id_at(window: &MainWindow, index: usize) -> slint::SharedString {
    window
        .get_master_device_ids()
        .row_data(index)
        .unwrap_or_else(|| panic!("`master-device-ids[{index}]` 必须存在"))
}

fn commit_count(port: &UndoPort) -> usize {
    port.display().commit_count
}

/// 模拟**外来改动**：在展示轨的 `slot` 删掉那一台（与 MCP 走同一条 `UndoPort` → `Op` 通道）。
fn remove_display_device(port: &UndoPort, slot: usize) {
    let project = port.project();
    let track = device_rack_track(&project).expect("展示轨");
    let op = Op::RemoveDevice {
        track_id: track.id,
        slot_index: slot,
        previous_device: track.devices[slot].clone(),
    };
    port.commit_ops(NOW_MS + 1, "mcp: remove device", vec![op])
        .expect("夹具的删除必须被模型接受");
}

/// 同上，主总线那条轨。
fn remove_master_device(port: &UndoPort, slot: usize) {
    let project = port.project();
    let track = master_device_track(&project).expect("主总线");
    let op = Op::RemoveDevice {
        track_id: track.id,
        slot_index: slot,
        previous_device: track.devices[slot].clone(),
    };
    port.commit_ops(NOW_MS + 3, "mcp: remove master device", vec![op])
        .expect("夹具的删除必须被模型接受");
}

/// 提示条 ＋ 模块回执必须一起出现逐字原因，且标成错误。
fn assert_rejected(window: &MainWindow, reason: &str) {
    let module = window.get_module_status_text();
    assert!(
        module.contains(reason),
        "模块回执必须出现逐字原因 `{reason}`，实测 {module:?}"
    );
    assert!(
        !window.get_module_status_succeeded(),
        "模块回执必须标成失败态，实测文本 {module:?}"
    );
    let toast = window.get_toast_message();
    assert!(
        toast.contains(reason),
        "提示条必须出现逐字原因 `{reason}`，实测 {toast:?}"
    );
    assert!(window.get_toast_is_error(), "提示条必须标成错误");
    assert!(window.get_show_floating_toast(), "提示条必须真的显示");
}

// ===========================================================================
// 判据 ①：过期显示身份（展示轨）⇒ 可见拒绝 ＋ Δ0
// ===========================================================================
#[test]
fn a_stale_display_device_identity_is_visibly_rejected() {
    let victim = EntityId::new();
    let neighbour = EntityId::new();
    let project = project_with(
        vec![device(victim, "Victim"), device(neighbour, "Neighbour")],
        vec![],
    );
    let (live, port) = live_window_with_rack(&project, "stale-display");
    let window = live.ui();
    // 投影里的身份就是受害者那台（窗口尚未重投影，身份不会自己变）。
    let stale_id = display_device_id_at(window, 0);
    assert_eq!(
        stale_id.as_str(),
        victim.to_canonical_string(),
        "device-ids[0] 必须是受害者那台"
    );
    // 投影之后、点击之前：带外删掉它（模拟 MCP），界面上的 id 即过期。
    remove_display_device(&port, 0);
    let before = commit_count(&port);
    window.invoke_device_remove(stale_id);
    assert_rejected(window, DEVICE_REMOVE_NOT_FOUND_REASON);
    assert_eq!(
        commit_count(&port),
        before,
        "过期身份删除必须 Δ0：一次点击不得提交任何东西"
    );
    let after = port.project();
    let track = device_rack_track(&after).expect("展示轨");
    assert_eq!(track.devices.len(), 1, "链上必须只剩邻居那一台");
    assert_eq!(track.devices[0].id, neighbour, "邻居一位不动");
}

// ===========================================================================
// 判据 ②：过期显示身份（主总线）⇒ 可见拒绝 ＋ Δ0
// ===========================================================================
#[test]
fn a_stale_master_device_identity_is_visibly_rejected() {
    let victim = EntityId::new();
    let neighbour = EntityId::new();
    let project = project_with(
        vec![],
        vec![device(victim, "Victim"), device(neighbour, "Neighbour")],
    );
    let (live, port) = live_window_with_rack(&project, "stale-master");
    let window = live.ui();
    let stale_id = master_device_id_at(window, 0);
    assert_eq!(
        stale_id.as_str(),
        victim.to_canonical_string(),
        "master-device-ids[0] 必须是受害者那台"
    );
    remove_master_device(&port, 0);
    let before = commit_count(&port);
    window.invoke_master_device_remove(stale_id);
    assert_rejected(window, MASTER_DEVICE_REMOVE_NOT_FOUND_REASON);
    assert_eq!(
        commit_count(&port),
        before,
        "过期身份删除必须 Δ0：一次点击不得提交任何东西"
    );
    let after = port.project();
    let track = master_device_track(&after).expect("主总线");
    assert_eq!(track.devices.len(), 1, "链上必须只剩邻居那一台");
    assert_eq!(track.devices[0].id, neighbour, "邻居一位不动");
}

// ===========================================================================
// 判据 ③：正常删除仍生效（成功路径回归）
// ===========================================================================
#[test]
fn removing_a_live_display_device_identity_still_commits() {
    let victim = EntityId::new();
    let project = project_with(vec![device(victim, "Victim")], vec![]);
    let (live, port) = live_window_with_rack(&project, "live-remove");
    let window = live.ui();
    let live_id = display_device_id_at(window, 0);
    assert_eq!(
        live_id.as_str(),
        victim.to_canonical_string(),
        "device-ids[0] 必须是那台活设备"
    );
    let before = commit_count(&port);
    window.invoke_device_remove(live_id);
    assert_eq!(
        commit_count(&port),
        before + 1,
        "有效身份删除必须恰好提交一次"
    );
    let after = port.project();
    let track = device_rack_track(&after).expect("展示轨");
    assert!(
        track.devices.is_empty(),
        "那台设备必须真的从链上消失，实测 {} 台",
        track.devices.len()
    );
}

// ===========================================================================
// 判据 ④：非法 ULID ⇒ 可见拒绝 ＋ Δ0
// ===========================================================================
#[test]
fn an_invalid_device_identity_is_visibly_rejected() {
    let project = project_with(vec![device(EntityId::new(), "Victim")], vec![]);
    let (live, port) = live_window_with_rack(&project, "invalid-ulid");
    let window = live.ui();
    let before = commit_count(&port);
    window.invoke_device_remove("not-a-ulid".into());
    assert_rejected(window, "设备身份不是合法的 ULID 文本");
    assert_eq!(
        commit_count(&port),
        before,
        "非法身份删除必须 Δ0：一次点击不得提交任何东西"
    );
}
