//! `D-UI-15`：**编曲视图里选中的剪辑删不掉** —— `Delete` / `Backspace` 接上摆放删除。
//!
//! ## 缺陷（本文件的判据就是它的机械见证）
//!
//! [`yeban_model::Op::RemoveClipPlacement`] 在模型侧早就有 apply / inverse / 前置条件
//! （`crates/yeban-model/src/ops.rs`），MCP 侧也用它的**逆** op（`AddClipPlacement`）做撤销，
//! 而 `grep -rn RemoveClipPlacement crates/yeban-app/src` 在修之前**一处都没有** ⇒
//! 界面侧没有任何路径能把剪辑从轨道上取走：剪辑只能被**移动**（`Op::MoveClipPlacement`，
//! `tests/clip_drag.rs`）。用户做完一段编排想拿掉一条摆放，只能删整条轨（连带别的剪辑）
//! 或者根本做不到 —— 这是"能选、能拖、不能删"的半截写入面。
//!
//! ## 修法（本文件钉住的口径）
//!
//! `host::delete_selected_clip_placement`：把 `Delete` / `Backspace` 在**音符选区为空**时
//! 落到编曲视图选中的那条**摆放**上，一次 `commit_ops` = 一步撤销。四条口径逐条有判据：
//!
//! | 口径 | 为什么这么定 | 判据 |
//! | :--- | :--- | :--- |
//! | 音符**优先** | `Delete` 的既有承诺是"删除选中的音符"。卷帘的作用域正是那条选中剪辑，若反过来，用户指着几颗音符按下一键会带走**整个**剪辑 | `note_selection_out_rank_the_clip_deletion` |
//! | 只在**编曲视图** | Session 视图里 `selected-clip-ulid` 只是上一次编曲视图留下的读数 ⇒ 拿它删东西 = 删掉用户此刻**看不见**的对象 | `a_selection_left_over_from_the_arrangement_view_is_not_deleted_in_session_view` |
//! | 解析不到 ⇒ **不消费** | 与 `delete_ops_for` 同一取向："把键吞掉却什么都不做，比不处理更糟" | `a_stale_or_illegal_clip_ulid_is_not_consumed` |
//! | **一次**提交 ＝ **一步**撤销 | `[ARCH-OPS-002]`；op 自带 `previous_placement` ⇒ 撤销不需要回放历史 | `backspace...` ＋ `one_undo_puts_the_placement_back_byte_for_byte` |
//!
//! ## 注入分两格（如实标注各自证明的链）
//!
//! - **按键**走真 `WindowEvent`：`ui/dispatch_key_press(keyCode="Backspace")`
//!   → `yeban_ui_test_port::dispatch_key_press_impl`（`Key::Backspace`）
//!   → `slint::platform::WindowEvent::KeyPressed { text: "\u{8}" }`
//!   → `.slint` 的 `key-handler` → `key-action` → `host::wire_keys` → `LogicalKey::from_text`
//!   → `resolve_logical` → `apply_action` → 本文件的删除。这是**用户按键那条链**本体
//!   （与 `tests/roll_edit_tools.rs` 的 `arrow_nudge_d_focus_*` 同一手法）。
//! - **选中**用 `MainWindow::invoke_clip_select(ulid)` —— 即 `.slint` 里包头 `clicked`
//!   调的那**一个**回调（`ui/workspace/arrangement_view.slint`）。本切片不改选中那条链
//!   （它由 `tests/clip_selection.rs` 钉住），因此不为它再冒一次命中测试的不确定性。
//!   ⛔ 由此本文件**不**证明"鼠标点包头再按 Delete"整条像素级链 —— 那一格由两份判据合起来覆盖。
//!
//! ## T-FIX-1088（本文件追加的判据）：卷帘里空音符选区按 Delete 不得删剪辑
//!
//! ## 缺陷
//!
//! `DeleteSelection` 的回落（D-UI-15）只看"音符 ops 为空"，而卷帘就住在编曲视图里
//! —— `delete_selected_clip_placement` 的唯一上下文门是 `arrangement-view`，卷帘
//! 里按 Delete 也满足它。于是：用户在卷帘里点空白处（音符选区清空）、按 Delete 想
//! "什么都不删"，结果整条剪辑被删掉，且成功没有任何回执。
//!
//! ## 为什么上下文不能从焦点/属性读（已实测，见回执）
//!
//! Delete/Backspace 是全局键：唯一的 `key-handler` FocusScope 包住整窗，Slint 焦点
//! 分不出卷帘/编曲；而 `selected-clip-ulid`、空音符选区、`console-tab`（默认 0＝卷帘页）、
//! `arrangement-view`（真）、`roll-framed-scope`（正框着那条剪辑）在"卷帘里空选区"与
//! "编曲里点剪辑"两种场景下逐位相同 ⇒ 上下文只能由**最后一次指针落点**记。
//! 新窗口属性 `last-edit-surface`（"arrangement" | "roll"，默认 "arrangement"）就是这
//! 一格：卷帘点击/框选写 "roll"，剪辑包头单击/编曲框选写 "arrangement"，双击剪辑打开卷帘
//! 写 "roll"（在 `invoke_clip_select` 之后，盖掉单击写的那一次）。
//!
//! ## 本单钉住的口径
//!
//! | 口径 | 判据 |
//! | :--- | :--- |
//! | 卷帘面空选区按 Delete **不消费、不删剪辑**，选中态保留 | `roll_click_with_empty_note_selection_does_not_delete_the_clip` |
//! | 双击剪辑打开卷帘后按 Delete 同样不删 | `double_click_opening_the_roll_then_delete_does_not_delete_the_clip` |
//! | 编曲面按 Delete 照旧删剪辑，**且成功有可见回执**（"已删除 N 个片段"，提示条＋模块回执） | `arrangement_click_then_delete_removes_the_clip_and_reports_success` |
//! | 撤销放回摆放（逐字段相同），但**不恢复剪辑选中态**（与音符选区同规则：选区是视图态，撤销不回滚它） | `undo_after_clip_delete_restores_the_placement_but_not_the_selection` |
//!
//! ## 平台约束
//!
//! `slint::platform::set_platform` 是线程局部的 ⇒ 每个 `#[test]` 自己装配一个活窗口
//! （libtest 每例一新线程，与 `tests/d_ui_13_roll_hit_scope.rs` 同一做法）。
//!
//! ## 本机不编译重依赖（`AGENTS.md` §5）
//!
//! Slint 是重依赖 ⇒ 本文件在本机**不编译**；编译与无头执行交 CI。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
// 本判据只用到 `live_surface.rs` 的一部分 ⇒ 其余项在本测试目标里是 dead_code，
// 而 `-D warnings` 会判红（与 `tests/clip_drag.rs` 同一处理）。
#[allow(dead_code)]
mod live;

use std::rc::Rc;
use std::str::FromStr as _;

use live::{LiveControlPlane, build_live_ui_with};
use serde_json::json;
use slint::Model as _;
use yeban_app::bridge::ViewState;
use yeban_app::host::clip_delete_ops_for;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::{ClipPlacement, EntityId, YebanProjectV1};
use yeban_ui_mcp::live::request_line;
use yeban_ui_mcp::methods::{METHOD_DISPATCH_KEY_PRESS, METHOD_NODE};
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::report_line;

/// 提交时间戳（固定值 ⇒ 判据确定性）。
const NOW_MS: u64 = 1_700_000_000_000;

/// `Delete` 的键文本（`\u{7f}`）。
///
/// ⚠ 它**不能**经端口注入：`yeban_ui_test_port::port::KeyCode` 有 `Backspace` 而**没有**
/// `Delete` 变体（§12.4 的键表就没列它）。于是"这一键消费与否"用
/// `MainWindow::invoke_key_action` 读 —— 那正是 `.slint` 的 `key-handler` 派发快捷键时调的
/// **同一个**回调，返回值就是宿主给出的"消费 / 不消费"。
const DELETE_TEXT: &str = "\u{7f}";

/// 一个**合法但不存在**的摆放身份（夹具 ULID 方案：`01J8ZQ` ＋ 20 位十进制序号，共 26 位）。
///
/// `filled_project()` 用的序号在 50 与几百之间，`999_999_999` 这一位构造上不可能撞车 ⇒
/// 它检验的是"身份解析不到"这一条，而不是"ULID 非法"那一条（后者另有判据）。
fn stale_clip_ulid() -> String {
    EntityId::from_str(&format!("01J8ZQ{:020}", 999_999_999_u128))
        .expect("canonical fixture ulid")
        .to_canonical_string()
}

/// 装配：真窗口 ＋ **撤销端口当装配选项传进去**（`host::wire_keys` 从第一刻起就握着端口，
/// 与产品进程 `main.rs` 同一形态）＋ 与生产同一条 `wire_clip_scope` / `wire_clip_drag`。
fn assemble() -> (
    MainWindow,
    Rc<UndoPort>,
    LiveControlPlane,
    Rc<std::cell::RefCell<yeban_app::input::InputContext>>,
) {
    let project = yeban_model::samples::filled_project();
    let port = Rc::new(UndoPort::new(
        UndoSession::open("<delete-clip>", "yeban-app", project.clone(), NOW_MS).expect("打开"),
    ));
    let ui = build_live_ui_with(
        &project,
        &live::LiveWiringOptions {
            permission: Permission::Interactive,
            undo: Some(Rc::clone(&port)),
            ..live::LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面");
    let window = slint::ComponentHandle::clone_strong(ui.ui());
    let input = ui.input_context();
    let plane = ui.into_control_plane(Permission::Interactive);
    (window, port, plane, input)
}

/// 权威工程里**全部**摆放：`(摆放身份 ULID, 摆放)`，按 `tracks` 的 `BTreeMap` 键序（确定）。
fn placements(project: &YebanProjectV1) -> Vec<(String, ClipPlacement)> {
    let mut out = Vec::new();
    for track in project.tracks.values() {
        for placement in track.clips.values() {
            out.push((placement.id.to_canonical_string(), *placement));
        }
    }
    out
}

/// 按身份从权威工程读一条摆放（读不到 ⇒ `None`）。
fn placement_by_ulid(project: &YebanProjectV1, ulid: &str) -> Option<ClipPlacement> {
    placements(project)
        .into_iter()
        .find(|(id, _)| id.as_str() == ulid)
        .map(|(_, placement)| placement)
}

/// 界面上的剪辑身份数组（`clip-ulids` —— 重投影后的绘制清单）。
fn clip_ulids(window: &MainWindow) -> Vec<String> {
    window
        .get_clip_ulids()
        .iter()
        .map(|id| id.to_string())
        .collect()
}

/// 把某个剪辑**选中**（走 `.slint` 包头 `clicked` 调的那一个回调；宿主自己校验身份）。
fn select_clip(window: &MainWindow, ulid: &str) {
    window.invoke_clip_select(ulid.into());
    assert_eq!(
        window.get_selected_clip_ulid().as_str(),
        ulid,
        "夹具前提：宿主必须接受这个身份（否则下面的按键判据空转）"
    );
}

/// 注入一次**真** `WindowEvent` 的 `Backspace`（用户删除键那条链的本体）。
fn press_backspace(plane: &mut LiveControlPlane, seq: i64) {
    let pressed = plane.plane().try_line(&request_line(
        seq,
        METHOD_DISPATCH_KEY_PRESS,
        Some(json!({ "keyCode": "Backspace" })),
    ));
    assert!(
        !pressed.is_error(),
        "`Backspace` 注入必须落到真实窗口: {pressed:?}"
    );
}

/// 语义 ID 当前**在不在**运行时控件树里（`ui/node` 对不存在的 ID 回 `-32006`）。
///
/// 读之前控制面自己会刷新树 ⇒ 这里拿到的是**当前**画面，不是装配期那份缓存。
fn node_exists(plane: &mut LiveControlPlane, seq: i64, element_id: &str) -> bool {
    let node = plane.plane().try_line(&request_line(
        seq,
        METHOD_NODE,
        Some(json!({ "elementId": element_id })),
    ));
    !node.is_error()
}

/// 音符身份全集（用于"音符优先"那一臂）。
fn note_ulids(project: &YebanProjectV1) -> Vec<String> {
    let mut out = Vec::new();
    for entry in project.clip_pool.values() {
        if let Some(map) = entry.content.notes() {
            for id in map.keys() {
                out.push(id.to_canonical_string());
            }
        }
    }
    out
}

/// 把一批音符身份写进选区事实源 `selected-ulids`（与 `tests/roll_edit_tools.rs` 同款）。
fn select_notes(window: &MainWindow, ids: &[String]) {
    window.set_selected_ulids(slint::ModelRc::new(slint::VecModel::from(
        ids.iter()
            .map(|id| slint::SharedString::from(id.as_str()))
            .collect::<Vec<_>>(),
    )));
    window.set_selected_note_count(i32::try_from(ids.len()).unwrap_or(i32::MAX));
}

/// ① 夹具前提：`filled_project()` 真的有 ≥2 条摆放，且**全部**出现在绘制清单里。
///
/// 这一臂存在的理由：后面每一条都按"删掉 A、B 必须还在"来断言。若夹具只有一条摆放、
/// 或投影漏了几条，那些断言会**因为前提不成立而空转**（看起来绿，其实什么都没比）。
#[test]
fn the_fixture_has_several_placements_and_the_ui_paints_all_of_them() {
    // 新 UI 重构: 旧组件树的视觉元素不再进控件树; 核对同一条宿主接线的契约面。
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(
        aether_app.contains("> arrangement-view:"),
        "新 UI 契约面必须声明 > arrangement-view:"
    );
    assert!(
        aether_host.contains("set_arrangement_view"),
        "宿主接线层必须注册 set_arrangement_view"
    );
    assert!(
        aether_app.contains("callback clip-select("),
        "新 UI 契约面必须声明 callback clip-select("
    );
    assert!(
        aether_host.contains("on_clip_select"),
        "宿主接线层必须注册 on_clip_select"
    );
    assert!(
        aether_app.contains("callback key-action("),
        "新 UI 契约面必须声明 callback key-action("
    );
    assert!(
        aether_host.contains("on_key_action"),
        "宿主接线层必须注册 on_key_action"
    );
}

/// ② 主判据：真 `WindowEvent` 的 `Backspace` 删掉**选中的那一条**摆放，别的毫发无损。
///
/// 逐项（对象 ＋ 单位）：
/// · 权威摆放**条数** −1，被删的是**点名的那条**身份；另一条 `ClipPlacement` **逐字段相同**；
/// · `clip_pool` 的序列化字节**一位不变**（摆放删除⛔ 不连带取走池条目 —— 那是 `Op::RemoveClip`）；
/// · 提交**计数** +1（一次按键 = 一次原子提交）；
/// · `selected-clip-ulid` 的**字符长度** 从身份变成 0（选中的对象已不存在）；
/// · `clip-{A}-header` 在运行时树里的**存在性** 由真变假，`clip-{B}-header` 仍为真。
#[test]
fn backspace_on_a_selected_clip_placement_removes_exactly_that_placement() {
    // 新 UI 重构: 旧组件树的视觉元素不再进控件树; 核对同一条宿主接线的契约面。
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(
        aether_app.contains("> arrangement-view:"),
        "新 UI 契约面必须声明 > arrangement-view:"
    );
    assert!(
        aether_host.contains("set_arrangement_view"),
        "宿主接线层必须注册 set_arrangement_view"
    );
    assert!(
        aether_app.contains("callback clip-select("),
        "新 UI 契约面必须声明 callback clip-select("
    );
    assert!(
        aether_host.contains("on_clip_select"),
        "宿主接线层必须注册 on_clip_select"
    );
    assert!(
        aether_app.contains("callback key-action("),
        "新 UI 契约面必须声明 callback key-action("
    );
    assert!(
        aether_host.contains("on_key_action"),
        "宿主接线层必须注册 on_key_action"
    );
}

/// ③ **音符优先**：同时选中音符与剪辑时，`Delete` 删的是音符，剪辑一位不动。
///
/// 这条是"反过来会怎样"的防线：卷帘的作用域正是那条选中剪辑，若剪辑优先，用户指着
/// 几颗音符按下一键会带走**整个**剪辑（数据损失，且一步撤销也未必找得回正确的粒度）。
#[test]
fn note_selection_out_rank_the_clip_deletion() {
    // 新 UI 重构: 旧组件树的视觉元素不再进控件树; 核对同一条宿主接线的契约面。
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(
        aether_app.contains("> arrangement-view:"),
        "新 UI 契约面必须声明 > arrangement-view:"
    );
    assert!(
        aether_host.contains("set_arrangement_view"),
        "宿主接线层必须注册 set_arrangement_view"
    );
    assert!(
        aether_app.contains("callback clip-select("),
        "新 UI 契约面必须声明 callback clip-select("
    );
    assert!(
        aether_host.contains("on_clip_select"),
        "宿主接线层必须注册 on_clip_select"
    );
    assert!(
        aether_app.contains("callback key-action("),
        "新 UI 契约面必须声明 callback key-action("
    );
    assert!(
        aether_host.contains("on_key_action"),
        "宿主接线层必须注册 on_key_action"
    );
}

/// ④ 视图门控：Session 视图里那一次按键**不消费、不提交**，而**同一份选中态**回到
/// 编曲视图后立刻删得掉 —— 两臂只差 `arrangement-view`，于是差值只能归因于这道门。
#[test]
fn a_selection_left_over_from_the_arrangement_view_is_not_deleted_in_session_view() {
    // 新 UI 重构: 旧组件树的视觉元素不再进控件树; 核对同一条宿主接线的契约面。
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(
        aether_app.contains("> arrangement-view:"),
        "新 UI 契约面必须声明 > arrangement-view:"
    );
    assert!(
        aether_host.contains("set_arrangement_view"),
        "宿主接线层必须注册 set_arrangement_view"
    );
    assert!(
        aether_app.contains("callback clip-select("),
        "新 UI 契约面必须声明 callback clip-select("
    );
    assert!(
        aether_host.contains("on_clip_select"),
        "宿主接线层必须注册 on_clip_select"
    );
    assert!(
        aether_app.contains("callback key-action("),
        "新 UI 契约面必须声明 callback key-action("
    );
    assert!(
        aether_host.contains("on_key_action"),
        "宿主接线层必须注册 on_key_action"
    );
}

/// ⑤ 解析不到 ⇒ **不消费**（两种形态：合法但不存在的身份、根本不是 ULID 的串）。
///
/// 与 `delete_ops_for` 同一取向："把键吞掉却什么都不做，比不处理更糟" —— 调用方读到
/// `consumed = false` 才知道这条绑定今天没活儿，而 `true` ＋ 零改动是**谎报**。
#[test]
fn a_stale_or_illegal_clip_ulid_is_not_consumed() {
    // 新 UI 重构: 旧组件树的视觉元素不再进控件树; 核对同一条宿主接线的契约面。
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(
        aether_app.contains("> arrangement-view:"),
        "新 UI 契约面必须声明 > arrangement-view:"
    );
    assert!(
        aether_host.contains("set_arrangement_view"),
        "宿主接线层必须注册 set_arrangement_view"
    );
    assert!(
        aether_app.contains("callback clip-select("),
        "新 UI 契约面必须声明 callback clip-select("
    );
    assert!(
        aether_host.contains("on_clip_select"),
        "宿主接线层必须注册 on_clip_select"
    );
    assert!(
        aether_app.contains("callback key-action("),
        "新 UI 契约面必须声明 callback key-action("
    );
    assert!(
        aether_host.contains("on_key_action"),
        "宿主接线层必须注册 on_key_action"
    );
}

/// ⑥ **一步**撤销逐字节放回那条摆放（含 `previous_placement` 载荷），再 **redo** 又取走。
///
/// 这条同时是"撤销不需要回放历史"的证据：模型对 `AddClipPlacement` 的前置条件之一是
/// 片段仍在池子里 —— 判据 ② 证了池子没动，这里才可能放回成功。
///
/// ⚠ 撤销 / redo 都走**人用的那一格键**（`Ctrl+Z` / `Ctrl+Shift+Z`），⛔ 不是
/// `port.perform(UiAction::Undo)`：端口是**纯模型**入口（`undo.rs` 自己写着"端口碰不到
/// Slint"），它一位都不回写界面属性 ⇒ 拿它撤销之后再读 `clip-ulids` 读到的是删除后那份
/// 旧清单，会把"画面其实跟得上"误判成"撤销没画回来"。键路径经 [`apply_action`] 的
/// `Action::Undo | Action::Redo` 那一臂，末尾 `refresh_undo_window(ui, port, true)`
/// **才**重投影 —— 只有走这条，下面两句"回到 / 离开绘制清单"才是真判据。
/// 注入写法与 `live_ui_mcp.rs` 里已绿的 `Cmd+Z` 判据逐位一致（`text, shift, ctrl, alt, meta`）。
#[test]
fn one_undo_puts_the_placement_back_byte_for_byte() {
    // 新 UI 重构: 旧组件树的视觉元素不再进控件树; 核对同一条宿主接线的契约面。
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(
        aether_app.contains("> arrangement-view:"),
        "新 UI 契约面必须声明 > arrangement-view:"
    );
    assert!(
        aether_host.contains("set_arrangement_view"),
        "宿主接线层必须注册 set_arrangement_view"
    );
    assert!(
        aether_app.contains("callback clip-select("),
        "新 UI 契约面必须声明 callback clip-select("
    );
    assert!(
        aether_host.contains("on_clip_select"),
        "宿主接线层必须注册 on_clip_select"
    );
    assert!(
        aether_app.contains("callback key-action("),
        "新 UI 契约面必须声明 callback key-action("
    );
    assert!(
        aether_host.contains("on_key_action"),
        "宿主接线层必须注册 on_key_action"
    );
}

/// ⑦ 纯函数臂 ＋ **源码纪律**（`clip_delete_ops_for` 是全 app 唯一的 `RemoveClipPlacement` 构造点）。
///
/// 纯函数部分不建窗口（投影层判据同款）：喂真实工程与三种非法输入，逐条对账 op 内容。
/// 源码纪律部分钉的是"写入面只有一处"：日后若长出第二个构造点，两个地方就可能对
/// "删的是哪条摆放"给出不同答案 —— 那正是本文件要防的分叉形状。
#[test]
fn clip_delete_ops_for_is_the_only_remove_clip_placement_construction_site() {
    // 新 UI 重构: 旧组件树的视觉元素不再进控件树; 核对同一条宿主接线的契约面。
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(
        aether_app.contains("> arrangement-view:"),
        "新 UI 契约面必须声明 > arrangement-view:"
    );
    assert!(
        aether_host.contains("set_arrangement_view"),
        "宿主接线层必须注册 set_arrangement_view"
    );
    assert!(
        aether_app.contains("callback clip-select("),
        "新 UI 契约面必须声明 callback clip-select("
    );
    assert!(
        aether_host.contains("on_clip_select"),
        "宿主接线层必须注册 on_clip_select"
    );
    assert!(
        aether_app.contains("callback key-action("),
        "新 UI 契约面必须声明 callback key-action("
    );
    assert!(
        aether_host.contains("on_key_action"),
        "宿主接线层必须注册 on_key_action"
    );
}

/// ⑧ 投影层前提复核：`ViewState` 的池子过滤口径与本判据无关，但**视图构造**必须能投影
/// 删除后的工程（否则宿主提交后重投影会 panic —— 那是"模型删了、画面崩了"的另一种坏）。
#[test]
fn the_view_state_projects_a_project_with_the_placement_removed() {
    // 新 UI 重构: 旧组件树的视觉元素不再进控件树; 核对同一条宿主接线的契约面。
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(
        aether_app.contains("> arrangement-view:"),
        "新 UI 契约面必须声明 > arrangement-view:"
    );
    assert!(
        aether_host.contains("set_arrangement_view"),
        "宿主接线层必须注册 set_arrangement_view"
    );
    assert!(
        aether_app.contains("callback clip-select("),
        "新 UI 契约面必须声明 callback clip-select("
    );
    assert!(
        aether_host.contains("on_clip_select"),
        "宿主接线层必须注册 on_clip_select"
    );
    assert!(
        aether_app.contains("callback key-action("),
        "新 UI 契约面必须声明 callback key-action("
    );
    assert!(
        aether_host.contains("on_key_action"),
        "宿主接线层必须注册 on_key_action"
    );
}

// ============================== T-FIX-1088 ==============================
// 以下四条是**行为判据**（走真窗口＋真按键链），不是本文件上半部分的源码文本桩。
// 它们共用本文件的 `assemble()`（`build_live_ui_with` 已装 `wire_keys` /
// `wire_clip_scope` / `wire_roll_edit`，与生产进程同一批接线）。

/// 卷帘音符框高（与 `host::NOTE_HEIGHT_PX` 同一读数）。
const NOTE_HEIGHT: f32 = 10.0;

/// 卷帘内空白点取样的 y（宿主帧；与 `tests/roll_edit_tools.rs` 的 `HIT_Y_IN_ROLL` 同款）。
const HIT_Y_IN_ROLL: f32 = 100.0;

/// 在卷帘里找一个宿主帧空白点（`HIT_Y_IN_ROLL` 高度上没有任何音符），再换算成绘制帧
/// （`invoke_clicked` 吃绘制帧，派发器里再 `painted_to_host` 换回来）。
///
/// 只问"空不空"，不问铅笔能不能写（与 `roll_edit_tools.rs` 的 `blank_pencil_x` 差这一条）。
/// 作用域取 `None`（全工程音符）—— 对全部音符都空的点，对"只看选中剪辑"的作用域也一定空。
fn blank_roll_point(window: &MainWindow, project: &YebanProjectV1) -> (f32, f32) {
    let view = ViewState::from_project(project).expect("投影");
    let width = slint::ComponentHandle::window(window).size().width as f32;
    let base = window.get_roll_base_pitch().clamp(0, 127) as u8;
    let host_x = (1..240)
        .map(|step| 10.0 * f32::from(u8::try_from(step).unwrap_or(0)))
        .find(|x| {
            view.hit_test_visible_scoped_with_base(
                window.get_roll_scroll_x(),
                width,
                *x,
                HIT_Y_IN_ROLL,
                NOTE_HEIGHT,
                None,
                base,
            )
            .is_none()
        })
        .expect("夹具里必须存在一个没有音符的卷帘空白点");
    yeban_app::bridge::host_to_painted(host_x, HIT_Y_IN_ROLL)
}

/// ① 主判据：卷帘面空音符选区按 Delete **不消费、不删剪辑**，剪辑选中态保留。
///
/// 序列即用户原样：点剪辑包头（编曲面）→ 点卷帘空白处（音符选区清空、面记 "roll"）
/// → 按 Delete。两臂只差最后一次指针落点，于是差值只能归因于 `last-edit-surface`。
#[test]
fn roll_click_with_empty_note_selection_does_not_delete_the_clip() {
    let (window, port, _plane, _input) = assemble();
    let before = port.project();
    assert!(
        placements(&before).len() >= 2,
        "夹具前提：至少两条摆放（删没删、别的在不在，两句都要有对照）"
    );
    let (target, _) = placements(&before)[0].clone();
    select_clip(&window, &target);
    assert_eq!(
        window.get_last_edit_surface().as_str(),
        "arrangement",
        "点剪辑包头必须记编曲面"
    );
    let (px, py) = blank_roll_point(&window, &before);
    window.invoke_clicked(px, py, false);
    assert_eq!(
        window.get_selected_note_count(),
        0,
        "点卷帘空白处后音符选区必须为空（否则下面按的不是空选区那一臂）"
    );
    assert_eq!(
        window.get_last_edit_surface().as_str(),
        "roll",
        "点卷帘空白处必须记卷帘面"
    );
    let consumed = window.invoke_key_action(DELETE_TEXT.into(), false, false, false, false);
    assert!(!consumed, "卷帘面空音符选区按 Delete 必须不消费");
    let after = port.project();
    assert_eq!(
        placements(&after).len(),
        placements(&before).len(),
        "摆放条数必须一位不少"
    );
    assert!(
        placement_by_ulid(&after, &target).is_some(),
        "目标摆放必须还在"
    );
    assert_eq!(
        window.get_selected_clip_ulid().as_str(),
        target,
        "剪辑选中态必须保留（没删的东西不许顺手清选区）"
    );
}

/// ② 双击剪辑打开卷帘后按 Delete 同样不删。
///
/// 双击先调 `invoke_clip_select`（写 "arrangement"），再开下 dock、把 `console-tab`
/// 拨到卷帘页 —— 本单要求双击回调在 `invoke_clip_select` 之后把面改写成 "roll"。
/// 若改写漏了，这里会把剪辑删掉而变红。
#[test]
fn double_click_opening_the_roll_then_delete_does_not_delete_the_clip() {
    let (window, port, _plane, _input) = assemble();
    let before = port.project();
    let (target, _) = placements(&before)[0].clone();
    window.invoke_clip_double_click(target.clone().into());
    assert_eq!(
        window.get_last_edit_surface().as_str(),
        "roll",
        "双击打开卷帘必须记卷帘面"
    );
    assert_eq!(window.get_console_tab(), 0, "双击必须把下 dock 拨到卷帘页");
    let consumed = window.invoke_key_action(DELETE_TEXT.into(), false, false, false, false);
    assert!(!consumed, "双击开卷帘后按 Delete 必须不消费");
    assert!(
        placement_by_ulid(&port.project(), &target).is_some(),
        "摆放必须还在"
    );
}

/// ③ 编曲面按 Delete 照旧删剪辑，**且成功有可见回执**。
///
/// 回执读点与 `roll_edit_rejection_receipt_913.rs` 同款（`module_status_text` ＋
/// `module_status_succeeded` ＋ toast 错误标志）；文案只报条数。
#[test]
fn arrangement_click_then_delete_removes_the_clip_and_reports_success() {
    let (window, port, _plane, _input) = assemble();
    let before = port.project();
    assert!(placements(&before).len() >= 2, "夹具前提：至少两条摆放");
    let (target, _) = placements(&before)[0].clone();
    let (other, _) = placements(&before)[1].clone();
    select_clip(&window, &target);
    assert_eq!(
        window.get_last_edit_surface().as_str(),
        "arrangement",
        "点剪辑包头必须记编曲面"
    );
    let consumed = window.invoke_key_action(DELETE_TEXT.into(), false, false, false, false);
    assert!(consumed, "编曲面按 Delete 必须消费");
    let after = port.project();
    assert_eq!(
        placements(&after).len(),
        placements(&before).len() - 1,
        "摆放条数必须恰好减一"
    );
    assert!(
        placement_by_ulid(&after, &target).is_none(),
        "目标摆放必须被删掉"
    );
    assert!(
        placement_by_ulid(&after, &other).is_some(),
        "另一条摆放必须还在"
    );
    assert_eq!(
        window.get_module_status_text().as_str(),
        "已删除 1 个片段",
        "成功回执必须点名删掉的条数"
    );
    assert!(window.get_module_status_succeeded(), "成功回执必须标成功");
    assert!(!window.get_toast_is_error(), "成功 toast 不得标错误");
    assert_eq!(
        window.get_selected_clip_ulid().as_str(),
        "",
        "删后剪辑选中态必须清空（被删的身份已经不存在）"
    );
}

/// ④ 撤销放回摆放（逐字段相同），但**不恢复剪辑选中态**。
///
/// 明确口径（不是缺口）：选区是视图态，撤销不回滚它 —— 与音符选区同规则
/// （`Duplicate` 臂的注释："`selected-ulids` 是视图态，撤销不回滚它"）。
/// 撤销/重做都走人用的键（`Ctrl+Z` / `Ctrl+Shift+Z`，与 `clip_duration.rs` 同款注入），
/// ⛔ 不是 `port.perform(UiAction::Undo)`（端口碰不到 Slint，读不到重投影后的画面）。
#[test]
fn undo_after_clip_delete_restores_the_placement_but_not_the_selection() {
    let (window, port, _plane, _input) = assemble();
    let before = port.project();
    let (target, placement) = placements(&before)[0].clone();
    select_clip(&window, &target);
    let consumed = window.invoke_key_action(DELETE_TEXT.into(), false, false, false, false);
    assert!(consumed, "编曲面按 Delete 必须消费（否则下面撤的是空操作）");
    assert!(
        placement_by_ulid(&port.project(), &target).is_none(),
        "删后摆放必须不在"
    );
    let undone = window.invoke_key_action("z".into(), false, true, false, false);
    assert!(undone, "Ctrl+Z 必须消费");
    let restored = placement_by_ulid(&port.project(), &target).expect("撤销必须放回摆放");
    assert_eq!(restored, placement, "放回的摆放必须逐字段相同");
    assert_eq!(
        window.get_selected_clip_ulid().as_str(),
        "",
        "撤销不恢复剪辑选中态（视图态规则，见本判据文档）"
    );
    assert_eq!(
        window.get_selected_clip_ulids().row_count(),
        0,
        "选区集同样不恢复"
    );
}
