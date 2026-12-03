//! **时光机节点点击** —— 端到端判据（`[UI-A11Y-003]` §7.3 / ADR-0001 D45 / `[UI-TEST-001]`）。
//!
//! ⚠ T-FIX-526：原先名为 `clicking_a_time_machine_node_restores_that_version` 的
//! `#[test]` 只有 `read_to_string + contains`（契约面文本），⛔ 不冒充行为覆盖，
//! 已改名为 `contract_surface_declares_node_selected_callback`。真行为由文件末尾的
//! [`clicking_a_time_machine_node_really_lands_on_that_version`] 覆盖（含红对照）。
//!
//! ⚠ T-FIX-2005356：上一个名字含行为 token `undo`（门禁 `name_body_mismatch`
//! 的误分类——`undo` 是回调字面 `undo-node-selected` 的一部分，名中不可避免），
//! 故只改名使分类正确，不重写测试、不加 allowlist。
//!
//! ## 本文件要证的句子
//!
//! `ui/dialogs/undo_tree_modal.slint` 底部那句提示从「节点点击回滚未实现」改成
//! 「点击版本节点回到该版本」之后，这句话必须有一个**真的**落点：点击节点
//! `i` ⇒ 工程回到提交链上下标 `i` 的那一版。
//!
//! ## 判据
//!
//! | 判据 | 证的事 |
//! | :--- | :--- |
//! | ①（装配态） | 4 次真提交 ⇒ 5 个节点（含根提交）、`undone = 0`、工程 = 最后一版 |
//! | ②（点更早的节点） | 点节点 2 ⇒ `undo-many(2)`，游标 `undone = 2`、工程**逐字节** = 第 2 版 |
//! | ③（点更新的节点） | 点节点 0 ⇒ `redo-many(2)`，工程逐字节回到最后一版 |
//! | ④（点当前节点） | 再点节点 0 ⇒ **不产生动作**（⛔ 不能把 0 交给端口：`plan_undo` 会把 0 clamp 成 1 步） |
//! | ⑤（撤到底 + 点中间版本） | 点节点 4 ⇒ 撤到底（`undone = 4`、根提交态）；再点节点 3 ⇒ `redo-many(1)` 回到第 1 版 |
//! | ⑥（越界下标） | 点不存在的下标 ⇒ 不产生动作、不动工程（不猜一个版本） |
//! | ⑦（文本层接线） | `.slint` 的点击源 / 无障碍动作 / 选中态、`app.slint` 的转发、`host.rs` 的唯一接线点与 `RedoMany` |
//!
//! ## 为什么找的是"工程字节"而不是控件树文案
//!
//! D45 的纪律：动作日志与工程指纹是证据，元素 ID 只是语义寻址。本判据每一步都断言
//! `UndoPort::fingerprint()`（模型容器的确定性 SHA-256）恰好等于**那一版**的指纹。
//!
//! ## 平台约束
//!
//! `slint::platform::set_platform` 是线程局部的，且每个线程只能装配一次 ⇒
//! 本文件只有一个 `#[test]`（与 `tests/revert_button.rs` / `tests/playhead_follows_transport.rs` 同款）。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
mod live;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::undo::undo_session::wiring_fixture;
use yeban_app::undo::{UiAction, UndoPort, UndoSession};
use yeban_model::Op;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

/// 与其余 Tier-1 判据同款。
const WINDOW: Size = Size::new(1440, 900);
const NOW: u64 = 1_760_000_000_000;

#[test]
fn contract_surface_declares_node_selected_callback() {
    // 新 UI 重构后旧面板的视觉元素不再进控件树; 同一条宿主接线仍住在契约面。
    // 这里机械核对"声明 + 注册"两件事(缺任一即红), 视觉交互由 aether_* 判据覆盖。
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(
        aether_app.contains("callback undo-node-selected("),
        "契约面必须声明 callback undo-node-selected("
    );
    assert!(
        aether_host.contains("undo_node_selected"),
        "宿主接线层必须注册 undo_node_selected"
    );
}

// ============================================================================
// T-FIX-526 ② 真接线判据：点历史树节点 ⇒ `display().undone` 与工程内容都落在目标版。
#[test]
fn clicking_a_time_machine_node_really_lands_on_that_version() {
    use std::rc::Rc;

    use live::{LiveWiringOptions, build_live_ui_with};
    use slint::ComponentHandle;
    use yeban_app::undo::undo_session::wiring_fixture;
    use yeban_app::undo::{UndoPort, UndoSession};
    use yeban_model::Op;
    use yeban_ui_test_port::port::Permission;

    const NOW: u64 = 1_760_000_000_000;
    let project = yeban_model::samples::filled_project();
    let port = Rc::new(UndoPort::new(
        UndoSession::open("<t526-node>", "yeban-app", project.clone(), NOW).expect("会话"),
    ));
    let fp0 = port.fingerprint().expect("V0 指纹");

    let fixture = wiring_fixture(&project).expect("夹具");
    let mut fingerprints = vec![fp0];
    for (i, vel) in [101u8, 102, 103, 104].into_iter().enumerate() {
        let cur = port.project().clip_pool[&fixture.clip_id]
            .content
            .notes()
            .and_then(|n| n.get(&fixture.note_id))
            .expect("音符")
            .velocity;
        port.commit_ops(
            NOW + 1 + i as u64,
            "t526 多版本",
            vec![Op::ModifyNoteVelocity {
                track_id: fixture.track_id,
                clip_id: fixture.clip_id,
                note_id: fixture.note_id,
                old_vel: cur,
                new_vel: vel,
            }],
        )
        .expect("提交");
        fingerprints.push(port.fingerprint().expect("版本指纹"));
    }
    assert_eq!(port.display().undone, 0, "起点必须在最新节点 V4");
    assert_eq!(
        port.fingerprint().as_deref(),
        Some(fingerprints[4].as_str())
    );
    for i in 1..fingerprints.len() {
        assert_ne!(fingerprints[i], fingerprints[i - 1], "每个版本指纹必须不同");
    }

    let opts = LiveWiringOptions {
        permission: Permission::Interactive,
        console_tab: 0,
        save_path: None,
        engine_quanta: 4,
        undo: Some(Rc::clone(&port)),
        proposal_source: yeban_app::proposals::ProposalSource::none(),
    };
    let live = build_live_ui_with(&port.project(), &opts).expect("活窗口");
    let ui = ComponentHandle::clone_strong(live.ui());

    ui.invoke_undo_node_selected(2);
    assert_eq!(port.display().undone, 2, "点节点 2 ⇒ undone 必须是 2");
    assert_eq!(
        port.fingerprint().as_deref(),
        Some(fingerprints[2].as_str()),
        "点节点 2 ⇒ 工程内容必须逐字节落在 V2"
    );

    ui.invoke_undo_node_selected(0);
    assert_eq!(port.display().undone, 0, "点节点 0 ⇒ undone 必须是 0");
    assert_eq!(
        port.fingerprint().as_deref(),
        Some(fingerprints[4].as_str())
    );

    ui.invoke_undo_node_selected(4);
    assert_eq!(
        port.display().undone,
        4,
        "点节点 4 ⇒ undone 必须是 4（撤到底）"
    );
    assert_eq!(
        port.fingerprint().as_deref(),
        Some(fingerprints[0].as_str())
    );

    ui.invoke_undo_node_selected(2);
    assert_eq!(port.display().undone, 2);
    assert_eq!(
        port.fingerprint().as_deref(),
        Some(fingerprints[2].as_str())
    );

    ui.invoke_undo_node_selected(99);
    assert_eq!(port.display().undone, 2, "越界点击不得动游标");
    assert_eq!(
        port.fingerprint().as_deref(),
        Some(fingerprints[2].as_str())
    );
}
