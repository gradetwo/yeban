//! T-FIX-2004546：根元素自身的语义寻址、父指针，以及方向键 / Delete 的按下与释放。
//!
//! 两个判据各占一个测试线程：Slint 平台是**线程局部**的，Tier-1 与 Testing Backend
//! 不能在同一个线程里先后安装。

use slint::ComponentHandle as _;
use yeban_ui_test_port::inspect::{find_by_accessible_id, tree_from_element_root};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{KeyCode, Permission, PointerButton, Size, UiTestPort as _};

#[allow(clippy::all, rust_2018_idioms)]
mod fixture {
    // 生成的代码不保证过本仓库的 clippy 策略；与 `render.rs` 的夹具模块同一处理。
    #![allow(clippy::all, rust_2018_idioms)]

    slint::include_modules!();
}

/// 根元素自身也必须能被 `find_by_accessible_id` 找到；父指针沿两层容器
/// `rooted-fixture → rooted-rack → rooted-chip` 正确闭合。
#[test]
fn root_accessible_id_is_findable_and_parents_form_a_chain() {
    yeban_ui_test_port::inspect::install_testing_backend();
    let ui = fixture::RootedFixture::new().expect("根元素夹具必须能构造");
    ui.show().expect("无头 Testing Backend 必须能 show");

    let tree = tree_from_element_root(&ui, None).expect("运行时控件树必须可构建");
    assert!(
        tree.contains("rooted-fixture"),
        "根元素自身必须进树: {tree:?}"
    );
    assert!(
        find_by_accessible_id(&ui, "rooted-fixture").is_some(),
        "根元素的 accessible-id 必须能被按 ID 查到"
    );

    let root = tree.find_by_id("rooted-fixture").expect("根节点");
    assert_eq!(root.parent, None, "根节点没有父节点");
    let rack = tree.find_by_id("rooted-rack").expect("机架节点");
    assert_eq!(
        rack.parent.as_deref(),
        Some("rooted-fixture"),
        "机架的父节点必须是根"
    );
    let chip = tree.find_by_id("rooted-chip").expect("芯片节点");
    assert_eq!(
        chip.parent.as_deref(),
        Some("rooted-rack"),
        "芯片的父节点必须是机架"
    );
    let children: Vec<&str> = tree
        .children_of("rooted-rack")
        .map(|node| node.id.as_str())
        .collect();
    assert_eq!(children, ["rooted-chip"], "children_of 必须按父指针产出");
}

/// 方向键与 Delete 必须能按下并释放（不能只覆盖 Tab/Enter 这类老矩阵）。
#[test]
fn arrow_and_delete_keys_press_and_release() {
    let mut port = LivePort::new(
        Size::new(240, 160),
        Permission::Interactive,
        None,
        fixture::RootedFixture::new,
    )
    .expect("Tier-1 活窗口与控件树");

    for key in [
        KeyCode::ArrowLeft,
        KeyCode::ArrowRight,
        KeyCode::ArrowUp,
        KeyCode::ArrowDown,
        KeyCode::Delete,
    ] {
        port.dispatch_key_press(key)
            .unwrap_or_else(|err| panic!("{key:?} 按下必须成功: {err}"));
        port.dispatch_key_release(key)
            .unwrap_or_else(|err| panic!("{key:?} 释放必须成功: {err}"));
    }

    // 松键不是只给修饰键用的：普通键释放后仍可继续点击，状态没有被卡住。
    port.dispatch_pointer_down("rooted-chip", 4.0, 4.0, PointerButton::Left)
        .expect("释放后的普通点击必须可用");
    port.dispatch_pointer_up(PointerButton::Left)
        .expect("释放后的 pointer up 必须可用");
}
